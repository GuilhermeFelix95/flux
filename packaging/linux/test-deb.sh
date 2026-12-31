#!/usr/bin/env bash
# Instala o .deb num container Ubuntu limpo e valida instalação, colisão com FluxCD,
# plugins de exemplo, notificação nativa, janela Xvfb, upgrade/remoção e lintian.
# Nada do HOME, do banco ou da sessão do usuário é montado no container.
set -euo pipefail

deb="$(realpath "${1:?uso: test-deb.sh <pacote.deb>}")"
docker run --rm -i -e FLUX_DEB_MAINTAINER -e FLUX_APT_MIRROR -v "$deb:/flux.deb:ro" "${FLUX_TEST_IMAGE:-ubuntu:26.04}" bash -s <<'IN'
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
# O archive.ubuntu.com varia muito de velocidade nos runners do GitHub. Com
# FLUX_APT_MIRROR, o apt usa esse espelho e mantém o oficial como reserva.
if [ -n "${FLUX_APT_MIRROR:-}" ]; then
  printf '%s\tpriority:1\n%s\tpriority:2\n' "$FLUX_APT_MIRROR" http://archive.ubuntu.com/ubuntu/ \
    > /etc/apt/flux-mirrors.txt
  sed -i -E 's#^URIs: http://(archive|security)\.ubuntu\.com/ubuntu/?$#URIs: mirror+file:/etc/apt/flux-mirrors.txt#' \
    /etc/apt/sources.list.d/ubuntu.sources
fi
printf 'Acquire::Retries "3";\nAcquire::http::Timeout "20";\n' > /etc/apt/apt.conf.d/80flux-rede
apt-get update -qq
apt-get install -y -qq \
  mesa-vulkan-drivers xvfb xauth x11-utils desktop-file-utils python3 lintian >/dev/null
echo "dependências do teste instaladas em ${SECONDS}s"

# A imagem oficial do Ubuntu exclui /usr/share/doc no dpkg; desfaz só neste container.
rm -f /etc/dpkg/dpkg.cfg.d/excludes

# Simula uma CLI do FluxCD instalada em /usr/bin/flux. O pacote não pode substituí-la.
printf '#!/bin/sh\necho fluxcd-cli\n' > /usr/bin/flux
chmod 755 /usr/bin/flux

lintian --fail-on error /flux.deb
apt-get install -y -qq /flux.deb >/dev/null

test "$(flux)" = fluxcd-cli

dpkg -s flux-ade | grep -E '^(Status|Version|Depends|Maintainer|Homepage):'
dpkg -s flux-ade | grep -q '^Status: install ok installed$'
dpkg -s flux-ade | grep -q '^Version:'
dpkg -s flux-ade | grep -q '^Depends:.*libc6 (>= 2.43)'
dpkg -s flux-ade | grep -q '^Depends:.*libnotify-bin'
maintainer="$(dpkg-query -W -f='${Maintainer}' flux-ade)"
expected_maintainer="${FLUX_DEB_MAINTAINER:-Flux ADE <flux-ade@users.noreply.github.com>}"
if [ "$maintainer" != "$expected_maintainer" ]; then
  echo "Maintainer inesperado: $maintainer (esperado: $expected_maintainer)" >&2
  exit 1
fi
if ! printf '%s\n' "$maintainer" | grep -Eq '<[^<>@[:space:]]+@[^<>[:space:]]+>'; then
  echo "Maintainer inválido: $maintainer" >&2
  exit 1
fi
if dpkg -S /usr/bin/flux 2>/dev/null | grep -q '^flux-ade:'; then
  echo "/usr/bin/flux pertence ao flux-ade" >&2
  exit 1
fi

test -x /usr/bin/flux-ade
test -L /usr/bin/flux-ade
test -x /usr/bin/flux-daemon
test -L /usr/bin/flux-daemon
test -x /usr/bin/flux-app
test -x /usr/lib/flux-ade/flux
test -x /usr/lib/flux-ade/flux-daemon
if [ -e /usr/lib/flux-ade/flux-app ] || [ -e /usr/bin/flux-ade-app ]; then
  echo "binário auxiliar inesperado instalado" >&2
  exit 1
