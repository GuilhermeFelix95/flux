#!/usr/bin/env bash
# Monta um Flux.app (estrutura de bundle, Info.plist, ícone, licenças e plugins).
# Portável: pode ser testado em Linux com --bin-dir apontando para binários quaisquer.
# Uso: bundle.sh --bin-dir <dir> --version <versão> --icns <arquivo.icns> --out <Flux.app>
set -euo pipefail
umask 022

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
bin_dir=""; version=""; icns=""; out=""
while [[ "$#" -gt 0 ]]; do
  case "$1" in
    --bin-dir) bin_dir="${2:?}"; shift 2 ;;
    --version) version="${2:?}"; shift 2 ;;
    --icns) icns="${2:?}"; shift 2 ;;
    --out) out="${2:?}"; shift 2 ;;
    -h|--help) echo "uso: bundle.sh --bin-dir <dir> --version <versão> --icns <arquivo.icns> --out <Flux.app>"; exit 0 ;;
    *) echo "argumento desconhecido: $1" >&2; exit 2 ;;
  esac
done
[[ -n "$bin_dir" && -n "$version" && -n "$icns" && -n "$out" ]] || { echo "argumentos obrigatórios ausentes (veja --help)" >&2; exit 2; }
[[ -d "$bin_dir" ]] || { echo "diretório de binários inexistente: $bin_dir" >&2; exit 1; }
[[ -f "$icns" ]] || { echo "ícone .icns inexistente: $icns" >&2; exit 1; }
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || { echo "versão inválida: $version" >&2; exit 1; }
[[ ! -e "$out" ]] || { echo "destino já existe: $out" >&2; exit 1; }
numeric="${version%%[-+]*}"

for bin in flux-app flux-daemon flux; do
  [[ -f "$bin_dir/$bin" ]] || { echo "binário ausente: $bin_dir/$bin" >&2; exit 1; }
done

app="$out"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/licenses" "$app/Contents/Resources/docs" "$app/Contents/Resources/plugins"
for bin in flux-app flux-daemon flux; do
  install -m755 "$bin_dir/$bin" "$app/Contents/MacOS/$bin"
done
sed -e "s/@VERSION@/$version/g" -e "s/@VERSION_NUMERIC@/$numeric/g" \
  "$root/packaging/macos/Info.plist.in" > "$app/Contents/Info.plist"
printf 'APPL????' > "$app/Contents/PkgInfo"
install -m644 "$icns" "$app/Contents/Resources/flux.icns"
install -m644 "$root/LICENSE" "$app/Contents/Resources/licenses/LICENSE"
install -m644 "$root/THIRD_PARTY_NOTICES.md" "$app/Contents/Resources/licenses/THIRD_PARTY_NOTICES.md"
install -m644 "$root/crates/flux-app/assets/fonts/OFL.txt" "$app/Contents/Resources/licenses/OFL.txt"
install -m644 "$root/docs/plugins.md" "$app/Contents/Resources/docs/plugins.md"

git -C "$root" ls-files -z plugins | while IFS= read -r -d '' file; do
  rel="${file#plugins/}"
  # O `install` do macOS não cria as pastas com `-D`.
  mkdir -p "$(dirname "$app/Contents/Resources/plugins/$rel")"
  install -m644 "$root/$file" "$app/Contents/Resources/plugins/$rel"
done
echo "$app"
