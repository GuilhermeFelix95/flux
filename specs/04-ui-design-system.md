# 04 — Design System e Interface (UI)

## 1. Direção visual (aprovada: visual do herdr)

Referência apenas visual: app do [herdr](https://herdr.dev/). As funcionalidades são as das specs. Mockup: [flux.html](mockups/flux.html).

- Minimalista: nada secundário fica visível sem ser chamado (diff, checkpoints, arquivos, paleta).
- Painéis com borda de `1px` e raio `10px`, separados por `8px`; o painel focado muda só a cor da borda.
- Sem sombras, gradientes, labels em caixa alta ou barra superior. O topo da área central são as abas.
- Cor forte só para estado: âmbar (precisa de você), azul (foco e trabalhando), verde e vermelho (diff).

---

## 2. Tokens de cor

| Token | Dark (padrão) | Light | Uso |
| --- | --- | --- | --- |
| `--bg` | `#0E0F11` | `#FBFBFC` | Fundo único do app |
| `--raise` | `#1D1F24` | `#ECECF0` | Seleção, aba ativa, mensagem do usuário |
| `--hover` | `#17181C` | `#F2F2F5` | Hover |
| `--line` | `#262930` | `#DFE0E5` | Bordas e divisores |
| `--focus` | `#5876B8` | `#6D8FD8` | Borda do painel focado |
| `--fg` | `#D9DADE` | `#1C1D21` | Texto |
| `--mut` | `#7D808A` | `#686B74` | Metadados |
| `--acc` | `#7EA2E8` | `#2F5CB8` | Foco de teclado, trabalhando, ação primária |
| `--warn` | `#E3A857` | `#94600C` | Aguardando, modo autônomo |
| `--ok` | `#86C28B` | `#1F7A4C` | Concluído |
| `--bad` | `#E0787F` | `#B0363F` | Erro |
| `--add` / `--del` | `#17301F` / `#3A1D22` | `#DDF0E3` / `#F8E0E2` | Fundo de linhas do diff |

---

## 3. Tipografia

- UI: `Geist` (fallback `system-ui`), `13px`, pesos 400, 500 e 600.
- Terminal, código e diff: `Geist Mono` (fallback `monospace`), `12.5px`, line-height `1.6`.

---

## 4. Layout

```text
┌─────────────┬──────────────────────────────────────────────────────┐
│ Flux Comandos│ abas                                    Alterações 3 │
│ Inbox       │ ┌ agente [Chat|Terminal] ┐ ┌ terminal ─┐ ┌ drawer ─┐ │
│ Workspaces  │ │ turnos e tool calls    │ │ zsh       │ │ sob     │ │
│             │ │ aprovação inline       │ │           │ │ demanda │ │
│ Agentes     │ │ composer               │ │           │ │         │ │
├─────────────┴──────────────────────────────────────────────────────┤
│ status (26px): daemon, terminais, agentes, plugins                 │
└────────────────────────────────────────────────────────────────────┘
```

- Sidebar `232px`: `Inbox`, `Workspaces`, `Agentes` (ancorado embaixo).
- Dock: abas e splits livres. Cada painel de agente alterna `Chat` (ACP) e `Terminal`; o composer só existe no Chat.
- Drawer `340px` (`Ctrl+B`): `Alterações`, `Checkpoints`, `Arquivos`. Ao abrir, o split secundário se recolhe.
- Plugins abrem como abas (ex.: `Métricas`) e ocupam o dock.
- Modo de permissão (`Perguntar` / `Auto-editar` / `Autônomo`) e agente ficam no composer.
- Tema claro/escuro e demais comandos na paleta (`Ctrl+K`).

---

## 5. Arquitetura de componentização (`flux-app`)

Para facilitar manutenção, testes visuais e evolução do layout sem reescrever lógica de UI, o `flux-app` segue 5 camadas estritas (fluxo unidirecional de dependências: de baixo para cima):

| Camada | Pasta | Conteúdo | Regra de acoplamento |
| --- | --- | --- | --- |
| **1. Tokens** | `src/theme/` | Paletas Dark/Light, tipografia, raios e espaçamentos | Zero lógica de domínio |
| **2. Primitivas** | `src/primitives/` | `Dot`, `FlatButton`, `TabLink`, `Divider`, `Toast`, `Modal` | Apenas tokens de `theme/` |
| **3. Componentes** | `src/components/` | `ChatMessage`, `ToolRow`, `ApprovalBar`, `Composer`, `DiffLine`, `InboxRow`, `WorkspaceRow` | Recebem props imutáveis e emitem eventos tipados; zero RPC |
| **4. Blocos** | `src/blocks/` | `ChatBlock`, `TerminalBlock`, `DiffBlock`, `CheckpointsBlock`, `PluginUiBlock` | Compostos por `components/`; isolam renderização de cada tipo de conteúdo |
| **5. Shell** | `src/shell/` | `Navigation`, `Dock`, `Drawer`, `CommandPalette`, `StatusBar` | Permite trocar o layout sem tocar em `components/` nem `blocks/` |

A comunicação com o `flux-daemon` fica centralizada exclusivamente em `src/state/`, que transforma eventos RPC em snapshots imutáveis para os blocos.

### Mapeamento de componentes (`gpui-component`)

| Componente Flux | Primitivas `gpui-component` / GPUI | Responsabilidade |
| --- | --- | --- |
| `Navigation` | `List` virtualizada + seções colapsáveis | `Inbox` acionável + árvore de `Projects` / `Workspaces` |
| `Dock` | Dock / Tabs / Splits do `gpui-component` | Gerencia abas e splits livres de blocos `chat_acp`, `terminal`, `plugin_ui` e `plugin_tui` |
| `ChatBlock` | `Scroll`, `Markdown`, `ToolRow`, `ApprovalBar`, `Composer` | Stream de turnos ACP, tool calls recolhíveis, aprovação inline e envio de prompt |
| `TerminalBlock` | Canvas GPUI próprio lendo grid do `alacritty_terminal` | Renderização direta a 120 FPS, seleção/cópia e status `OSC 7501` discreto |
| `PluginUiBlock` | Renderizador recursivo de `UiNode` v1 | Converte árvore JSON do plugin em widgets nativos `gpui-component` |
| `DiffDrawer` | `Tabs`, `Diff`, `CodeEditor` (Tree-sitter), `List` | `Alterações`, `Checkpoints` e `Arquivos` (aberto sob demanda) |
| `CommandPalette` | Overlay modal + input de filtro + `List` | Comandos do núcleo e de plugins em busca fuzzy (`Ctrl+K`) |
| `StatusBar` | Flex bar ultrafina (`22px`, opcional por shell) | Status compacto do daemon e contagem/slots de plugins |

---

## 6. Estados obrigatórios

| Estado | Comportamento visual |
| --- | --- |
| **Vazio (sem projeto)** | Canvas central exibe estado vazio orientativo com título `"Nenhum projeto aberto"` e botão `"Adicionar repositório"`. |
| **Conectando / reconectando daemon** | Texto na Status Bar muda para `"Reconectando"` (âmbar); ações de envio ficam desabilitadas até `daemon.hello` responder. |
| **Agente trabalhando** | Indicador circular azul (`#7CA6F7`) no item da sidebar e no header do bloco; composer oferece botão `"Parar"`. |
| **Aguardando aprovação** | Badge âmbar (`#DFA248`) na aba e na sidebar; item no topo do `Inbox`; card inline no `ChatAcpBlock` com comando/diff e 3 ações claras. |
| **Erro de CLI / worktree** | Mensagem direta sem desculpas explicando causa e correção (ex.: `"CLI claude-agent-acp não encontrada no PATH. Configure em config.toml."`) + botão `"Tentar novamente"`. |
| **Crash de plugin** | Bloco exibe `"Plugin encerrado inesperadamente"`, link para log em `state/logs/plugin-<id>.log` e botão `"Reiniciar plugin"`. Demais blocos seguem intactos. |
| **Modo `Autônomo` ativo** | Seletor no composer recebe borda/texto âmbar e faixa sutil de 1 linha acima do composer: `"Modo autônomo: comandos executam sem aprovação."` |

---

## 7. Fluxos principais

1. **Resolver aprovação ACP**:
   - Agente solicita comando -> card aparece no `ChatAcpBlock` e item entra no `Inbox`.
   - Usuário clica no item do `Inbox` (foca bloco) e escolhe `Aprovar uma vez`, `Aprovar na sessão` ou `Recusar`.
   - Daemon responde `request_permission`, resolve o `InboxItem` e retoma ou cancela o turno.
2. **Abrir bloco de plugin (`Block SDK`)**:
   - Usuário aciona comando na paleta (`Ctrl+K`) ou clica na aba do plugin.
   - Daemon envia `block/open` ao plugin LPP -> plugin devolve `ui/update` com árvore `UiNode`.
   - Clique em botão/tabela dispara `block/action` e atualiza a árvore nativa sem recriar janela.
3. **Revisar e reverter checkpoint**:
   - Usuário abre `Checkpoints` no painel direito -> inspeciona turno -> clica em `Reverter turno` -> confirma -> daemon restaura árvore do checkpoint (criando backup antes).

---

## 8. Copywriting (PT-BR, voz ativa, sentence case)

| Elemento | Texto exato |
| --- | --- |
| Botão paleta | `Comandos` |
| Modos de permissão | `Perguntar` / `Auto-editar` / `Autônomo` |
| Seções sidebar | `Inbox` / `Workspaces` |
| Ação criar workspace | `Novo workspace` |
| Abas painel direito | `Alterações` / `Checkpoints` / `Arquivos` |
| Card aprovação ACP | `Aprovar uma vez` / `Aprovar na sessão` / `Recusar` |
| Status agente | `Ocioso` / `Trabalhando` / `Aguardando aprovação` / `Aguardando entrada` / `Concluído` / `Erro` |
| Ação checkpoint | `Reverter turno` |
| Ação envio / cancelar | `Enviar` / `Parar` |
| Recuperação de plugin | `Reiniciar plugin` |
| Tema | `Claro` / `Escuro` |