fi
if ! grep -aFq '/usr/bin/flux-ade daemon stop' /usr/bin/flux-app; then
  echo "atualizador do app não usa a CLI flux-ade" >&2
  exit 1
fi
if grep -aFq '/usr/bin/flux daemon stop' /usr/bin/flux-app; then
  echo "atualizador do app ainda usa /usr/bin/flux" >&2
  exit 1
fi

for bin in /usr/lib/flux-ade/flux /usr/lib/flux-ade/flux-daemon /usr/bin/flux-app; do
  if ldd "$bin" | grep -q 'not found'; then
    echo "dependência ausente em $bin" >&2
    exit 1
  fi
done

test -s /usr/share/doc/flux-ade/changelog.Debian.gz
zcat /usr/share/doc/flux-ade/changelog.Debian.gz | grep -q '^flux-ade ('
test -s /usr/share/doc/flux-ade/copyright
grep -q '^Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/' \
  /usr/share/doc/flux-ade/copyright
test -s /usr/share/doc/flux-ade/linux.md
test -s /usr/share/doc/flux-ade/plugins.md

command -v notify-send
desktop-file-validate /usr/share/applications/flux.desktop

useradd -m tester
su tester -s /bin/bash <<'USER'
set -euo pipefail
export HOME=/home/tester
export XDG_RUNTIME_DIR="$HOME/run"
export SHELL=/bin/bash
cd "$HOME"
mkdir -m700 run repo bin
git -C repo init -q

mkdir -p "$HOME/.config/flux"
cat > "$HOME/.config/flux/config.toml" <<'TOML'
[plugins]
enabled = true
extra_paths = ["/usr/share/flux/plugins"]

[acp.providers.mock]
command = ["python3", "/home/tester/mock-acp.py"]
TOML

cat > "$HOME/mock-acp.py" <<'PY'
#!/usr/bin/env python3
import json, os, sys

new_session_log = os.path.expanduser("~/acp-new-session.json")

def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()

session_id = "mock-session-1"
pending_prompt = None
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    request_id = message.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": False, "promptCapabilities": {}},
        }})
    elif method == "session/new":
        with open(new_session_log, "w") as f:
            json.dump(message.get("params", {}), f)
        send({"jsonrpc": "2.0", "id": request_id, "result": {
            "sessionId": session_id, "configOptions": [],
        }})
    elif method == "session/prompt":
        pending_prompt = request_id
        send({"jsonrpc": "2.0", "id": 9001, "method": "session/request_permission", "params": {
            "sessionId": session_id,
            "toolCall": {
                "toolCallId": "call-1",
                "title": "cargo test",
                "kind": "execute",
            },
            "options": [
                {"optionId": "sim", "name": "Sim", "kind": "allow_once"},
                {"optionId": "nao", "name": "Não", "kind": "reject_once"},
            ],
        }})
    elif request_id == 9001:
        if pending_prompt is not None:
            send({"jsonrpc": "2.0", "id": pending_prompt, "result": {"stopReason": "end_turn"}})
            pending_prompt = None
PY
chmod 755 "$HOME/mock-acp.py"

cat > "$HOME/bin/notify-send" <<'SH'
#!/bin/sh
printf '%s\n' "$*" >> "$HOME/sent.txt"
SH
chmod 755 "$HOME/bin/notify-send"
export PATH="$HOME/bin:$PATH"
export FLUX_NOTIFY=on

flux-ade --version
flux-ade ls
test -f "$HOME/.local/share/flux/flux.db"
test "$(stat -c '%a' run/flux)" = 700
test "$(stat -c '%a' run/flux/daemon.sock)" = 600
test "$(stat -c '%a' "$HOME/.local/share/flux/flux.db")" = 600
pgrep -a flux-daemon

plugins="$(flux-ade plugin list)"
printf '%s\n' "$plugins"
printf '%s\n' "$plugins" | grep -q 'github-pr ('
printf '%s\n' "$plugins" | grep -q 'hello-ts ('
printf '%s\n' "$plugins" | grep -q 'temas ('
printf '%s\n' "$plugins" | grep -q -- '(disabled)'

python3 - <<'PY'
import json, os, socket, struct, time

