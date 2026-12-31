#!/usr/bin/env bash
# Gera um .icns a partir de crates/flux-app/assets/brand/flux-256.png (exige macOS).
# Uso: packaging/macos/make-icns.sh <saida.icns>
set -euo pipefail

[[ "$(uname -s)" == "Darwin" ]] || { echo "make-icns.sh exige macOS (sips/iconutil)" >&2; exit 1; }
[[ "$#" -eq 1 ]] || { echo "uso: make-icns.sh <saida.icns>" >&2; exit 2; }
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
src="$root/crates/flux-app/assets/brand/flux-256.png"
# O `realpath` do macOS não tem `-m` (caminho que ainda não existe).
case "$1" in /*) out="$1" ;; *) out="$PWD/$1" ;; esac
[[ -f "$src" ]] || { echo "ícone fonte ausente: $src" >&2; exit 1; }
command -v sips >/dev/null 2>&1 || { echo "sips não encontrado" >&2; exit 1; }
command -v iconutil >/dev/null 2>&1 || { echo "iconutil não encontrado" >&2; exit 1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
iconset="$work/flux.iconset"
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$src" --out "$iconset/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z "$double" "$double" "$src" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
mkdir -p "$(dirname "$out")"
iconutil -c icns "$iconset" -o "$out"
echo "$out"
