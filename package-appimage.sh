#!/bin/sh
# Uso: ./package-appimage.sh [arquivo.AppImage]
set -eu
cd "$(dirname "$0")"
out="$(realpath -m "${1:-target/epic-rs-x86_64.AppImage}")"
build="${CARGO_TARGET_DIR:-target}/release"
stage="$(mktemp -d)"
trap 'find "$stage" -depth -delete' EXIT
appdir="$stage/epic-rs.AppDir"
mkdir -p "$appdir/usr/bin" "$(dirname "$out")"
# Sem isto, o programa levaria o caminho da pasta pessoal de quem compila.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/compilacao"
nice cargo build --locked --release --workspace
install -m755 -t "$appdir/usr/bin" "$build/epic-rs" "$build/epic-rs-gui" "$build/epic-rs-web"
install -m644 gui/data/epic-rs.desktop gui/data/epic-rs.svg "$appdir/"
rsvg-convert -w 256 -h 256 gui/data/epic-rs.svg -o "$appdir/epic-rs.png"
ln -s epic-rs.png "$appdir/.DirIcon"
cat > "$appdir/AppRun" <<'APP_RUN'
#!/bin/sh
set -eu
appdir="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
exec "$appdir/usr/bin/epic-rs-gui" "$@"
APP_RUN
chmod +x "$appdir/AppRun"
ARCH=x86_64 "${APPIMAGETOOL:-appimagetool}" --no-appstream "$appdir" "$out"
