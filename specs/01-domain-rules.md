# 01 — Regras de Domínio e Segurança

## 1. Entidades de domínio

| Entidade | Responsabilidade | Relacionamentos |
| --- | --- | --- |
| **`Project`** | Repositório Git ou diretório raiz cadastrado pelo usuário | Possui 1..N `Workspace` |
| **`Workspace`** | Contexto de trabalho isolado (branch atual **ou** Git worktree dedicada) | Pertence a 1 `Project`; possui 1..N `Block` e 0..N `AgentThread` |
| **`Block`** | Unidade de conteúdo no Dock: `chat_acp`, `terminal`, `diff`, `editor`, `plugin_ui`, `plugin_tui` | Pertence a 1 `Workspace` |
| **`AgentProvider`** | Definição de agente ACP/BYOS detectado ou customizado (`opencode`, `claude`, `codex`, `gemini`, custom) | Referenciado por `AgentThread` |
| **`AgentThread`** | Conversa estruturada ACP vinculada a um `Workspace` e a um `Block` (`chat_acp`) | Possui 0..N `AgentTurn` e modo de permissão próprio |
| **`AgentTurn`** | Turno único usuário -> agente, com tool calls, aprovação e snapshot opcional | Pertence a 1 `AgentThread`; referencia 0..1 `Checkpoint` |
| **`Checkpoint`** | Referência Git oculta do estado exato do diretório após (ou antes) de um turno | Associado a 1 `AgentTurn` e 1 `Workspace` |
| **`InboxItem`** | Evento acionável gerado quando um agente pede aprovação, pede input, termina ou falha | Vinculado a 1 `Workspace`, 1 `Block` e opcionalmente 1 `AgentTurn` |
| **`Plugin`** | Processo externo regido pelo LPP descoberto via `plugin.toml` | Registra comandos, blocos (`ui`/`tui`), status items e listeners |

---

## 2. Ciclo de vida do `flux-daemon`

1. **Auto-start**:
   - Quando `flux-app` ou `flux` tenta conectar ao endpoint IPC e recebe conexão recusada ou socket inexistente, inicia `flux-daemon` em processo destacado (detached da janela/TTY).
   - Aguarda readiness por polling com backoff curto (limite de 5s) e executa `daemon.hello` verificando `protocol_version`.
2. **Lock de instância única**:
   - O daemon mantém lock exclusivo (`runtime/flux-daemon.lock`). Se um socket órfão existir sem lock ativo, ele é removido antes do novo bind.
3. **Keep-alive e persistência**:
   - Fechar todas as janelas do `flux-app` **não** encerra o daemon; terminais (`alacritty_terminal` + PTY), threads ACP ativas e plugins continuam rodando.
   - `daemon.shutdown` encerra ordenadamente plugins, PTYs (SIGTERM -> timeout 3s -> SIGKILL), conexões ACP e realiza `wal_checkpoint` no SQLite.
4. **Re-attach instantâneo**:
   - Ao reabrir `flux-app`, o cliente chama `workspace.list` + `terminal.snapshot` para cada bloco terminal visível.
   - Como a instância `alacritty_terminal` vive dentro do daemon (emulação em camada única, sem nested tmux), o grid visível e o cursor são reconstruídos sem re-parsear escape sequences duas vezes.
5. **Reconexão**:
   - Se o cliente perder a conexão IPC inesperadamente, entra em estado visual `Reconectando ao daemon` e tenta reconectar com backoff exponencial (250ms -> 500ms -> 1s -> 2s, cap 5s).

---

### Atualização do aplicativo

- A origem são as releases publicadas em `GuilhermeFelix95/flux` (API do GitHub, sem autenticação), incluindo pré-releases. O app consulta ao abrir e quando o usuário pede.
- Só é instalável a release mais nova que a versão atual e com `.deb` amd64 e `.sha256` anexados ao próprio repositório. Versões antigas só podem ser baixadas: o banco só migra para frente.
- O pacote é conferido pelo SHA-256 da release (protege contra download corrompido, não contra conta comprometida; não há assinatura) e instalado com `pkexec apt-get install`.
- No reinício, o app fecha, um processo separado executa `flux daemon stop` e abre `/usr/bin/flux-app`. Agentes e terminais em execução são encerrados.

