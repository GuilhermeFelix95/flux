# Backup e restauração do perfil local

Scripts:

- `scripts/flux-backup.sh` — backup, verificação e restauração dos diretórios locais do Flux.
- `scripts/flux-backup-secret-service.sh` — pré-validação somente leitura do Secret Service
  (`org.freedesktop.secrets`), sem ler/gravar segredos e sem habilitar execução do cofre.
- `scripts/flux-backup-test.sh` — testes ponta a ponta em perfil descartável, incluindo D-Bus e
  chaveiro isolados.

## O que é copiado

O script usa a mesma resolução de caminhos do daemon (`directories`/XDG e
`flux_protocol::runtime_dir`):

| Diretório | Linux (padrão) | Conteúdo típico |
| --- | --- | --- |
| Config | `$XDG_CONFIG_HOME/flux` ou `~/.config/flux` | `config.toml`, `ui.json`, `plugins/`, `orchestrators/`, `themes/` |
| Data | `$XDG_DATA_HOME/flux` ou `~/.local/share/flux` | `flux.db` (+ `-wal`/`-shm`), `worktrees/`, `plugins-data/`, `official/` |
| State | `$XDG_STATE_HOME/flux` ou `~/.local/state/flux` | `scrollback/`, `attachments/`, `accounts/`, `accounts.json`, `logs/`, `provider_catalog.json` |

O runtime é **sempre excluído**, seguindo `flux_protocol::paths::runtime_dir`:
`$XDG_RUNTIME_DIR/flux` quando definido e absoluto; caso contrário
`$HOME/.local/share/flux/run`, **mesmo com `XDG_DATA_HOME` customizado**. Socket, lock e
temporários de credenciais (`run/creds`) não fazem parte do backup e não são restaurados.

Qualquer componente do caminho do runtime (inclusive `$XDG_RUNTIME_DIR`/`$HOME` no fallback) ou
o lock que seja symlink é recusado; durante o restore a mesma regra vale para o caminho de
runtime dentro das cópias preparadas, inclusive `data/run` restaurado, antes de qualquer
`chmod` ou abertura do lock.

O backup preserva conteúdo, permissões, timestamps, symlinks (como links, sem segui-los),
diretórios vazios e nomes com espaços/quebras de linha. Hardlinks são preservados pelo `cp -a`.
Arquivos especiais (sockets, FIFOs, dispositivos) fora do runtime fazem o backup falhar com o
caminho ofensor.

O destino é um diretório novo:

```text
<backup>/
├── manifest          # registros NUL: HEADER/ROOT/DIR/FILE/LINK/END, modo e SHA-256
├── info.txt          # metadados legíveis (data, raízes, runtime excluído)
├── config/           # conteúdo de <config>/flux (se existia)
├── data/             # conteúdo de <data>/flux (se existia)
└── state/            # conteúdo de <state>/flux (se existia)
```

O diretório de backup nasce com `0700`; `manifest` e `info.txt` com `0600`. As permissões
originais dos arquivos copiados são preservadas dentro dessa raiz privada. Um backup parcial
fica em diretório temporário oculto e só é publicado por `rename` ao final.

## O que não é copiado

- **Valores do cofre (Secret Service).** `vault_entries`/`vault_audit` estão no `flux.db`, mas os
  segredos ficam no chaveiro nativo do sistema, fora dos três diretórios. O backup não lê nem
  grava segredos e não é uma exportação do chaveiro. Na mesma máquina/usuário, os segredos
  continuam no chaveiro após restaurar os arquivos. Em outro chaveiro/máquina, as entradas
  restauradas podem ficar sem segredo correspondente; recadastre-as ou trate a remoção no Cofre.
- **Worktrees externas.** Worktrees em `<data>/flux/worktrees` entram no backup. Worktrees em
  `workspaces.worktrees_dir` customizado ou caminhos apontados para fora dos três diretórios não
  entram. Branches, commits e checkpoints em `refs/flux/checkpoints` vivem nos repositórios Git
  do usuário e precisam de backup próprio.
- **Configurações de provedores/contas fora do perfil Flux.** `state/flux/accounts` é copiado,
  mas diretórios de login das CLIs (`~/.config/claude`, `CODEX_HOME`, etc.) não.
- Binários/pacotes instalados, caches e arquivos temporários do runtime.
- Senhas/segredos do chaveiro do sistema (arquivos do keyring são gerenciados pelo SO).

### Inventariar worktrees externas

Com o daemon parado, consulte uma **cópia** do banco (ou o backup gerado) para não tocar no
banco real:

```bash
tmpdb="$(mktemp)"
cp -a /caminho/do/backup/data/flux.db "$tmpdb"
python3 - "$tmpdb" <<'PY'
import sqlite3, sys
con = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
for id_, name, path in con.execute(
    "SELECT id, name, path FROM workspaces WHERE is_worktree = 1 ORDER BY id"
):
    print(f"{id_}\t{name}\t{path}")
PY
rm -f -- "$tmpdb"
```

