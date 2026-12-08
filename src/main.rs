use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

mod audio;

use chrono::Local;
use notify_rust::{Notification, NotificationHandle, Timeout};
use serde_json::Value;

const APP_NAME: &str = "Clipper";
const RECORDER_BINARY: &str = "gpu-screen-recorder";
const FALLBACK_APP: &str = "desktop";
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const SAVE_TIMEOUT: Duration = Duration::from_secs(15);
const STABLE_POLLS_REQUIRED: u32 = 3;
const KWIN_QUERY_TIMEOUT: Duration = Duration::from_millis(800);

const AUDIO_OFFSET_SECONDS: f64 = 0.0;

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--audio-daemon") {
        return match audio::run_daemon() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("clip-save audio: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let progress = show_saving_notification();
    match run() {
        Ok((clip, None)) => {
            notify_clip(progress, "Clip saved", &clip.display().to_string(), "emblem-ok-symbolic", &clip);
            ExitCode::SUCCESS
        }
        Ok((clip, Some(warning))) => {
            notify_clip(progress, "Clip saved without audio", &format!("{}\n{warning}", clip.display()), "dialog-warning", &clip);
            ExitCode::SUCCESS
        }
        Err(error) => {
            notify(progress, "Clip failed", &error, "dialog-error");
            eprintln!("clip-save: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(PathBuf, Option<String>), String> {
    let output_root = output_root()?;
    let replay_dir = output_root.join(".replay");
    fs::create_dir_all(&replay_dir).map_err(|error| format!("cannot create {}: {error}", replay_dir.display()))?;

    let requested_at = SystemTime::now();
    let app = focused_app();
    let recorder_pid = find_recorder_pid().ok_or("replay recorder is not running")?;
    if unsafe { libc::kill(recorder_pid, libc::SIGUSR1) } != 0 {
        return Err(format!("cannot signal recorder: {}", std::io::Error::last_os_error()));
    }
    let snapshot = audio::request_snapshot();

    let raw_clip = wait_for_saved_clip(&replay_dir, requested_at)?;
    let name = format!("{app}_{}", Local::now().format("%Y-%m-%d_%H-%M-%S"));
    let clip = unique_clip_path(&output_root, &name);

    let warning = match snapshot {
        Ok(snapshot) => mux_with_audio(&raw_clip, &snapshot, &clip).err(),
        Err(error) => Some(error),
    };
    if warning.is_some() && !remux_faststart(&raw_clip, &clip) {
        let _ = fs::remove_file(&clip);
        fs::rename(&raw_clip, &clip).map_err(|error| format!("cannot move clip: {error}"))?;
        return Ok((clip, warning));
    }
    fs::remove_file(&raw_clip).map_err(|error| format!("cannot remove {}: {error}", raw_clip.display()))?;
    Ok((clip, warning))
}

fn video_duration(path: &Path) -> Option<f64> {
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    String::from_utf8(output.stdout).ok()?.trim().parse().ok().filter(|seconds: &f64| *seconds > 0.0)
}

fn mux_with_audio(video: &Path, snapshot: &audio::Snapshot, target: &Path) -> Result<(), String> {
    let video_seconds = video_duration(video).ok_or("cannot read clip duration")?;
    let trim_start = (snapshot.seconds - video_seconds + AUDIO_OFFSET_SECONDS).max(0.0);
    let filter = format!(
        "[1:a]atrim=start={trim_start:.6},asetpts=PTS-STARTPTS[output];\
         [2:a]atrim=start={trim_start:.6},asetpts=PTS-STARTPTS[input];\
         [output][input]amix=inputs=2:duration=first:normalize=0,aresample=async=0[audio]"
    );
    let succeeded = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y", "-i"])
        .arg(video)
        .arg("-i")
        .arg(&snapshot.output)
        .arg("-i")
        .arg(&snapshot.input)
        .args(["-filter_complex", &filter, "-map", "0:v", "-map", "[audio]", "-c:v", "copy", "-c:a", "aac", "-b:a", "192k"])
        .args(["-ar", &audio::SAMPLE_RATE.to_string(), "-shortest", "-movflags", "+faststart"])
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    let _ = fs::remove_file(&snapshot.output);
    let _ = fs::remove_file(&snapshot.input);
    if succeeded { Ok(()) } else { Err("audio mux failed".into()) }
}

fn output_root() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME").filter(|value| !value.is_empty()).ok_or("HOME is not set")?;
    Ok(PathBuf::from(home).join("Videos").join("sigma"))
}

fn unique_clip_path(root: &Path, name: &str) -> PathBuf {
    let base = root.join(format!("{name}.mp4"));
    if !base.exists() {
        return base;
    }
    (2..)
        .map(|index| root.join(format!("{name}_{index}.mp4")))
        .find(|candidate| !candidate.exists())
        .unwrap_or(base)
}

fn find_recorder_pid() -> Option<libc::pid_t> {
    let own_uid = unsafe { libc::getuid() };
    fs::read_dir("/proc").ok()?.flatten().find_map(|entry| {
        let pid: libc::pid_t = entry.file_name().to_str()?.parse().ok()?;
        let metadata = fs::metadata(entry.path()).ok()?;
        if std::os::unix::fs::MetadataExt::uid(&metadata) != own_uid {
            return None;
        }
        let cmdline = fs::read(entry.path().join("cmdline")).ok()?;
        let program = cmdline.split(|&byte| byte == 0).next()?;
        let program_name = Path::new(std::str::from_utf8(program).ok()?).file_name()?;
        (program_name == RECORDER_BINARY).then_some(pid)
    })
}

fn wait_for_saved_clip(replay_dir: &Path, requested_at: SystemTime) -> Result<PathBuf, String> {
    let deadline = Instant::now() + SAVE_TIMEOUT;
    let mut candidate: Option<(PathBuf, u64)> = None;
    let mut stable_polls = 0;

    while Instant::now() < deadline {
        sleep(POLL_INTERVAL);
        let Some((path, size)) = newest_clip_since(replay_dir, requested_at) else {
            continue;
        };
        match &candidate {
            Some((previous_path, previous_size)) if *previous_path == path && *previous_size == size && size > 0 => {
                stable_polls += 1;
                if stable_polls >= STABLE_POLLS_REQUIRED {
                    return Ok(path);
                }
            }
            _ => stable_polls = 0,
        }
        candidate = Some((path, size));
    }
    Err("recorder did not write a clip in time".into())
}

fn newest_clip_since(replay_dir: &Path, requested_at: SystemTime) -> Option<(PathBuf, u64)> {
    fs::read_dir(replay_dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()? != "mp4" {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            let modified = metadata.modified().ok()?;
            (modified >= requested_at).then_some((modified, path, metadata.len()))
        })
        .max_by_key(|(modified, _, _)| *modified)
        .map(|(_, path, size)| (path, size))
}

fn remux_faststart(source: &Path, target: &Path) -> bool {
    Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y", "-i"])
        .arg(source)
        .args(["-map", "0", "-c", "copy", "-movflags", "+faststart"])
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn focused_app() -> String {
    focused_window()
        .and_then(|window| {
            let from_process = window
                .get("pid")
                .and_then(Value::as_i64)
                .filter(|pid| *pid > 0)
                .and_then(|pid| fs::read_to_string(format!("/proc/{pid}/comm")).ok())
                .map(|comm| sanitize(&comm));
            let from_class = || {
                ["wm_class_instance", "wm_class", "initialClass", "class"]
                    .iter()
                    .filter_map(|key| window.get(*key).and_then(Value::as_str))
                    .map(sanitize)
                    .find(|name| !name.is_empty())
            };
            from_process.filter(|name| !name.is_empty()).or_else(from_class)
        })
        .unwrap_or_else(|| FALLBACK_APP.to_string())
}

fn focused_window() -> Option<Value> {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
        && let Ok(output) = Command::new("hyprctl")
        .args(["activewindow", "-j"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        if output.status.success() {
            if let Ok(window) = serde_json::from_slice::<Value>(&output.stdout) {
                return Some(window);
            }
        }
    }

    if is_kde_session() {
        return kwin_focused_window();
    }

    let output = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.gnome.Shell",
            "--object-path",
            "/org/gnome/Shell/Extensions/Windows",
            "--method",
            "org.gnome.Shell.Extensions.Windows.List",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let json = &text[text.find('[')?..=text.rfind(']')?];
    let windows: Vec<Value> = serde_json::from_str(json).ok()?;
    windows.into_iter().find(|window| window.get("focus").and_then(Value::as_bool) == Some(true))
}

fn is_kde_session() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .map(|desktop| desktop.split(':').any(|name| name.eq_ignore_ascii_case("KDE")))
        .unwrap_or(false)
}

fn gdbus_call(object_path: &str, method: &str, arguments: &[&str]) -> Option<String> {
    let output = Command::new("gdbus")
        .args(["call", "--session", "--dest", "org.kde.KWin", "--object-path", object_path, "--method", method])
        .args(arguments)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn kwin_focused_window() -> Option<Value> {
    let requested_at = SystemTime::now();
    let nanos = requested_at.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos();
    let marker = format!("clip-save-focus-{}-{nanos}", std::process::id());
    let script_path = std::env::temp_dir().join(format!("{marker}.js"));
    let script = format!(
        "const window = workspace.activeWindow;\nprint(\"{marker} \" + JSON.stringify(window ? {{ pid: window.pid, class: window.resourceClass }} : {{}}));\n"
    );
    fs::write(&script_path, script).ok()?;
    let script_path_text = script_path.to_str()?.to_owned();
    let result = gdbus_call("/Scripting", "org.kde.kwin.Scripting.loadScript", &[&script_path_text, &marker])
        .and_then(|reply| {
            let script_id: String = reply.chars().filter(char::is_ascii_digit).collect();
            gdbus_call(&format!("/Scripting/Script{script_id}"), "org.kde.kwin.Script.run", &[])?;
            read_kwin_marker(&marker, requested_at)
        });
    let _ = gdbus_call("/Scripting", "org.kde.kwin.Scripting.unloadScript", &[&marker]);
    let _ = fs::remove_file(&script_path);
    result
}

fn read_kwin_marker(marker: &str, requested_at: SystemTime) -> Option<Value> {
    let since = chrono::DateTime::<Local>::from(requested_at - Duration::from_secs(1))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let prefix = format!("{marker} ");
    let deadline = Instant::now() + KWIN_QUERY_TIMEOUT;
    while Instant::now() < deadline {
        let output = Command::new("journalctl")
            .args(["--user", "--output=cat", "--no-pager", "--since", &since, "_COMM=kwin_wayland"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        if let Some(json) = text.lines().find_map(|line| line.split_once(&prefix).map(|(_, json)| json)) {
            return serde_json::from_str(json.trim()).ok();
        }
        sleep(POLL_INTERVAL);
    }
    None
}

fn sanitize(raw: &str) -> String {
    let mut name = String::with_capacity(raw.len());
    for character in raw.trim().chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            name.push(character);
        } else if !name.ends_with('-') && !name.is_empty() {
            name.push('-');
        }
    }
    while name.ends_with('-') {
        name.pop();
    }
    name.truncate(32);
    name
}

fn show_saving_notification() -> Option<NotificationHandle> {
    Notification::new()
        .appname(APP_NAME)
        .summary("Saving replay…")
        .body("Capturing the recent replay buffer")
        .icon("media-record")
        .timeout(Timeout::Never)
        .show()
        .ok()
}

fn update_notification(
    progress: Option<NotificationHandle>,
    summary: &str,
    body: &str,
    icon: &str,
    action: Option<(&str, &str)>,
) -> Option<NotificationHandle> {
    let mut handle = progress.and_then(|mut handle| {
        handle.summary(summary).body(body).icon(icon).timeout(Timeout::Milliseconds(4_000));
        if let Some((key, label)) = action {
            handle.action(key, label);
        }
        handle.update().ok().map(|()| handle)
    });

    if handle.is_none() {
        let mut notification = Notification::new();
        notification.appname(APP_NAME).summary(summary).body(body).icon(icon).timeout(Timeout::Milliseconds(4_000));
        if let Some((key, label)) = action {
            notification.action(key, label);
        }
        handle = notification.show().ok();
    }
    handle
}

fn notify_clip(progress: Option<NotificationHandle>, summary: &str, body: &str, icon: &str, clip: &Path) {
    let Some(handle) = update_notification(progress, summary, body, icon, Some(("default", "Show in folder"))) else {
        return;
    };
    handle.wait_for_action(|action| {
        if action == "default" {
            let selected_in_file_manager = ["nautilus", "dolphin"].iter().any(|file_manager| {
                Command::new(file_manager)
                    .arg("--select")
                    .arg(clip)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .is_ok()
            });
            if !selected_in_file_manager {
                let _ = Command::new("xdg-open")
                    .arg(clip.parent().unwrap_or(clip))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
        }
    });
}

fn notify(progress: Option<NotificationHandle>, summary: &str, body: &str, icon: &str) {
    let _ = update_notification(progress, summary, body, icon, None);
}