## 3. Regras de Git Worktrees e Checkpoints

### Execução de Git

- Todas as operações Git usam `git` CLI via `tokio::process::Command` com **vetor explícito de argumentos** (nunca `sh -c` ou concatenação de strings), preservando hooks do repositório, assinatura GPG/SSH e credential helpers do usuário.

### Worktrees (opcional por tarefa)

- Ao criar um `Workspace`, o usuário escolhe entre:
  - **Worktree isolada** *(padrão recomendado para execução paralela)*: cria branch `flux/<slug>` (ou nome informado) e worktree em `<data_dir>/worktrees/<project_id>/<slug>` (configurável em `config.toml`).
  - **Diretório atual**: usa o `root_path` do projeto diretamente na branch atual.
- Remoção de worktree:
  - Se houver arquivos modificados/untracked, exige confirmação explícita do usuário (`force = true`).
  - Por padrão, remove apenas o diretório da worktree e preserva a branch local até que o usuário confirme a exclusão.

### Checkpoints ocultos por turno

- Cada `AgentTurn` executável cria um snapshot imutável do estado do `Workspace` **sem tocar no `HEAD`, no índice (`staging`) ou no histórico de commits do usuário**:
  1. Cria um arquivo de índice temporário em `<runtime_dir>/tmp-index-<uuid>`.
  2. Define `GIT_INDEX_FILE=<tmp>` e executa `git read-tree HEAD` (quando `HEAD` existir) seguido de `git add -A`.
  3. Executa `git write-tree` -> obtém `<tree_sha>`.
  4. Executa `git commit-tree <tree_sha> -m "flux checkpoint <thread_id> turn <n>"` (sem parent ou com `HEAD` como referência auxiliar de leitura) -> obtém `<commit_sha>`.
  5. Grava a ref oculta: `refs/flux/checkpoints/<thread_id>/<turn_n>` via `git update-ref`.
  6. Remove o arquivo temporário `GIT_INDEX_FILE`.
- **Diff por turno**: `git diff <turn_n-1_ref> <turn_n_ref>` (ou contra `HEAD` no turno 1).
- **Reversão de turno**: aplica a árvore do checkpoint escolhido no working tree após confirmação do usuário, preservando um checkpoint de segurança antes da reversão para permitir desfazer o rollback.
- Sem thread ACP, os checkpoints manuais usam a thread `manual_<workspace_id>`.
- A reversão é recusada se fosse sobrescrever um arquivo ignorado pelo Git, que não entra no checkpoint de segurança.
- **Limpeza**: ao arquivar/excluir uma thread ou atingir retenção configurada (padrão: 50 checkpoints por thread / 30 dias), remove refs antigas com `git update-ref -d`.

---

## 4. Máquina de estados unificada de agentes

A mesma enumeração vale tanto para **Chat ACP** (`chat_acp`) quanto para **Terminais puros** (`terminal`).

```text
  idle ──► working ──► waiting_approval ──► working
              │               │
              ├──► waiting_input ──► working
              ├──► done ──► working
              └──► error ──► working (retry)
```

| Estado | Significado | Cor semântica | Gera `InboxItem`? |
| --- | --- | --- | --- |
| `idle` | Pronto ou sem tarefa em execução | Texto terciário | Não |
| `working` | Agente processando ou comando ativo no PTY | Acento (`#7CA6F7`) | Não |
| `waiting_approval` | Aguardando decisão de permissão ACP ou prompt OSC | Warning (`#DFA248`) | **Sim** (prioridade alta) |
| `waiting_input` | Agente pausou aguardando resposta do usuário | Warning (`#DFA248`) | **Sim** (prioridade média) |
| `done` | Turno/tarefa concluída | Success (`#52B780`) | **Sim** (prioridade baixa, se bloco não estiver focado) |
| `error` | Falha de subprocesso, protocolo ou CLI | Destructive (`#DF6B6B`) | **Sim** (prioridade alta) |