Confira também `[workspaces] worktrees_dir` em `config.toml`. Copie essas árvores e os
repositórios Git (incluindo `refs/flux/checkpoints`) por fora deste script se precisar
restaurá-las junto.

## Antes de começar: daemon parado

O script exige o lock exclusivo `flux-daemon.lock` no runtime. Ele recusa a operação se o lock
estiver ocupado e mantém o lock enquanto copia/verifica/restaura, impedindo que um daemon novo
suba durante o processo. Isso vale para o daemon de desenvolvimento e para o instalado, que usam
o mesmo socket/banco/lock.

```bash
flux daemon stop
flux daemon status          # deve responder "daemon parado"
pgrep -a flux-daemon || true
```

Se o daemon não parar (por exemplo, build antigo preso), encerre-o pelo PID mostrado antes de
continuar. O script não mata processos e não faz backup online.

## Backup

O destino deve ficar fora dos três diretórios do perfil e não pode existir:

```bash
scripts/flux-backup.sh profile          # mostra config/data/state/runtime resolvidos
scripts/flux-backup.sh backup /caminho/novo/backup-flux-2026-12-30
scripts/flux-backup.sh verify /caminho/novo/backup-flux-2026-12-30
```

`verify` pode rodar sem daemon; ele lê o manifesto, recalcula SHA-256 de todos os arquivos,
confere modos, symlinks, contagem de entradas, raízes ausentes/presentes e recusa entradas
inesperadas ou caminhos com `..`/absolutos.

Guarde o backup fora do perfil e, se sair da máquina, em mídia criptografada: o backup não é
criptografado pelo script. O manifesto detecta corrupção/adulteração acidental, mas não é uma
assinatura contra quem reescreva manifesto e arquivos juntos.

## Restauração

```bash
scripts/flux-backup.sh verify /caminho/novo/backup-flux-2026-12-30
scripts/flux-backup.sh restore /caminho/novo/backup-flux-2026-12-30
# opcional: escolher onde guardar o snapshot do estado atual
scripts/flux-backup.sh restore /caminho/novo/backup-flux-2026-12-30 \
  --safety-dir /caminho/novo/pre-restore-flux
```

A restauração:

1. adquire o lock do daemon (recusa com daemon ativo);
2. verifica o backup inteiro antes de alterar o perfil (falha de integridade deixa o perfil
   intacto);
3. cria um snapshot de segurança do perfil atual (`<pai-de-data>/flux-restore-safety-<UTC>`
   por padrão, ou `--safety-dir`), no mesmo formato verificável de backup;
4. copia cada raiz presente para um diretório temporário no mesmo sistema de arquivos, verifica
   a cópia contra o manifesto e só então troca os diretórios (`rename`);
5. remove as cópias antigas somente após a troca completa; em erro tenta reverter os `rename`s
   já feitos.

Raízes ausentes no backup removem o diretório correspondente atual (para reproduzir o estado
salvo). O runtime continua fora do snapshot: se o runtime estiver dentro de uma raiz restaurada
(ex.: `$HOME/.local/share/flux/run` no perfil padrão sem `XDG_RUNTIME_DIR`), a restauração
mantém um lock no caminho novo durante a troca e deixa o runtime recriado apenas com o lock;
socket/creds antigos não voltam. Um symlink em `data/run` (ou no lock) vindo do backup é
recusado antes de chmod/gravação, sem alterar o alvo do link nem o perfil atual.

Se uma execução for interrompida no meio da troca, procure por diretórios ocultos
`.flux-old.*`/`.flux-restore.*` nos pais de config/data/state e pelo snapshot de segurança
impresso pelo script; não apague nada até conferir.

## Testes em perfil descartável

```bash
scripts/flux-backup-test.sh
# ou com binário específico do daemon:
FLUX_DAEMON_BIN=/caminho/para/flux-daemon scripts/flux-backup-test.sh
```

O teste usa somente `mktemp -d` (no `TMPDIR` ou `/tmp`) e `dbus-run-session` com
`gnome-keyring-daemon`/HOME/XDG próprios. Não usa o HOME, XDG, sessão D-Bus, chaveiro ou banco
reais; ao final remove apenas o temporário criado por ele. Requer `bash`, `flock`, coreutils,
`python3`, `gdbus`, `dbus-run-session`, `gnome-keyring-daemon` e um `flux-daemon` compilado
(`target/debug/flux-daemon`, `target/release/flux-daemon` ou `FLUX_DAEMON_BIN`).

Cobre:

- resolução de perfil XDG e recusa de destino dentro do perfil/sobrescrita;
- recusa de backup e restore com o lock do daemon ocupado;
- backup/restauração de config/data/state, modos, executáveis, symlinks, diretório vazio e nome
  com quebra de linha; exclusão do runtime (inclusive socket no runtime padrão
  `$HOME/.local/share/flux/run`); recusa de symlink no runtime, no lock e em `data/run` restaurado
  antes de chmod/gravar;
