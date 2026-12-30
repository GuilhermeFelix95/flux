#!/usr/bin/env bash
# Gera dist/flux-ade_<versão>_<arch>.AppImage com flux-app, flux-daemon e flux.
# Requer: cargo, appimagetool (ou APPIMAGETOOL=...) e mksquashfs.
# Em ambiente sem FUSE (container), rode com APPIMAGE_EXTRACT_AND_RUN=1.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"
umask 022

no_build=0
case "${1:-}" in
  --no-build) no_build=1 ;;
  "") ;;
  -h|--help) echo "uso: build-appimage.sh [--no-build]"; exit 0 ;;
  *) echo "opção desconhecida: $1" >&2; exit 2 ;;
esac

version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
[[ -n "$version" ]] || { echo "versão ausente em Cargo.toml" >&2; exit 1; }

case "$(uname -m)" in
  x86_64) arch=x86_64 ;;
  aarch64|arm64) arch=aarch64 ;;
  armv7l) arch=armhf ;;
  i686|i386) arch=i686 ;;
  *) echo "arquitetura sem mapeamento AppImage: $(uname -m)" >&2; exit 1 ;;
esac

target="${CARGO_TARGET_DIR:-$root/target}"
if [[ "$no_build" -eq 0 ]]; then
  cargo build --release --locked -p flux-app -p flux-daemon -p flux-cli
fi

for bin in flux flux-daemon flux-app; do
  [[ -x "$target/release/$bin" ]] || { echo "binário ausente: $target/release/$bin" >&2; exit 1; }
done

if command -v appimagetool >/dev/null 2>&1; then
  tool="$(command -v appimagetool)"
elif [[ -n "${APPIMAGETOOL:-}" ]]; then
  tool="$APPIMAGETOOL"
else
  echo "appimagetool não encontrado; instale-o ou defina APPIMAGETOOL=<caminho>" >&2
  exit 1
fi
[[ -x "$tool" ]] || { echo "appimagetool não executável: $tool" >&2; exit 1; }
command -v mksquashfs >/dev/null 2>&1 || { echo "mksquashfs não encontrado (pacote squashfs-tools)" >&2; exit 1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

appdir="$work/Flux.AppDir"
for bin in flux flux-daemon flux-app; do
  install -Dm755 "$target/release/$bin" "$appdir/usr/bin/$bin"
done
install -Dm755 packaging/appimage/AppRun "$appdir/AppRun"
install -Dm644 packaging/linux/flux.desktop "$appdir/flux.desktop"
install -Dm644 packaging/linux/flux.desktop "$appdir/usr/share/applications/flux.desktop"
install -Dm644 crates/flux-app/assets/brand/flux-256.png "$appdir/flux.png"
install -Dm644 crates/flux-app/assets/brand/flux-256.png "$appdir/usr/share/icons/hicolor/256x256/apps/flux.png"

doc="$appdir/usr/share/doc/flux-ade"
install -Dm644 LICENSE "$doc/copyright"
install -Dm644 THIRD_PARTY_NOTICES.md "$doc/THIRD_PARTY_NOTICES.md"
install -Dm644 crates/flux-app/assets/fonts/OFL.txt "$doc/OFL.txt"
install -Dm644 docs/plugins.md "$doc/plugins.md"

# Plugins de exemplo não são carregados sozinhos; ficam disponíveis em usr/share/flux.
git ls-files -z plugins | while IFS= read -r -d '' file; do
  install -Dm644 "$file" "$appdir/usr/share/flux/$file"
done
chmod -R a+rX "$appdir"

out_dir="${FLUX_DIST_DIR:-$root/dist}"
mkdir -p "$out_dir"
out="$out_dir/flux-ade_${version}_${arch}.AppImage"
epoch="${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct)}"

args=(--no-appstream)
if [[ -n "${FLUX_APPIMAGE_RUNTIME:-}" ]]; then
  [[ -f "$FLUX_APPIMAGE_RUNTIME" ]] || { echo "runtime AppImage inexistente: $FLUX_APPIMAGE_RUNTIME" >&2; exit 1; }
  args+=(--runtime-file "$FLUX_APPIMAGE_RUNTIME")
fi
ARCH="$arch" SOURCE_DATE_EPOCH="$epoch" "$tool" "${args[@]}" "$appdir" "$out"
(cd "$out_dir" && sha256sum "$(basename "$out")" > "$(basename "$out").sha256")
echo "$out"