### Detecção de estado no Terminal puro (MVP)

Sem exigir hooks específicos no núcleo (hooks profundos ficam no plugin oficial `plugins/agent-cli-hooks`):

1. **`OSC 7501` (prioridade máxima)**: padrão estruturado estilo Rex reportando diretamente `idle`, `working`, `blocked` (mapeado para `waiting_input` ou `waiting_approval`), `done`, `error` e mensagem opcional.
2. **Notificações `OSC 9` / `OSC 777`**: converte notificações emitidas por CLIs (ex.: Claude Code, Codex) em `InboxItem` quando o bloco não está focado.
3. **Título `OSC 0` / `OSC 2`**: exibe título atualizado no header do bloco e pode ser lido por plugins para classificação extra.
4. **Heurística de atividade/inatividade do PTY (fallback)**: transição de burst de saída para silêncio prolongado (`idle_threshold_ms`, padrão `2500ms`) enquanto um processo filho está em foreground altera o indicador para `idle`/`done` conforme configuração do usuário.

### Regras do `InboxItem`

- Cada transição para `waiting_approval`, `waiting_input` ou `error` cria um item não lido (ou atualiza o item aberto do mesmo `block_id` para evitar duplicação).
- Aprovar/recusar o card ACP resolve automaticamente o `InboxItem` correspondente.
- Focar um bloco com item `done` marca o item como lido após `500ms`.
- Notificação nativa do SO (D-Bus/libnotify no Linux, UNUserNotificationCenter no macOS, Toast no Windows) dispara apenas quando a janela não está em foco.

### Atenção do assistente (conversas ACP)

- Pendências: aprovação ACP, pergunta, credenciais, worktree, cofre e conversa em `error`. Progresso e cancelamento **não** notificam. A conclusão de uma tarefa numa conversa do usuário (não de subagente, sem mensagem na fila) avisa com o Flux fora de foco, mas não vira pendência.
- Cada aviso toca um som do sistema quando nenhuma janela do Flux está em foco, inclusive junto do aviso flutuante. Notificação e som ligam por padrão e podem ser desligados separadamente em Configurações → Notificações; a interface informa a escolha em `ui.presence` (`notify`, `sound`).
- O `flux-daemon` é a fonte única: avalia a cada `1s` e envia a notificação nativa, com o app aberto ou fechado.
- Sem notificação nativa quando alguma janela do Flux está em foco ou exibe o aviso flutuante. No máximo uma a cada `5s`, agregando as novas.
- Textos nativos fixos, sem título, projeto, comando, caminho ou segredo.
- Ao desconectar o último app que cobria o usuário, pendências ainda abertas (exceto falhas) são notificadas de novo. Falhas anteriores à partida do daemon não notificam, só aparecem no app.
- Pendências que dependem de processo (tudo exceto falha) não sobrevivem ao reinício do daemon.
- Linux usa `notify-send`; macOS usa `osascript` (**não testado**); Windows não é suportado (o daemon depende de sockets Unix). O som usa `pw-play` ou `paplay` (Linux) e `afplay` (macOS, **não testado**). Sem a ferramenta, só o aviso no app. `FLUX_NOTIFY=off` desliga notificação e som (padrão nos comandos `cargo`, via `.cargo/config.toml`).

---

## 5. Fronteiras de segurança

### IPC Local (`flux-daemon`)

- **Linux / macOS**: Unix Domain Socket criado dentro do diretório de runtime do usuário (`0700`) com permissão **`0600`** aplicada antes de aceitar tráfego.
- **Windows**: Named Pipe com DACL restrita ao SID do usuário atual.
- Nenhuma porta TCP é aberta por padrão.