def send(sock, obj):
    data = json.dumps(obj).encode()
    sock.sendall(struct.pack(">I", len(data)) + data)

def recv(sock):
    header = b""
    while len(header) < 4:
        chunk = sock.recv(4 - len(header))
        if not chunk:
            raise SystemExit("socket fechado")
        header += chunk
    size = struct.unpack(">I", header)[0]
    data = b""
    while len(data) < size:
        chunk = sock.recv(size - len(data))
        if not chunk:
            raise SystemExit("socket fechado")
        data += chunk
    return json.loads(data)

sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sock.connect(os.path.expanduser("~/run/flux/daemon.sock"))
sock.settimeout(15)
next_id = 0

def call(method, params):
    global next_id
    next_id += 1
    send(sock, {"jsonrpc": "2.0", "id": next_id, "method": method, "params": params})
    while True:
        message = recv(sock)
        if message.get("id") == next_id:
            if "error" in message:
                raise SystemExit(f"{method}: {message['error']}")
            return message.get("result")

call("project.add", {"path": os.path.expanduser("~/repo")})
workspace = call("workspace.list", {})[0]["id"]
thread = call("acp.thread_create", {
    "workspace_id": workspace,
    "provider_id": "mock",
})["id"]
call("acp.prompt", {"thread_id": thread, "text": "teste de notificação"})
sent = os.path.expanduser("~/sent.txt")
for _ in range(100):
    if os.path.exists(sent) and os.path.getsize(sent) > 0:
        break
    time.sleep(0.1)
else:
    raise SystemExit("notify-send não foi chamado")
PY

grep -qxF -- '--app-name=Flux --hint=boolean:suppress-sound:true Flux Uma aprovação está aguardando você.' "$HOME/sent.txt"
python3 - <<'PY'
import json, os
with open(os.path.expanduser("~/acp-new-session.json")) as f:
    request = json.load(f)
command = request["mcpServers"][0]["command"]
assert command == "/usr/lib/flux-ade/flux", command
PY

flux-ade daemon stop
for _ in $(seq 1 50); do
  pgrep -x flux-daemon >/dev/null || break
  sleep 0.1
done
if pgrep -x flux-daemon >/dev/null; then
  echo "daemon ainda ativo após parada" >&2
  exit 1
fi

XDG_SESSION_TYPE=x11 xvfb-run -a -s '-screen 0 1280x800x24' bash -c '
  flux-app >app.log 2>&1 &
  app=$!
  sleep 10
  if ! kill -0 $app 2>/dev/null; then echo "flux-app encerrou"; cat app.log; exit 1; fi
  xwininfo -root -tree | grep -i flux || { echo "sem janela"; cat app.log; exit 1; }
  kill $app
'
tail -n 5 app.log
if ! pgrep -x flux-daemon >/dev/null; then
  echo "daemon não permaneceu ativo após fechar a janela" >&2
  exit 1
fi
echo "daemon segue ativo após fechar a janela"
USER

pid_before="$(pgrep -x flux-daemon)"
test -n "$pid_before"
# Reinstalação com daemon ativo: o processo antigo continua rodando (documentado).
dpkg -i /flux.deb >/dev/null
test -n "$(pgrep -x flux-daemon)"
su tester -s /bin/bash -c 'HOME=/home/tester XDG_RUNTIME_DIR=/home/tester/run flux-ade daemon stop'
for _ in $(seq 1 50); do
  pgrep -x flux-daemon >/dev/null || break
  sleep 0.1
done
if pgrep -x flux-daemon >/dev/null; then
  echo "daemon ainda ativo após parada manual" >&2
  exit 1
fi

# Remoção com o daemon parado; dados do usuário permanecem.
apt-get remove -y -qq flux-ade >/dev/null
for path in /usr/bin/flux-ade /usr/bin/flux-daemon /usr/bin/flux-app /usr/lib/flux-ade /usr/share/flux; do
  if [ -e "$path" ]; then
    echo "arquivo sobrou após remoção: $path" >&2
    exit 1
  fi
done
test "$(flux)" = fluxcd-cli
test -f /home/tester/.local/share/flux/flux.db
echo "instalação, plugins, notificação, janela, upgrade e remoção ok"
IN
