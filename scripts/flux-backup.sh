#!/usr/bin/env bash
# Backup e restauração seguros do perfil local do Flux.
#
# Regras de segurança:
# - exige o daemon parado e mantém o lock do daemon durante toda a operação;
# - copia somente <config>/flux, <data>/flux e <state>/flux (o runtime efêmero é excluído);
# - nunca segue symlinks da origem; recusa arquivos especiais (socket/FIFO/dispositivo);
# - grava manifesto com modo e SHA-256 de cada arquivo; a restauração só começa após verificar
#   todo o backup;
# - restaura em diretórios temporários no mesmo sistema de arquivos, verifica a cópia e só então
#   troca os diretórios, mantendo um snapshot de segurança do perfil atual;
# - não lê nem grava segredos do cofre: valores ficam no Secret Service do sistema.
set -euo pipefail
umask 077

PROG=${0##*/}
ROOT_REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

die() { printf '%s: erro: %s\n' "$PROG" "$*" >&2; exit 1; }
warn() { printf '%s: aviso: %s\n' "$PROG" "$*" >&2; }
info() { printf '%s\n' "$*"; }

usage() {
    cat <<EOF
Uso:
  $PROG backup <diretorio-novo-de-destino>
  $PROG verify <diretorio-do-backup>
  $PROG restore <diretorio-do-backup> [--safety-dir <diretorio-novo>]
  $PROG profile

Cobre <config>/flux, <data>/flux e <state>/flux do usuário atual (XDG/HOME).
Pare o daemon antes: 'flux daemon stop' e confirme com 'flux daemon status'.
Segredos do cofre ficam no Secret Service e não fazem parte do backup.
EOF
}

require_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "ferramenta obrigatória ausente: $1"
}

for cmd in cp date dirname flock find mkdir mktemp mv readlink realpath rm sha256sum sort stat; do
    require_cmd "$cmd"
done

# ---------------------------------------------------------------------------
# Perfil e runtime (mesma resolução de flux-daemon/flux-protocol)
# ---------------------------------------------------------------------------

CONFIG_ROOT=""
DATA_ROOT=""
STATE_ROOT=""
RUNTIME_DIR=""
RUNTIME_BOUNDARY=""
PROFILE_HOME=""

strip_trailing_slashes() {
    local p=$1
    while [[ $p != / && $p == */ ]]; do
        p=${p%/}
    done
    printf '%s' "$p"
}