### Permissões de Agentes ACP

Cada `AgentThread` tem um modo explícito e visível no composer e na sidebar:

| Modo | Leitura de arquivos | Edição de arquivos | Execução de comandos / MCP |
| --- | --- | --- | --- |
| **`ask`** *(padrão)* | Permitida dentro do workspace | Pede aprovação | Pede aprovação |
| **`auto_edit`** | Permitida dentro do workspace | Automática dentro do workspace | Pede aprovação |
| **`autonomous`** | Permitida | Automática | Automática (banner de aviso sutil na UI) |

- Operações `fs/*` fora do diretório do `Workspace` pedem aprovação mesmo em `auto_edit`.
- Card de aprovação oferece sempre 3 ações claras: **`Aprovar uma vez`**, **`Aprovar na sessão`** (para aquele padrão/tool) e **`Recusar`**.
- Regras salvas como `Aprovar na sessão` vivem apenas naquela `AgentThread` e são limpas ao encerrar ou alterar modo.

### Plugins (LPP) — Modelo Neovim

- **Confiança total**: não há manifesto de bloqueio de capacidades. O usuário assume risco ao instalar/habilitar um plugin, exatamente como no Neovim.
- **Isolamento operacional (estabilidade, não sandbox)**:
  - Cada plugin roda em **processo separado**; panic, exceção ou vazamento de memória do plugin **não derruba** `flux-daemon` nem `flux-app`.
  - Requisições síncronas de UI (`block/render`) possuem timeout (padrão `5s`); se o plugin travar ou morrer, o bloco exibe estado `Erro no plugin` com ação **`Reiniciar plugin`**.
  - Máximo de 3 reinícios automáticos em backoff exponencial (1s, 3s, 10s); após isso marca o plugin como `crashed` e aguarda ação do usuário.

### Referências e instalação de plugins

- `$` no composer busca plugins do catálogo de **Seus plugins**, inclusive desativados; plugins da lista oficial não entram no resultado. A referência preserva nome, identificador e caminho, sem ativar o plugin.
- Referências enviadas permanecem no histórico mesmo após remoção; o agente recebe os dados da referência como texto legível. Se o caminho não existir no computador local, avisar antes do envio sem bloqueá-lo.
- Plugin instalado por URL GitHub entra desativado. O usuário decide ativá-lo. Conflitos de identificador não são sobrescritos. Atualização manual só ocorre com árvore local limpa; se necessário, reabrir blocos do plugin que estava rodando.

### Editor de arquivos no painel direito (regras de segurança e integridade)

- **Escopo de leitura e edição**: apenas arquivos de texto UTF-8 válidos, regulares e com tamanho menor ou igual a **512 KiB** (`524_288` bytes) são editáveis.
  - Arquivos binários (contendo byte NUL `0x00`), com UTF-8 inválido, maiores que `512 KiB`, pertencentes a outro usuário (`st_uid != euid`), cujo grupo original (`st_gid`) não possa ser preservado via `fchown`, somente leitura para o proprietário (`(mode & 0o200) == 0`), com múltiplos hardlinks (`st_nlink > 1`), bits especiais (`setuid`/`setgid`/`sticky`) ou atributos estendidos/ACLs no Linux (exceto `security.selinux`) ficam em modo somente leitura. Fora do Linux, a verificação de ACLs/xattrs falha fechado (bloqueando edição até implementação/validação nativa).
  - A leitura limita-se a `512 KiB + 1` byte (não carrega arquivos gigantes em memória).
