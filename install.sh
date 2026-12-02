#!/usr/bin/env bash
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
binary_target="$HOME/.local/bin/clip-save"
service_dir="$HOME/.config/systemd/user"
keybinding_path="/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/clipper/"
media_keys_schema="org.gnome.settings-daemon.plugins.media-keys"
custom_schema="org.gnome.settings-daemon.plugins.media-keys.custom-keybinding:$keybinding_path"

cargo build --release --manifest-path "$repo_dir/Cargo.toml"
install -Dm755 "$repo_dir/target/release/clip-save" "$binary_target"
install -Dm644 "$repo_dir/systemd/clipper.service" "$service_dir/clipper.service"
install -Dm644 "$repo_dir/systemd/clipper-audio.service" "$service_dir/clipper-audio.service"
mkdir -p "$HOME/Videos/sigma/.replay"
gio set "$HOME/Videos/sigma" metadata::nautilus-icon-view-sort-by date_modified
gio set "$HOME/Videos/sigma" metadata::nautilus-icon-view-sort-reversed true
gio set "$HOME/Videos/sigma" metadata::nautilus-list-view-sort-column date_modified
gio set "$HOME/Videos/sigma" metadata::nautilus-list-view-sort-reversed true

systemctl --user daemon-reload
systemctl --user enable --now clipper.service clipper-audio.service
systemctl --user restart clipper.service clipper-audio.service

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