# Rejeita symlink em qualquer componente de `path` a partir da fronteira `base`
# (inclusive a própria fronteira), sem resolver links. Ex.: runtime e lock.
reject_symlink_path() {
    local base=$1 path=$2
    [[ -n $base && -n $path ]] || return 0
    if [[ $path != "$base" && $path != "$base/"* ]]; then
        die "caminho fora da fronteira de runtime: $path (base $base)"
    fi
    if [[ -L $base ]]; then
        die "symlink não permitido no runtime: $base"
    fi
    local cur=$base rest=${path#"$base"} comp
    rest=${rest#/}
    while [[ -n $rest ]]; do
        comp=${rest%%/*}
        [[ -n $comp ]] || die "caminho de runtime inválido: $path"
        cur="$cur/$comp"
        if [[ -L $cur ]]; then
            die "symlink não permitido no runtime: $cur"
        fi
        if [[ $rest == */* ]]; then rest=${rest#*/}; else rest=""; fi
    done
}

resolve_profile() {
    local home="${HOME:-}"
    [[ -n $home && $home == /* ]] || die "HOME precisa ser um caminho absoluto"
    home=$(strip_trailing_slashes "$home")

    local config_base data_base state_base runtime_base boundary
    if [[ ${XDG_CONFIG_HOME:-} == /* ]]; then
        config_base=$(strip_trailing_slashes "$XDG_CONFIG_HOME")
    else
        config_base=$home/.config
    fi
    if [[ ${XDG_DATA_HOME:-} == /* ]]; then
        data_base=$(strip_trailing_slashes "$XDG_DATA_HOME")
    else
        data_base=$home/.local/share
    fi
    if [[ ${XDG_STATE_HOME:-} == /* ]]; then
        state_base=$(strip_trailing_slashes "$XDG_STATE_HOME")
    else
        state_base=$home/.local/state
    fi
    # Mesma regra de flux_protocol::paths::runtime_dir: sem XDG_RUNTIME_DIR o
    # fallback é $HOME/.local/share/flux/run, independente de XDG_DATA_HOME.
    if [[ ${XDG_RUNTIME_DIR:-} == /* ]]; then
        boundary=$(strip_trailing_slashes "$XDG_RUNTIME_DIR")
        runtime_base=$boundary/flux
    else
        boundary=$home
        runtime_base=$home/.local/share/flux/run
    fi

    CONFIG_ROOT=$config_base/flux
    DATA_ROOT=$data_base/flux
    STATE_ROOT=$state_base/flux
    RUNTIME_DIR=$runtime_base
    RUNTIME_BOUNDARY=$boundary
    PROFILE_HOME=$home

    reject_symlink_path "$RUNTIME_BOUNDARY" "$RUNTIME_DIR"
    if [[ -L $RUNTIME_DIR/flux-daemon.lock ]]; then
        die "lock do daemon é symlink: $RUNTIME_DIR/flux-daemon.lock"
    fi

    local name root root_real runtime_real
    runtime_real=$(realpath -m -- "$RUNTIME_DIR")
    for name in config data state; do
        root=$(root_target "$name")
        if [[ -L $root ]]; then
            die "diretório raiz do perfil é symlink (não suportado): $root"
        fi
        if [[ -e $root && ! -d $root ]]; then
            die "diretório raiz do perfil não é diretório: $root"
        fi
        root_real=$(realpath -m -- "$root")
        if [[ $runtime_real == "$root_real" ]]; then
            die "runtime coincide com o diretório $name do perfil; ajuste XDG_RUNTIME_DIR"
        fi
    done
}

root_target() {
    case "$1" in
        config) printf '%s' "$CONFIG_ROOT" ;;
        data) printf '%s' "$DATA_ROOT" ;;
        state) printf '%s' "$STATE_ROOT" ;;
        *) die "raiz desconhecida: $1" ;;
    esac
}

# ---------------------------------------------------------------------------
# Lock do daemon
# ---------------------------------------------------------------------------

DAEMON_LOCK_FD=""
RESTORE_LOCK_FD=""

acquire_daemon_lock() {
    local runtime=$RUNTIME_DIR lock=$RUNTIME_DIR/flux-daemon.lock
    reject_symlink_path "$RUNTIME_BOUNDARY" "$runtime"
    if [[ -L $lock ]]; then
        die "lock do daemon é symlink: $lock"
    fi
    if [[ -e $runtime && ! -d $runtime ]]; then
        die "runtime não é diretório: $runtime"
    fi
    if [[ ! -d $runtime ]]; then
        mkdir -p -- "$runtime" || die "não foi possível criar runtime: $runtime"
        # Reconfere após criar: nenhum componente pode ter virado symlink.
        reject_symlink_path "$RUNTIME_BOUNDARY" "$runtime"
        chmod 700 -- "$runtime" || die "não foi possível restringir runtime: $runtime"
    fi
    if [[ -e $lock && ! -f $lock ]]; then
        die "lock do daemon não é arquivo regular: $lock"
    fi
    exec {DAEMON_LOCK_FD}>>"$lock" || die "não foi possível abrir lock: $lock"
    chmod 600 -- "$lock" 2>/dev/null || true
    if ! flock -n "$DAEMON_LOCK_FD"; then
        eval "exec ${DAEMON_LOCK_FD}>&-"
        DAEMON_LOCK_FD=""
        die "daemon está em execução (lock ocupado em $lock). Pare com 'flux daemon stop' e confirme com 'flux daemon status'."
    fi
}

# ---------------------------------------------------------------------------
# Utilidades de caminho e cópia
# ---------------------------------------------------------------------------

path_within() {
    local child=$1 parent=$2
    [[ $child == "$parent" || $child == "$parent/"* ]]
}

# Resolve um destino que ainda não existe, cria o diretório pai e recusa destino dentro do perfil.
# Define NEW_DEST_ABS.
NEW_DEST_ABS=""
prepare_new_destination() {
    local dest=$1 what=$2
    local base
    base=$(basename -- "$dest")
    [[ -n $base && $base != . && $base != .. ]] || die "$what com nome inválido: $dest"
    local parent
    parent=$(dirname -- "$dest")
    local parent_real
    parent_real=$(realpath -m -- "$parent") || die "não foi possível resolver $parent"
    local dest_real="$parent_real/$base"
    [[ $dest_real != "$parent_real" ]] || die "$what inválido: $dest"
    if [[ -e $dest_real || -L $dest_real ]]; then
        die "$what já existe: $dest_real"
    fi
    local name root root_real
    for name in config data state; do
        root=$(root_target "$name")
        root_real=$(realpath -m -- "$root")
        if path_within "$dest_real" "$root_real"; then
            die "$what não pode ficar dentro do diretório $name do perfil: $dest_real"
        fi
    done
    if [[ ! -d $parent_real ]]; then
        mkdir -p -- "$parent_real" || die "não foi possível criar $parent_real"
    fi
    [[ -d $parent_real ]] || die "pai de $what não é diretório: $parent_real"
    NEW_DEST_ABS=$dest_real
}

# Remove temporários registrados em erro/saída. Só remove caminhos com o padrão criado aqui.
TMP_PATHS=()
cleanup() {
    local p
    if ((${#TMP_PATHS[@]})); then
        for p in "${TMP_PATHS[@]}"; do
            case "$p" in
                */.flux-backup.tmp.*|*/.flux-restore.*|*/.flux-restore.*/*)
                    if [[ -n $p && $p != / && $p != . && $p != .. ]]; then
                        rm -rf -- "$p" 2>/dev/null || true
                    fi
                    ;;
            esac
        done
    fi
}
trap cleanup EXIT

register_temp() {
    TMP_PATHS+=("$1")
}

# Recusa sockets, FIFOs, dispositivos etc. sem seguir symlinks; ignora o runtime.
check_no_special_files() {
    local src=$1
    local bad
    while IFS= read -r -d '' bad; do
        die "tipo de arquivo não suportado no perfil (socket/FIFO/dispositivo?): $bad"
    done < <(find "$src" \( -path "$RUNTIME_DIR" -prune \) -o \( ! -type f -a ! -type d -a ! -type l -print0 \) 2>/dev/null)
}

# Copia uma árvore preservando modos, symlinks e hardlinks, sem seguir symlinks e excluindo o runtime.
copy_tree() {
    local src=$1 dst=$2
    local mode
    mode=$(stat -c '%a' -- "$src")
    mkdir -- "$dst" || die "não foi possível criar $dst"
    chmod -- "$mode" "$dst" || die "não foi possível ajustar modo de $dst"

    local entry
    while IFS= read -r -d '' entry; do
        if [[ $entry == "$RUNTIME_DIR" ]]; then
            continue
        fi
        if [[ -d $entry && ! -L $entry && $RUNTIME_DIR == "$entry/"* ]]; then
            copy_tree "$entry" "$dst/${entry##*/}"
        else
            cp -a -- "$entry" "$dst/" || die "falha ao copiar $entry"
        fi
    done < <(find "$src" -mindepth 1 -maxdepth 1 -print0)
}

# Valida, sem seguir links, os componentes do runtime restaurado dentro de uma raiz staging.
# Precisa rodar antes de qualquer mkdir/chmod/abertura do lock.
check_staged_runtime_path() {
    local base=$1 rel=$2
    local cur=$base rest=$rel comp
    while [[ -n $rest ]]; do
        comp=${rest%%/*}
        [[ -n $comp && $comp != . && $comp != .. ]] || die "caminho de runtime restaurado inválido: $rel"
        cur="$cur/$comp"
        if [[ -L $cur ]]; then
            die "symlink não permitido em runtime restaurado: $cur"
        fi
        if [[ -e $cur && ! -d $cur ]]; then
            die "runtime restaurado não é diretório: $cur"
        fi
        if [[ $rest == */* ]]; then rest=${rest#*/}; else rest=""; fi
    done
}

sha256_file() {
    local path=$1 out
    out=$(sha256sum < "$path") || die "falha ao calcular SHA-256 de $path"
    printf '%s' "${out%% *}"
}

# ---------------------------------------------------------------------------
# Manifesto (campos separados por NUL; caminhos podem conter espaços/quebras de linha)
# ---------------------------------------------------------------------------
# Registros: HEADER, ROOT, DIR, FILE, LINK, END; sempre 4 campos NUL-terminados.

write_manifest() {
    local base=$1
    local manifest="$base/manifest"
    local fd
    local name dst rel key mode digest target p
    exec {fd}>"$manifest" || die "não foi possível criar $manifest"
    chmod 600 -- "$manifest" || die "não foi possível restringir $manifest"

    rec() {
        printf '%s\0%s\0%s\0%s\0' "$1" "$2" "$3" "$4" >&"$fd"
    }

    rec HEADER flux-backup-1 - -
    for name in config data state; do
        dst="$base/$name"
        if [[ -d $dst && ! -L $dst ]]; then
            mode=$(stat -c '%a' -- "$dst")
            rec ROOT present "$mode" "$name"
            while IFS= read -r -d '' p; do
                rel=${p#"$dst"/}
                key="$name/$rel"
                if [[ -L $p ]]; then
                    target=$(readlink -- "$p") || die "falha ao ler symlink $p"
                    rec LINK - "$target" "$key"
                elif [[ -d $p ]]; then
                    mode=$(stat -c '%a' -- "$p") || die "falha ao ler modo de $p"
                    rec DIR "$mode" - "$key"
                elif [[ -f $p ]]; then
                    mode=$(stat -c '%a' -- "$p") || die "falha ao ler modo de $p"
                    digest=$(sha256_file "$p")
                    rec FILE "$mode" "$digest" "$key"
                else
                    die "tipo de arquivo não suportado: $p"
                fi
            done < <(find "$dst" -mindepth 1 -print0 | sort -z)
        else
            rec ROOT absent - "$name"
        fi
    done
    rec END - - -
    exec {fd}>&-
}

declare -A REC_TYPE=() REC_MODE=() REC_HASH=() REC_ROOT_STATE=() REC_ROOT_MODE=() REC_ROOT_COUNT=()
HAS_HEADER=0
HAS_END=0

reset_manifest_state() {
    REC_TYPE=()
    REC_MODE=()
    REC_HASH=()
    REC_ROOT_STATE=()
    REC_ROOT_MODE=()
    REC_ROOT_COUNT=()
    HAS_HEADER=0
    HAS_END=0
}

valid_manifest_path() {
    local p=$1 comp rest
    case "$p" in
        config/*|data/*|state/*) ;;
        *) return 1 ;;
    esac
    [[ $p != */ && $p != *//* ]] || return 1
    rest=$p
    while :; do
        comp=${rest%%/*}
        if [[ -z $comp || $comp == . || $comp == .. ]]; then
            return 1
        fi
        if [[ $rest != */* ]]; then
            break
        fi
        rest=${rest#*/}
    done
    return 0
}

valid_mode() {
    local mode=$1
    [[ $mode =~ ^[0-7]{3,4}$ ]]
}

parse_manifest() {
    local backup=$1
    local manifest="$backup/manifest"
    reset_manifest_state

    [[ -f $manifest && ! -L $manifest ]] || die "manifesto ausente ou inválido: $manifest"

    local mf rtype f2 f3 f4 root
    exec {mf}<"$manifest" || die "não foi possível abrir $manifest"

    while IFS= read -r -d '' rtype <&"$mf"; do
        if ! IFS= read -r -d '' f2 <&"$mf"; then
            exec {mf}<&-
            die "manifesto truncado (campo 2)"
        fi
        if ! IFS= read -r -d '' f3 <&"$mf"; then
            exec {mf}<&-
            die "manifesto truncado (campo 3)"
        fi
        if ! IFS= read -r -d '' f4 <&"$mf"; then
            exec {mf}<&-
            die "manifesto truncado (campo 4)"
        fi

        if ((HAS_END)); then
            exec {mf}<&-
            die "manifesto contém dados após END"
        fi
        if ((HAS_HEADER == 0)); then
            if [[ $rtype != HEADER || $f2 != flux-backup-1 ]]; then
                exec {mf}<&-
                die "manifesto com cabeçalho inválido"
            fi
            HAS_HEADER=1
            continue
        fi

        case "$rtype" in
            ROOT)
                [[ $f4 == config || $f4 == data || $f4 == state ]] || { exec {mf}<&-; die "ROOT inválido no manifesto: $f4"; }
                if [[ -n ${REC_ROOT_STATE[$f4]+x} ]]; then
                    exec {mf}<&-
                    die "ROOT duplicado no manifesto: $f4"
                fi
                case "$f2" in
                    present)
                        valid_mode "$f3" || { exec {mf}<&-; die "modo inválido para ROOT $f4: $f3"; }
                        ;;
                    absent)
                        [[ $f3 == - ]] || { exec {mf}<&-; die "ROOT ausente com modo inválido: $f4"; }
                        ;;
                    *)
                        exec {mf}<&-
                        die "estado inválido para ROOT $f4: $f2"
                        ;;
                esac
                REC_ROOT_STATE[$f4]=$f2
                REC_ROOT_MODE[$f4]=$f3
                REC_ROOT_COUNT[$f4]=0
                ;;
            DIR|FILE|LINK)
                valid_manifest_path "$f4" || { exec {mf}<&-; die "caminho inválido no manifesto: $f4"; }
                if [[ -n ${REC_TYPE[$f4]+x} ]]; then
                    exec {mf}<&-
                    die "entrada duplicada no manifesto: $f4"
                fi
                root=${f4%%/*}
                if [[ ${REC_ROOT_STATE[$root]:-absent} != present ]]; then
                    exec {mf}<&-
                    die "entrada em raiz ausente/não declarada: $f4"
                fi
                case "$rtype" in
                    DIR)
                        valid_mode "$f2" || { exec {mf}<&-; die "modo inválido para diretório $f4: $f2"; }
                        [[ $f3 == - ]] || { exec {mf}<&-; die "DIR com terceiro campo inválido: $f4"; }
                        ;;
                    FILE)
                        valid_mode "$f2" || { exec {mf}<&-; die "modo inválido para arquivo $f4: $f2"; }
                        [[ $f3 =~ ^[0-9a-f]{64}$ ]] || { exec {mf}<&-; die "SHA-256 inválido para $f4"; }
                        ;;
                    LINK)
                        [[ $f2 == - ]] || { exec {mf}<&-; die "LINK com modo inválido: $f4"; }
                        [[ -n $f3 ]] || { exec {mf}<&-; die "LINK sem destino: $f4"; }
                        ;;
                esac
                REC_TYPE[$f4]=$rtype
                REC_MODE[$f4]=$f2
                REC_HASH[$f4]=$f3
                REC_ROOT_COUNT[$root]=$(( ${REC_ROOT_COUNT[$root]:-0} + 1 ))
                ;;
            END)
                [[ $f2 == - && $f3 == - && $f4 == - ]] || { exec {mf}<&-; die "registro END inválido"; }
                HAS_END=1
                ;;
            *)
                exec {mf}<&-
                die "registro desconhecido no manifesto: $rtype"
                ;;
        esac
    done
    exec {mf}<&-
    if [[ -n $rtype ]]; then
        die "manifesto com bytes finais incompletos (sem NUL)"
    fi

    if ((HAS_HEADER == 0)); then
        die "manifesto vazio"
    fi
    if ((HAS_END == 0)); then
        die "manifesto sem END (truncado?)"
    fi
    local name
    for name in config data state; do
        if [[ -z ${REC_ROOT_STATE[$name]+x} ]]; then
            die "manifesto sem ROOT $name"
        fi
    done
}

check_root_tree() {
    local name=$1 actual=$2
    local state=${REC_ROOT_STATE[$name]:-}
    if [[ $state == absent ]]; then
        if [[ -e $actual || -L $actual ]]; then
            die "raiz $name deveria estar ausente, mas existe em $actual"
        fi
        if (( ${REC_ROOT_COUNT[$name]:-0} != 0 )); then
            die "manifesto tem entradas para raiz ausente: $name"
        fi
        return 0
    fi
    [[ $state == present ]] || die "estado desconhecido da raiz $name"

    [[ -d $actual && ! -L $actual ]] || die "raiz $name ausente ou não é diretório: $actual"
    local mode
    mode=$(stat -c '%a' -- "$actual") || die "falha ao ler modo de $actual"
    [[ $mode == "${REC_ROOT_MODE[$name]}" ]] || die "modo divergente para raiz $name: esperado ${REC_ROOT_MODE[$name]}, encontrado $mode"

    local p rel key typ count=0
    while IFS= read -r -d '' p; do
        count=$((count + 1))
        rel=${p#"$actual"/}
        key="$name/$rel"
        typ=${REC_TYPE[$key]:-}
        if [[ -z $typ ]]; then
            die "entrada não listada no manifesto: $key"
        fi
        case "$typ" in
            DIR)
                [[ -d $p && ! -L $p ]] || die "esperado diretório: $p"
                mode=$(stat -c '%a' -- "$p") || die "falha ao ler modo de $p"
                [[ $mode == "${REC_MODE[$key]}" ]] || die "modo divergente para $key: esperado ${REC_MODE[$key]}, encontrado $mode"
                ;;
            FILE)
                [[ -f $p && ! -L $p ]] || die "esperado arquivo regular: $p"
                mode=$(stat -c '%a' -- "$p") || die "falha ao ler modo de $p"
                [[ $mode == "${REC_MODE[$key]}" ]] || die "modo divergente para $key: esperado ${REC_MODE[$key]}, encontrado $mode"
                local digest
                digest=$(sha256_file "$p")
                [[ $digest == "${REC_HASH[$key]}" ]] || die "SHA-256 divergente para $key"
                ;;
            LINK)
                [[ -L $p ]] || die "esperado symlink: $p"
                local target
                target=$(readlink -- "$p") || die "falha ao ler symlink $p"
                [[ $target == "${REC_HASH[$key]}" ]] || die "destino de symlink divergente para $key"
                ;;
            *)
                die "tipo inválido no manifesto para $key: $typ"
                ;;
        esac
    done < <(find "$actual" -mindepth 1 -print0)
    if (( count != ${REC_ROOT_COUNT[$name]:-0} )); then
        die "contagem de entradas divergente em $name: manifesto=${REC_ROOT_COUNT[$name]:-0}, disco=$count"
    fi
}

verify_backup() {
    local backup=$1
    [[ -d $backup && ! -L $backup ]] || die "backup não é diretório: $backup"
    parse_manifest "$backup"

    local name root
    local p base
    while IFS= read -r -d '' p; do
        base=${p##*/}
        case "$base" in
            config|data|state|manifest) ;;
            info.txt)
                [[ -f $p && ! -L $p ]] || die "info.txt inválido no backup: $p"
                ;;
            *)
                die "entrada inesperada na raiz do backup: $base"
                ;;
        esac
    done < <(find "$backup" -mindepth 1 -maxdepth 1 -print0)

    for name in config data state; do
        check_root_tree "$name" "$backup/$name"
    done
}

