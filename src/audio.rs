use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
const BYTES_PER_FRAME: usize = 4;
const BYTES_PER_SECOND: usize = SAMPLE_RATE as usize * BYTES_PER_FRAME;
const BUFFER_SECONDS: usize = 25;
const READ_CHUNK: usize = 16 * 1024;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Snapshot {
    pub output: PathBuf,
    pub input: PathBuf,
    pub seconds: f64,
}

struct Ring {
    data: Vec<u8>,
    written: u64,
}

impl Ring {
    fn new() -> Self {
        Self { data: vec![0; BUFFER_SECONDS * BYTES_PER_SECOND], written: 0 }
    }

    fn push(&mut self, bytes: &[u8]) {
        let capacity = self.data.len();
        let mut remaining = bytes;
        while !remaining.is_empty() {
            let position = (self.written % capacity as u64) as usize;
            let length = remaining.len().min(capacity - position);
            self.data[position..position + length].copy_from_slice(&remaining[..length]);
            self.written += length as u64;
            remaining = &remaining[length..];
        }
    }

    fn snapshot(&self) -> Vec<u8> {
        let capacity = self.data.len() as u64;
        let end = self.written - self.written % BYTES_PER_FRAME as u64;
        let frame = BYTES_PER_FRAME as u64;
        let length = end.min((capacity / frame).saturating_sub(1) * frame);
        let mut result = Vec::with_capacity(length as usize);
        let start = end - length;
        let mut cursor = start;
        while cursor < end {
            let position = (cursor % capacity) as usize;
            let chunk = ((end - cursor) as usize).min(capacity as usize - position);
            result.extend_from_slice(&self.data[position..position + chunk]);
            cursor += chunk as u64;
        }
        result
    }
}

pub fn runtime_dir() -> Result<PathBuf, String> {
    let base = std::env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty()).ok_or("XDG_RUNTIME_DIR is not set")?;
    Ok(PathBuf::from(base).join("clipper"))
}

fn socket_path() -> Result<PathBuf, String> {
    Ok(runtime_dir()?.join("audio.sock"))
}

fn default_device(kind: &str) -> Result<String, String> {
    let output = Command::new("pactl")
        .arg(format!("get-default-{kind}"))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|error| format!("cannot run pactl: {error}"))?;
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !output.status.success() || name.is_empty() {
        return Err(format!("no default {kind}"));
    }
    Ok(name)
}

fn spawn_capture(target: &str, from_sink: bool) -> Result<Child, String> {
    let mut command = Command::new("pw-record");
    command.args(["--target", target, "--format", "s16", "--rate", "48000", "--channels", "2"]);
    if from_sink {
        command.args(["-P", "stream.capture.sink=true"]);
    }
    command
        .arg("-")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start pw-record: {error}"))
}

fn pump(mut child: Child, ring: Arc<Mutex<Ring>>, running: Arc<AtomicBool>) {
    let Some(mut stdout) = child.stdout.take() else {
        running.store(false, Ordering::SeqCst);
        return;
    };
    let mut buffer = vec![0u8; READ_CHUNK];
    loop {
        match stdout.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                if let Ok(mut guard) = ring.lock() {
                    guard.push(&buffer[..count]);
                }
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    running.store(false, Ordering::SeqCst);
}

pub fn run_daemon() -> Result<(), String> {
    let directory = runtime_dir()?;
    fs::create_dir_all(&directory).map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
    let socket = socket_path()?;
    let _ = fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).map_err(|error| format!("cannot bind {}: {error}", socket.display()))?;
    listener.set_nonblocking(true).map_err(|error| format!("cannot configure socket: {error}"))?;

    let output_ring = Arc::new(Mutex::new(Ring::new()));
    let input_ring = Arc::new(Mutex::new(Ring::new()));
    let running = Arc::new(AtomicBool::new(true));

    let output_capture = spawn_capture(&default_device("sink")?, true)?;
    let input_capture = spawn_capture(&default_device("source")?, false)?;
    let pumps = [
        thread::spawn({
            let (ring, running) = (Arc::clone(&output_ring), Arc::clone(&running));
            move || pump(output_capture, ring, running)
        }),
        thread::spawn({
            let (ring, running) = (Arc::clone(&input_ring), Arc::clone(&running));
            move || pump(input_capture, ring, running)
        }),
    ];

    while running.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Err(error) = serve(stream, &directory, &output_ring, &input_ring) {
                    eprintln!("clip-save audio: {error}");
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(20)),
            Err(error) => return Err(format!("socket accept failed: {error}")),
        }
    }
    let _ = fs::remove_file(&socket);
    for handle in pumps {
        let _ = handle.join();
    }
    Err("audio capture stopped".into())
}

