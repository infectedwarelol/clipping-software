#!/usr/bin/env bash
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
binary_target="$HOME/.local/bin/clip-save"
service_dir="$HOME/.config/systemd/user"
keybinding_path="/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/clipper/"
media_keys_schema="org.gnome.settings-daemon.plugins.media-keys"
custom_schema="org.gnome.settings-daemon.plugins.media-keys.custom-keybinding:$keybinding_path"

for command in cargo install systemctl; do
    command -v "$command" >/dev/null 2>&1 || {
        printf 'Missing required command: %s\n' "$command" >&2
        exit 1
    }
done

cargo build --release --manifest-path "$repo_dir/Cargo.toml"
install -Dm755 "$repo_dir/target/release/clip-save" "$binary_target"
install -Dm644 "$repo_dir/systemd/clipper.service" "$service_dir/clipper.service"
install -Dm644 "$repo_dir/systemd/clipper-audio.service" "$service_dir/clipper-audio.service"
sed -i "s|^ExecStart=clip-save --audio-daemon$|ExecStart=$binary_target --audio-daemon|" "$service_dir/clipper-audio.service"
mkdir -p "$HOME/Videos/sigma/.replay"
systemctl --user daemon-reload
systemctl --user enable --now clipper.service clipper-audio.service
systemctl --user restart clipper.service clipper-audio.service

if [[ -z "${HYPRLAND_INSTANCE_SIGNATURE:-}" && "${XDG_CURRENT_DESKTOP:-}" != *KDE* ]] && command -v gio >/dev/null 2>&1 && command -v gsettings >/dev/null 2>&1 \
    && gsettings list-schemas | grep -qx "$media_keys_schema"; then
    gio set "$HOME/Videos/sigma" metadata::nautilus-icon-view-sort-by date_modified
    gio set "$HOME/Videos/sigma" metadata::nautilus-icon-view-sort-reversed true
    gio set "$HOME/Videos/sigma" metadata::nautilus-list-view-sort-column date_modified
    gio set "$HOME/Videos/sigma" metadata::nautilus-list-view-sort-reversed true

existing="$(gsettings get "$media_keys_schema" custom-keybindings)"
if [[ "$existing" != *"$keybinding_path"* ]]; then
    if [[ "$existing" == "@as []" || "$existing" == "[]" ]]; then
        updated="['$keybinding_path']"
    else
        updated="${existing%]}, '$keybinding_path']"
    fi
    gsettings set "$media_keys_schema" custom-keybindings "$updated"
fi
gsettings set "$custom_schema" name "Save replay clip"
gsettings set "$custom_schema" command "$binary_target"
gsettings set "$custom_schema" binding "<Alt>0"
elif [[ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" || -f "$HOME/.config/hypr/hyprland.conf" ]]; then
    hypr_config="$HOME/.config/hypr/hyprland.conf"
    install -d "$(dirname "$hypr_config")"
    touch "$hypr_config"
    if ! grep -qF '# BEGIN clip-save managed keybind' "$hypr_config"; then
        cat >> "$hypr_config" <<EOF

# BEGIN clip-save managed keybind
bind = ALT, 0, exec, $binary_target
# END clip-save managed keybind
EOF
    fi
    if command -v hyprctl >/dev/null 2>&1; then
        hyprctl reload >/dev/null 2>&1 || true
    fi
    printf 'Added the Alt+0 Save replay clip keybind to %s.\n' "$hypr_config"
else
    application_dir="$HOME/.local/share/applications"
    install -d "$application_dir"
    cat > "$application_dir/clip-save.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Save replay clip
Comment=Save the current instant replay buffer
Exec=$binary_target
Icon=media-record
Terminal=false
Categories=AudioVideo;Video;
EOF
    if [[ "${XDG_CURRENT_DESKTOP:-}" == *KDE* ]] && command -v kwriteconfig6 >/dev/null 2>&1; then
        kwriteconfig6 --file kglobalshortcutsrc --group services --group clip-save.desktop --key _launch "Alt+0"
        if command -v busctl >/dev/null 2>&1; then
            alt_zero=$(( 0x08000000 + 0x30 ))
            busctl --user call org.kde.kglobalaccel /kglobalaccel org.kde.KGlobalAccel doRegister \
                as 4 clip-save.desktop _launch "Save replay clip" "Save replay clip" >/dev/null 2>&1 || true
            busctl --user call org.kde.kglobalaccel /kglobalaccel org.kde.KGlobalAccel setForeignShortcut \
                asai 4 clip-save.desktop _launch "Save replay clip" "Save replay clip" 1 "$alt_zero" >/dev/null 2>&1 || true
        fi
        printf 'Installed the Save replay clip launcher and bound it to Alt+0 in KDE Plasma.\n'
    else
        printf 'Installed the Save replay clip launcher. Assign it a shortcut in your desktop environment settings.\n'
    fi
fi
