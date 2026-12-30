# Desenvolvimento e orçamento de disco do target

A spec `specs/00-architecture.md` fixa `target/` de desenvolvimento em **≤ 30 GB** e binário release de 20–45 MB. Os perfis do workspace já seguem essa política:

- `dev`: `debug = "line-tables-only"` e `incremental = true`; dependências com `debug = 0` (e `opt-level = 2` para manter a velocidade de execução dos testes).
- `release`: `strip = true`, `debug = 0`, `lto = "thin"`, `codegen-units = 1`, `panic = "abort"` e `incremental = false`. Release é gerado no CI; não mantenha `target/debug` e `target/release` em uso local ao mesmo tempo.

## Por que o target cresce

A partir do Cargo 1.100 o `build-dir` guarda cada unidade de compilação em `target/<perfil>/build/<pacote>/<hash>/`, e o incremental em `target/<perfil>/incremental/<crate>-<hash>/`. Cada mudança de fonte/dependência cria um novo hash e o Cargo não remove as entradas antigas. Em uso contínuo isso acumula entradas antigas mesmo com os perfis ajustados.

## Medir

```bash
scripts/target-disk.sh                 # relatório: total, perfis, build/incremental, 5 maiores pacotes
scripts/target-disk.sh --check         # sai com 1 se passar do teto de 30 GB
scripts/target-disk.sh --target-dir DIR --limit-gb 30 --check
```

Respeita `CARGO_TARGET_DIR` (ou `FLUX_TARGET_LIMIT_GB` para o teto) quando as opções não são passadas. O teto padrão é **30 GB decimais** (30.000.000.000 bytes), não GiB. A partir de **25 GB**, recomenda-se simular a poda com `scripts/target-prune.sh` (dry-run por padrão) antes de aplicar com `--apply`.

## Podar com segurança

```bash
scripts/target-prune.sh                # dry-run em debug: entradas que seriam removidas e espaço
scripts/target-prune.sh --verbose      # dry-run listando cada diretório candidato
scripts/target-prune.sh --apply        # remove de verdade (só debug)
scripts/target-prune.sh --profile release --apply
```

O script usa `debug` por padrão (`release` só com `--profile release`) e mantém as `N` entradas mais recentes (padrão `--keep 3`) de cada unidade compilada em `build/` (agrupadas pelo tipo no fingerprint: `lib-*`, `bin-*`, `test-*`, `build-script-*`) e de cada crate em `incremental/`, e remove apenas as demais. Em `build/` ele poda somente `flux-app`, `flux-cli`, `flux-client`, `flux-daemon`, `flux-protocol` e pacotes antigos `luna-*`; diretórios de dependências ficam intactos. `incremental/` continua sendo podado por crate, como antes. Entradas sem fingerprint reconhecível são preservadas. Ele:

- não remove binários finais em `target/<perfil>/`, `target/doc` nem `target/package`;
- aceita apenas perfis com marcador Cargo (`.cargo-lock`, `.cargo-build-lock` ou `.cargo-artifact-lock`);
- só apaga diretórios de unidade com hash Cargo válido (`build`: 16 hex; `incremental`: `<crate>-<13 alnum>`);
- rejeita symlinks no target, nos perfis e nos diretórios percorridos;
- exige `flock` e mantém o lock exclusivo de todos os marcadores dos perfis durante a poda;
- é dry-run por padrão.

Depois de `--apply`, rode `scripts/target-disk.sh --check`. A poda não garante ausência de rebuild: se uma variante ativa for descartada, o Cargo recompila a unidade. Em `build/`, a recência considera a última modificação dos arquivos da entrada. Em `incremental/`, considera a modificação do diretório. Usar uma variante em cache pode deixar essas datas inalteradas.

Para worktrees, a spec 00 recomenda compartilhar o cache definindo no ambiente do usuário (fora do repositório) `export CARGO_TARGET_DIR="$HOME/.cache/flux-cargo-target"`. Não fixe isso em `.cargo/config.toml` do projeto: mudar o caminho invalida o target existente e provoca rebuild completo. Os scripts usam `CARGO_TARGET_DIR` automaticamente.

## Limites

- Os scripts entendem o layout novo do Cargo (>= 1.100): `target/<perfil>/{build,incremental}` e `target/<triple>/<perfil>/{build,incremental}`. Não removem caches no layout antigo (`deps/`, `build/<pacote>-<hash>`) nem o cache global em `~/.cargo`; para o cache global vale `cache.auto-clean-frequency` do Cargo.
- A medição usa blocos alocados (`du`), então pode diferir do tamanho aparente dos arquivos. O teto padrão é 30 GB decimais, não GiB; a recomendação de simular começa em 25 GB decimais.
- O tamanho de `build/` e `incremental/` é reduzido mantendo as `N` gerações recentes por unidade/crate; entradas de perfis/triples diferentes só são podadas quando o mesmo perfil é analisado (`--profile` restringe).
- O padrão é `debug`; `release` só é tocado com `--profile release`. O script não garante preservar toda variante ativa nem eliminar rebuilds; `--keep` maior reduz o risco e ocupa mais disco.
- `build/` só é podado para `flux-{app,cli,client,daemon,protocol}` e `luna-*`; dependências e demais pacotes não são tocados. `incremental/` segue a política anterior por crate.
- Não rode `--apply` concorrente com builds; o script exige e mantém `flock` nos marcadores Cargo, mas não substitui parar builds manuais que não usem Cargo.
