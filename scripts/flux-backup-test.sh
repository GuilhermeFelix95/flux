#!/usr/bin/env bash
# Testes de backup/restauração e da validação Secret Service em perfil descartável.
# Nunca usa HOME, XDG ou sessão D-Bus/chaveiro reais: tudo roda em mktemp -d e,
# para o cofre, em dbus-run-session com gnome-keyring e HOME/XDG temporários.
set -euo pipefail
umask 022

ROOT_REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BACKUP="$ROOT_REPO/scripts/flux-backup.sh"
SECRET_CHECK="$ROOT_REPO/scripts/flux-backup-secret-service.sh"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/flux-backup-test.XXXXXX")"
chmod 700 "$TMP"
PASS=0

cleanup() {
    local pids
    pids=$(jobs -p 2>/dev/null || true)
    if [[ -n $pids ]]; then
        kill $pids 2>/dev/null || true
        wait $pids 2>/dev/null || true
    fi
    case "$TMP" in
        /tmp/flux-backup-test.*|"${TMPDIR:-/tmp}"/flux-backup-test.*)
            rm -rf -- "$TMP"
            ;;
    esac
}
trap cleanup EXIT

ok() { PASS=$((PASS + 1)); printf 'ok %d - %s\n' "$PASS" "$1"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

assert_eq() {
    local expected=$1 actual=$2 what=${3:-valor}
    [[ $actual == "$expected" ]] || fail "$what: esperado '$expected', obtido '$actual'"
}

assert_file_eq() {
    local path=$1 expected=$2 what=${3:-arquivo}
    [[ -f $path ]] || fail "$what ausente: $path"
    local actual
    actual=$(cat -- "$path")
    [[ $actual == "$expected" ]] || fail "$what: conteúdo divergente em $path"
}

expect_fail() {
    local desc=$1
    shift
    if "$@" >/dev/null 2>&1; then
        fail "$desc: comando deveria falhar"
    fi
}

mode_of() { stat -c '%a' -- "$1"; }

# ---------------------------------------------------------------------------
# 1. Backup/restauração em perfil descartável (XDG_RUNTIME_DIR fora do perfil)
# ---------------------------------------------------------------------------

P1="$TMP/profile1"
export HOME="$P1/home"
export XDG_CONFIG_HOME="$P1/home/.config"
export XDG_DATA_HOME="$P1/home/.local/share"
export XDG_STATE_HOME="$P1/home/.local/state"
export XDG_RUNTIME_DIR="$P1/run"
mkdir -p "$XDG_CONFIG_HOME/flux/plugins/plug" \
         "$XDG_DATA_HOME/flux/worktrees/proj/wt" \
         "$XDG_STATE_HOME/flux/scrollback" \
         "$XDG_STATE_HOME/flux/attachments/thread1" \
         "$XDG_STATE_HOME/flux/empty-dir" \
         "$XDG_RUNTIME_DIR/flux"
chmod 700 "$XDG_RUNTIME_DIR" "$XDG_RUNTIME_DIR/flux"

printf 'tema = "dark"\n' > "$XDG_CONFIG_HOME/flux/config.toml"
chmod 600 "$XDG_CONFIG_HOME/flux/config.toml"
printf '{"theme":"dark"}\n' > "$XDG_CONFIG_HOME/flux/ui.json"
chmod 600 "$XDG_CONFIG_HOME/flux/ui.json"
printf '#!/bin/sh\necho plugin\n' > "$XDG_CONFIG_HOME/flux/plugins/plug/run.sh"
chmod 755 "$XDG_CONFIG_HOME/flux/plugins/plug/run.sh"

printf 'sqlite-fake-main\n' > "$XDG_DATA_HOME/flux/flux.db"
printf 'sqlite-fake-wal\n' > "$XDG_DATA_HOME/flux/flux.db-wal"
printf 'sqlite-fake-shm\n' > "$XDG_DATA_HOME/flux/flux.db-shm"
chmod 600 "$XDG_DATA_HOME"/flux/flux.db*
printf 'worktree com espaco\n' > "$XDG_DATA_HOME/flux/worktrees/proj/wt/nota com espaco.txt"
ln -s 'nota com espaco.txt' "$XDG_DATA_HOME/flux/worktrees/proj/wt/link-relativo"
printf 'scroll\n' > "$XDG_STATE_HOME/flux/scrollback/term_1.log"
printf 'pngfake' > "$XDG_STATE_HOME/flux/attachments/thread1/att_1.png"
NL_NAME=$'nome\nduas linhas.txt'
printf 'conteudo\n' > "$XDG_STATE_HOME/flux/$NL_NAME"
GLOB_NAME='glob_*?[x].txt'
printf 'glob\n' > "$XDG_STATE_HOME/flux/$GLOB_NAME"
printf 'runtime-nao-copia\n' > "$XDG_RUNTIME_DIR/flux/runtime-marker"
chmod 600 "$XDG_RUNTIME_DIR/flux/runtime-marker"
printf 'lock-runtime\n' > "$XDG_RUNTIME_DIR/flux/flux-daemon.lock"

profile_out=$("$BACKUP" profile)
assert_eq "$XDG_CONFIG_HOME/flux" "$(printf '%s\n' "$profile_out" | sed -n 's/^config=//p')" "profile.config"
assert_eq "$XDG_RUNTIME_DIR/flux" "$(printf '%s\n' "$profile_out" | sed -n 's/^runtime=//p')" "profile.runtime"
ok "resolução de perfil XDG"

# Destino dentro do perfil é recusado sem criar nada.
expect_fail "backup dentro do perfil" "$BACKUP" backup "$XDG_DATA_HOME/flux/backup-interno"
[[ ! -e $XDG_DATA_HOME/flux/backup-interno ]] || fail "backup recusado criou diretório dentro do perfil"
ok "recusa destino dentro do perfil"

mkdir "$TMP/destino-existente"
expect_fail "backup em destino existente" "$BACKUP" backup "$TMP/destino-existente"
ok "recusa sobrescrever destino existente"

BK1="$TMP/backup1"
"$BACKUP" backup "$BK1" >/dev/null
assert_eq 700 "$(mode_of "$BK1")" "modo raiz do backup"
assert_eq 600 "$(mode_of "$BK1/manifest")" "modo manifesto"
assert_eq 600 "$(mode_of "$BK1/info.txt")" "modo info"
if find "$BK1" \( -name runtime-marker -o -name creds.tmp -o -name flux-daemon.lock \) -print | grep -q .; then
    fail "runtime vazou para o backup"
fi
[[ -L $BK1/data/worktrees/proj/wt/link-relativo ]] || fail "symlink não preservado no backup"
assert_eq 755 "$(mode_of "$BK1/config/plugins/plug/run.sh")" "modo executável no backup"
[[ -f $BK1/state/$NL_NAME ]] || fail "nome com quebra de linha não preservado"
"$BACKUP" verify "$BK1" >/dev/null
ok "backup íntegro com modos, symlink, nomes especiais e runtime excluído"

# Daemon ativo (lock ocupado) bloqueia backup e restauração.
exec {TEST_LOCK_FD}>>"$XDG_RUNTIME_DIR/flux/flux-daemon.lock"
flock -x "$TEST_LOCK_FD"
expect_fail "backup com lock do daemon ocupado" "$BACKUP" backup "$TMP/backup-bloqueado"
expect_fail "restore com lock do daemon ocupado" "$BACKUP" restore "$BK1" --safety-dir "$TMP/safety-bloqueado"
eval "exec ${TEST_LOCK_FD}>&-"
ok "daemon ativo (lock) recusado em backup e restore"

# Verificação detecta corrupção, arquivo extra, manifesto truncado e caminho malicioso.
cp -a "$BK1" "$TMP/tamper-1"
printf 'adulterado\n' > "$TMP/tamper-1/config/config.toml"
expect_fail "verify de arquivo adulterado" "$BACKUP" verify "$TMP/tamper-1"
ok "verify detecta conteúdo adulterado"

cp -a "$BK1" "$TMP/tamper-2"
printf 'extra\n' > "$TMP/tamper-2/config/extra.txt"
expect_fail "verify de arquivo extra" "$BACKUP" verify "$TMP/tamper-2"
ok "verify detecta entrada não listada"

cp -a "$BK1" "$TMP/tamper-3"
truncate -s -4 "$TMP/tamper-3/manifest"
expect_fail "verify de manifesto truncado" "$BACKUP" verify "$TMP/tamper-3"
ok "verify detecta manifesto truncado"

cp -a "$BK1" "$TMP/tamper-5"
printf 'lixo-sem-nul' >> "$TMP/tamper-5/manifest"
expect_fail "verify de bytes finais sem NUL" "$BACKUP" verify "$TMP/tamper-5"
ok "verify detecta bytes finais sem NUL no manifesto"

cp -a "$BK1" "$TMP/tamper-4"
python3 - "$TMP/tamper-4/manifest" <<'PY'
import sys
path = sys.argv[1]
data = open(path, 'rb').read()
idx = data.find(b'END\0')
assert idx > 0
evil = b'FILE\0' + b'600\0' + (b'0' * 64) + b'\0../escape\0'
open(path, 'wb').write(data[:idx] + evil + data[idx:])
PY
expect_fail "verify de caminho malicioso" "$BACKUP" verify "$TMP/tamper-4"
ok "verify recusa path traversal no manifesto"

# Restore recusa backup corrompido antes de alterar o perfil.
printf 'perfil-intacto\n' > "$XDG_CONFIG_HOME/flux/config.toml"
before_hash=$(sha256sum "$XDG_CONFIG_HOME/flux/config.toml" | cut -d' ' -f1)
expect_fail "restore de backup adulterado" "$BACKUP" restore "$TMP/tamper-1" --safety-dir "$TMP/safety-tamper"
assert_eq "$before_hash" "$(sha256sum "$XDG_CONFIG_HOME/flux/config.toml" | cut -d' ' -f1)" "perfil intacto após restore recusado"
[[ ! -e $TMP/safety-tamper ]] || fail "restore recusado criou snapshot de segurança"
ok "restore recusado não altera o perfil"

# Altera o perfil e restaura.
printf 'config-alterada\n' > "$XDG_CONFIG_HOME/flux/config.toml"
rm "$XDG_STATE_HOME/flux/scrollback/term_1.log"
printf 'novo-arquivo\n' > "$XDG_DATA_HOME/flux/arquivo-novo"
printf 'runtime-atual\n' > "$XDG_RUNTIME_DIR/flux/runtime-marker"
printf 'segredo-runtime\n' > "$XDG_RUNTIME_DIR/flux/creds.tmp"
"$BACKUP" restore "$BK1" --safety-dir "$TMP/safety1" >/dev/null
assert_file_eq "$XDG_CONFIG_HOME/flux/config.toml" 'tema = "dark"' "config restaurado"
assert_file_eq "$XDG_STATE_HOME/flux/scrollback/term_1.log" 'scroll' "scrollback restaurado"
[[ -f "$XDG_STATE_HOME/flux/$NL_NAME" ]] || fail "arquivo com newline perdido"
[[ -f "$XDG_STATE_HOME/flux/$GLOB_NAME" ]] || fail "arquivo com metacaracteres de glob perdido"
[[ -L $XDG_DATA_HOME/flux/worktrees/proj/wt/link-relativo ]] || fail "symlink perdido na restauração"
[[ ! -e $XDG_DATA_HOME/flux/arquivo-novo ]] || fail "arquivo novo sobreviveu à restauração"
assert_eq 755 "$(mode_of "$XDG_CONFIG_HOME/flux/plugins/plug/run.sh")" "executável restaurado"
assert_file_eq "$XDG_RUNTIME_DIR/flux/runtime-marker" 'runtime-atual' "runtime atual preservado"
assert_eq 700 "$(mode_of "$TMP/safety1")" "modo snapshot de segurança"
assert_file_eq "$TMP/safety1/config/config.toml" 'config-alterada' "snapshot preserva estado anterior"
"$BACKUP" verify "$TMP/safety1" >/dev/null
"$BACKUP" verify "$BK1" >/dev/null
ok "restauração preserva conteúdo/modos/symlinks e cria snapshot verificável"

# Restore recusa backup dentro do perfil.
cp -a "$BK1" "$XDG_DATA_HOME/flux/backup-dentro"
expect_fail "restore de backup dentro do perfil" "$BACKUP" restore "$XDG_DATA_HOME/flux/backup-dentro" --safety-dir "$TMP/safety-dentro"
rm -rf -- "$XDG_DATA_HOME/flux/backup-dentro"
ok "restore recusa backup dentro do perfil"

# ---------------------------------------------------------------------------
# 2. Runtime padrão em HOME/.local/share/flux/run (XDG_RUNTIME_DIR ausente) e raiz ausente
# ---------------------------------------------------------------------------

P2="$TMP/profile2"
(
    export HOME="$P2/home"
    export XDG_CONFIG_HOME="$P2/home/.config"
    unset XDG_DATA_HOME || true
    export XDG_STATE_HOME="$P2/home/.local/state"
    unset XDG_RUNTIME_DIR || true
    DATA2="$HOME/.local/share/flux"
    mkdir -p "$XDG_CONFIG_HOME/flux" "$DATA2/run" "$XDG_STATE_HOME/flux"
    printf 'cfg2\n' > "$XDG_CONFIG_HOME/flux/config.toml"
    printf 'db2\n' > "$DATA2/flux.db"
    printf 'segredo-temp\n' > "$DATA2/run/creds.tmp"
    python3 - "$DATA2/run/daemon.sock" <<'PY'
import socket, sys
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.bind(sys.argv[1])
s.close()
PY
    "$BACKUP" backup "$TMP/backup2" >/dev/null
    [[ ! -e $TMP/backup2/data/run ]] || fail "runtime padrão dentro de data vazou para backup"
    "$BACKUP" verify "$TMP/backup2" >/dev/null
    printf 'db2-alterado\n' > "$DATA2/flux.db"
    "$BACKUP" restore "$TMP/backup2" --safety-dir "$TMP/safety2" >/dev/null
    assert_file_eq "$DATA2/flux.db" 'db2' "banco restaurado com runtime padrão"
    [[ ! -e $DATA2/run/creds.tmp ]] || fail "runtime antigo reapareceu após restore"
    [[ -f $DATA2/run/flux-daemon.lock ]] || fail "lock não recriado para evitar daemon durante troca"
    "$BACKUP" verify "$TMP/safety2" >/dev/null

    # Raiz state ausente no backup: restore deve removê-la.
    rm -rf "$XDG_STATE_HOME/flux" "$TMP/backup3"
    "$BACKUP" backup "$TMP/backup3" >/dev/null
    mkdir -p "$XDG_STATE_HOME/flux"
    printf 'novo\n' > "$XDG_STATE_HOME/flux/novo.log"
    "$BACKUP" restore "$TMP/backup3" --safety-dir "$TMP/safety3" >/dev/null
    [[ ! -e $XDG_STATE_HOME/flux ]] || fail "raiz ausente no backup não foi removida no restore"
    "$BACKUP" verify "$TMP/safety3" >/dev/null
)
ok "runtime padrão excluído, lock preservado na troca e raiz ausente restaurada"

# ---------------------------------------------------------------------------
# 2b. Fallback sem XDG_RUNTIME_DIR é HOME/.local/share/flux/run mesmo com
#     XDG_DATA_HOME customizado (flux_protocol::paths::runtime_dir).
# ---------------------------------------------------------------------------

P2B="$TMP/profile2b"
(
    export HOME="$P2B/home"
    export XDG_CONFIG_HOME="$P2B/config-custom"
    export XDG_DATA_HOME="$P2B/data-custom"
    export XDG_STATE_HOME="$P2B/state-custom"
    unset XDG_RUNTIME_DIR || true
    mkdir -p "$XDG_CONFIG_HOME/flux" "$XDG_DATA_HOME/flux/run" "$XDG_STATE_HOME/flux" "$HOME/.local/share/flux/run"
    printf 'cfg\n' > "$XDG_CONFIG_HOME/flux/config.toml"
    printf 'db-custom\n' > "$XDG_DATA_HOME/flux/flux.db"
    printf 'dado-normal-em-data/run\n' > "$XDG_DATA_HOME/flux/run/dado.txt"
    printf 'runtime-real\n' > "$HOME/.local/share/flux/run/creds.tmp"
    out=$("$BACKUP" profile)
    assert_eq "$HOME/.local/share/flux/run" "$(printf '%s\n' "$out" | sed -n 's/^runtime=//p')" "runtime fallback com XDG_DATA_HOME customizado"
    "$BACKUP" backup "$TMP/backup2b" >/dev/null
    "$BACKUP" verify "$TMP/backup2b" >/dev/null
    assert_file_eq "$TMP/backup2b/data/run/dado.txt" 'dado-normal-em-data/run' "data/run de data customizado é conteúdo normal"
    if find "$TMP/backup2b" -name creds.tmp -print | grep -q .; then
        fail "runtime fallback vazou para backup"
    fi
)
ok "fallback de runtime usa HOME/.local/share/flux/run com XDG_DATA_HOME customizado"

# ---------------------------------------------------------------------------
# 2c. Symlinks no runtime/lock são recusados antes de chmod/gravar.
# ---------------------------------------------------------------------------

P2C="$TMP/profile2c"
(
    export HOME="$P2C/home"
    export XDG_CONFIG_HOME="$P2C/config"
    export XDG_DATA_HOME="$P2C/data"
    export XDG_STATE_HOME="$P2C/state"
    export XDG_RUNTIME_DIR="$P2C/run"
    mkdir -p "$XDG_CONFIG_HOME/flux" "$XDG_DATA_HOME/flux" "$XDG_STATE_HOME/flux" "$XDG_RUNTIME_DIR" "$P2C/alvo-run" "$P2C/alvo-lock"
    chmod 755 "$P2C/alvo-run"
    printf 'cfg\n' > "$XDG_CONFIG_HOME/flux/config.toml"
    printf 'db\n' > "$XDG_DATA_HOME/flux/flux.db"
    "$BACKUP" backup "$TMP/backup2c-valid" >/dev/null
    rm -rf "$XDG_RUNTIME_DIR/flux"
    ln -s "$P2C/alvo-run" "$XDG_RUNTIME_DIR/flux"
    expect_fail "backup com runtime symlink" "$BACKUP" backup "$TMP/backup-runtime-symlink"
    assert_eq 755 "$(mode_of "$P2C/alvo-run")" "alvo do runtime symlink preservado"
    [[ ! -e $P2C/alvo-run/flux-daemon.lock ]] || fail "lock gravado através de symlink de runtime"
    expect_fail "restore com runtime symlink" "$BACKUP" restore "$TMP/backup2c-valid" --safety-dir "$TMP/safety-runtime-symlink"
    assert_file_eq "$XDG_DATA_HOME/flux/flux.db" 'db' "perfil preservado após recusar runtime symlink"

    rm "$XDG_RUNTIME_DIR/flux"
    mkdir -m 700 "$XDG_RUNTIME_DIR/flux"
    ln -s "$P2C/alvo-lock/flux-daemon.lock" "$XDG_RUNTIME_DIR/flux/flux-daemon.lock"
    expect_fail "backup com lock symlink" "$BACKUP" backup "$TMP/backup-lock-symlink"
    [[ ! -e $P2C/alvo-lock/flux-daemon.lock ]] || fail "lock foi criado através de symlink"
)
ok "symlinks no runtime/lock são recusados sem chmod/gravação no alvo"

# ---------------------------------------------------------------------------
# 2d. data/run restaurado como symlink é recusado antes de chmod/gravar e
#     antes de substituir o perfil.
# ---------------------------------------------------------------------------

P2D="$TMP/profile2d"
OUTSIDE_RUN="$TMP/outside-run-target"
mkdir -p "$OUTSIDE_RUN"
chmod 755 "$OUTSIDE_RUN"
printf 'alvo-intacto\n' > "$OUTSIDE_RUN/marca.txt"
(
    # Gera backup com data/run symlink usando runtime externo na origem.
    export HOME="$P2D/src/home"
    export XDG_CONFIG_HOME="$P2D/src/config"
    export XDG_DATA_HOME="$P2D/src/home/.local/share"
    export XDG_STATE_HOME="$P2D/src/state"
    export XDG_RUNTIME_DIR="$P2D/src/run-external"
    mkdir -p "$XDG_CONFIG_HOME/flux" "$XDG_DATA_HOME/flux" "$XDG_STATE_HOME/flux" "$XDG_RUNTIME_DIR"
    printf 'cfg-src\n' > "$XDG_CONFIG_HOME/flux/config.toml"
    printf 'db-src\n' > "$XDG_DATA_HOME/flux/flux.db"
    ln -s "$OUTSIDE_RUN" "$XDG_DATA_HOME/flux/run"
    "$BACKUP" backup "$TMP/backup-data-run-symlink" >/dev/null
    "$BACKUP" verify "$TMP/backup-data-run-symlink" >/dev/null
    [[ -L $TMP/backup-data-run-symlink/data/run ]] || fail "backup de teste deveria conter data/run symlink"
)
(
    # Restaura em perfil limpo sem XDG_RUNTIME_DIR (fallback em data/run).
    export HOME="$P2D/dst/home"
    unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_RUNTIME_DIR || true
    mkdir -p "$HOME/.config/flux" "$HOME/.local/share/flux" "$HOME/.local/state/flux"
    printf 'cfg-antigo\n' > "$HOME/.config/flux/config.toml"
    printf 'db-antigo\n' > "$HOME/.local/share/flux/flux.db"
    expect_fail "restore com data/run symlink" "$BACKUP" restore "$TMP/backup-data-run-symlink" --safety-dir "$TMP/safety-data-run-symlink"
    assert_file_eq "$HOME/.local/share/flux/flux.db" 'db-antigo' "perfil atual intacto após recusar data/run symlink"
    assert_eq 755 "$(mode_of "$OUTSIDE_RUN")" "alvo externo de data/run preservado"
    [[ ! -e $OUTSIDE_RUN/flux-daemon.lock ]] || fail "lock gravado no alvo externo de data/run"
    assert_file_eq "$OUTSIDE_RUN/marca.txt" 'alvo-intacto' "conteúdo do alvo externo preservado"
)
ok "data/run restaurado como symlink é recusado antes de chmod/gravar"

# ---------------------------------------------------------------------------
# 3. Secret Service: pré-validação e constante de fail-closed
# ---------------------------------------------------------------------------

grep -q '^pub const VAULT_EXECUTION_ENABLED: bool = false;$' \
    "$ROOT_REPO/crates/flux-protocol/src/vault.rs" \
    || fail "VAULT_EXECUTION_ENABLED deveria permanecer false"
ok "VAULT_EXECUTION_ENABLED = false no código"

for tool in dbus-run-session gnome-keyring-daemon gdbus python3; do
    command -v "$tool" >/dev/null 2>&1 || fail "ferramenta necessária ao teste ausente: $tool"
done

set +e
ss_out=$(DBUS_SESSION_BUS_ADDRESS="unix:path=$TMP/sem-bus" "$SECRET_CHECK" --quiet 2>/dev/null)
ss_rc=$?
set -e
assert_eq 2 "$ss_rc" "secret-service sem D-Bus (código)"
[[ -z $ss_out ]] || fail "modo --quiet deveria silenciar saída"
unavailable_out=$(DBUS_SESSION_BUS_ADDRESS="unix:path=$TMP/sem-bus" "$SECRET_CHECK" 2>/dev/null || true)
[[ $unavailable_out == secret_service=unavailable* ]] || fail "saída inesperada sem D-Bus: $unavailable_out"
ok "pré-validação Secret Service: serviço ausente => indisponível"

DAEMON_BIN=${FLUX_DAEMON_BIN:-}
if [[ -z $DAEMON_BIN ]]; then
    for candidate in "$ROOT_REPO/target/debug/flux-daemon" "$ROOT_REPO/target/release/flux-daemon"; do
        if [[ -x $candidate ]]; then
            DAEMON_BIN=$candidate
            break
        fi
    done
fi
[[ -n $DAEMON_BIN && -x $DAEMON_BIN ]] || fail "flux-daemon não encontrado (defina FLUX_DAEMON_BIN ou compile target/debug/flux-daemon)"

# Script interno da sessão D-Bus isolada (chaveiro próprio em HOME/XDG temporários).
cat > "$TMP/secret-session.sh" <<'INNER'
#!/usr/bin/env bash
set -euo pipefail
T=$1
REPO=$2
DAEMON=$3
export HOME="$T/ss/home"
export XDG_DATA_HOME="$T/ss/home/data"
export XDG_CONFIG_HOME="$T/ss/home/config"
export XDG_STATE_HOME="$T/ss/home/state"
export XDG_RUNTIME_DIR="$T/ss/run"
mkdir -p "$HOME" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME" "$XDG_STATE_HOME" "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"

# Espera o nome no bus sem acionar ativação D-Bus do serviço antes do chaveiro subir.
printf '\n' | gnome-keyring-daemon --unlock --components=secrets \
    --control-directory="$XDG_RUNTIME_DIR/keyring" \
    >"$T/keyring.env" 2>"$T/keyring.err" &
for _ in $(seq 1 100); do
    if gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.ListNames 2>/dev/null | grep -q org.freedesktop.secrets; then
        break
    fi
    sleep 0.1
done
gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.ListNames 2>/dev/null | grep -q org.freedesktop.secrets \
    || { echo "gnome-keyring não registrou org.freedesktop.secrets" >&2; cat "$T/keyring.err" >&2; exit 1; }

out=$("$REPO/scripts/flux-backup-secret-service.sh")
[[ $out == secret_service=available\ collection=* ]] || { echo "estado inesperado desbloqueado: $out" >&2; exit 1; }

collection=$(printf '%s' "$out" | sed -n 's/^.*collection=//p')
gdbus call --session --dest org.freedesktop.secrets \
    --object-path /org/freedesktop/secrets \
    --method org.freedesktop.Secret.Service.Lock "[objectpath '$collection']" >/dev/null
sleep 0.3
set +e
locked_out=$("$REPO/scripts/flux-backup-secret-service.sh")
locked_rc=$?
set -e
[[ $locked_rc -eq 1 ]] || { echo "esperado código 1 bloqueado, obtido $locked_rc ($locked_out)" >&2; exit 1; }
[[ $locked_out == secret_service=locked* ]] || { echo "estado inesperado bloqueado: $locked_out" >&2; exit 1; }

# Teste do daemon (vault.status/persistência/recusa de execução) no mesmo chaveiro isolado.
# O chaveiro está bloqueado agora; o teste do daemon usa uma segunda sessão desbloqueada.
INNER
chmod +x "$TMP/secret-session.sh"

# A sessão do teste de bloqueio será descartada; valida disponível -> bloqueado.
SS1="$TMP/ss-test1"
mkdir -p "$SS1/ss/home" "$SS1/ss/run"
chmod 700 "$SS1/ss/run"
env HOME="$SS1/ss/home" \
    XDG_DATA_HOME="$SS1/ss/home/data" \
    XDG_CONFIG_HOME="$SS1/ss/home/config" \
    XDG_STATE_HOME="$SS1/ss/home/state" \
    XDG_RUNTIME_DIR="$SS1/ss/run" \
    dbus-run-session -- bash "$TMP/secret-session.sh" "$SS1" "$ROOT_REPO" "$DAEMON_BIN"
ok "pré-validação Secret Service: disponível e bloqueado (sessão D-Bus/chaveiro descartável)"

cat > "$TMP/vault-probe.py" <<'PY'
import json, os, re, socket, struct, subprocess, sys, time

T = os.environ['FLUX_VAULT_TEST_DIR']
ROOT = os.environ['FLUX_VAULT_TEST_REPO']
BACKUP = os.path.join(ROOT, 'scripts', 'flux-backup.sh')
DAEMON = os.environ['FLUX_VAULT_TEST_DAEMON']
ENV = os.environ.copy()

def fail(msg):
    raise SystemExit('FAIL vault probe: ' + msg)

def send(sock, obj):
    data = json.dumps(obj).encode()
    sock.sendall(struct.pack('>I', len(data)) + data)

def recv_exact(sock, n):
    buf = b''
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            raise EOFError('conexão encerrada')
        buf += chunk
    return buf

def rpc_call(sock, rpc_id, method, params):
    send(sock, {"jsonrpc": "2.0", "id": rpc_id, "method": method, "params": params})
    while True:
        size = struct.unpack('>I', recv_exact(sock, 4))[0]
        msg = json.loads(recv_exact(sock, size))
        if msg.get('id') == rpc_id:
            if 'error' in msg:
                fail(f"{method}: {msg['error']}")
            return msg['result']

class Daemon:
    def __init__(self):
        parent, child = socket.socketpair()
        self.child_fd = child.fileno()
        os.set_inheritable(self.child_fd, True)
        self.log_path = os.path.join(T, 'daemon.log')
        self.log = open(self.log_path, 'ab')
        self.proc = subprocess.Popen(
            [DAEMON, '--ui-fd', str(self.child_fd)],
            pass_fds=(self.child_fd,),
            env=ENV,
            stdout=self.log,
            stderr=self.log,
        )
        child.close()
        self.sock = parent
        self.sock.settimeout(15)
        self.next_id = 0
        self.call('daemon.hello', {"protocol_version": "1.0"})

    def call(self, method, params):
        self.next_id += 1
        return rpc_call(self.sock, self.next_id, method, params)

    def close(self):
        try:
            self.call('daemon.shutdown', {})
        finally:
            self.sock.close()
        try:
            rc = self.proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()
            fail('daemon não encerrou no prazo')
        self.log.close()
        if rc != 0:
            fail(f'daemon retornou {rc}: {open(self.log_path, errors="replace").read()[-2000:]}')
        socket_path = os.path.join(ENV['XDG_RUNTIME_DIR'], 'flux', 'daemon.sock')
        for _ in range(100):
            if not os.path.exists(socket_path):
                return
            time.sleep(0.05)
        fail('socket do daemon permaneceu após shutdown')

def gdbus(*args):
    return subprocess.check_output(['gdbus', 'call', '--session', *args], text=True)

def collection_path():
    out = gdbus('--dest', 'org.freedesktop.secrets', '--object-path', '/org/freedesktop/secrets',
                '--method', 'org.freedesktop.Secret.Service.ReadAlias', 'default')
    m = re.search(r"objectpath '([^']+)'", out)
    if not m:
        fail(f'ReadAlias default inesperado: {out}')
    return m.group(1)

def keyring_items(entry_id):
    out = gdbus('--dest', 'org.freedesktop.secrets', '--object-path', collection_path(),
                '--method', 'org.freedesktop.Secret.Collection.SearchItems',
                "{'application':'flux-ade','kind':'vault-field','entry_id':'%s','field':'token'}" % entry_id)
    return out

def run_backup(*args):
    subprocess.run([BACKUP, *args], env=ENV, check=True, stdout=subprocess.DEVNULL)

def scan_tree_for_secret(root_dir, needle):
    for base, _, files in os.walk(root_dir):
        for name in files:
            p = os.path.join(base, name)
            if os.path.islink(p):
                continue
            with open(p, 'rb') as f:
                if needle in f.read():
                    fail(f'segredo fictício encontrado em {p}')

config_path = os.path.join(ENV['XDG_CONFIG_HOME'], 'flux', 'config.toml')
os.makedirs(os.path.dirname(config_path), exist_ok=True)
with open(config_path, 'w') as f:
    f.write('[acp]\ndefault_provider = "fake"\n[acp.providers.fake]\ncommand = ["/usr/bin/true"]\n')

repo = os.path.join(T, 'repo')
os.makedirs(repo, exist_ok=True)
secret = 'FAKE_SECRET_BACKUP_TEST_9f3a'
marker = os.path.join(T, 'executou-por-engano')

d = Daemon()
status = d.call('vault.status', {})
if status.get('state') != 'available' or status.get('backend') != 'secret_service':
    fail(f'vault.status desbloqueado inesperado: {status}')
d.call('project.add', {'path': repo})
workspaces = d.call('workspace.list', {})
if not workspaces:
    fail('workspace principal ausente')
thread = d.call('acp.thread_create', {'workspace_id': workspaces[0]['id'], 'provider_id': 'fake'})
thread_id = thread['id']

cmd = ['/usr/bin/touch', marker, '{{token}}']
created = d.call('vault.create', {
    'name': 'Teste descartável de backup',
    'scope': 'global',
    'allowed_providers': ['fake'],
    'destination': 'https://example.invalid',
    'command': cmd,
    'fields': [{'name': 'token', 'label': 'Token', 'secret': True, 'required': True}],
    'values': {'token': secret},
    'policy': 'authorized',
})
if secret in json.dumps(created):
    fail('vault.create devolveu o segredo')
entry_id = created['id']
if 'objectpath' not in keyring_items(entry_id):
    fail('item não persistido no Secret Service descartável')

# Execução permanece desabilitada: política authorized é recusada sem ler/executar.
used = d.call('acp.use_vault_credential', {
    'thread_id': thread_id,
    'entry_id': entry_id,
    'purpose': 'validar recusa de execução desabilitada',
    'destination': 'https://example.invalid',
    'command': cmd,
})
if used.get('status') != 'denied':
    fail(f'uso com executor desabilitado deveria ser denied: {used}')
if os.path.exists(marker):
    fail('comando do cofre foi executado apesar de VAULT_EXECUTION_ENABLED=false')
audit = d.call('vault.audit', {})
if not any(row.get('action') == 'denied_exec_disabled' for row in audit):
    fail(f'auditoria sem denied_exec_disabled: {[r.get("action") for r in audit]}')
if secret in json.dumps(audit):
    fail('auditoria contém segredo')
d.close()

# Banco e backup não contêm o segredo em texto claro.
scan_tree_for_secret(os.path.join(ENV['XDG_DATA_HOME'], 'flux'), secret.encode())
vault_backup = os.path.join(T, 'vault-backup')
safety = os.path.join(T, 'vault-safety')
run_backup('backup', vault_backup)
run_backup('verify', vault_backup)
scan_tree_for_secret(vault_backup, secret.encode())

# Restaura o backup (metadados do cofre no SQLite; segredo permanece no chaveiro).
with open(config_path, 'a') as f:
    f.write('# alteração descartável\n')
run_backup('restore', vault_backup, '--safety-dir', safety)
run_backup('verify', safety)
if '# alteração descartável' in open(config_path).read():
    fail('restore não reverteu alteração posterior')

# Reinício: metadados continuam e o segredo no chaveiro continua acessível.
d = Daemon()
status = d.call('vault.status', {})
if status.get('state') != 'available':
    fail(f'chaveiro deveria seguir disponível após reinício: {status}')
entries = d.call('vault.list', {})
if len(entries) != 1 or entries[0]['id'] != entry_id:
    fail(f'entrada do cofre não preservada após backup/restore: {entries}')
if secret in json.dumps(entries):
    fail('vault.list expôs segredo')
deleted = d.call('vault.delete', {'id': entry_id})
if not deleted.get('deleted'):
    fail(f'vault.delete falhou: {deleted}')
if 'objectpath' in keyring_items(entry_id):
    fail(f'segredo permaneceu no chaveiro após delete: {keyring_items(entry_id)}')
d.close()

# Chaveiro bloqueado: vault.status falha fechado como locked.
collection = collection_path()
gdbus('--dest', 'org.freedesktop.secrets', '--object-path', '/org/freedesktop/secrets',
      '--method', 'org.freedesktop.Secret.Service.Lock', "[objectpath '%s']" % collection)
time.sleep(0.5)
d = Daemon()
status = d.call('vault.status', {})
if status.get('state') != 'locked':
    fail(f'vault.status com chaveiro bloqueado deveria ser locked: {status}')
d.close()
print('vault probe ok')
PY
chmod 600 "$TMP/vault-probe.py"

cat > "$TMP/vault-session.sh" <<'INNER'
#!/usr/bin/env bash
set -euo pipefail
T=$1
REPO=$2
DAEMON=$3
export HOME="$T/ss2/home"
export XDG_DATA_HOME="$T/ss2/home/data"
export XDG_CONFIG_HOME="$T/ss2/home/config"
export XDG_STATE_HOME="$T/ss2/home/state"
export XDG_RUNTIME_DIR="$T/ss2/run"
mkdir -p "$HOME" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME" "$XDG_STATE_HOME" "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
printf '\n' | gnome-keyring-daemon --unlock --components=secrets \
    --control-directory="$XDG_RUNTIME_DIR/keyring" \
    >"$T/keyring2.env" 2>"$T/keyring2.err" &
for _ in $(seq 1 100); do
    if gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.ListNames 2>/dev/null | grep -q org.freedesktop.secrets; then
        break
    fi
    sleep 0.1
done
gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.ListNames 2>/dev/null | grep -q org.freedesktop.secrets \
    || { echo "gnome-keyring não registrou org.freedesktop.secrets" >&2; cat "$T/keyring2.err" >&2; exit 1; }
FLUX_VAULT_TEST_DIR="$T" FLUX_VAULT_TEST_REPO="$REPO" FLUX_VAULT_TEST_DAEMON="$DAEMON" \
    python3 "$T/vault-probe.py"
INNER
chmod +x "$TMP/vault-session.sh"

SS2="$TMP/ss-test2"
mkdir -p "$SS2/ss2/home" "$SS2/ss2/run"
chmod 700 "$SS2/ss2/run"
cp "$TMP/vault-probe.py" "$SS2/vault-probe.py"
env HOME="$SS2/ss2/home" \
    XDG_DATA_HOME="$SS2/ss2/home/data" \
    XDG_CONFIG_HOME="$SS2/ss2/home/config" \
    XDG_STATE_HOME="$SS2/ss2/home/state" \
    XDG_RUNTIME_DIR="$SS2/ss2/run" \
    dbus-run-session -- bash "$TMP/vault-session.sh" "$SS2" "$ROOT_REPO" "$DAEMON_BIN"
grep -q '^pub const VAULT_EXECUTION_ENABLED: bool = false;$' \
    "$ROOT_REPO/crates/flux-protocol/src/vault.rs" \
    || fail "VAULT_EXECUTION_ENABLED mudou durante os testes"
ok "Secret Service isolado: persistência, backup/restore, chaveiro bloqueado e executor desligado"

printf 'Todos os %d testes passaram.\n' "$PASS"
