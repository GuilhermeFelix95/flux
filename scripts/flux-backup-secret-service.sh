#!/usr/bin/env bash
# Pré-validação somente-leitura do Secret Service (org.freedesktop.secrets).
#
# Não grava, não lê segredos, não desbloqueia o chaveiro e não habilita a execução
# de comandos do cofre (VAULT_EXECUTION_ENABLED permanece false). O daemon testa
# também sessão criptografada (DH + AES) e coleção default; use o Cofre na UI para
# o estado definitivo. Saídas:
#   0 disponível e coleção default desbloqueada
#   1 secret_service presente, mas coleção default bloqueada/ausente
#   2 indisponível/sem suporte a D-Bus ou gdbus ausente
#   64 uso inválido
set -euo pipefail

PROG=${0##*/}
usage() {
    cat <<EOF
Uso: $PROG [--quiet]

Consulta apenas leitura do Secret Service da sessão D-Bus atual
(\$DBUS_SESSION_BUS_ADDRESS). Códigos: 0 disponível, 1 bloqueado/sem coleção
default, 2 indisponível/sem gdbus, 64 uso inválido.
EOF
}

quiet=0
while (($# > 0)); do
    case "$1" in
        --quiet|-q) quiet=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; exit 64 ;;
    esac
done

say() {
    if ((quiet == 0)); then
        printf '%s\n' "$*"
    fi
}

if ! command -v gdbus >/dev/null 2>&1 || ! command -v timeout >/dev/null 2>&1; then
    say "secret_service=unavailable reason=gdbus_ou_timeout_ausente"
    exit 2
fi

TIMEOUT_SECS=5

# Consulta direta pelo método ReadAlias da interface do serviço.
alias_out=$(timeout "$TIMEOUT_SECS" gdbus call --session \
    --dest org.freedesktop.secrets \
    --object-path /org/freedesktop/secrets \
    --method org.freedesktop.Secret.Service.ReadAlias default 2>/dev/null || true)

if [[ -z $alias_out ]]; then
    say "secret_service=unavailable reason=servico_ou_sessao_dbus_indisponivel"
    exit 2
fi

collection=$(printf '%s' "$alias_out" | sed -n "s/.*objectpath '\\([^']*\\)'.*/\\1/p")
if [[ -z $collection || $collection == / ]]; then
    say "secret_service=locked reason=sem_colecao_default"
    exit 1
fi

locked_out=$(timeout "$TIMEOUT_SECS" gdbus call --session \
    --dest org.freedesktop.secrets \
    --object-path "$collection" \
    --method org.freedesktop.DBus.Properties.Get \
    org.freedesktop.Secret.Collection Locked 2>/dev/null || true)

if [[ -z $locked_out ]]; then
    say "secret_service=unavailable reason=colecao_default_inacessivel collection=$collection"
    exit 2
fi

case "$locked_out" in
    *true*) say "secret_service=locked collection=$collection"; exit 1 ;;
    *false*) say "secret_service=available collection=$collection"; exit 0 ;;
    *) say "secret_service=unavailable reason=resposta_inesperada collection=$collection"; exit 2 ;;
esac