fn serve(mut stream: UnixStream, directory: &Path, output_ring: &Mutex<Ring>, input_ring: &Mutex<Ring>) -> Result<(), String> {
    let output_pcm = output_ring.lock().map_err(|_| "output buffer poisoned")?.snapshot();
    let input_pcm = input_ring.lock().map_err(|_| "input buffer poisoned")?.snapshot();
    let length = output_pcm.len().min(input_pcm.len());
    let output_path = directory.join("output.wav");
    let input_path = directory.join("input.wav");
    write_wav(&output_path, &output_pcm[output_pcm.len() - length..])?;
    write_wav(&input_path, &input_pcm[input_pcm.len() - length..])?;
    let seconds = length as f64 / BYTES_PER_SECOND as f64;
    stream
        .write_all(format!("{seconds}\n").as_bytes())
        .map_err(|error| format!("cannot reply: {error}"))
}

fn write_wav(path: &Path, pcm: &[u8]) -> Result<(), String> {
    let data_length = u32::try_from(pcm.len()).map_err(|_| "audio buffer too large")?;
    let byte_rate = SAMPLE_RATE * u32::from(CHANNELS) * 2;
    let mut header = Vec::with_capacity(44);
    header.extend_from_slice(b"RIFF");
    header.extend_from_slice(&(36 + data_length).to_le_bytes());
    header.extend_from_slice(b"WAVEfmt ");
    header.extend_from_slice(&16u32.to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&CHANNELS.to_le_bytes());
    header.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    header.extend_from_slice(&byte_rate.to_le_bytes());
    header.extend_from_slice(&(CHANNELS * 2).to_le_bytes());
    header.extend_from_slice(&16u16.to_le_bytes());
    header.extend_from_slice(b"data");
    header.extend_from_slice(&data_length.to_le_bytes());
    let mut file = File::create(path).map_err(|error| format!("cannot create {}: {error}", path.display()))?;
    file.write_all(&header)
        .and_then(|()| file.write_all(pcm))
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

pub fn request_snapshot() -> Result<Snapshot, String> {
    let directory = runtime_dir()?;
    let stream = UnixStream::connect(socket_path()?).map_err(|error| format!("audio daemon unreachable: {error}"))?;
    stream.set_read_timeout(Some(CLIENT_TIMEOUT)).map_err(|error| format!("cannot set timeout: {error}"))?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).map_err(|error| format!("audio daemon did not reply: {error}"))?;
    let seconds: f64 = line.trim().parse().map_err(|_| "audio daemon sent a bad reply")?;
    if seconds <= 0.0 {
        return Err("audio buffer is empty".into());
    }
    Ok(Snapshot { output: directory.join("output.wav"), input: directory.join("input.wav"), seconds })
}

#[cfg(test)]
mod tests {
    use super::Ring;

    #[test]
    fn snapshot_returns_latest_bytes_in_order_after_wrap() {
        let mut ring = Ring { data: vec![0; 12], written: 0 };
        ring.push(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(ring.snapshot(), vec![1, 2, 3, 4]);
        ring.push(&[7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
        assert_eq!(ring.snapshot(), vec![9, 10, 11, 12, 13, 14, 15, 16]);
        ring.push(&[17]);
        assert_eq!(ring.snapshot(), vec![9, 10, 11, 12, 13, 14, 15, 16]);
    }
}
