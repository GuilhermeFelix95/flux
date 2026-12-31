#!/usr/bin/env bash
# Gera dist/flux-ade_<versão>_<arch>.deb com flux-app, flux-daemon e flux-ade.
# Não instala /usr/bin/flux: a CLI fica em /usr/bin/flux-ade para não colidir com o
# FluxCD. Requer: cargo, mold, dpkg-dev, gzip. Não instala nada no sistema.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"
umask 022

version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
# No Debian, "~" ordena a pré-release antes da versão final.
deb_version="${version/-/\~}"
arch="$(dpkg --print-architecture)"
[ "$arch" = amd64 ] || { echo "somente .deb amd64 é suportado (arch atual: $arch)" >&2; exit 1; }
target="${CARGO_TARGET_DIR:-$root/target}"
# Contato do pacote: noreply do projeto por padrão; sobrescreva com
# FLUX_DEB_MAINTAINER="Nome <endereco@dominio>" em vez de publicar e-mail pessoal.
maintainer="${FLUX_DEB_MAINTAINER:-Flux ADE <flux-ade@users.noreply.github.com>}"
homepage="${FLUX_DEB_HOMEPAGE:-https://github.com/GuilhermeFelix95/flux}"
case "$maintainer" in
  *'<'*'@'*'>'*) ;;
  *)
    echo "FLUX_DEB_MAINTAINER inválido: use 'Nome <endereco@dominio>'" >&2
    exit 1
    ;;
esac

cargo build --release --locked -p flux-app -p flux-daemon -p flux-cli

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/debian"
pkg="$work/debian/flux-ade"

# CLI e daemon ficam juntos em /usr/lib/flux-ade: o daemon procura o binário `flux`
# ao lado do próprio executável para o servidor MCP interno. Os nomes públicos
# /usr/bin/flux-ade e /usr/bin/flux-daemon são symlinks; /usr/bin/flux não é criado.
install -Dm755 "$target/release/flux" "$pkg/usr/lib/flux-ade/flux"
install -Dm755 "$target/release/flux-daemon" "$pkg/usr/lib/flux-ade/flux-daemon"
install -Dm755 "$target/release/flux-app" "$pkg/usr/bin/flux-app"
ln -s ../lib/flux-ade/flux "$pkg/usr/bin/flux-ade"
ln -s ../lib/flux-ade/flux-daemon "$pkg/usr/bin/flux-daemon"

install -Dm644 packaging/linux/flux.desktop "$pkg/usr/share/applications/flux.desktop"
install -Dm644 crates/flux-app/assets/brand/flux-256.png "$pkg/usr/share/icons/hicolor/256x256/apps/flux.png"

install -Dm644 packaging/linux/flux-browser.apparmor "$pkg/etc/apparmor.d/flux-browser"

doc="$pkg/usr/share/doc/flux-ade"
install -Dm644 THIRD_PARTY_NOTICES.md "$doc/THIRD_PARTY_NOTICES.md"
install -Dm644 crates/flux-app/assets/fonts/OFL.txt "$doc/OFL.txt"
install -Dm644 docs/plugins.md "$doc/plugins.md"
install -Dm644 docs/linux.md "$doc/linux.md"
for man in flux-ade flux-daemon flux-app; do
  install -Dm644 "packaging/linux/$man.1" "$pkg/usr/share/man/man1/$man.1"
  gzip -9n "$pkg/usr/share/man/man1/$man.1"
done

epoch="$(git log -1 --format=%ct)"
deb_date="$(LC_ALL=C date -u -d "@$epoch" -R)"

# Formato DEP-5; o texto completo da Apache-2.0 está em /usr/share/common-licenses.
cat > "$doc/copyright" <<COPYRIGHT
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Flux ADE
Upstream-Contact: $maintainer
Source: $homepage

Files: *
Copyright: 2026 Guilherme Felix Ferreira
License: Apache-2.0