- snapshot de segurança e remoção de raízes ausentes no backup;
- detecção de arquivo adulterado, arquivo extra, manifesto truncado e caminho `../` no manifesto;
- restauração recusada sem alterar o perfil e backup dentro do perfil recusado;
- pré-validação Secret Service: ausente ⇒ `indisponível`, disponível ⇒ `disponível`, bloqueado ⇒
  `bloqueado`;
- daemon real com `--ui-fd` em chaveiro isolado: `vault.status` disponível, cadastro de segredo
  fictício, persistência no chaveiro e do metadado após reinício, backup/restore preservando o
  metadado, `vault.delete` removendo o item do chaveiro, e `vault.status` bloqueado após
  `Lock`;
- `VAULT_EXECUTION_ENABLED = false` conferido no código, e tentativa de uso com política
  `authorized` retorna `denied` com auditoria `denied_exec_disabled` sem executar o comando
  (arquivo marcador não é criado).

## Secret Service e cofre sem habilitar executor

A execução de comandos do cofre permanece desligada (`VAULT_EXECUTION_ENABLED = false`). A
validação de armazenamento não muda isso, não edita a constante e não cria sandbox/executor.
Não habilite a execução apenas para validar o chaveiro.

Pré-validação somente leitura:

```bash
scripts/flux-backup-secret-service.sh
# secret_service=available collection=/org/freedesktop/secrets/collection/login
```

Códigos de saída: `0` disponível/desbloqueado, `1` bloqueado ou sem coleção default, `2`
indisponível/sem `gdbus`, `64` uso inválido. O helper consulta `ReadAlias default` e a
propriedade `Locked` da coleção; ele não abre sessão criptografada, não cria/desbloqueia
chaveiro e não lê segredos. O estado definitivo do backend é o que o daemon reporta em
`vault.status` (que exige sessão D-Bus criptografada DH + AES e coleção default desbloqueada) e
aparece no Cofre da UI como `Secret Service ativo`, `Cofre bloqueado`, `Cofre indisponível` ou
`Não suportado nesta plataforma`.

Para validar persistência com segurança, prefira o perfil descartável
(`scripts/flux-backup-test.sh`), que usa chaveiro e segredo fictícios. Em uma janela real:

1. mantenha `VAULT_EXECUTION_ENABLED = false` e não tente executar comando com credencial;
2. desbloqueie o chaveiro, abra a UI e confirme `Secret Service ativo` no Cofre;
3. use um segredo fictício em entrada descartável, reinicie o daemon e confirme que a UI/lista
   mantém a entrada;
4. bloqueie o chaveiro (ou rode em sessão sem Secret Service) e confirme `Cofre bloqueado` /
   `Cofre indisponível` e recusa fail-closed;
5. remova a entrada fictícia no Cofre;
6. confirme que `authorized` continua recusado: pelo socket compartilhado retorna
   `denied_unauthenticated`; pela UI autenticada, com execução desligada, retorna
   `denied_exec_disabled` e registra auditoria sem valor de segredo.

Após restaurar arquivos, valide o cofre explicitamente antes de confiar nele: o backup não
inclui valores do chaveiro.

## Limites conhecidos

- Implementado para Linux com XDG; macOS/Windows usam outros caminhos e backend de cofre e não
  são cobertos.
- Exige daemon parado cooperativamente (lock exclusivo); não faz snapshot SQLite online nem
  valida integridade SQL lógica (`PRAGMA quick_check`): copia `flux.db` e arquivos WAL/SHM como
  estão com o daemon parado. Faça `flux daemon stop` normal para checkpoint do WAL.
- Cópia integral, sem incremental, deduplicação, compressão ou criptografia; pode ocupar o
  tamanho do perfil (incluindo worktrees e anexos).
- Snapshot de segurança e restauração ocupam espaço temporário adicional; backups não são
  podados automaticamente.
- A troca das três raízes não é uma transação atômica única; há rollback em erro, mas queda de
  energia no meio pode exigir recuperação manual pelos diretórios ocultos/snapshot.
- O manifesto não é assinado; não protege contra ator que substitua manifesto e conteúdo.
- Symlinks são preservados como links; um destino absoluto apontando para fora do perfil não é
  copiado nem validado semanticamente. A exceção é o caminho do runtime/lock (e `data/run` no
  fallback), onde qualquer symlink é recusado.
- Worktrees externas, checkpoints Git, configurações de provedores fora do perfil e segredos do
  Secret Service não são incluídos.
- O restore recusa symlinks no caminho do runtime e no fallback `HOME/.local/share/flux/run`
  mesmo quando `XDG_RUNTIME_DIR` está definido na sessão atual; um `data/run` symlink legítimo
  como dado comum no perfil customizado não é suportado.
- `scripts/flux-backup-secret-service.sh` é apenas pré-validação D-Bus (não testa sessão
  criptografada nem valores); o teste do daemon depende de `dbus-run-session`,
  `gnome-keyring-daemon`, `gdbus` e binário compilado.