# ---------------------------------------------------------------------------
# Snapshot (backup e snapshot de segurança da restauração)
# ---------------------------------------------------------------------------

snapshot_create() {
    local dest=$1
    prepare_new_destination "$dest" "destino do backup"
    local dest_abs=$NEW_DEST_ABS
    local parent
    parent=$(dirname -- "$dest_abs")
    local tmp
    tmp=$(mktemp -d "$parent/.flux-backup.tmp.XXXXXX") || die "não foi possível criar diretório temporário em $parent"
    register_temp "$tmp"
    chmod 700 -- "$tmp" || die "não foi possível restringir $tmp"

    local name src dst
    for name in config data state; do
        src=$(root_target "$name")
        dst="$tmp/$name"
        if [[ -e $src || -L $src ]]; then
            [[ -L $src ]] && die "diretório $name é symlink: $src"
            [[ -d $src ]] || die "diretório $name não é diretório: $src"
            check_no_special_files "$src"
            copy_tree "$src" "$dst"
        fi
    done

    write_manifest "$tmp"

    {
        printf 'format=flux-backup-1\n'
        printf 'created_at=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
        printf 'config_root=%s\n' "$CONFIG_ROOT"
        printf 'data_root=%s\n' "$DATA_ROOT"
        printf 'state_root=%s\n' "$STATE_ROOT"
        printf 'runtime_excluded=%s\n' "$RUNTIME_DIR"
        printf 'secret_service=fora_do_backup\n'
    } > "$tmp/info.txt" || die "não foi possível escrever info.txt"
    chmod 600 -- "$tmp/info.txt" || die "não foi possível restringir info.txt"

    mv -T -- "$tmp" "$dest_abs" || die "não foi possível publicar backup em $dest_abs"
    SNAPSHOT_ABS=$dest_abs
}

