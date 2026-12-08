# Clipper

Linux instant replay clip saver. It uses GPU Screen Recorder for the video buffer, PipeWire for audio capture, and FFmpeg to mux the saved clip.

## CachyOS / Arch Linux

Install the runtime tools and Rust build tools:

```sh
sudo pacman -S --needed base-devel cargo ffmpeg pipewire pipewire-pulse libnotify xdg-utils
```

Install `gpu-screen-recorder` from a repository enabled on your system or from the AUR. Then clone this repository and run:

```sh
./install.sh
```

The installer builds `clip-save`, installs and starts two user systemd services, and creates `~/Videos/sigma`. On GNOME it configures the `Alt+0` shortcut. On Hyprland it adds an `Alt+0` binding to `~/.config/hypr/hyprland.conf` and reloads Hyprland. On KDE Plasma it installs a **Save replay clip** launcher bound to `Alt+0`. On other desktops it installs a **Save replay clip** application launcher; assign a shortcut to that launcher in the desktop's keyboard-shortcut settings.

Log out and back in if the desktop does not discover the new launcher immediately.

## Requirements

- A graphical Wayland session; the recorder captures the monitor directly through `gsr-kms-server`, which needs `cap_sys_admin` (set by the `gpu-screen-recorder` package)
- `gpu-screen-recorder`
- PipeWire with the PulseAudio compatibility service
- `pw-record` and `pactl`
- `ffmpeg` (including `ffprobe`)
- GNOME Shell Windows D-Bus extension, KWin scripting on KDE Plasma, or Hyprland's `hyprctl` for focused-app filenames; other desktops use `desktop`

Clips are saved in `~/Videos/sigma`; temporary replay data is stored in `~/Videos/sigma/.replay`.
