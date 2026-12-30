#!/usr/bin/env bash
# Instala o .deb num container Ubuntu limpo e executa CLI, daemon e janela (Xvfb).
# Nada do HOME, do banco ou da sessão do usuário é montado no container.
set -euo pipefail

deb="$(realpath "${1:?uso: test-deb.sh <pacote.deb>}")"
docker run --rm -i -v "$deb:/flux.deb:ro" "${FLUX_TEST_IMAGE:-ubuntu:26.04}" bash -s <<'IN'
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq /flux.deb mesa-vulkan-drivers xvfb xauth x11-utils desktop-file-utils >/dev/null
dpkg -s flux-ade | grep -E '^(Status|Version|Depends)'
for bin in flux flux-daemon flux-app; do
  ! ldd "/usr/bin/$bin" | grep 'not found'
done
command -v notify-send
desktop-file-validate /usr/share/applications/flux.desktop

useradd -m tester
su tester -s /bin/bash <<'USER'
set -euo pipefail
cd ~
mkdir -m700 run
export XDG_RUNTIME_DIR="$HOME/run" FLUX_NOTIFY=off SHELL=/bin/bash
flux --version
flux ls
test -f ~/.local/share/flux/flux.db && echo "banco novo criado"
stat -c '%a %n' run/flux/daemon.sock ~/.local/share/flux/flux.db
pgrep -a flux-daemon

xvfb-run -a -s '-screen 0 1280x800x24' bash -c '
  flux-app >app.log 2>&1 &
  app=$!
  sleep 10
  if ! kill -0 $app 2>/dev/null; then echo "flux-app encerrou"; cat app.log; exit 1; fi
  xwininfo -root -tree | grep -i flux || { echo "sem janela"; cat app.log; exit 1; }
  kill $app
'
tail -n 5 app.log
pgrep -a flux-daemon >/dev/null && echo "daemon segue ativo após fechar a janela"
pkill flux-daemon
USER
apt-get remove -y -qq flux-ade >/dev/null
test ! -e /usr/bin/flux && echo "remoção ok"
IN
