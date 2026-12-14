#!/bin/sh
# Compila e instala o epic-rs para o usuário atual.
set -eu
cd "$(dirname "$0")"
nice cargo build --release --workspace
data="${XDG_DATA_HOME:-$HOME/.local/share}"
install -Dm755 -t "$HOME/.local/bin" target/release/epic-rs target/release/epic-rs-gui target/release/epic-rs-web
install -Dm644 gui/data/epic-rs.svg "$data/icons/hicolor/scalable/apps/epic-rs.svg"
install -Dm644 gui/data/epic-rs.desktop "$data/applications/epic-rs.desktop"
# O menu nem sempre enxerga ~/.local/bin, então o atalho leva o caminho inteiro.
sed -i "s|^Exec=.*|Exec=\"$HOME/.local/bin/epic-rs-gui\"|" "$data/applications/epic-rs.desktop"
echo "Pronto: procure por epic-rs no menu de aplicativos."