# ---------------------------------------------------------------------------
# Restauração
# ---------------------------------------------------------------------------

restore_backup() {
    local backup_arg=$1 safety_arg=$2
    [[ -n $backup_arg ]] || die "informe o diretório do backup"
    [[ -d $backup_arg && ! -L $backup_arg ]] || die "backup não é diretório: $backup_arg"
    local backup
    backup=$(realpath -e -- "$backup_arg") || die "não foi possível resolver $backup_arg"

    local name root root_real
    for name in config data state; do
        root=$(root_target "$name")
        root_real=$(realpath -m -- "$root")
        if path_within "$backup" "$root_real"; then
            die "o backup não pode estar dentro do perfil que será restaurado: $backup"
        fi
    done

    acquire_daemon_lock

    # Verifica integralmente antes de qualquer alteração no perfil.
    verify_backup "$backup"

    local safety
    if [[ -z $safety_arg ]]; then
        local base
        base=$(dirname -- "$DATA_ROOT")
        mkdir -p -- "$base" || die "não foi possível criar $base"
        base=$(realpath -e -- "$base") || die "não foi possível resolver $base"
        local stamp
        stamp=$(date -u +%Y%m%dT%H%M%SZ)
        safety="$base/flux-restore-safety-$stamp"
        local n=1
        while [[ -e $safety || -L $safety ]]; do
            safety="$base/flux-restore-safety-$stamp-$n"
            n=$((n + 1))
        done
    else
        local base
        base=$(dirname -- "$safety_arg")
        local leaf
        leaf=$(basename -- "$safety_arg")
        [[ -n $leaf && $leaf != . && $leaf != .. ]] || die "destino de segurança inválido: $safety_arg"
        if [[ ! -d $base ]]; then
            mkdir -p -- "$base" || die "não foi possível criar $base"
        fi
        base=$(realpath -e -- "$base") || die "não foi possível resolver $base"
        safety="$base/$leaf"
    fi
    local safety_real
    safety_real=$(realpath -m -- "$safety")
    if path_within "$safety_real" "$backup"; then
        die "o snapshot de segurança não pode ficar dentro do backup: $safety_real"
    fi
    if [[ -e $safety_real || -L $safety_real ]]; then
        die "destino do snapshot de segurança já existe: $safety_real"
    fi

    # Pré-condições dos destinos antes de criar qualquer coisa.
    local target
    for name in config data state; do
        target=$(root_target "$name")
        if [[ -L $target ]]; then
            die "destino $name é symlink; remova o link manualmente antes de restaurar: $target"
        fi
        if [[ -e $target && ! -d $target ]]; then
            die "destino $name existe e não é diretório: $target"
        fi
    done

    # Snapshot de segurança do perfil atual (usa o mesmo lock do daemon).
    snapshot_create "$safety"
    local safety_abs=$SNAPSHOT_ABS

    local -A STAGE_PATH=() OLD_PATH=() PLACED=()
    local -a ROOTS=(config state data)
    for name in "${ROOTS[@]}"; do
        target=$(root_target "$name")
        if [[ ${REC_ROOT_STATE[$name]} == present ]]; then
            local parent
            parent=$(dirname -- "$target")
            mkdir -p -- "$parent" || die "não foi possível criar $parent"
            local tmp="$parent/.flux-restore.$name.$$.$RANDOM"
            while [[ -e $tmp || -L $tmp ]]; do
                tmp="$parent/.flux-restore.$name.$$.$RANDOM"
            done
            register_temp "$tmp"
            cp -a -- "$backup/$name" "$tmp" || die "falha ao preparar $name em $tmp"
            check_root_tree "$name" "$tmp"
            STAGE_PATH[$name]=$tmp
        fi
    done

    # Runtime atual e fallback do paths.rs ($HOME/.local/share/flux/run, mesmo com
    # XDG_DATA_HOME customizado): recusa symlink em qualquer componente antes de
    # criar/chmodar o runtime ou abrir o lock temporário.
    local fallback_runtime="$PROFILE_HOME/.local/share/flux/run"
    local runtime_candidate name target rel
    for runtime_candidate in "$RUNTIME_DIR" "$fallback_runtime"; do
        for name in "${ROOTS[@]}"; do
            [[ ${REC_ROOT_STATE[$name]} == present ]] || continue
            target=$(root_target "$name")
            if [[ $runtime_candidate == "$target/"* ]]; then
                rel=${runtime_candidate#"$target/"}
                check_staged_runtime_path "${STAGE_PATH[$name]}" "$rel"
            fi
        done
    done

    # Se o runtime estiver dentro de uma raiz restaurada (ex.: $HOME/.local/share/flux/run
    # no perfil padrão sem XDG_RUNTIME_DIR), mantém o lock vivo no caminho novo antes da
    # troca para impedir início do daemon no intervalo.
    local runtime_owner="" runtime_rel=""
    for name in config data state; do
        target=$(root_target "$name")
        if [[ $RUNTIME_DIR == "$target/"* ]]; then
            runtime_owner=$name
            runtime_rel=${RUNTIME_DIR#"$target/"}
            break
        fi
    done
    if [[ -n $runtime_owner && ${REC_ROOT_STATE[$runtime_owner]} == present ]]; then
        local stage_root=${STAGE_PATH[$runtime_owner]}
        check_staged_runtime_path "$stage_root" "$runtime_rel"
        local stage_runtime="$stage_root/$runtime_rel"
        local stage_lock="$stage_runtime/flux-daemon.lock"
        if [[ -L $stage_lock ]]; then
            die "lock temporário é symlink: $stage_lock"
        fi
        if [[ -e $stage_lock && ! -f $stage_lock ]]; then
            die "lock temporário não é arquivo regular: $stage_lock"
        fi
        mkdir -p -- "$stage_runtime" || die "falha ao preparar runtime temporário"
        check_staged_runtime_path "$stage_root" "$runtime_rel"
        if [[ -L $stage_runtime || ! -d $stage_runtime ]]; then
            die "runtime restaurado inválido após preparo: $stage_runtime"
        fi
        chmod 700 -- "$stage_runtime" || die "falha ao restringir runtime temporário"
        if [[ -L $stage_lock ]]; then
            die "lock temporário é symlink: $stage_lock"
        fi
        exec {RESTORE_LOCK_FD}>>"$stage_lock" || die "falha ao abrir lock temporário"
        chmod 600 -- "$stage_lock" 2>/dev/null || true
        flock -n "$RESTORE_LOCK_FD" || die "lock temporário ocupado inesperadamente"
    fi

    # Troca: afasta os diretórios atuais e publica os preparados.
    for name in "${ROOTS[@]}"; do
        target=$(root_target "$name")
        if [[ -e $target ]]; then
            local parent old
            parent=$(dirname -- "$target")
            old="$parent/.flux-old.$name.$$.$RANDOM"
            while [[ -e $old || -L $old ]]; do
                old="$parent/.flux-old.$name.$$.$RANDOM"
            done
            if ! mv -T -- "$target" "$old"; then
                restore_rollback "${ROOTS[@]}"
                die "falha ao afastar $target; restauração abortada (snapshot: $safety_abs)"
            fi
            OLD_PATH[$name]=$old
        fi
    done

    for name in "${ROOTS[@]}"; do
        if [[ ${REC_ROOT_STATE[$name]} == present ]]; then
            target=$(root_target "$name")
            if ! mv -T -- "${STAGE_PATH[$name]}" "$target"; then
                restore_rollback "${ROOTS[@]}"
                die "falha ao publicar $target; restauração abortada (snapshot: $safety_abs)"
            fi
            PLACED[$name]=1
        fi
    done

    for name in "${ROOTS[@]}"; do
        if [[ -n ${OLD_PATH[$name]:-} ]]; then
            rm -rf -- "${OLD_PATH[$name]}" 2>/dev/null || warn "não foi possível remover diretório antigo: ${OLD_PATH[$name]}"
        fi
    done

    # Tenta fechar o lock antigo; o lock novo (se aplicável) permanece até o processo sair.
    if [[ -n $DAEMON_LOCK_FD ]]; then
        eval "exec ${DAEMON_LOCK_FD}>&-" 2>/dev/null || true
        DAEMON_LOCK_FD=""
    fi

    info "restauração concluída: $backup -> perfil atual"
    info "snapshot de segurança: $safety_abs"
}

# Usa STAGE_PATH/OLD_PATH/PLACED do chamador (escopo dinâmico). Tenta sempre voltar ao estado anterior.
restore_rollback() {
    set +e
    local name target old stage
    for name in "$@"; do
        target=$(root_target "$name")
        old=${OLD_PATH[$name]:-}
        stage=${STAGE_PATH[$name]:-}
        if [[ -n ${PLACED[$name]:-} && -e $target ]]; then
            if [[ -n $stage ]]; then
                mv -T -- "$target" "$stage"
            else
                rm -rf -- "$target"
            fi
        fi
    done
    for name in "$@"; do
        target=$(root_target "$name")
        old=${OLD_PATH[$name]:-}
        if [[ -n $old && -e $old ]]; then
            mv -T -- "$old" "$target"
        fi
    done
}

# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------

main() {
    if (($# == 0)); then
        usage >&2
        exit 2
    fi
    local cmd=$1
    shift
    case "$cmd" in
        -h|--help|help)
            usage
            exit 0
            ;;
        profile)
            (($# == 0)) || { usage >&2; exit 2; }
            resolve_profile
            printf 'config=%s\ndata=%s\nstate=%s\nruntime=%s\n' "$CONFIG_ROOT" "$DATA_ROOT" "$STATE_ROOT" "$RUNTIME_DIR"
            ;;
        backup)
            (($# == 1)) || { usage >&2; exit 2; }
            resolve_profile
            acquire_daemon_lock
            snapshot_create "$1"
            info "backup concluído: $SNAPSHOT_ABS"
            ;;
        verify)
            (($# == 1)) || { usage >&2; exit 2; }
            local backup_arg=$1
            [[ -d $backup_arg && ! -L $backup_arg ]] || die "backup não é diretório: $backup_arg"
            local backup
            backup=$(realpath -e -- "$backup_arg") || die "não foi possível resolver $backup_arg"
            verify_backup "$backup"
            info "backup íntegro: $backup"
            ;;
        restore)
            local backup_arg=""
            local safety_arg=""
            while (($# > 0)); do
                case "$1" in
                    --safety-dir)
                        (($# >= 2)) || { usage >&2; exit 2; }
                        safety_arg=$2
                        shift 2
                        ;;
                    -h|--help)
                        usage
                        exit 0
                        ;;
                    -*)
                        die "opção desconhecida: $1"
                        ;;
                    *)
                        [[ -z $backup_arg ]] || die "argumento inesperado: $1"
                        backup_arg=$1
                        shift
                        ;;
                esac
            done
            [[ -n $backup_arg ]] || { usage >&2; exit 2; }
            resolve_profile
            restore_backup "$backup_arg" "$safety_arg"
            ;;
        *)
            usage >&2
            exit 2
            ;;
    esac
}

main "$@"
