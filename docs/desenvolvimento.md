# Desenvolvimento e orçamento de disco do target

A spec `specs/00-architecture.md` fixa `target/` de desenvolvimento em **≤ 20 GB** (meta operacional de 2–5 GB) e binário release de 20–45 MB. Os perfis do workspace já seguem essa política:

- `dev`: `debug = "line-tables-only"` e `incremental = true`; dependências com `debug = 0` (e `opt-level = 2` para manter a velocidade de execução dos testes).
- `release`: `strip = true`, `debug = 0`, `lto = "thin"`, `codegen-units = 1`, `panic = "abort"` e `incremental = false`. Release é gerado no CI; não mantenha `target/debug` e `target/release` em uso local ao mesmo tempo.

## Por que o target cresce

A partir do Cargo 1.100 o `build-dir` guarda cada unidade de compilação em `target/<perfil>/build/<pacote>/<hash>/`, e o incremental em `target/<perfil>/incremental/<crate>-<hash>/`. Cada mudança de fonte/dependência cria um novo hash e o Cargo não remove as entradas antigas. Em uso contínuo isso acumula dezenas de GB mesmo com os perfis ajustados.

## Medir

```bash
scripts/target-disk.sh                 # relatório: total, perfis, build/incremental, 5 maiores pacotes
scripts/target-disk.sh --check         # sai com 1 se passar do teto de 20 GB
scripts/target-disk.sh --target-dir DIR --limit-gb 20 --check
```

Respeita `CARGO_TARGET_DIR` (ou `FLUX_TARGET_LIMIT_GB` para o teto) quando as opções não são passadas. O teto padrão é **20 GB decimais** (20.000.000.000 bytes), não GiB.

## Podar com segurança

```bash
scripts/target-prune.sh                # dry-run: mostra quantas entradas/seriam removidas e quanto espaço
scripts/target-prune.sh --verbose      # dry-run listando cada diretório candidato
scripts/target-prune.sh --apply        # remove de verdade
scripts/target-prune.sh --profile debug --keep 1 --apply
```

O script mantém as `N` entradas mais recentes (padrão `--keep 1`) de cada unidade compilada em `build/` (agrupadas pelo tipo no fingerprint: `lib-*`, `bin-*`, `test-*`, `build-script-*`) e de cada crate em `incremental/`, e remove apenas as demais. Entradas sem fingerprint reconhecível são preservadas. Ele:

- não remove binários finais em `target/<perfil>/`, `target/doc` nem `target/package`;
- aceita apenas perfis com marcador Cargo (`.cargo-lock`, `.cargo-build-lock` ou `.cargo-artifact-lock`);
- só apaga diretórios de unidade com hash Cargo válido (`build`: 16 hex; `incremental`: `<crate>-<13 alnum>`);
- rejeita symlinks no target, nos perfis e nos diretórios percorridos;
- exige `flock` e mantém o lock exclusivo de todos os marcadores dos perfis durante a poda;
- é dry-run por padrão.

Depois de `--apply`, rode `scripts/target-disk.sh --check`. Como as entradas mais recentes de cada unidade/crate são preservadas, o próximo build não é completo: no pior caso o Cargo recompila alguma variante (ex.: alvo de teste) que tenha sido descartada, sem refazer todas as dependências.

Para worktrees, a spec 00 recomenda compartilhar o cache definindo no ambiente do usuário (fora do repositório) `export CARGO_TARGET_DIR="$HOME/.cache/flux-cargo-target"`. Não fixe isso em `.cargo/config.toml` do projeto: mudar o caminho invalida o target existente e provoca rebuild completo. Os scripts usam `CARGO_TARGET_DIR` automaticamente.

## Limites

- Os scripts entendem o layout novo do Cargo (>= 1.100): `target/<perfil>/{build,incremental}` e `target/<triple>/<perfil>/{build,incremental}`. Não removem caches no layout antigo (`deps/`, `build/<pacote>-<hash>`) nem o cache global em `~/.cargo`; para o cache global vale `cache.auto-clean-frequency` do Cargo.
- A medição usa blocos alocados (`du`), então pode diferir do tamanho aparente dos arquivos. O teto padrão é 20 GB decimais, não GiB.
- O tamanho de `build/` e `incremental/` é reduzido mantendo apenas a geração recente por unidade/crate; entradas de perfis/triples diferentes só são podadas quando o mesmo perfil é analisado (`--profile` restringe).
- `--keep 1` (padrão) preserva a variante ativa de cada unidade; `--keep 2` ou mais guarda gerações anteriores para trocas frequentes de configuração e ocupa mais disco (ainda abaixo de 20 GB neste workspace).
- Não rode `--apply` concorrente com builds; o script exige e mantém `flock` nos marcadores Cargo, mas não substitui parar builds manuais que não usem Cargo.