Files: crates/flux-app/assets/fonts/*
Copyright: 2026 The Geist Project Authors
License: OFL-1.1

License: Apache-2.0
 On Debian systems, the complete text of the Apache License 2.0 can be found in
 /usr/share/common-licenses/Apache-2.0.

License: OFL-1.1
 The SIL Open Font License 1.1 is reproduced in /usr/share/doc/flux-ade/OFL.txt.
COPYRIGHT

notes="$(awk -v title="## $version" '$0 == title { on = 1; next } /^## / { on = 0 } on' CHANGELOG.md)"
{
  printf 'flux-ade (%s) unstable; urgency=medium\n\n' "$deb_version"
  printf '  * Versão %s empacotada para Linux amd64.\n' "$version"
  printf '%s\n' "$notes" | sed -n 's/^- /  * /p'
  printf '\n -- %s  %s\n' "$maintainer" "$deb_date"
} > "$work/changelog.Debian"
gzip -9n > "$doc/changelog.Debian.gz" < "$work/changelog.Debian"
gzip -9n > "$doc/changelog.gz" < CHANGELOG.md

# Plugins de exemplo: o daemon não os carrega daqui; o usuário copia ou aponta em extra_paths.
git ls-files -z plugins | while IFS= read -r -d '' file; do
  install -Dm644 "$file" "$pkg/usr/share/flux/$file"
done

# Bibliotecas ligadas vêm do dpkg-shlibdeps; as demais são abertas por dlopen ou executadas.
printf 'Source: flux-ade\n\nPackage: flux-ade\nArchitecture: any\n' > "$work/debian/control"
shlibs="$(cd "$work" && dpkg-shlibdeps -O \
  debian/flux-ade/usr/lib/flux-ade/flux \
  debian/flux-ade/usr/lib/flux-ade/flux-daemon \
  debian/flux-ade/usr/bin/flux-app | sed -n 's/^shlibs:Depends=//p')"
runtime="libvulkan1, libwayland-client0, libwayland-cursor0, libwayland-egl1, libx11-6, libx11-xcb1, libxcursor1, libfontconfig1, libfreetype6, libnotify-bin, wl-clipboard, git, curl, unzip, xdg-utils, alsa-utils, pipewire-bin | pulseaudio-utils, sound-theme-freedesktop"

mkdir -p "$pkg/DEBIAN"
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: flux-ade
Version: $deb_version
Architecture: $arch
Maintainer: $maintainer
Installed-Size: $(du -sk "$pkg/usr" | cut -f1)
Depends: $shlibs, $runtime
Recommends: mesa-vulkan-drivers, gnome-keyring, gh
Suggests: gh, python3, nodejs
Section: devel
Priority: optional
Homepage: $homepage
Description: Ambiente de desenvolvimento com agentes (beta $version)
 Aplicativo desktop (flux-app), daemon local (flux-daemon) e CLI (flux-ade).
 O pacote não instala /usr/bin/flux para conviver com a CLI do FluxCD.
CONTROL

echo /etc/apparmor.d/flux-browser > "$pkg/DEBIAN/conffiles"
# Sem AppArmor (ou num container), a instalação segue sem carregar o perfil.
cat > "$pkg/DEBIAN/postinst" <<'POSTINST'
#!/bin/sh
set -e
if [ "$1" = configure ] && command -v apparmor_parser >/dev/null 2>&1; then
    apparmor_parser -r /etc/apparmor.d/flux-browser >/dev/null 2>&1 || true
fi
POSTINST
chmod 755 "$pkg/DEBIAN/postinst"

mkdir -p dist
out="dist/flux-ade_${deb_version}_${arch}.deb"
SOURCE_DATE_EPOCH="$epoch" dpkg-deb --root-owner-group --build "$pkg" "$out"
(cd dist && sha256sum "$(basename "$out")" > "$(basename "$out").sha256")
echo "$root/$out"