- **Segurança de caminhos, metadados `.git` e symlinks**:
  - Validação estrita nos segmentos brutos separados por `/`: rejeita vazio, bytes NUL, barra invertida (`\`), barra inicial/final, segmentos vazios (`a//b`), `.` (`a/./b`), `..` (`a/../b`) e qualquer segmento `.git` (case-insensitive, protegendo config/hooks).
  - No daemon Unix/Linux (`#[cfg(unix)]`), a travessia a partir da raiz canonicalizada do workspace usa `openat` com `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC` para cada diretório pai e `O_NOFOLLOW | O_CLOEXEC` para o arquivo alvo. Qualquer symlink no caminho ou no arquivo final é rejeitado. Em plataformas não-Unix, o backend falha fechado (o `flux-daemon` inteiro já possui bloqueios Unix preexistentes: `UnixListener`, `signal::unix`, `PermissionsExt` e `AF_UNIX`).
  - `workspace.file_write` exige exclusivamente cliente UI autenticado via `--ui-fd` (`client.role == ClientRole::Ui`), recusando tanto `ClientRole::Mcp` quanto `ClientRole::Unknown`.
  - **Reabertura do app com daemon ativo**: não há arquivo de token nem socket extra (`ui.sock`) porque processos de agentes rodam sob o mesmo UID e poderiam ler/conectar neles. Ao reabrir com o daemon já ativo, o app reconecta sem privilégio de escrita (`ui_privileged = false`), mantém rascunhos em memória e oferece `Reiniciar daemon` (com confirmação explícita) para gerar um novo canal anônimo `--ui-fd`.
- **Escritas concorrentes, ordem de locks e detecção de modificação externa**:
  - Cada arquivo editável carregado recebe uma `version` (SHA-256 em hex dos bytes lidos).
  - **Ordem estrita de locks (DAG sem ciclos)**: `Daemon::file_write_lock` -> `Daemon::db`. `workspace.file_read` e `workspace.file_write` liberam `db` antes de I/O/`fsync`; `workspace.rollback` e `workspace.remove` adquirem `file_write_lock` antes de `db` para coordenar com escritas sem deadlock.
  - Antes de gravar uma atualização (`create_new = false`), o daemon lê o arquivo atual pelo `dirfd` pai fixado, confere dono/permissão/metadados e compara o SHA-256 atual com `expected_version`. Se divergir (alterado, removido, binário, UTF-8 inválido ou > 512 KiB), retorna conflito estruturado **sem sobrescrever o disco**.
  - A gravação cria um temporário único (`0o600`, `O_CREAT | O_EXCL | O_NOFOLLOW`), restaura os bits `0o777` exatos com `fchmod` (evitando redução silenciosa pelo `umask`), executa `fsync`, reconfere o SHA-256 e metadados imediatamente antes de `renameat` (se mudou durante o `fsync`, remove o temporário e retorna conflito) e substitui via `renameat` + `fsync` best-effort do diretório pai.
  - No modo **"Salvar como novo arquivo"** (`create_new = true`), o arquivo é criado com `O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC`; em falha de escrita, tenta remover o arquivo incompleto (`unlinkat`).
- **Limitações honestas de atomicidade e plataforma**:
  - O POSIX/Linux **não** oferece uma syscall atômica do tipo `rename_if_target_hash_equals`. Portanto, existe uma janela residual mínima (microssegundos) entre a última verificação de SHA-256 e o `renameat` se um **processo externo ao `flux-daemon`** alterar o mesmo arquivo exatamente nesse instante. Não há garantia absoluta contra TOCTOU externo.
  - No Linux, `flistxattr` bloqueia ACLs e xattrs não-SELinux antes de reescrever; fora do Linux (ex.: macOS), a verificação falha fechado até existir implementação nativa validada.
- **Rascunhos e fechamento**:
  - Rascunhos em memória são indexados por `(workspace_id, path)` e preservados ao alternar arquivo, projeto/workspace, desconectar do daemon ou fechar/reabrir o painel direito.
  - Remoção de workspace pela UI é recusada enquanto existirem rascunhos pendentes nele. Se o workspace for removido externamente, os rascunhos órfãos permanecem em memória com ações **Copiar**, **Exportar** e **Descartar**.
  - Em conflito, o rascunho permanece intacto em memória até o usuário escolher **Recarregar**, **Salvar como novo arquivo** (com sucesso) ou **Descartar**.
  - Leituras `file_read` obsoletas (com sequência anterior à última escrita ou leitura mais recente) são descartadas para não gerar falso conflito.
  - Se houver rascunho não salvo ou em conflito, fechar a janela do app exige confirmação com **Salvar**, **Descartar** ou **Cancelar**.
  - *Limitação GPUI 0.3.0*: `cx.on_app_quit` não permite cancelar um encerramento de aplicação já iniciado pelo sistema (ex.: `Cmd+Q` / Quit no Dock do macOS); apenas `window.on_window_should_close`, botão `Fechar janela` e `window.close` podem interromper o fechamento.

### Assistente global Flux e memória persistente (regras de domínio e segurança)

- **Assistente global opcional**: reutiliza integralmente o motor ACP e os perfis de orquestração (`<config_dir>/orchestrators/*.toml`) existentes, sem criar um segundo motor de chat nem workspace fictício. A thread vinculada é uma thread ACP real referenciada em `ui.json` (`assistant_thread_id`).
- **Memória persistente independente da conversa**:
  - Armazenada na tabela `memories` do SQLite (`flux.db`), sem vínculo com `agent_threads`: excluir ou trocar uma conversa não apaga a memória.
  - Escopos suportados:
    - `global`: `project_id IS NULL`.
    - `project`: exige `project_id` existente em `projects`; remover o projeto apaga suas memórias (`ON DELETE CASCADE`).
  - **Apenas contexto confirmado e acesso autenticado**: `memory.list`, `memory.create`, `memory.update` e `memory.delete` exigem conexão autenticada pela interface (`client.role == ClientRole::Ui`); `memory.event` é entregue apenas a clientes `ClientRole::Ui`. `memory.create` e `memory.update` exigem `confirmed = true` explícito. Clientes `Unknown` ou `Mcp` não podem consultar, receber eventos, criar, editar, excluir nem solicitar `include_memory = true`.
  - **Bloqueio conservador de segredos identificados**: antes de gravar (`create`/`update`), um detector determinístico bloqueia padrões comuns de credenciais (chaves privadas PEM, tokens GitHub/OpenAI/Anthropic/Google/AWS/Slack/GitLab, `Bearer`/`Basic` com múltiplos espaços, JWTs, URIs com credenciais e atribuições `key=val`/`key: val`/JSON/`ENV` terminando em nomes sensíveis como `secret`, `token`, `password`, `api_key`, `database_url`). A recusa informa apenas o tipo detectado, sem ecoar o valor nem gravar em logs.
  - **Limitação honesta**: o detector cobre apenas padrões conhecidos e não substitui revisão do usuário; a injeção de memória nos prompts é **opt-in** (desligada por padrão, enviada apenas pelo assistente global autenticado com a preferência ativa), limitada a `4000` caracteres, serializada em JSON escapado com instrução explícita de dados não autoritativos e **sem garantia de compactação universal ou recordação total** entre provedores.
  - **Escopo estrito no assistente global**: no assistente global `Flux`, apenas memórias `global` e de projetos **explicitamente mencionados via `#projeto`** entram no contexto — o workspace técnico onde a thread foi criada não é incluído implicitamente.
- **Menções `#` de projetos**:
  - O token armazena apenas `{ id, name }` (nunca `root_path`).
  - Selecionam exclusivamente projetos já cadastrados em `projects`.
  - Na expansão e no rótulo de título no daemon, `name` e `root_path` são revalidados contra o SQLite real (impedindo forjar nomes ou caminhos arbitrários). Projetos removidos permanecem legíveis no histórico com aviso de indisponibilidade.
- **Contrato genérico de orquestração**:
  - Os papéis e modelos são definidos pelo usuário nos perfis TOML existentes (`planner` + `roles` com `provider`, `model`, `effort`, `isolation`, `when`). Perfis sem `roles` ou sem papel de execução/revisão não impõem delegação obrigatória nem assumem papéis fixos.
### Cofre persistente de credenciais do Flux (regras de domínio e segurança)

- **Armazenamento seguro nativo (fail-closed)**:
  - **Linux**: integração direta com **Secret Service** (`org.freedesktop.secrets`) via D-Bus usando **sessão criptografada obrigatória** (DH + AES-128-CBC via `oo7::dbus::Service::encrypted()`). Nunca usa `Algorithm::Plain` nem fallback em arquivo (`oo7::file::Keyring`).
  - Se o serviço estiver ausente, sem coleção padrão (`default`), bloqueado (`Locked`), sem suporte a sessão criptografada ou exceder o timeout de `5s`, todas as operações de gravação/leitura **falham fechado** — sem disparar prompts modais bloqueantes no daemon e **sem gravar segredos em texto simples** em SQLite, `ui.json`, logs ou arquivos temporários.
  - **macOS (limite real)**: integração com Keychain (`security-framework`) **não implementada/validada** nesta entrega por ausência de runner/máquina macOS. Retorna estado `unsupported` (fail-closed).
  - **Windows (limite real)**: integração com Credential Manager/DPAPI **adiada** junto com Named Pipe (DACL) e ConPTY (`05-roadmap-mvp.md`). Retorna estado `unsupported` (fail-closed).
- **Apenas metadados no SQLite**:
  - `vault_entries` e `vault_audit` armazenam somente metadados de escopo, política, destino, template de comando (`{{nome}}`) e nomes de campos — **nunca** valores secretos (nem hash/cifra no banco) nem saída de comandos.
  - O detector determinístico (`memory::detect_secret`) bloqueia colagem acidental de segredos em `name`, `destination`, `command` e nomes de campos no cadastro.
- **Escopo aprovado no cadastro e fail-closed para uso automático no socket compartilhado**:
  - No cadastro (exclusivo de `ClientRole::Ui`), o usuário aprova explicitamente: `name`, `scope` (`global` ou `project` com `project_id` existente), `allowed_providers` (obrigatório e sem duplicatas para `ask` e `authorized`), `destination` (sem caracteres de controle), `command` (argv absoluto seguro sem shell/interpretador nem traversal, com marcadores `{{nome}}`), `fields` (rótulos validados `<= 120` chars sem controle) e `policy` (`ask` padrão, `authorized` ou `revoked`).
  - **Capacidades efetivamente habilitadas nesta base**:
    - Armazenamento seguro nativo no Linux (`org.freedesktop.secrets` via `oo7::dbus::Service::encrypted()`, DH + AES, fail-closed em bloqueio/ausência/timeout).
    - Cadastro, listagem de metadados (sem valores), revogação atômica, remoção rastreada (`vault.delete` mantém a linha se o chaveiro falhar ao apagar) e auditoria sanitizada exclusivos de `ClientRole::Ui` (`--ui-fd`).
  - **Capacidades desabilitadas (fail-closed) por segurança**:
    - **Uso automático via `daemon.sock` (`policy = authorized`)**: retorna `denied` (`denied_unauthenticated`), pois processos do mesmo UID podem conectar no socket compartilhado e ler variáveis de ambiente via `/proc/<pid>/environ`.
    - **Execução de comandos do cofre (`VAULT_EXECUTION_ENABLED = false`)**: tanto `acp.use_vault_credential` quanto `vault.resolve_approval(approved = true)` retornam `denied` (`denied_exec_disabled`) sem ler o segredo do chaveiro nem executar subprocessos. Uma blocklist de nomes não impede wrappers, symlinks para interpretadores, `setuid`/`setgid` nem TOCTOU entre validação e `execve`; reabilitação exige executor/sandbox imposto pelo SO.
    - **macOS e Windows**: backend retorna `unsupported` (fail-closed).
  - **Bloqueio de `project.remove` com credenciais no cofre**:
    - Enquanto um projeto possuir **qualquer** entrada em `vault_entries` (ou operação `create`/`delete`/`revoke` em andamento), `project.remove` é **recusado fail-closed** sem revogar nem apagar segredos — eliminando perda irreversível quando existem worktrees pendentes ou agentes ocupados.
    - A única exceção é a remoção confirmada na interface (`force` e `delete_credentials`, apenas cliente UI): as credenciais do projeto são apagadas antes (chaveiro e registro). Se o chaveiro falhar, o projeto **não** é removido; credenciais já apagadas antes da falha não voltam. Pela CLI ou pelo socket público a recusa continua.
  - **Remoção de projeto**: apaga somente o registro no Flux (workspaces, conversas, histórico e memórias, em cascata). Nenhum arquivo, pasta de worktree ou branch é apagado do disco. Sem `force`, worktrees ou agente trabalhando recusam a remoção; com `force`, agentes e terminais do projeto são encerrados e as worktrees apenas saem do registro.
    - Erros de SQL em `begin_project_removal` são propagados fail-closed (sem `filter_map(Result::ok)`).
  - **Ciclo de vida, drenagem D-Bus e rollback**:
    - `acp.cancel`, `acp.thread_delete`, `acp.task_cancel`, `Hub::close`, `workspace.remove`, desconexão de `--ui-fd` e `daemon.shutdown` cancelam aprovações e execuções ativas.
    - `cancel_all_and_wait` usa `tokio::sync::watch<usize>` (imune a *lost wakeup*) para drenar tanto execuções ativas quanto operações D-Bus em voo (`store_fields`, `delete_fields`, `status`) antes de `cleanup_stale_root`.
    - Mutações concorrentes na mesma entrada (`delete`/`revoke`/`update_policy`) são serializadas por `mutating_entries` e `mutating_in_project` sem segurar `state_lock` durante chamadas D-Bus.
    - Falha no rollback (`delete_fields`) após erro de `insert_entry` registra auditoria sanitizada `orphan_secret` e retorna erro explícito identificando o `entry_id` órfão.
    - A tool MCP `flux_use_vault_credential` **não é anunciada** em `tools/list` enquanto `VAULT_EXECUTION_ENABLED == false`.
    - Aprovações pendentes têm limite global (`16`) e por thread (`4`), preservam o `cwd` real (incluindo `worktree` validada dentro do diretório gerenciado) e validam `purpose` (`<= 300` chars, sem controle, sem padrão de segredo).
    - `validate_executable_on_disk` (defesa em profundidade) valida **também o alvo canônico** contra a lista defensiva (fecha symlink bypass para `/bin/sh`), abre com `O_NOFOLLOW | O_CLOEXEC`, inspeciona `fstat` no descritor aberto e rejeita `setuid`/`setgid` (`mode & 0o6000 != 0`), gravável por grupo/outros, workspace/`/tmp`/`/var/tmp`/`/dev/shm` e shebang (`#!`).
  - **Nota sobre `flux_request_credentials`**: o fluxo efêmero existente (sem persistência, digitado pelo usuário a cada pedido) continua operacional e separado do cofre persistente.
- **Auditoria sem valores**:
  - `vault_audit` registra cada operação (`created`, `policy_changed`, `revoked`, `deleted`, `secret_deleted`, `secret_delete_failed`, `auto_used`, `approval_requested`, `approval_approved`, `approval_rejected`, `completed`, `failed`, `cancelled`, `expired`, `denied_scope`, `denied_revoked`, `denied_backend`) com ator, `thread_id`, `project_id`, `provider_id` e motivo sanitizado curto — **nunca** valores nem saída de comando.
- **Credenciais efêmeras**: o fluxo existente `flux_request_credentials` permanece ativo e inalterado, compartilhando os mesmos utilitários privados de execução e zeramento.
