# Funções compartilhadas de assinatura GPG. Uso: source deste arquivo.
# A chave é escolhida por FLUX_GPG_KEY (fingerprint ou key ID); o keyring é o do ambiente
# (GNUPGHOME), portanto nunca aponte para o keyring real em scripts de teste.

flux_gpg_required() { command -v gpg >/dev/null 2>&1 || { echo "gpg não encontrado" >&2; exit 1; }; }

flux_gpg_require_key() {
  : "${FLUX_GPG_KEY:?defina FLUX_GPG_KEY com o fingerprint/key ID da chave de assinatura}"
  flux_gpg_required
  if ! gpg --batch --list-secret-keys -- "$FLUX_GPG_KEY" >/dev/null 2>&1; then
    echo "chave secreta GPG não encontrada: $FLUX_GPG_KEY" >&2
    exit 1
  fi
}

flux_gpg_detach() {
  local src="$1" dst="$2"
  gpg --batch --yes --armor --digest-algo SHA512 --local-user "$FLUX_GPG_KEY" \
    --detach-sign --output "$dst" "$src"
}

flux_gpg_clearsign() {
  local src="$1" dst="$2"
  gpg --batch --yes --digest-algo SHA512 --local-user "$FLUX_GPG_KEY" \
    --clearsign --output "$dst" "$src"
}
