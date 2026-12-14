#!/bin/sh
# Gera, no Linux, o pacote para Windows em epic-rs-windows-x64.zip.
# Uso: ./package-windows.sh [pasta de destino]
# Precisa do alvo do Rust (rustup target add x86_64-pc-windows-gnu), do MinGW e do 7z.
set -eu
cd "$(dirname "$0")"
out="$(realpath -m "${1:-target/windows}")"
target=x86_64-pc-windows-gnu
# Sem isto, o programa levaria o caminho da pasta pessoal de quem compila.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/compilacao"
nice cargo build --locked --release --workspace --target "$target"
built="${CARGO_TARGET_DIR:-target}/$target/release"
rm -rf "$out/epic-rs" "$out/epic-rs-windows-x64.zip"
mkdir -p "$out/epic-rs"
for file in epic-rs.exe epic-rs-gui.exe epic-rs-web.exe; do
    cp "$built/$file" "$out/epic-rs/"
done
# Vem com a biblioteca do WebView2, na pasta da compilação mais recente dela.
loader="$(ls -t "$built"/build/webview2-com-sys-*/out/x64/WebView2Loader.dll | head -n 1)"
cp "$loader" "$out/epic-rs/"
x86_64-w64-mingw32-strip "$out"/epic-rs/*.exe
sed 's/$/\r/' gui/data/LEIA-ME.txt > "$out/epic-rs/LEIA-ME.txt"
(cd "$out" && 7z a -tzip -bso0 epic-rs-windows-x64.zip epic-rs)
echo "Pronto: $out/epic-rs-windows-x64.zip"
