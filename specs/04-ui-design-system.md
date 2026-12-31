# 04 — Design System e Interface (UI)

## 1. Direção visual (aprovada: mockup v4)

Estilo do app [herdr](https://herdr.dev/), com identidade própria. Mockup: [flux-v4.html](mockups/flux-v4.html).

- Minimalista: nada secundário fica visível sem ser chamado (diff, checkpoints, arquivos, paleta).
- Ações são botões só com ícone, sempre com dica (tooltip) e nome acessível. Ícones em `24x24`, traço `1.6`.
- Painéis com borda de `1px` e raio `10px`, separados por `8px`; o painel focado muda só a cor da borda.
- Sem barra de status, barra superior, gradientes ou labels em caixa alta. Sombra só em camadas flutuantes.
- Cor forte só para estado: âmbar (precisa de você), azul (foco e trabalhando), verde (concluído, add) e vermelho (erro, del).
- **Fio de turnos** (assinatura do Flux): linha vertical no painel do agente com um nó por turno. Cada nó é um checkpoint; clicar mostra o resumo e as ações `Ver alterações` e `Voltar para antes deste turno` (com confirmação). O nó do turno pendente fica âmbar.

---

## 2. Tokens de cor

| Token | Dark AMOLED (padrão) | Light branco gelo | Uso |
| --- | --- | --- | --- |
| `--bg` | `#000000` | `#EEF3F8` | Fundo do app |
| `--pane` | `#000000` | `#FFFFFF` | Fundo dos painéis e popovers |
| `--raise` | `#14161B` | `#E3EAF3` | Seleção, aba ativa, composer |
| `--hover` | `#0C0D11` | `#E8EEF5` | Hover |
| `--line` | `#1C1F26` | `#D5DEEA` | Bordas e divisores |
| `--focus` | `#2F4F82` | `#8FB1EE` | Borda do painel focado |
| `--fg` | `#DFE3EA` | `#141A24` | Texto |
| `--mut` | `#868D9B` | `#566072` | Metadados e ícones |
| `--acc` | `#5B9BFF` | `#2563EB` | Cursor, foco de teclado, trabalhando, ação primária |
| `--warn` | `#F0AD4E` | `#8F5A06` | Aguardando, modo autônomo |
| `--ok` | `#6CC58B` | `#17734A` | Concluído |
| `--bad` | `#F07C84` | `#B4303C` | Erro |
| `--add` / `--del` | `#0C2416` / `#2B1014` | `#DCF1E4` / `#FAE0E2` | Fundo de linhas do diff |

---

## 3. Tipografia

- UI: `Geist` (fallback `system-ui`), `13px`, pesos 400, 500 e 600.
- Terminal, código e diff: `Geist Mono` (fallback `monospace`), `12.5px`, line-height `1.6`.

---

## Direção "Calma" (aprovada em 2026-12-30)

Mockup: [flux-v30-minimalista.html](mockups/flux-v30-minimalista.html). Substitui, onde conflitar, o layout abaixo.

- O cabeçalho tem os cartões de conversas e terminais (feixe animado enquanto trabalham); a sidebar os repete sob cada projeto.
- O painel direito não tem X: o mesmo botão abre e fecha. Encostado à direita, o cabeçalho dele recebe esse botão e os da janela.
- A barra lateral tem a entrada `Flux Bot · N esperando`, que abre o chat único, e sob ela um ramo de árvore por bot criado, que abre só a conversa dele (`Esc` volta). O cabeçalho do chat único é o do Flux Bot: mascote, um botão de ajustes e `Nova conversa`. O botão abre um painel só (360 px), com abas `Memória` e `Cofre` e, no rodapé, o interruptor dos logins do navegador; detalhes de uma credencial aparecem ao clicar nela. A conversa só do Flux Bot aparece apenas pelo `Abrir` de uma pergunta ou credencial pendente. No chat único, `#` marca o projeto, `@` chama um ou vários bots (sem `@`, vai ao Flux Bot; Enter completa um `@` incompleto), o modo de permissão vale para todos, e cada aprovação aparece acima do campo, uma por vez, e some ao ser respondida. O cabeçalho tem uma linha só: identidade à esquerda e ações com nome à direita (`Memória`, `Cofre`, `Liberar logins`, `Nova conversa`). `Nova conversa` mantém o bot, recomeça o contexto do agente e recolhe o histórico em `Ver conversas anteriores`.
- Bots criados têm um bichinho próprio entre dez (desenho vetorial em `blocks/pet.rs`), escolhido em `Novo bot` (último ramo da árvore) ou clicando nele na conversa; a escolha fica em `ui.json` (`bot_pets`). Parado, alterna entre de boa, sorrindo e dormindo; trabalhando, esperando você ou em erro, a expressão segue o estado. Movimento reduzido ou janela sem foco congelam a pose. É a exceção à regra de cor só para estado.
- Remover bot ou conversa: lixeira sobre o fim da linha no hover, sempre com confirmação. O Flux Bot não é removível.
- No chat com todos, o campo traz o seletor de modelo de quem vai receber (o primeiro `@`, senão o Flux Bot), e o cabeçalho, `Nova conversa` para todos os bots ociosos.
- Sob cada pasta, linhas de árvore ligam as conversas e terminais a ela.
- O marcador de branch sob a caixa de mensagem abre o seletor de ambiente ali mesmo; fecha com clique fora ou `Esc`. Escolher outra branch abre um novo card de conversa sob a mesma pasta; a worktree existe só por baixo e é removida pelo mesmo seletor.
- Botão principal é monocromático (`fg` sobre `pane`); `acc` indica só foco e trabalho em andamento.
- Componentes em `crates/flux-app/src/components/`; raios, medidas e cores em `theme.rs`.

---

## 4. Layout

```text
┌──────────────┬───────────────────────────────────────────────────────┐
│ Flux  ⌂ ⌕ ▯  │ abas + novo                          dividir  diff    │
│ workspaces   │ ┌ agente ───────────┐ ┌ terminal ──────┐ ┌ drawer ──┐ │
│ +            │ │ ○ turno (fio)     │ │ zsh            │ │ sob      │ │
│              │ │ ● turno pendente  │ │                │ │ demanda  │ │
│ agentes      │ │ composer          │ │                │ │          │ │
│ ●  tema conf │ └───────────────────┘ └────────────────┘ └──────────┘ │
└──────────────┴───────────────────────────────────────────────────────┘
```

- Sidebar `212px` por padrão (redimensionável entre `160px` e `420px`, persistida em `ui.json`), recolhível para `48px`: cabeçalho (marca Flux, alça de mover lado, recolher), workspaces, `Adicionar repositório`, agentes ancorados embaixo, rodapé com ponto do daemon, tema e configurações.
- Aba: ícone, título e estado. Fechar fica no cabeçalho do painel.
- Cada painel de agente alterna `Chat` (ACP) e `Terminal`; o composer (uma linha) só existe no Chat.
- Drawer `320px` (`Ctrl+B`): `Arquivos` e painéis de plugins. Ao abrir, o split secundário se recolhe.
- Plugins abrem como abas e ocupam o dock.
- No composer: anexar, agente, permissão (`Perguntar` / `Auto-editar` / `Autônomo`) e enviar. No `Autônomo`, borda e ícone âmbar.
- Erros aparecem em uma linha vermelha abaixo dos painéis; `Reconectando` aparece em âmbar no rodapé da sidebar.
- O anel de `Trabalhando` no app é estático, para não redesenhar a janela a cada quadro.

### Já implementado no `flux-app`

Tokens, sidebar redimensionável com persistência, abas, painéis de terminal, divisão, estados vazios, tema, nova aba focada em chat ACP por padrão, seletor unificado de provedor + modelo (com *context handoff* portátil na mesma thread, estilo T3 Code) e effort no composer, bordas suavizadas sem contornos coloridos fortes, chat com fio de turnos, aprovação, modo de permissão, `Parar`, diff do turno dentro da conversa (até 300 linhas), voltar antes de um turno e excluir conversa (as duas com confirmação).

Pendente: drawer, paleta, configurações, anexar contexto e alternar `Chat`/`Terminal` no mesmo agente. Botões de função ainda inexistente não aparecem.

---

## 5. Arquitetura de componentização (`flux-app`)

Para facilitar manutenção, testes visuais e evolução do layout sem reescrever lógica de UI, o `flux-app` segue 5 camadas estritas (fluxo unidirecional de dependências: de baixo para cima):

| Camada | Pasta | Conteúdo | Regra de acoplamento |
| --- | --- | --- | --- |
| **1. Tokens** | `src/theme/` | Paletas Dark/Light, tipografia, raios e espaçamentos | Zero lógica de domínio |
| **2. Primitivas** | `src/primitives/` | `Dot`, `FlatButton`, `TabLink`, `Divider`, `Toast`, `Modal` | Apenas tokens de `theme/` |
| **3. Componentes** | `src/components/` | `ChatMessage`, `ToolRow`, `ApprovalBar`, `Composer`, `DiffLine`, `InboxRow`, `WorkspaceRow` | Recebem props imutáveis e emitem eventos tipados; zero RPC |
| **4. Blocos** | `src/blocks/` | `ChatBlock`, `TerminalBlock`, `DiffBlock`, `CheckpointsBlock`, `PluginUiBlock` | Compostos por `components/`; isolam renderização de cada tipo de conteúdo |
| **5. Shell** | `src/shell/` | `Navigation`, `Dock`, `Drawer`, `CommandPalette` | Permite trocar o layout sem tocar em `components/` nem `blocks/` |

A comunicação com o `flux-daemon` fica centralizada exclusivamente em `src/state/`, que transforma eventos RPC em snapshots imutáveis para os blocos.

### Mapeamento de componentes (`gpui-component`)

| Componente Flux | Primitivas `gpui-component` / GPUI | Responsabilidade |
| --- | --- | --- |
| `Navigation` | `List` virtualizada + seções colapsáveis | `Inbox` acionável + árvore de `Projects` / `Workspaces` |
| `Dock` | Dock / Tabs / Splits do `gpui-component` | Gerencia abas e splits livres de blocos `chat_acp`, `terminal`, `plugin_ui` e `plugin_tui` |
| `ChatBlock` | `Scroll`, `Markdown`, `ToolRow`, `ApprovalBar`, `Composer` | Stream de turnos ACP, tool calls recolhíveis, aprovação inline e envio de prompt |
| `TerminalBlock` | Canvas GPUI próprio lendo grid do `alacritty_terminal` | Renderização direta a 120 FPS, seleção/cópia e status `OSC 7501` discreto |
| `PluginUiBlock` | Renderizador recursivo de `UiNode` v1 | Converte árvore JSON do plugin em widgets nativos `gpui-component` |
| `DiffDrawer` | `Tabs`, `Diff`, `CodeEditor` (Tree-sitter), `List` | `Arquivos` e painéis de plugins (aberto sob demanda) |
| `CommandPalette` | Overlay modal + input de filtro + `List` | Comandos do núcleo e de plugins em busca fuzzy (`Ctrl+K`) |

---

## 6. Estados obrigatórios

| Estado | Comportamento visual |
| --- | --- |
| **Vazio (sem projeto)** | Canvas central exibe estado vazio orientativo com título `"Nenhum projeto aberto"` e botão `"Adicionar repositório"`. |
| **Conectando / reconectando daemon** | Texto no rodapé da sidebar muda para `"Reconectando"` (âmbar); ações de envio ficam desabilitadas até `daemon.hello` responder. |
| **Agente trabalhando** | Indicador circular azul (`--acc`) no item da sidebar e no header do bloco; composer oferece botão `"Parar"`. |
| **Aguardando aprovação** | Badge âmbar (`--warn`) na aba e na sidebar; item no topo do `Inbox`; card inline no `ChatAcpBlock` com comando/diff e 3 ações claras. |
| **Erro de CLI / worktree** | Mensagem direta sem desculpas explicando causa e correção (ex.: `"CLI claude-agent-acp não encontrada no PATH. Configure em config.toml."`) + botão `"Tentar novamente"`. |
| **Crash de plugin** | Bloco exibe `"Plugin encerrado inesperadamente"`, link para log em `state/logs/plugin-<id>.log` e botão `"Reiniciar plugin"`. Demais blocos seguem intactos. |
| **Modo `Autônomo` ativo** | Composer com borda e ícone de permissão âmbar; placeholder `"Modo autônomo: nada pede aprovação"`. |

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
| Abas painel direito | `Arquivos` / Plugins |
| Card aprovação ACP | `Aprovar uma vez` / `Aprovar na sessão` / `Recusar` |
| Status agente | `Ocioso` / `Trabalhando` / `Aguardando aprovação` / `Aguardando entrada` / `Concluído` / `Erro` |
| Ação checkpoint | `Reverter turno` |
| Ação envio / cancelar | `Enviar` / `Parar` |
| Recuperação de plugin | `Reiniciar plugin` |
| Tema | `Alternar tema` (ícone sol/lua) |

---

## Plugins (LPP, Fatia 1)

Sem barra de status. Plugins aparecem em quatro lugares:

| Lugar | Conteúdo |
| --- | --- |
| Configurações → Plugins | Cartão com nome, versão, descrição, estado (`Ativo`, `Pronto`, `Erro`, `Desativado`), `Abrir`, reiniciar, interruptor de ativar/desativar e botão discreto de lixeira (`Remover plugin`, ícone Lucide `trash-2`) exibido apenas quando `removable == true` (com confirmação antes de excluir); plugins de caminhos externos exibem badge `Externo` sem lixeira; plugins oficiais aparecem no grupo próprio; botão de recarregar; vazio aponta `~/.config/flux/plugins/`. |
| Paleta (`Ctrl+K`) | Grupo **Plugins** com blocos e comandos dos plugins ativos. |
| Menu `+` | Blocos dos plugins ativos, abaixo das opções de conversa. |
| Abas | Bloco `ui` renderizado com componentes nativos; `tui` abre como terminal. |

Estados do bloco `ui`: `Carregando bloco do plugin…` e erro (``Plugin `<id>` encerrou inesperadamente``, motivo e `Reiniciar plugin`).

---

## Temas e painéis de plugins (aprovado)

Mockup: [flux-v5-plugins.html](mockups/flux-v5-plugins.html).

**Temas.** Configurações → Aparência mostra `Sistema`, `Escuro`, `Claro` e, abaixo, os temas dos plugins ativos, cada um com amostra das cores e o nome do plugin. A escolha persiste em `ui.json`. Desativar o plugin volta para `Sistema`.

**Painéis.** Posição padrão de blocos `ui`: **sidebar direita (`right`)**; demais posições (`left`, `bottom`, `tab`, `float`) só quando declaradas explicitamente no `plugin.toml` ou movidas pelo usuário.

| Regra | Comportamento |
| --- | --- |
| Vários na mesma posição | Uma única área, com abas de texto acima do painel. Cada bloco tem no máximo um painel aberto. Blocos `tui` abrem sempre em aba. |
| Direita (padrão) | A área é compartilhada com o Review (`Ctrl+B`), que vira uma das abas. |
| Tamanho | Arrastar a borda; de 180 px até 50% da janela; persiste em `ui.json`. |
| Mover | Botão no cabeçalho do painel troca a posição; a escolha do usuário vale sobre o `plugin.toml`. |
| Fechar | `×` no cabeçalho; reabre pela paleta ou pelo menu `+`. |
| Flutuante | 640×440 centralizado, fecha com `Esc`. |
| Janela estreita | Se o palco ficar abaixo de 360 px, os painéis laterais se recolhem. |

Textos: `Temas`, `do plugin <nome>`, `Mover painel`, `Esquerda`, `Direita`, `Baixo`, `Aba`, `Flutuante`, `Fechar painel`.

---

## Card de Atividade do Agente e Auto-Scroll (aprovado)

Mockup: [flux-v6-activity-card.html](mockups/flux-v6-activity-card.html).

- **Card de atividade por turno** (substitui a lista longa de tool calls abertas):
  - **Cabeçalho**: indicador circular (anel girando enquanto `Trabalhando`, círculo verde em `Concluído`, vermelho em erro) + contagem de ações (`N ações`) + duração (`12s`, `4m 12s`) + seta discreta.
  - **Faixa inferior (1 linha fixa, altura constante `44px`)**: ícone da ação (`>_`, arquivo, edição), descrição curta em 1 linha truncada e indicador (`spinner` em andamento / `✓` concluído / `×` erro). Cada nova ação desliza verticalmente nessa única linha sem aumentar a altura do card.
  - **Expansão sob demanda**: clicar no cabeçalho alterna entre a visão compacta (1 linha fixa) e o histórico rolável de todas as ações do turno.
- **Auto-scroll do chat**:
  - Acompanha automaticamente o final da conversa durante streaming de texto, pensamentos e novas ações.
  - Ao rolar manualmente para cima, pausa o auto-scroll e exibe o botão flutuante discreto `↓ Ir para o final` acima do composer; clicar nele ou voltar ao fundo reativa o auto-scroll.

---

## Nó livre `box` e `float` arrastável (Entrega 2 — Fatia A, aprovado)

Mockup: [flux-v7-box-float.html](mockups/flux-v7-box-float.html).

- **`float` livre e arrastável**:
  - Posição inicial definida por `anchor` (`top-right`, `top-left`, `bottom-right`, `bottom-left`, `center`) e `width`/`height` no `plugin.toml`.
  - Arrastar pelo cabeçalho do painel flutuante move o card livremente dentro da janela (clampado aos limites do viewport) e persiste a posição por `"<plugin>/<bloco>"` em `ui.json`.
  - Duplo clique no cabeçalho ou trocar de âncora reseta para a âncora padrão.
- **Nó `box` livre**: permite montar qualquer card, grade, chip ou widget nativo em GPUI (120 FPS) com tokens do tema ou cores `#RRGGBB`/`#RRGGBBAA`, sem WebView.
- **Imagem de fundo em temas de plugins**: camada `img` nativa acelerada por GPU (`ObjectFit::Cover`) atrás da interface com `background_opacity` configurável (padrão `0.22`), validada dentro da pasta do plugin.
- **Multi-painel no palco (1 a 4 janelas)**: o botão Split / `Ctrl+Shift+D` cicla `1 → 2 → 3 → 4 → 1` (1–2 lado a lado; 3–4 em grade 2×2), aceitando painéis de projetos/workspaces diferentes simultaneamente. Clicar em um painel foca-o; clicar em uma aba na barra superior substitui a aba do painel atualmente focado (ou apenas foca o painel se a aba já estiver visível). A sidebar direita (Review, diffs, arquivos e plugins) acompanha automaticamente o projeto do painel focado. Persiste em `ui.json` (`pane_count`, `pane_slots`).

## Slots substituíveis, drag-and-drop de regiões e kill-switch (Entrega 2 — Fatia B, aprovado)

Mockup: [flux-v8-slots.html](mockups/flux-v8-slots.html).

- **3 slots substituíveis por plugins (`UiNode`)**:
  - `sidebar`: barra lateral de projetos/workspaces e rodapé de utilitários.
  - `tabbar`: barra de abas + ações rápidas + controles de janela (`minimizar`, `maximizar`, `fechar` livres para o plugin via `app/action`).
  - `header`: cabeçalho contextual do painel ativo (provedor, workspace/branch, ações rápidas).
- **Marca Flux protegida pelo núcleo**:
  - O cabeçalho da marca (mascote + texto `Flux`) permanece renderizado pelo núcleo no topo da sidebar (seja à esquerda ou à direita), fora da árvore de `UiNode` do plugin.
- **Reposicionamento por drag-and-drop (docking de regiões)**:
  - Arrastar a barra/alça da `sidebar` para a borda oposta move a sidebar entre **esquerda** e **direita** (com drop-zone destacada durante o arraste).
  - Arrastar a `tabbar` entre a borda superior e inferior move a barra de abas entre **topo** e **base**.
  - Posições persistem em `ui.json` (`sidebar_side`: `"left" | "right"`, `tabbar_edge`: `"top" | "bottom"`).
- **Seletor de slots em Configurações → Aparência**:
  - Um seletor por slot (`Sidebar`, `Barra de abas`, `Cabeçalho`) listando `Padrão (Flux)` e os plugins habilitados que contribuem para aquele slot. Persiste em `ui.json` (`slots: { sidebar, tabbar, header }`).
- **Kill-switch de emergência (`Ctrl+Alt+Shift+R`)**:
  - Restaura instantaneamente os 3 slots para `Padrão (Flux)`, desativa os plugins de slot no daemon e exibe um toast no canto inferior com botão **Configurações → Plugins**.

## Reordenação de Painéis, Docking do Review e Arraste de Abas (aprovado)

Mockup: [flux-v9-panel-docking.html](mockups/flux-v9-panel-docking.html).

- **Reordenação de painéis (1–4)**:
  - Arrastar por qualquer área vazia do cabeçalho do painel (cursor `grab`, sem ícone extra) destaca o painel-alvo com borda/overlay azul (`Trocar posição`).
  - Ao soltar, troca as posições dos dois painéis e persiste `pane_slots` em `ui.json`.
- **Docking do Review (`right` | `left` | `bottom`)**:
  - Arrastar pela área vazia do cabeçalho do painel de Review (cursor `grab`, sem ícone extra) exibe drop-zones azuis nas bordas **Esquerda**, **Direita** e **Baixo**.
  - Ao soltar, move o Review para aquela borda. Lateral (`left`/`right`) mantém redimensionamento até 80% da largura; inferior (`bottom`) é redimensionável até 50% da altura da janela.
  - Persiste `review_place` e `review_height` em `ui.json`.
- **Arraste de abas para painéis**:
  - Arrastar uma aba da barra superior e soltar sobre qualquer painel troca a aba exibida naquele painel (ou foca o painel se ela já estiver visível).
- **Fechar painel individualmente (`×`)**:
  - Quando houver mais de 1 painel dividido (`pane_count > 1`), cada painel exibe um botão discreto `×` no canto direito do cabeçalho para fechar apenas aquele painel (reduzindo `pane_count` em 1 e mantendo a aba/conversa preservada na barra superior).
  - Quando restar apenas 1 painel (`pane_count == 1`), o `×` não aparece.
- **Ergonomia de arraste**:
  - Ativa somente com botão esquerdo pressionado após deslocamento mínimo de `6px` (evita arraste acidental ao clicar).
  - `Esc` cancela o arraste.

Textos: `Trocar posição`, `Mover Review para Esquerda`, `Mover Review para Direita`, `Mover Review para Baixo`, `Soltar aba neste painel`, `Fechar painel`.

---

## Itens de Status, Notificações e Atalhos de Plugins (Entrega 3, aprovado)

Mockup: [flux-v10-shortcuts-status-notify.html](mockups/flux-v10-shortcuts-status-notify.html).

- **Pílulas de status na barra de abas**:
  - Renderizadas no espaço livre à direita das abas (antes dos botões Split/Review). Zero barra extra na janela.
  - Altura `24px`, ponto colorido do tom (`neutral` / `info` / `success` / `warn` / `error`), texto truncado em 1 linha (`max-width: 180px`), tooltip completo no hover.
  - Clicável quando possui `command_id` (executa `plugin.command_exec`).
  - Limite visual de até `6` pílulas simultâneas.
- **Toasts de notificação (`notify/push`)**:
  - Posicionados no canto inferior direito (`right: 16px`, `bottom: 16px`), largura `320px`, até `3` empilhados.
  - Borda esquerda e ícone no tom do `level` (`info`, `success`, `warn`, `error`).
  - Auto-dismiss em `4s` (pausado no hover) com barra de progresso sutil e botão `×`.
- **Atalhos de plugins**:
  - Exibidos na Command Palette (`Ctrl+K`) alinhados à direita do comando (ex.: `Ctrl+Alt+P`, `Ctrl+Alt+G`).
  - Conflitos aparecem em badge amarelo no card do plugin em **Configurações → Plugins** (ex.: `Conflito de atalho: Ctrl+K (reservado pelo Flux)`).

Textos: `Conflito de atalho: <atalho> (reservado pelo Flux)`, `Conflito de atalho: <atalho> (em uso por <plugin>)`, `Dispensar notificação`.

---

## Seletor de Perguntas Interativo no Chat (`flux_ask_question`, aprovado)

Mockup: [flux-v11-ask-question.html](mockups/flux-v11-ask-question.html).

- **Card ancorado acima do composer**:
  - Mesma largura do composer, fundo elevado (`#0a0b0e` / `--pane`), borda `theme.acc` sutil e raio `10px`.
  - **Cabeçalho**: título `Pergunta 1 de N` + indicador de passo com pontos (`• •`, passo atual em azul `--acc`, concluídos em azul suave/verde, pendentes em `--line`).
  - **Pergunta**: texto em destaque (`13.5px`–`14px`, peso `600`, `--fg`).
  - **Opções numeradas (`1`, `2`, `3`...)**:
    - Badge numérica à esquerda + indicador de rádio (escolha única) ou checkbox (`multi_select: true`).
    - Pill `Recomendado` quando o texto da opção indicar recomendação (ex.: sufixo `(Recomendado)`).
    - Opção final fixa `Outro` com campo de texto livre embutido (foca automaticamente ao selecionar).
  - **Rodapé**: `Cancelar (Esc)` à esquerda; `Voltar` (a partir da pergunta 2) e `Próxima` / `Enviar respostas (Enter)` à direita.
- **Atalhos de teclado**:
  - `↑` / `↓`: navega entre as opções (destaca foco).
  - `1`–`9`: seleciona diretamente a opção correspondente (ou alterna no modo `multi_select`).
  - `Enter`: avança para a próxima pergunta ou envia respostas na última pergunta.
  - `Esc`: cancela a solicitação de perguntas.
- **Estados e após envio**:
  - **Aguardando resposta**: card aberto acima do composer; input do composer fica momentaneamente bloqueado/dimado enquanto o usuário responde.
  - **Respondido**: o card acima do composer fecha e fica registrado um **card de resumo compacto das respostas escolhidas** na timeline da conversa exibindo `Fecha em 5s` até `Fecha em 1s`, desaparecendo automaticamente após 5 segundos (mantendo o histórico preservado).
  - **Cancelado**: o card fecha e registra um aviso discreto (`Perguntas canceladas`) na timeline.

Textos: `Pergunta <x> de <N>`, `Recomendado`, `Outro`, `Digite sua resposta…`, `Cancelar (Esc)`, `Voltar`, `Próxima`, `Enviar respostas (Enter)`, `Respostas enviadas`, `Perguntas canceladas`.

---

## Orquestração, Subagentes e Autocomplete `@modelo` (PR 3, aprovado)

Mockup: [flux-v12-orchestration.html](mockups/flux-v12-orchestration.html).

- **Autocomplete `@` unificado no composer**:
  - Acionado ao digitar `@` em qualquer posição do composer (não apenas no início).
  - Ao digitar `@` sem texto de filtro, lista **primeiro todos os comandos oficiais do Flux** antes de modelos e demais comandos/skills. Com texto de filtro, mantém a busca e ordenação atual.
  - Popover flutuante acima do composer com busca/filtro em tempo real organizado em 3 grupos:
    1. **Modelos**: filtrados por provedor ou nome do modelo ao digitar `@antigravity`, `@claude`, `@codex`, `@gemini`, etc., exibindo provedor, nome real do modelo e pills de `effort`/`thought_level` disponíveis. Selecionar um modelo insere `@<provedor>/<modelo> ` no composer.
    2. **Comandos**: comandos nativos do Flux (`@plugin-flux`) e comandos ACP anunciados pelo agente.
    3. **Skills**: skills locais/workspace descobertas via `acp.skills`.
  - Navegação por teclado (`↑` / `↓`), confirmação (`Enter` / `Tab` / clique) e fechamento (`Esc`).
  - O popover abre para o token `@` que termina **no cursor**, em qualquer ponto do texto (inclusive nos campos do mini-prompt `@flux-orchestration`, ex.: `Planejador: @`); a escolha substitui só esse token e preserva o restante.
  - `↑`/`↓`/`Tab`/`Esc` são capturadas como ações do campo de texto (`MoveUp`, `MoveDown`, `IndentInline`, `Escape`), não como eventos de tecla.
- **Cards de subagentes na timeline**:
  - Renderizados dentro do turno do orquestrador sempre que houver eventos `subagent_started` / `subagent_updated` / `subagent_completed`.
  - **Cabeçalho compacto**: ícone do provedor filho + título/papel (ex.: `Executor`, `Revisor`) + pill do modelo/effort (ex.: `Gemini Helium · Medium`) + badge `worktree` (quando `isolation: "worktree"`) + estado (`Trabalhando` / `Concluído` / `Erro` / `Cancelado`) + duração (`6s`, `18s`) + botão `Cancelar` enquanto rodando.
  - **Faixa de 1 linha ao vivo**: exibe a última ação do subagente sem inflar a altura do card. Clicar no card expande o resumo completo (`summary`) devolvido ao orquestrador (ou a mensagem de erro/cancelamento).
- **Estados visuais**:
  - **Trabalhando**: indicador azul (`#3b82f6`), faixa ao vivo atualizada por `subagent_updated`, botão `Cancelar` habilitado.
  - **Concluído**: indicador verde (`#22c55e`), resumo recolhido por padrão e expansível ao clique.
  - **Erro**: indicador vermelho (`#ef4444`), motivo visível ao expandir.
  - **Cancelado**: indicador âmbar/neutro (`#f59e0b` / `#7b8090`), rótulo `Cancelado`.

Textos: `Modelos`, `Comandos`, `Skills`, `worktree`, `Trabalhando`, `Concluído`, `Erro`, `Cancelado`, `Cancelar`, `Ver resumo`, `Ocultar resumo`.

---

## Sistema de Animações Premium (Motion System, aprovado)

Mockup: [flux-v13-motion.html](mockups/flux-v13-motion.html).

- **Princípios**:
  - 100% GPUI nativo: `0%` CPU em idle; animações rodam apenas durante a janela da transição.
  - Duração unificada de **`500ms (0.5s)`** (`motion::DURATION_MS`) com curva única `ease_out_expo` (sem bounce, sem toggle em Configurações).
  - Abertura **e** fechamento/recolhimento animados em todos os painéis e overlays (com timer de `500ms` e contador de geração para cancelar fechamento se o usuário reabrir no meio).
  - Nenhuma animação bloqueia clique, foco ou entrada de teclado.

- **Catálogo de transições (`crates/flux-app/src/motion.rs`)**:

| Superfície | Duração | Curva | Comportamento |
| --- | --- | --- | --- |
| **Envio de mensagem do usuário no chat** | `500ms` | `ease_out_expo` | O balão recém-enviado desliza suavemente de baixo para cima (`+18px → 0px`) com fade-in (`0.0 → 1.0`). O bloco de resposta/atividade recém-iniciado entra com `+10px → 0px` + fade. Disparado apenas para o turno recém-enviado; nunca re-anima histórico antigo. |
| **Sidebar esquerda (expandir / recolher)** | `500ms` | `ease_out_expo` | Largura interpola suavemente entre `48px` e `sidebar_width` (sem animação durante resize manual), com fade suave nos rótulos dos workspaces/marca ao expandir. |
| **Sidebar direita / Review (`Left` / `Right` / `Bottom`)** | `500ms` | `ease_out_expo` | Ao abrir e ao fechar/recolher, anima largura (`0 ↔ review_width`, ou altura `0 ↔ review_height` quando `Bottom`) + opacidade (sem animação durante resize manual). |
| **Configurações** | `500ms` | `ease_out_expo` | Ao abrir: `opacity(delta)` + `mt(14px → 0px)`. Ao fechar: **imediato**, sem animação nem timer (exceção à regra de fechamento animado, para o chat voltar na hora). |
| **Uso / Quotas e Menu `+`** | `500ms` | `ease_out_expo` | Ao abrir: micro-slide (`10px`/`8px → 0px`) + fade-in. Ao fechar: micro-slide reverso + fade-out antes de desmontar. Em Uso / Quotas o fechamento dura `150ms` (`motion::CLOSE_MS`), o fundo escurecido some junto e já não bloqueia cliques. |
| **Command Palette (`Ctrl+K`)** | `500ms` | `ease_out_expo` | Ao abrir: `opacity(delta)` + `mt(14px → 0px)`. Ao fechar: `opacity(1 - delta)` + `mt(0px → 14px)` antes de desmontar. |
| **Demais popovers e overlays** | `500ms` | `ease_out_expo` | Popover `@`, seletor de modelo/provedor, seletor de permissões (escudo), card do Seletor de Perguntas (`flux_ask_question`), cards de subagentes, Modal de Worktree e Toasts (`notify/push`) usam `motion::DURATION_MS` com slide suave + fade. |

---

## Orquestradores Customizados (@flux-orchestration, aprovado)

Mockup: [flux-v14-custom-orchestrators.html](mockups/flux-v14-custom-orchestrators.html).

- **Autocomplete `@` → `@flux-orchestration`**:
  - Aparece no grupo **Comandos** junto de `@plugin-flux`.
  - Ao aceitar, insere o mini-prompt multi-linha no composer com o cursor pronto para o usuário completar o nome e os modelos de cada papel usando `@` e seus `effort`.
- **Seção `FLUX ORCHESTRATION` no topo do seletor do composer (`MODEL_POPOVER`)**:
  - Listados acima dos provedores individuais (`Antigravity`, `Claude Code`, `Codex`).
  - Cada item exibe o **nome do orquestrador**, check azul quando ativo e um subtítulo hierarquizado em uma linha com o planejador e os papéis (ex.: `Neon · med → Helium · med, Sonnet · med`).
  - O composer permanece limpo, sem banner acima: apenas o chip do rodapé exibe o orquestrador ativo (ex.: `Flux Orchestration / Time Dev Principal ▾`), e abrir o popover do seletor mostra a seção **FLUX ORCHESTRATION** no topo com cada papel bem hierarquizado. A seleção persiste na thread e após reiniciar.
  - A lista é relida (`orchestrator.list`) a cada abertura do seletor, para incluir perfis criados pelo agente.
- **Configurações → Provedores → Orquestradores salvos**:
  - Cards limpos e espaçados listando cada orquestrador salvo com seus papéis (`planner` + `roles` com modelo, pill discreta de `effort` e badge `worktree` quando aplicável).
  - Botão ícone **Recarregar** (aciona `orchestrator.reload`) e lixeira discreta **Excluir** com confirmação inline (`Confirmar` / `Cancelar`, aciona `orchestrator.delete`).

Textos: `Orquestradores`, `Planejador`, `Orquestradores salvos`, `Recarregar`, `Excluir`, `Confirmar`, `Cancelar`, `Provedores`, `worktree`.

## Sidebar: novo projeto e chips no composer (mockup `flux-v15-sidebar-chips.html`, aprovado)

- **Sidebar**: linha `+ Novo projeto` fixa no topo (fora da área rolável), rótulo `PROJETOS` e, abaixo, a lista rolável. Sem fundo, borda ou linha separando o `+` dos projetos. Recolhida (48 px): só o ícone `+` no topo. Renomear não muda.
- **Chips** (tokens inline do `TextareaState`), no campo e na mensagem enviada:
  - Skills e comandos (do Flux e do agente): cor `skill` (`#c47fd9` escuro, `#8a3fa6` claro), ícone de cubo, sem o `@`.
  - Modelos `@<provedor>/<modelo>`: cor `acc`, ícone do provedor, sem o `@`.
  - Fundo translúcido (13%), raio 6 px. O texto enviado ao agente continua `@nome`.
  - A escolha no seletor insere um espaço depois do chip; Backspace apaga o chip inteiro.

## Remover projeto (mockup `flux-v26-remover-projeto.html`, aprovado)

- **Lixeira**: na linha principal do projeto, visível só no hover, à esquerda do ícone de nova worktree. Tooltip `Remover projeto do Flux`. Não aparece na sidebar recolhida nem nas linhas de worktree.
- **Confirmação** (440 px): título `Remover “<nome>” do Flux?`; botões `Cancelar` e `Remover do Flux` (destrutivo). Textos, na ordem, os condicionais só quando há o que avisar:
  1. `Conversas, histórico e memórias deste projeto serão apagados. Não há como desfazer.`
  2. (aviso) `Em execução e serão encerrados: N agente(s) e M terminal(is).`
  3. (perigo) `N credencial(is) do Cofre serão apagadas, inclusive do chaveiro do sistema.`
  4. `N worktree(s) continuam no disco, com suas branches, mas saem do Flux:` + caminhos (mono, rolável).
  5. `Nenhum arquivo do projeto é apagado do computador.`
- **Rascunho não salvo**: modal `Há arquivos não salvos` / `Salve ou descarte os rascunhos deste projeto antes de removê-lo.` com o único botão `Entendi`.
- Erro do daemon (ex.: falha no chaveiro) aparece no aviso de erro padrão e o projeto permanece.

## Card flutuante de orquestração (mockup `flux-v16-floating-subagents.html`, aprovado)

Substitui os **Cards de subagentes na timeline** (seção PR 3).

- Só existe enquanto há subagentes daquela conversa.
- **Expandido**: ocupa uma coluna lateral direita (`flex_none()`, `332 px` com `pt_4 pr_4`), empurrando a área da conversa suavemente para a esquerda em `500 ms` (`0 ↔ 332 px` + opacidade, `ease_out_expo`), sem sobrepor o texto mesmo em janelas menores.
- **Cabeçalho**: mascote oficial do Flux (`brand/flux-icon.png`, `24 px` em moldura `28 px`), título `Orquestração` com o nome do perfil em destaque suave (`· <perfil>`), subtítulo enxuto de status (`N de M concluído` / `Concluído · <tempo>` / `N falha(s) · feche quando quiser`), barra de progresso (concluídos / total delegado até o momento), botão minimizar.
- **Linha por subagente**: anel `28 px` com ícone do provedor (gira enquanto trabalha), papel completo sem badge longo inline, última ação ao vivo, tempo; check/X e `Cancelar` ao passar o mouse. Os detalhes completos (`<provedor>/<modelo> · <effort>` e `worktree` se aplicável) aparecem no tooltip da linha.
- **Conector de energia**: trilha vertical de `2 px × 18 px` centralizada na coluna dos ícones (`28 px`) entre o cabeçalho (Planejador/Flux) e o 1º subagente e entre subagentes consecutivos. Enquanto o destino está `Working`, exibe feixe luminoso animado descendo continuamente (`1000 ms`, `60 fps`); `Completed` usa verde estático; `Failed`/`Cancelled` usa vermelho estático (0% CPU em idle).
- **Sucesso**: barra verde, subtítulo `Concluído · <tempo>`; some 3 s depois de todos concluírem **e** o orquestrador terminar a resposta (assim não pisca entre o executor e o revisor).
- Só há linha para tarefa já delegada; papéis ainda não chamados não aparecem.
- **Falha ou cancelamento**: permanece, com o erro na linha e botão `Fechar`.
- **Minimizado**: pílula `N de M · <tempo>` flutuando no canto superior direito (`absolute top_3 right_4`), sem empurrar o chat; clicar reabre.
- Entrada e saída em 500 ms (`ease_out_expo`). Sem histórico na timeline.
- Clicar no nó ou na linha de um subagente abre a conversa dele (`Clique para abrir a conversa do subagente`); `Cancelar` não abre.
- Na seção `Atenção e tarefas vinculadas` do assistente, o texto da linha abre a conversa; subagentes `Concluído`/`Cancelado` da conversa do assistente continuam listados depois dos pendentes, sem contar no indicador de atenção.
- Aviso de sessão não retomada (`notice`): linha de texto em `theme.mut_` na conversa.

- A escolha do orquestrador por conversa é gravada em `ui.json` (`thread_orchestrators`) e volta ao reabrir o app; some ao apagar a conversa ou o perfil.
- **Delegação obrigatória** (contrato enviado ao planejador): pedidos que criam, alteram ou apagam arquivos vão para o papel de implementação e depois para os de revisão via `flux_delegate_task`; perguntas são respondidas direto. É instrução ao modelo, não bloqueio técnico.
- **Falha ao carregar modelos** (Antigravity): o chat mostra `O Antigravity não conseguiu carregar a lista de modelos (falha de conexão com o Google). Envie a mensagem de novo.`

## Prints Colados e Anexos no Chat (PR 3, aprovado)

Mockup: [flux-v17-attachments.html](mockups/flux-v17-attachments.html).

- **Colar print (`Ctrl+V`)**:
  - Detecta imagem na área de transferência, salva em `<state_dir>/attachments/` e numera sequencialmente a partir de `1` a cada nova mensagem (`Imagem 1`, `Imagem 2`, `Imagem 3`).
  - Insere um **chip clicável inline** `Imagem N` na posição exata do cursor no composer (mesmo estilo limpo dos chips de modelo/skill, em tom neutro/ciano suave com mini ícone de imagem).
  - Apagar o chip com Backspace remove só o chip; clicar no `×` da miniatura remove o anexo e o chip correspondente.
- **Tira de pré-visualização acima do composer**:
  - **Imagens**: miniaturas `56×56px` arredondadas (`radius: 8px`), legenda discreta `Imagem 1` na base e botão `×` no canto superior direito no hover. Clicar na miniatura ou no chip inline abre preview ampliado (lightbox) com `Esc` para fechar.
  - **Documentos/Arquivos**: cards compactos (`h: 56px`, `max-w: 180px`) com ícone de arquivo, nome truncado, extensão/tamanho (`specs.pdf · 240 KB`) e `×` no hover.
- **Botão de anexo + Arrastar e soltar**:
  - Botão discreto de clipe (`paperclip`) no rodapé do composer abre o seletor de arquivos do sistema (múltipla seleção: imagens e documentos).
  - Arrastar arquivos do gerenciador de arquivos sobre a conversa exibe overlay suave (`Solte para anexar à conversa`) com borda azul tracejada e anexa ao soltar.
- **Na mensagem enviada (timeline)**:
  - Miniaturas das imagens e chips de documentos aparecem compactos no topo do balão do usuário; os chips `Imagem 1`, `Imagem 2` aparecem destacados inline no texto.

## Barra de Abas Rolável, Renomeação Inline, Chat Limpo e Preview de Orquestração (PR 1, aprovado)

Mockup: [flux-v18-tabbar-orch-preview.html](mockups/flux-v18-tabbar-orch-preview.html).

- **Detalhes do Orquestrador no seletor (`MODEL_POPOVER`)**:
  - Ao focar/clicar um perfil em `FLUX ORCHESTRATION` na coluna esquerda, a coluna direita do popover exibe o resumo estruturado daquele perfil em vez da lista de modelos avulsos:
    - Cabeçalho com nome do perfil, descrição curta e badge `Ativo` (ou botão `Ativar perfil`).
    - Seção **Planejador** (ícone do provedor + modelo + `effort`).
    - Seção **Papéis delegados** (cada papel com nome, ícone do provedor, modelo, `effort`, badge `worktree` se aplicável e resumo curto do `when`).
  - Clicar em um provedor individual (`Antigravity`, `Claude Code`, `Codex`) alterna a coluna direita para a lista de modelos e seletor de `Effort`.
- **Tabelas Markdown do chat** (prévia aprovada em 27/12/2026): cada tabela mais larga que a área disponível mantém uma barra horizontal fina, visível e arrastável sob ela. Shift + roda e gesto horizontal movem só a tabela. A roda simples rola a conversa. Sem excesso de largura, ocultar a barra. Recalcular ao redimensionar o chat ou abrir o Navegador. Preservar formatação, links, seleção e cópia do conteúdo da tabela.

- **Barra de abas (`tabbar`)**:
  - Na janela restaurada, arrastar com o botão esquerdo em qualquer espaço vazio da barra padrão move a janela pelo sistema. Reservar uma faixa mínima mesmo com muitas abas. Manter a alça de reposicionamento, o arraste das abas, o duplo clique para renomear e os botões com seus gestos próprios.
  - **Scroll horizontal** na lista de abas (`overflow_x_scroll()`) para suportar 10+ abas sem espremer nem perder acesso.
  - **Botão `+` (Nova aba) sempre fixo** imediatamente à direita da faixa rolável de abas (fora do container de scroll, nunca some).
  - **Setas `‹` `›`** (tooltips `Abas anteriores` / `Próximas abas`) nas pontas da faixa, só quando as abas não cabem; cada clique rola `200 px`; a seta já no limite fica esmaecida (30%).
  - A aba que recebe o foco é rolada para dentro da área visível.
- **Provedores e Contas:** linhas com altura fixa de `44 px`; o status (`Instalada` / `Conta adicional` / `Não encontrada`) fica sempre na borda direita, e o `×` de remover conta vem antes dele.
  - **Renomear aba por duplo clique**: duplo clique no título da aba abre um input inline compacto direto na aba (`Enter` salva via `acp.thread_rename`, `Esc` cancela; para terminais atualiza o título na sessão).
- **Remoção do título interno redundante no chat**:
  - Com **1 painel** (`pane_count == 1`): nenhum cabeçalho interno (`Antigravity · nome da pasta` removido — a conversa começa limpa no topo!).
  - Com **2–4 painéis divididos** (`pane_count > 1`): barra mínima discreta (`26px`) apenas para arrastar/reordenar painéis e exibir o botão `×` de fechar a divisão.

## Uso e Quotas por conta (prévia aprovada)

Manter o layout atual. Mostrar “Em uso” apenas na conta da conversa em foco, comparando o identificador completo do perfil. Sem conversa ativa, nenhuma marca. Para Codex e Antigravity, mostrar os percentuais restantes e a renovação da própria conta. Se não for possível atribuir a cota, mostrar “Limite indisponível”, mesmo com dados de contexto da conversa. Não inferir duplicidade por valores iguais.

## Seletor de modelo reserva (mockup `mockups/flux-v24-painel-assistente.html`, seletor provedor → modelo)

Em **Configurações → Provedores**, bloco `Modelo reserva` entre as contas e os orquestradores, com as mesmas pílulas do formulário de contas, em dois passos como no seletor de modelos do mockup: provedor e depois modelo.

- **Componentes:** título, descrição, resumo da escolha atual, pílulas de provedor (`Nenhum` + provedores disponíveis) e pílulas de modelo (`Padrão do provedor` + opções da opção `model` anunciada).
- **Estados:** sem reserva (`Nenhum` marcado); selecionado (borda `acc`); catálogo ainda não carregado (só `Padrão do provedor` e a nota de carregamento); vinda do `config.toml` (nota); janela sem canal privado (pílulas inertes e nota); erro do daemon no aviso padrão do app, mantendo a escolha anterior.
- **Fluxo:** clicar salva na hora (`acp.reserve_set`); escolher outro provedor começa em `Padrão do provedor`.
- **Textos:** `Modelo reserva`, `Usado só quando um turno falha ou a cota acaba. A troca é avisada na conversa e o histórico vai como texto.`, `Nenhum`, `Padrão do provedor`, `Atual: <provedor> · <modelo>`, `Atual: nenhum`, `Definido em config.toml.`, `Os modelos aparecem depois que o provedor carregar o catálogo.`, `Para alterar, reinicie o Flux por esta janela.`

## Card de Alterações e Modal de Revisão (PR 2, aprovado)

Mockup: [flux-v19-diff-modal.html](mockups/flux-v19-diff-modal.html).

- **Card de Alterações à direita** (mesma linguagem visual e coluna lateral direita de `326px` do card de Orquestração):
  - Mostra o que ainda não foi enviado: não commitado (inclui novos) e arquivos de commits que não estão em nenhum remoto, estes marcados `sem push`. O subtítulo acrescenta `· N commits sem push`. Após push ou merge, saem. Sem remoto, só o não commitado. O modal mostra o mesmo conjunto.
  - Atualiza a cada `2s`, incluindo commit e push feitos fora do app.
  - **Começa minimizado** (pílula). Abrir ou fechar vale para todos os projetos e persiste em `ui.json` (`diff_card_open`).
  - Aparece automaticamente quando há algo pendente (`!status.changes.is_empty()`), deslocando o chat suavemente para a esquerda sem sobrepor texto.
  - **Empilhamento fixo**: quando o card de Orquestração também está ativo, o card de Orquestração fica **sempre em cima** e o card de Alterações **sempre abaixo** dele (gap `12px`).
  - **Cabeçalho**: ícone de diff, título `Alterações`, subtítulo `<branch> · N arquivos`, contadores `+A` (verde) / `-R` (vermelho) e botão minimizar `−`.
  - **Lista**: todos os arquivos, com rolagem (`264px`), com badge (`M`/`A`/`D`/`?`), nome do arquivo, diretório secundário; clicar em qualquer arquivo abre o Modal já focado no diff daquele arquivo.
  - **Rodapé**: botão primário **`Revisar alterações`** que abre o Modal amplo de Revisão.
  - O rodapé lista os checks do PR aberto e atualiza seu estado a cada 30 s. Clicar em um check abre os detalhes. **Corrigir CI** prepara e envia uma mensagem à conversa do workspace quando há falhas no mesmo commit do checkout local.
  - **Minimizado**: vira pílula compacta (`N alterações · +A -R`) no canto direito; clicar expande novamente.
- **Modal amplo de Revisão (`~88%` da janela, animação `500ms ease_out_expo`)**:
  - Layout em 2 colunas: lista de arquivos alterados à esquerda (`250px`, com `Todas as alterações` + cada arquivo) e diff estruturado com gutter de linhas, cabeçalhos limpos e destaques `+`/`-` à direita (`flex_1`).
  - Cabeçalho com branch, resumo `+A -R`, botão atualizar e `×` / `Esc` / clique fora para fechar.
  - `Ctrl+B` abre a sidebar direita para **Arquivos** e **Plugins**. Remover a aba Alterações e o diff lateral. O card e o modal continuam disponíveis com a sidebar aberta.
- **Menu `+` (Nova aba)**:
  - Ancorado exatamente abaixo do botão `+` clicado (posição `x` alinhada ao botão, clampada para nunca sair da janela).

---

## Plugin oficial Navegador (mockup `mockups/flux-v22-browser.html`, aprovado)

**Configurações → Plugins**, grupo `OFICIAIS` acima de `SEUS PLUGINS`. Cartão `Navegador`, com dois motores independentes:

| Motor | Texto |
|---|---|
| `Chromium` | `Mostra a tela ao vivo · 132 MB` |
| `Obscura` | `Leve, só em segundo plano · 69 MB` |

| Estado | Ações |
|---|---|
| Não instalado | escolha do motor (`Chromium` marcado) e `Baixar` |
| Baixando | barra de progresso, etapa (`Baixando agent-browser…` / `Baixando Chrome…` / `Baixando Obscura…`), `Cancelar` |
| Instalado | Interruptor por motor instalado, Baixar para o ausente, Remover com confirmação do tamanho. Padrão para @flux-browser selecionável com ambos ativos. Aviso “Ao desativar um motor, o Flux encerra as tarefas e sessões dele.” |
| Erro | mensagem em vermelho e `Tentar de novo` |

Rodapé: `Usa agent-browser (Vercel Labs, Apache-2.0), Chrome headless shell (Google, BSD) e Obscura (Apache-2.0)`.

**Painel Navegador** (só com o plugin ativo e o motor `Chrome`): à direita da conversa, com 75% da largura da área.

- Abre em 200 ms ao enviar @flux-browser resolvido para Chromium. Fechamento manual vale até o próximo pedido de Chromium; também pelo `+` (`Chat` / `CLI` / `Navegador`). `✕` fecha o painel.
- Topo: título `Navegador` e `✕`. Barra: `‹`, `›`, recarregar, campo de endereço (`Digite um endereço ou arquivo`).
- Página ocupando o resto, com o que o agente faz ao vivo; clique, rolagem e teclado do usuário também vão para a página.
- Selo sobre a página com a última ação (`Agente: abriu a página`, `Agente: clicou em …`, `Agente: preencheu …`).
- Vazio: `Digite um endereço para começar`. Carregando: `Abrindo…`. Falha: `Não foi possível abrir a página` e `Tentar de novo`.
- Obscura não altera o painel. O + oferece Navegador sempre que Chromium estiver ativo. Sugestões: @flux-browser, @flux-browser chromium, @flux-browser obscura.

## Card de credenciais (prévia aprovada)

O agente apresenta no chat um card com finalidade, destino informado, comando e campos separados, secretos ou visíveis. Campos secretos são mascarados. Ações: Cancelar e Autorizar e executar. O pedido expira em 10 minutos. Estados: aguardando, executando, concluído, falha, cancelado e expirado. No sucesso ou falha mostrar somente resultado, sem saída do comando. Falha exige novo pedido. Pedidos delegados pertencem à conversa de origem.

## Fila de mensagens durante turno e tarefas temporárias (prévia aprovada)

O composer permanece utilizável durante um turno em andamento. Quando o protocolo/provedor não suporta entrega simultânea na mesma sessão (caso do ACP v1 atual), ou quando a conversa aguarda aprovação, pergunta ou credenciais, a mensagem entra na fila FIFO e é exibida em uma faixa compacta acima do composer com o status (`Na fila · aguardando aprovação`, `Na fila · aguardando resposta` ou `Na fila · aguardando fim do turno`) e botão `×` para remover cada item da fila.

Quando o agente classifica a mensagem como nova tarefa, ela aparece como thread temporária na sidebar do mesmo projeto com badge de status (`Trabalhando` em paralelo ou `Aguardando` até o fim do turno atual). Para tarefa grande, o agente pede aprovação no chat antes de criar worktree; recusada, aguarda o turno atual. Ao concluir, a thread temporária é ocultada da sidebar preservando o histórico, e a conversa original exibe um resumo compacto com ação `Ver histórico`.

## Menções a plugins e instalação pelo GitHub (mockup aprovado)

Mockup: [flux-v23-plugins-chat-github.html](mockups/flux-v23-plugins-chat-github.html). Usar os componentes nativos existentes do Flux.

- No composer, `$` abre a lista de **Seus plugins**, inclusive desativados, filtrada por nome ou identificador. Seleção insere chip removível na posição do cursor; múltiplos chips são permitidos. Backspace ou botão × remove o chip, Esc fecha a lista preservando o cifrão literal.
- O agente recebe nome, identificador e caminho local de cada plugin. Caminho inacessível gera aviso antes do envio, sem bloqueá-lo. O histórico preserva chips e indica plugins removidos.
- Configurações → Plugins oferece **Adicionar por URL** para repositórios públicos GitHub com `plugin.toml` na raiz da branch padrão. Após validação, mostrar nome e origem e pedir confirmação para ativar; a recusa mantém o plugin instalado e desativado. Identificadores duplicados não são substituídos.
- Ao abrir a tela, verificar versões dos plugins instalados pelo GitHub; permitir nova verificação manual. Exibir nova versão e botão **Atualizar** quando a versão no manifesto mudar. Bloquear atualização se houver edições locais. Exibir progresso e erros.
- Pontos recebidos como mensagens isoladas entre chamadas de ferramenta consecutivas são exibidos juntos na mesma linha; os eventos originais e o texto copiado são preservados. Pontos isolados em outros contextos continuam separados.

O seletor vazio mostra `Nenhum plugin encontrado`. Esc mantém o cifrão literal. O aviso `Caminho inacessível: <nomes>. Você ainda pode enviar.` verifica a existência dos diretórios no computador local. O cartão GitHub mostra origem, versão disponível, bloqueio por edição local e erros; durante a operação mostra `Aguarde…` ou `Verificando ou instalando…`. A confirmação informa que o plugin executa código e oferece `Manter desativado` e `Ativar plugin`. Plugins de caminhos externos são identificados como `Externo`, pois não ser removível não os torna oficiais.

---

## Editor de arquivos no painel direito (mockup `mockups/flux-v24-painel-assistente.html`, frente aprovada)

Escopo desta entrega: **somente** o editor de arquivos no painel direito existente (`Arquivos`, `Ctrl+B`), reaproveitando os componentes nativos do `flux-app` (`Editor` / `EditorState` do `gpui-component` e modal de confirmação no estilo atual). Navegador, terminal, personagem Flux, cofre e memória ficam fora desta entrega.

### Componentes e layout

- **Cabeçalho do painel**: mantém `Arquivos`, `Atualizar` e `Fechar painel  Ctrl+B` (sem o switcher de outras frentes do mockup).
- **Lista de arquivos**: mantém busca (`Filtrar arquivos…`) e lista rolável; arquivos com rascunho exibem ponto azul (`--acc`) e arquivos em conflito exibem ponto âmbar (`--warn`).
- **Subbarra do arquivo ativo**: nome e diretório do arquivo, contagem de linhas e ações (`Copiar arquivo`, `Salvar` quando houver alteração sem conflito).
- **Banner `Não salvo`** (fundo azul sutil): texto `Não salvo: <caminho>` e botões `Descartar` e `Salvar`.
- **Banner `Conflito`** (fundo âmbar sutil): texto `Conflito: <caminho> — <motivo>` (padrão: `<caminho> mudou no disco.`), botões `Ocultar diferença` / `Mostrar diferença` (quando há texto do disco disponível), `Recarregar` e `Salvar como novo arquivo`.
  - *Nota de divergência intencional do mockup v24*: no mockup o segundo botão de conflito é `Manter minha versão`; por requisito explícito de segurança para nunca sobrescrever modificações externas, esta entrega substitui por `Salvar como novo arquivo`, preservando o rascunho em memória até descarte ou salvamento.
- **Formulário inline `Salvar como novo arquivo`**: campo de caminho relativo sugerido (ex.: `dir/nome.copia.ext`) com botões `Confirmar` e `Cancelar` (também aceita `Enter` / `Esc`).
- **Caixa de diferença (conflito)**: compara linhas do disco (`--del`, `-`) com linhas do rascunho local (`--add`, `+`), recolhível por `Mostrar diferença` / `Ocultar diferença`.
- **Área do editor**:
  - Arquivos editáveis (texto UTF-8 válido, não binário, `<= 512 KiB`, graváveis pelo próprio usuário, sem hardlink/bits especiais/ACLs ou xattrs não-SELinux no Linux): `Editor` nativo com numeração de linhas, fonte monoespaçada e atalho `Ctrl+S` (ou `Cmd+S`) **somente quando o editor estiver focado, sem `Shift`/`Alt`/`Fn` e sem modal aberto**.
  - Foco em `file_editor`, `save_as_input` ou `file_search` nunca encaminha teclas (`1..9`, `Enter`, setas, `Esc`, digitação) para `pending_questions` nem para o PTY do terminal ativo; `Esc` prioriza modais superiores antes de `save_as`.
  - Sem conexão ou sem canal privado autenticado (`ui_privileged`): exibe faixa de aviso discreta (`Sem conexão com o daemon — alterações ficam em rascunho até reconectar.` ou `Canal não autenticado — escrita indisponível.` com botão `Reiniciar daemon` protegido por confirmação) e mantém rascunhos recuperáveis em memória sem travar estado `Salvando…`.
  - `refresh_review` e rollback de checkpoint relêem o arquivo ativo e sinalizam `Conflito` caso exista rascunho cuja versão divergiu no disco. Descartar offline restaura `base_content`.
  - Rascunhos órfãos (workspace removido externamente) bloqueiam `begin_close_save` (nunca enviam escrita nem selecionam workspace inexistente) e abrem a faixa `Rascunhos de workspace removido:` com ações `Copiar`, `Exportar` e `Descartar`.
  - Arquivo binário: aviso `<caminho> — arquivo binário (edição indisponível).` sem editor.
  - Arquivo `> 512 KiB`: aviso `Arquivo maior que 512 KiB — somente leitura para evitar perda de conteúdo.` + prévia somente leitura.
  - Arquivo com UTF-8 inválido: aviso `Codificação não é UTF-8 válido — somente leitura para evitar corrupção do arquivo.` + prévia somente leitura.
  - Arquivo de outro dono, somente leitura, com múltiplos hardlinks, bits especiais ou xattrs/ACLs (Linux): exibe o `readonly_reason` enviado pelo daemon + prévia somente leitura.
- **Modal de fechamento com alterações não salvas**: overlay no mesmo estilo do `ConfirmModal` com título `Alterações não salvas`, contagem e até 5 caminhos pendentes (marcando conflitos), e 3 ações: `Cancelar`, `Descartar` e `Salvar`. Ao abrir, captura o foco (`close_modal_focus`) e intercepta teclas na fase de captura (`capture_key_down` + `prevent_default`), bloqueando keybindings de editor/composer/atalhos por trás (inclusive durante `Salvando…`, quando `Esc` também é ignorado).

### Estados e fluxos

1. **Salvo**: conteúdo sincronizado com `version` do disco; edição altera o estado local para `Não salvo` (se voltar exatamente ao conteúdo base, retorna a `Salvo`).
2. **Não salvo**: rascunho mantido em memória indexado por `(workspace_id, path)`. Alternar arquivo, projeto/workspace ou fechar/reabrir o painel (`Ctrl+B`) preserva o rascunho.
3. **Salvando**: botão exibe `Salvando…` e bloqueia duplo clique; edições digitadas enquanto o RPC está em andamento são preservadas caso o texto atual já difira do texto enviado.
4. **Conflito**: detectado ao salvar (por divergência de `version` SHA-256 no daemon) ou ao reabrir um arquivo com rascunho cujo disco mudou. O rascunho nunca é sobrescrito automaticamente.
   - `Recarregar`: descarta o rascunho e exibe a versão atual do disco (se o arquivo foi removido, limpa o estado).
   - `Salvar como novo arquivo`: cria exclusivamente um novo arquivo (`create_new: true`); se existir erro (caminho inválido, existente, symlink), mantém rascunho e conflito e exibe o erro inline.
   - `Descartar`: remove o rascunho e restaura o conteúdo base em memória.
5. **Fechar janela com pendências**:
   - `window.on_window_should_close`, botão `Fechar janela` e ação `window.close` verificam se há rascunhos `Não salvo` ou `Conflito`.
   - `Cancelar`: fecha o modal e mantém o app aberto.
   - `Descartar`: limpa os rascunhos e fecha a janela.
   - `Salvar`: grava os arquivos `Não salvo` (sem sobrescrever conflitos) e rastreia salvamentos já em voo. Se todos forem salvos sem erro nem conflito, fecha a janela; em qualquer falha síncrona/assíncrona, erro de desserialização, desconexão ou conflito, mantém a janela aberta e abre o painel no arquivo afetado.
   - *Limitação GPUI 0.3.0*: `cx.on_app_quit` não permite cancelar um encerramento de aplicação já iniciado pelo SO (ex.: `Cmd+Q` / Quit no Dock do macOS).

### Textos exatos

`Não salvo:`, `Descartar`, `Salvar`, `Salvando…`, `Conflito:`, `mudou no disco.`, `Mostrar diferença`, `Ocultar diferença`, `Recarregar`, `Salvar como novo arquivo`, `Confirmar`, `Cancelar`, `Alterações não salvas`, `Caminho do novo arquivo…`, `Arquivo maior que 512 KiB — somente leitura para evitar perda de conteúdo.`, `Codificação não é UTF-8 válido — somente leitura para evitar corrupção do arquivo.`, `arquivo binário (edição indisponível).`, `Sem conexão com o daemon — alterações ficam em rascunho até reconectar.`, `Canal não autenticado — escrita de arquivos indisponível.`, `Salve ou descarte os rascunhos deste workspace antes de removê-lo.`.

---

## Painel direito multifunção (mockup `mockups/flux-v24-painel-assistente.html`, frente aprovada)

Escopo desta entrega: **somente** o painel direito unificado com escolha inicial (**Arquivos**, **Navegador**, **Terminal**) e alternância por ícones no topo, mantendo plugins posicionados à direita (`Place::Right`), card/modal de alterações e editor seguro intactos. Assistente, orquestração, memória e cofre ficam **fora** desta entrega.

### Componentes e layout

- **Cabeçalho unificado (`44px`)**: mantém arraste para mover a posição do painel (`right` / `left` / `bottom`) nas áreas vazias, e exibe:
  - **Switcher por ícones** (grupo compacto com borda `1px` `--line`, raio `8px`, padding `2px`):
    - `grid`: `Escolha inicial` (reabre a tela de escolha sem sobrescrever a preferência salva do projeto até uma nova escolha).
    - `file`: `Arquivos e editor` (com ponto sutil `--acc` quando o workspace focado possui rascunhos pendentes).
    - `globe`: `Navegador` (com ponto sutil `--acc` quando a sessão Chrome está ativa).
    - `term`: `Terminal` (com ponto sutil `--acc` quando há sessão PTY vinculada ao workspace focado).
  - **Título da visão ativa**: `Painel`, `Arquivos`, `Navegador` ou `Terminal`.
  - **Ações finais**: `Atualizar` (em `Arquivos`), `Reiniciar terminal` (em `Terminal`) e `Fechar painel  Ctrl+B` (`×`).
- **Coexistência com plugins à direita**: blocos de plugin com `place = "right"` continuam na mesma área direita com abas de texto acima (`strip`). Clicar em uma aba de plugin alterna para ele sem descartar rascunhos, navegador ou PTY; `Ctrl+B` ou clicar na aba do painel Flux traz a ferramenta ativa de volta.
- **Escolha inicial (primeira abertura por projeto)**:
  - Título `O que deseja abrir?` e subtítulo `A última opção fica salva por projeto. Você pode trocar pelos ícones no topo.`
  - 3 cards clicáveis com ícone `32×32`:
    1. `Arquivos` — `Árvore do projeto, rascunhos preservados e conflitos`
    2. `Navegador` — `Prévia local ao vivo (Chrome ativo)` quando disponível, ou `Exige plugin oficial Navegador com Chrome ativo` quando indisponível.
    3. `Terminal` — `Shell persistente do projeto enquanto o daemon estiver ativo`
- **Visão `Arquivos`**: reaproveita integralmente o `files_view` existente (busca, rascunhos, conflitos, `Salvar como novo arquivo`, somentes leitura e modal de fechamento).
- **Visão `Navegador`**:
  - Integrada diretamente no corpo do painel direito (sem painel paralelo separado nem cabeçalho duplicado), mantendo redimensionamento pela borda (`320px` até `80%` da janela).
  - **Chrome ativo (`browser_live()`)**: reaproveita controles (`‹`, `›`, recarregar, endereço), canvas ao vivo, entrada de mouse/teclado e selo de ação do agente.
  - **Chrome indisponível**: exibe ícone de aviso âmbar, título `Navegador indisponível`, mensagem fiel ao estado real (plugin não instalado, motor Chrome não instalado ou motor Chrome desativado — sem supor instalação nem iniciar download automático) e botões `Abrir Configurações` (abre `Configurações → Plugins`) e `Verificar novamente` (reconsulta `official.list`).
  - *Sessão compartilhada*: o daemon mantém uma única sessão CDP compartilhada entre projetos; a interface exibe explicitamente `Sessão compartilhada entre projetos` na barra do Navegador e no card de escolha inicial. Ações do agente em segundo plano não roubam foco nem sobrescrevem `right_panel_modes` (apenas sinalizam atividade no ícone `globe` enquanto o painel está oculto). Abertura explícita por `@flux-browser` usa visão temporária sem sobrescrever a preferência salva do projeto.
  - **Acessibilidade por teclado**: cards de escolha inicial (`Arquivos`, `Navegador`, `Terminal`) e ações de indisponibilidade (`Abrir Configurações`, `Verificar novamente`) aceitam foco e ativação por `Enter`/`Space`.
- **Visão `Terminal`**:
  - Reaproveita o canvas GPUI `terminal()` (`terminal_with_resize`) e o motor PTY do `flux-daemon`, com sessão isolada por `workspace_id` e oculta da barra de abas principal.
  - Foco próprio (`sidebar_terminal_focus`) para não vazar teclas para `pending_questions` nem para o terminal principal; `Esc` vai para o PTY quando focado sem modal aberto.
  - Redimensionar o painel direito recalcula `cols`/`rows` e envia `terminal.resize` automaticamente; durante animações de abertura/fechamento o `resize` é suspenso (sem encolher até `cols=2`) e `sizes` só é gravado quando conectado e anexado.
  - Quando a sessão encerra (`exit_code`), exibe faixa discreta `Sessão encerrada (código N).` com ação `Novo terminal`.
  - Sem conexão com o daemon: exibe aviso discreto preservando o identificador da sessão para reconexão automática.

### Estados e fluxos

1. **Primeira abertura do projeto**: sem entrada válida em `right_panel_modes[project_id]`, exibe `Escolha inicial`. Enquanto `workspaces` carrega (`focused_project() == None`), não usa `workspace_id` como `project_id`.
2. **Persistência por projeto**: escolher `Arquivos`, `Navegador` ou `Terminal` (via card ou ícone) grava imediatamente `right_panel_modes[project_id]` em `ui.json`. Alternar entre projetos restaura a opção salva de cada um; fechar (`Ctrl+B` / `×`) e reabrir volta na última opção do projeto (mesmo após visitar `Escolha inicial` pelo ícone `grid`).
3. **Troca imediata e preservação**: alternar pelos ícones ou fechar/reabrir o painel não descarta rascunhos do editor, preserva URL/sessão do navegador (pausando `browser.unwatch` e decodificação de frames enquanto oculto e reativando `browser.watch` ao reexibir) e não encerra a sessão PTY no daemon (`terminal.detach` ao ocultar; `terminal.attach` ao retornar). Fechar o painel no modo `Navegador` ativa `dismissed`, impedindo reabertura automática por ação de agente em segundo plano.
4. **Reconexão, foco e reinício do app**: com o `flux-daemon` ainda ativo, `sync_sidebar_terminal` aguarda `terminal.list` (`terminals_loaded`) e reconciliação antes de enviar `terminal.attach`/`terminal.create`; erros de `attach` aplicam backoff exponencial (sem loop quente) e `"não encontrado"` poda e reconsulta `terminal.list`. Reiniciar o terminal invalida criações anteriores em voo por geração, encerrando eventuais PTYs órfãos/duplicados. Foco e `Esc` de `editor`/`save_as` valem apenas com `Arquivos` visível no topo; `+ → Navegador` e recuperação de conflitos/órfãos sobrepõem plugins em `Place::Right`.

### Textos exatos

`Escolha inicial`, `Arquivos e editor`, `Navegador`, `Terminal`, `Painel`, `O que deseja abrir?`, `A última opção fica salva por projeto. Você pode trocar pelos ícones no topo.`, `Navegador indisponível`, `Abrir Configurações`, `Verificar novamente`, `Reiniciar terminal`, `Novo terminal`, `Abrindo terminal…`, `Sessão encerrada`, `Selecione um projeto para abrir o terminal.`, `Painel direito  Ctrl+B`.

---

## Assistente global Flux, memória persistente e menções `#` (mockup `mockups/flux-v24-painel-assistente.html`, base aprovada)

Escopo desta entrega: base opcional do assistente global **Flux** reutilizando o motor ACP e os perfis de orquestração existentes, memória persistente confirmada (global e por projeto), menções `#` para projetos adicionados e painel enxuto de tarefas vinculadas/acompanhamento. **Cofre** e promessas de compactação universal ficam **fora** desta entrega.

### Componentes e layout

- **Entrada opcional na sidebar esquerda**: item `Flux` (ícone do mascote/agente) logo abaixo de `+ Novo projeto`, com ponto âmbar sutil quando houver pendências (aprovações, perguntas, conflitos de editor ou erros). Clicar abre ou fecha a visão global `Flux` sem perder abas nem rascunhos dos projetos.
- **Cabeçalho enxuto da visão `Flux`**:
  - Identificação `Flux` + subtítulo dinâmico (`Assistente global · N projetos`).
  - Ações compactas à direita:
    - Botão `Memória` (abre/fecha o popover de memória persistente).
    - Botão `Contexto de memória` (liga/desliga envio opcional de memória confirmada nos prompts, salvo em `ui.json`).
    - Botão `Voltar aos projetos` (retorna imediatamente para a aba ativa do projeto).
- **Seção `Atenção e tarefas vinculadas`** (compacta e recolhível):
  - Lista pendências reais agregadas do `Store`: aprovações de comando ACP, perguntas interativas (`flux_ask_question`), conflitos de rascunho no editor, subagentes (`store.subagents` com status, papel, modelo, `worktree` e botão `Cancelar` enquanto ativo) e follow-ups ativos (`store.followups`).
  - Cada linha exibe chip `#projeto` clicável para ir direto ao projeto/conversa relacionada.
- **Conversa do assistente global**:
  - Reutiliza integralmente o `ChatBlock` existente (fio de turnos, seletor de perfil/modelo/effort `MODEL_POPOVER`, permissões, anexos, fila, `@` comandos/modelos, `$` plugins e `#` projetos).
  - Quando não há thread vinculada ainda, exibe estado vazio limpo com ação `Iniciar conversa` (cria uma thread ACP usando o workspace atual ou o primeiro projeto disponível).
- **Popover `Memória persistente (local)`**:
  - Abas `Global` e `Projeto` (com o nome do projeto ativo quando disponível).
  - Lista cada memória confirmada com ações `Editar` (inline, com `Salvar`/`Cancelar`) e `Excluir`.
  - Formulário `Adicionar nota…` com botão `Confirmar e salvar` (envia `confirmed: true`).
  - Aviso honesto no rodapé: `Apenas contexto confirmado. Segredos identificados são bloqueados. Contexto opcional conforme provedor; sem garantia de compactação universal.`
  - Exibe erros inline (ex.: segredo identificado ou canal da UI não autenticado).
- **Menções `#` no composer**:
  - Digitar `#` em qualquer posição do composer (início ou após espaço) abre o mesmo popover de sugestões com o grupo `Projetos (#)`.
  - Selecionar insere chip inline `#nome` (`theme.acc`, ícone `folder`, `×` para remover, `Backspace` apaga o chip inteiro). Na mensagem enviada, o chip é clicável e foca o projeto correspondente (ou mostra `· indisponível` se removido).

### Textos exatos

`Flux`, `Assistente global`, `Memória`, `Memória persistente (local)`, `Global`, `Projeto`, `Adicionar nota…`, `Confirmar e salvar`, `Editar`, `Excluir`, `Salvar`, `Cancelar`, `Nenhuma memória confirmada neste escopo.`, `Apenas contexto confirmado. Segredos identificados são bloqueados. Contexto opcional conforme provedor; sem garantia de compactação universal.`, `Projetos (#)`, `Nenhum projeto adicionado`, `Atenção e tarefas vinculadas`, `Iniciar conversa`, `Voltar aos projetos`, `Sem pendências nem tarefas em andamento.`.

---

## Cofre persistente do Flux (mockup `mockups/flux-v24-painel-assistente.html`, frente aprovada)

Reaproveita o botão `Cofre` e o popover `Cofre · escopos e permissões` já aprovados no cabeçalho da visão `Flux` (ao lado de `Memória`).

### Componentes e layout

- **Botão no cabeçalho `Flux`**: ícone `shield` + `Cofre` (ou `Cofre (N)` quando há entradas cadastradas). Abre/fecha o popover mutuamente exclusivo com `Memória`.
- **Cabeçalho do popover**: `Cofre · escopos e permissões`, botão fechar (`×`) e **faixa real do backend nativo** (`Secret Service ativo`, `Cofre bloqueado`, `Cofre indisponível`, `Não suportado nesta plataforma` ou `Canal não autenticado`).
- **Abas internas**:
  1. `Credenciais`: lista cada entrada com `name`, pílula de estado (`Autorizado` verde, `Pede aprovação` âmbar, `Revogado` vermelho), `id` (copiável para instruir o agente), `Escopo: Global | #projeto · provedores · destino`, resumo do comando aprovado e botões `Autorizar`, `Pedir sempre`, `Revogar` e `Remover` (com confirmação inline). Quando `policy == revoked` e `secret_deleted == false`, exibe aviso âmbar `Segredo pendente de remoção no chaveiro`.
  2. `Nova`: formulário de cadastro seguro (desabilitado quando offline, `!ui_privileged` ou backend não `available`): `Nome`, `Escopo` (`Global` / `Projeto`), `Provedores permitidos` (chips selecionáveis), `Destino`, `Comando aprovado (argv JSON ou espaços sem shell com {{campo}})`, `Campo` (`nome`, padrão `token`), `Valor secreto` (mascarado com `mask_toggle()`), política inicial (`Pedir sempre` padrão ou `Autorizado`) e botão `Cadastrar no cofre`. Os campos de valor são zerados e limpos imediatamente após envio ou fechamento.
  3. `Auditoria`: lista compacta dos últimos eventos (ação, nome da entrada, ator/provedor, horário e motivo sanitizado — nunca valores).
- **Card de aprovação do cofre no chat**: quando uma credencial `Pede aprovação` é solicitada por um agente (`vault.pending_approvals`), exibe um card acima do composer no mesmo visual do card de credenciais efêmeras (`Finalidade`, `Destino`, `Comando`, botão `Cancelar` e `Autorizar e executar` — sem precisar redigitar o segredo). Quando `caller_unverified == true`, exibe faixa âmbar `Origem não verificada (socket local) — confira destino e comando antes de autorizar.`. Também aparece na seção `Atenção e tarefas vinculadas` da visão `Flux`.
- **Avisos fixos no rodapé do popover**:
  - `Execução de credenciais do cofre e uso automático via daemon.sock estão desabilitados (fail-closed) até haver isolamento/sandbox imposto pelo SO.`
  - `Habilitado: armazenamento nativo seguro (Linux Secret Service), metadados por escopo, revogação e auditoria sem valores. Remover um projeto também apaga as credenciais dele, após confirmação.`

### Estados obrigatórios

- **Disponível (Linux Secret Service desbloqueado)**: cadastro, uso automático no escopo, revogação e remoção habilitados.
- **Bloqueado / Indisponível / Não suportado (ex.: macOS/Windows nesta base)**: fail-closed; cadastro e uso ficam bloqueados com aviso objetivo do motivo real, mantendo consulta/revogação de metadados (sem gravar texto simples).
- **Offline / Canal não autenticado**: aviso explícito e todas as mutações desabilitadas.

### Textos exatos

`Cofre`, `Cofre · escopos e permissões`, `Credenciais`, `Nova`, `Auditoria`, `Autorizado`, `Pede aprovação`, `Revogado`, `Autorizar`, `Pedir sempre`, `Revogar`, `Remover`, `Confirmar`, `Cancelar`, `Cadastrar no cofre`, `Autorizar e executar`, `Segredo pendente de remoção no chaveiro`, `Nenhuma credencial cadastrada.`, `Nenhum evento registrado.`, `Segredos ficam apenas no chaveiro nativo do sistema. Nenhum valor é exibido ou gravado em texto simples.`.

---

## Assistente limpo, personagem vivo e orquestração na sidebar direita (mockup `mockups/flux-v24-painel-assistente.html`, frente aprovada)

Consolida o visual aprovado do assistente global **Flux**, o mascote vetorial continuamente animado (exceção deliberada ao repouso estático), o chat limpo e a visualização premium de orquestração na **sidebar direita opcional e fechável**, preservando `Arquivos`, `Navegador`, `Terminal`, plugins posicionados à direita (`Place::Right`) e preferências salvas em `ui.json`.

### Componentes e layout

- **Entrada global `Flux` na sidebar esquerda**:
  - Posicionada logo abaixo de `+ Novo projeto`, com mini-moldura (`18×18`, raio `5px`, `bg --raise`, borda `1px --line`), ícone do Flux, rótulo `Flux` e contador/ponto âmbar sutil quando há pendências reais (`attention_count > 0`).
  - Recolhida (`48px`), exibe apenas a mini-moldura com o ponto âmbar quando houver pendência.
- **Chat limpo padrão Flux (visão `Flux` e conversas)**:
  - Cabeçalho compacto (`flux-topbar`): personagem Flux vivo (`32×32`) + título `Flux` + pílula discreta de humor real (`Ocioso`, `Pensando`, `Falando`, `Atenção`, `Concluído`, `Erro`) + subtítulo `Assistente global · N projetos`; à direita, ações compactas existentes (`Memória`, `Cofre`, `Contexto ativo/desativado` (indicador, com ativação no popover `Memória`), `Voltar aos projetos`).
  - A caixa `Atenção e tarefas vinculadas` fica **oculta quando não há pendências reais** (chat limpo), aparecendo recolhível apenas quando houver aprovações, perguntas, aprovações do cofre, conflitos de editor, subagentes ativos ou follow-ups.
  - Nenhum card flutuante de orquestração sobrepõe o corpo do chat enquanto a orquestração utiliza a sidebar direita.
- **Personagem Flux vivo (`crates/flux-app/src/blocks/mascot.rs`)**:
  - Desenhado vetorialmente em GPUI nativo (`canvas` + `PathBuilder`), fiel ao SVG do mockup v24 (`viewBox 100×100`): orelhas com preenchimento `--acc` e pequenos movimentos independentes, respiração/inclinação da cabeça, chevron na testa colorido conforme o humor, olhos com deslocamento suave e piscar natural, boca animada em `Falando`, olhos felizes em `Concluído`, olhos/boca preocupados em `Erro`.
  - **Estados derivados exclusivamente de eventos reais (prioridade estrita)**:
    - `Erro`: falha em subagente visível (status `Failed`), estado `Error` na thread ativa ou erro ativo do `Store`.
    - `Atenção`: `WaitingApproval`, `WaitingInput`, aprovações ACP pendentes, perguntas pendentes, aprovações do cofre, **pedidos de credenciais efêmeras (`pending_credentials`)**, **aprovações de worktree (`pending_worktrees`)** ou conflitos de editor (tem prioridade sobre `Trabalhando`/`Pensando`).
    - `Falando`: thread ativa em `Working` com o **último turno `running == true`** e o **último item** desse turno sendo texto não vazio (streaming real, nunca texto antigo de turno encerrado).
    - `Pensando`: thread ativa em `Working` ou subagente em `Working` sem streaming textual ativo no final do turno em execução.
    - `Concluído`: subagentes visíveis todos `Completed` (sem nenhum `Cancelled`) ou último turno concluído (`Done`), sem pendências nem cancelamentos.
    - `Ocioso`: padrão (inclui execuções canceladas sem erro).
  - **Timer único coordenado, cache `Entity::cached` e pausa (sem múltiplos timers concorrentes)**:
    - **Animação contínua obrigatória (requisito do usuário) e custo medido**: o mascote permanece vivo continuamente enquanto visível, com janela ativa, sem modal e sem movimento reduzido. Mascote (`MascotView`) e canvas de topologia (`OrchCanvasView`) são entidades GPUI embutidas com **`Entity::cached`** (cache de layout/prepaint/paint em renders do `Shell` não relacionados a elas) **sem timer próprio**, dirigidas por **um único timer coordenado no `Shell`** a `50ms` (≤ 20 FPS totais). A cada ciclo, todas as entidades montadas e ativas recebem `tick(...)` no mesmo `update`, gerando **1 `Shell::render` por tick** e **`orch_snapshot` calculado 1× por render** (antes 4×, medido em teste GPUI: 2 ticks = 2 renders = 2 snapshots), em vez de múltiplos timers somados ou `request_animation_frame()` a 60–144 Hz. *Nota sobre GPUI 0.3.0*: `Window::mark_view_dirty` marca ancestrais sujos em `view_path_reversed` quando qualquer `Entity` filha chama `cx.notify()`, portanto `Entity::cached` evita re-render das entidades limpas, mas não elimina a passagem do `Shell::render` nos ticks ativos; o ponto `state-working-pulse` pré-existente em `components.rs` mantém animação própria a 30 FPS apenas enquanto o thread está em `Working`.
    - O timer é cancelado imediatamente (0 ticks, `continuous_anim_task = None`) quando: movimento reduzido está ativo (`cx.reduce_motion()` / `UiPrefs.reduced_motion` / sistema), janela inativa (`window_active` via `cx.observe_window_activation`), janela invisível (`window_visible` via `cx.observe_window_visibility`), modal/overlay aberto (`has_modal_overlay()`), componente desmontado ou orquestração fora de `Working` (`!ticked`). Ao pausar, as entidades notificam uma única vez na transição para pintar o frame estático limpo; ao retomar foco/visibilidade, o timer reinicia automaticamente.
    - `TERMINAL_CONTEXT` (`NoAction` em `Tab`/`Shift-Tab`/`Esc`) é aplicado **por superfície ativa**: terminal principal, terminal lateral (`rp-terminal-canvas`), login terminal em Configurações (**somente** em `SettingsSection::Providers`, quando nenhum campo de texto nem `reduced_motion_focus` está focado) e página viva do navegador remoto (`browser-page`, preservando `Tab`/`Shift-Tab`/`Esc` remotos sem afetar `browser_url`, bloqueado sob modais em `browser_key`). Todos os controles de `Picker`, navegador indisponível, orquestração (inclusive `orch-cancel-<id>`) e `Reduzir animações` possuem `FocusHandle` com `.tab_stop(true)`, `tab_index(0)`, anel de foco e `Enter`/`Space`, com navegação `Tab`/`Shift-Tab` via `Root` + `capture_key_down` sem vazar teclas para PTY nem `pending_questions`, e recuperação imediata de foco para `shell.focus` antes do drop de handles desmontados (`subagents`, `subagent_cancels`, `others`). O modal de fechamento bloqueia `Tab` de escapar do backdrop e restaura foco para `shell.focus` ao fechar (`Esc`, `Cancelar` ou clique no backdrop) quando não há save pendente.
- **Orquestração na sidebar direita (`crates/flux-app/src/blocks/orchestration.rs`)**:
  - Modo `Orch` adicionado ao switcher por ícones do cabeçalho unificado da sidebar direita (`orch`, `grid`, `file`, `globe`, `term`), e como **4ª opção** na `Escolha inicial` (preservando ordem visual e de teclado `Arquivos → Navegador → Terminal → Orquestração`).
  - **Escopo por contexto e preservação de preferências**: `right_panel_modes` em `ui.json` continua persistindo apenas `files | browser | terminal`. Abrir `Orquestração` (manual ou automaticamente) usa um helper único (`ensure_orch_panel_visible`) com `orch_panel_for: Option<OrchContext>` (`Assistant`, `Project(id)` ou `NoProject`), limpando `dock_active`/`review_close_gen` e preservando integralmente `prefs.review_open` salvo. Pressionar `Ctrl+B` em outro projeto quando `p1` autoabriu abre a sidebar persistente para esse projeto sem ser bloqueado pelo `review_open` global. O botão `review-toggle` na tabbar reflete `right_panel_visible_on_top` (inativo em `p2` oculto, durante `settings_open` ou coberto por plugin); `open_orch_panel`, `open_linked_thread` e `toggle_review` (sob `settings_open`) chamam `close_settings` para limpar `login_terminal`. Clicar em `orch-other-*` transfere `orch_panel_for` para o novo contexto. Abrir arquivo/conflito/órfão/paleta limpa o override imediatamente.
  - **Pílula discreta na tabbar (`orch-pill-toggle`)**: exibida quando há subagentes visíveis (em execução, concluídos, cancelados ou com falha) na conversa ativa **ou em outros painéis abertos em multipane**, quando a sidebar direita não está mostrando `Orquestração` no topo (`Orquestração · N/M`, `Orquestração · cancelado`, `Orquestração · falha`). Possui `FocusHandle` real (`Tab`/`Enter`/`Space`).
  - **Fechar não interrompe agentes e evita corridas**: fechar a sidebar (`×` ou `Ctrl+B`) ou alternar ferramenta registra os `task_id`s dispensados (sem colisão por `started_at`). Clicar em `Fechar` (`orch-dismiss-run`) dispensa **imediatamente** apenas os `task_id`s da execução encerrada (sem atraso morto de 500ms), preservando eventuais tarefas novas.
  - **Topologia alinhada ao scroll com canais separados e estados reais (sem progresso fabricado)**:
    - Palco unificado (`stage_w = 304px`, compatível com o mínimo de `320px` da sidebar direita): o `OrchCanvasView` fica **dentro do mesmo `div` de palco rolável** dos nós, garantindo alinhamento exato com o scroll e sem corte vertical/horizontal.
    - Para **3 ou mais subagentes** (incluindo 9+, 11+, 24+), arestas de entrada (`Planejador → subagente`) e saída (`subagente → Síntese`) usam **barramentos verticais externos fixos e separados** (`plan` em `12px`/`292px`, `synth` em `28px`/`276px`), sempre fora da caixa de rótulo dos nós (`[42.24, 261.76]` em `STAGE_W = 304`), sem clamp nem colisão e com ramais horizontais acima dos rótulos (`ny - 10` e `ny + 10`). Cada tronco vertical compartilhado é desenhado **uma única vez** com prioridade agregada (`Failed` tracejado preservando pulso `Working` sobreposto > `Working` > `Completed` > `Cancelled`), enquanto cada ramal horizontal exibe o status/pulso próprio do seu nó. O conector horizontal entre dois nós lado a lado considera o estado **de ambos** os nós (`Failed > Handoff > Active > Done > Neutral`).
    - Barra de metadados: personagem Flux (`36×36`), nome do perfil de orquestração (ou `Orquestração`), pílula compacta (`N/M`, `cancelado` ou `N falha(s)`), indicador clicável de **outros painéis em execução/falha** (multipane) e subtítulo real (`Ociosa · aguardando delegação`, `Executando · fechar não para os agentes`, `Sintetizando · aguardando resposta`, `Aguardando você`, `Concluída · <tempo>`, `Cancelada · revisar`, `Falha · revisar`).
    - O nó **Síntese**, o **humor do mascote** (`orch_mascot`), o **ponto/texto da pílula** (`orch-reopen-pill` e `orch_dot`) e **`can_dismiss`** (`Fechar`) consideram tanto os subagentes quanto o estado real da thread pai e aprovações/perguntas pendentes: sem subagentes a síntese permanece `Waiting` (mesmo com thread pai em `Error`); `WaitingUser` prevalece sobre `Working`/`Cancelled`; nos demais painéis (`others`), cada `OtherOrchSummary` carrega `tone: OrchDotTone` com precedência `Error > Attention > Active > Done > None` via `effective_dot_tone()`. `Fechar` fica disponível somente quando a síntese está concluída/cancelada/erro, nunca enquanto `Synthesizing` ou `WaitingUser`.
    - Todos os controles interativos (`orch-node-planner`, `orch-node-*`, `orch-cancel-*`, `orch-other-*`, `orch-cancel-all`, `orch-dismiss-run`, `orch-goto-files`, `orch-reopen-pill`) possuem `FocusHandle` real, `tab_index(0)`, anel de foco e suporte a `Enter`/`Space`.
    - Grafo em `canvas` GPUI sobre grade pontilhada sutil:
      - Nó **Planejador**: provedor/modelo real do perfil configurado (ou provedor da thread) e estado real da thread pai.
      - Nós de **Subagentes**: renderizados **somente** para entradas reais em `visible_subagents` (0 subagentes = somente Planejador em `aguardando`, sem nós fictícios). Enquanto `Working` (e sem pausa/movimento reduzido), exibe halo pulsante, arcos girando e fluxo animado nas curvas Bézier. `Completed` usa verde estático (`--ok`); `Failed` usa vermelho tracejado (`--bad`); `Cancelled` usa neutro (`--mut`, **nunca** rotulado como falha). Tooltip exibe provedor/modelo, effort, `worktree` e última ação/erro.
      - Nó **Síntese**: exibido apenas quando há subagentes delegados, refletindo o estado agregado real (`aguardando`, `pronto · <tempo>`, `cancelado` ou `interrompido`).
    - **Ações reais ao clicar em nós**:
      - Quando `child_thread_id` existir em `store.threads`, abre essa thread.
      - Caso contrário (limitação atual do daemon, ver abaixo), clicar no Planejador ou em um subagente foca a thread pai real (`parent_thread_id`) vinculada (abrindo a visão `Flux` se for `assistant_thread_id`).
    - Rodapé enxuto e acessível por teclado: 1 linha de status real, badge `Pausado`/`Mov. reduzido` quando aplicável, botão explícito **`Cancelar`** (enquanto rodando), **`Fechar`** (quando concluída, cancelada ou com falha) e atalho `Arquivos`.
- **Banner de atenção sem falsos pendentes**: `attention_count` e `Atenção · N pendentes` excluem `dismissed_subagents`, `Completed` e `Cancelled`, exibindo apenas pendências reais (`aprovação`, `pergunta`, `cofre`, `conflito`, `follow-up` aberto e subagentes `Working` ou `Failed`).
- **Coexistência com plugins**: blocos `Place::Right` continuam na mesma área direita com abas de texto acima (`strip`).

### Limitações conhecidas (sem suporte nativo no daemon/plataforma atual)

- `child_thread_id` de subagentes delegados é um identificador efêmero em memória no `flux-daemon` (`acp.rs`) e **não** é persistido na tabela `agent_threads` nem retornado em `acp.thread_list`. Por isso, clicar em um nó de subagente foca a conversa pai vinculada (`parent_thread_id`) em vez de abrir um histórico separado do filho.
- O GPUI `0.3.0` fornece `App::set_reduce_motion` / `App::reduce_motion` e `Window::observe_window_visibility`, ambos integrados nesta entrega; a detecção inicial de preferência do SO no Linux usa env (`FLUX_REDUCED_MOTION`, `GTK_ENABLE_ANIMATIONS`) e `gtk-4.0`/`gtk-3.0/settings.ini`.

### Textos exatos

`Orquestração`, `Planejador`, `Síntese`, `Ocioso`, `Pensando`, `Falando`, `Atenção`, `Concluído`, `Erro`, `Executando`, `Cancelada · revisar`, `Ociosa · aguardando delegação`, `Executando · fechar não para os agentes`, `Sem delegação ativa`, `Pausado`, `Mov. reduzido`, `Reduzir animações`, `Arquivos`, `Fechar`, `Cancelar`.

---

## Avisos de atenção do assistente

Mockup: [flux-v25-atencao.html](mockups/flux-v25-atencao.html) (deriva do mockup v24 aprovado; este arquivo ainda **não** foi aprovado visualmente).

### Aviso persistente no Flux
- Pílula `Atenção · N` no canto superior direito (abaixo da barra de abas), ponto `--warn` (`--bad` se houver falha). Oculta com `N = 0`; fica sob modais e overlays.
- Clique expande o card (largura `300px`, `bg --pane`, borda `--line`, raio `10px`) com uma linha por pendência: rótulo do tipo, título da conversa (só dentro do app) e ação `Abrir`.
- Só falhas têm `×` (`Dispensar aviso`); a dispensa vai para `ui.json` (`dismissed_attention`) e vale até a conversa sair do estado de erro. As demais só saem quando resolvidas.

### Aviso flutuante (sobre outros aplicativos)
- Apenas Linux em sessão X11 (`XDG_SESSION_TYPE=x11`), com a janela do Flux sem foco: janela `PopUp` `320×104px`, canto superior direito, sem roubar foco, texto genérico, botões `Abrir` e `×`.
- Fecha ao focar o Flux, ao resolver as pendências ou no `×` (volta a aparecer só com pendência nova).
- Wayland, macOS, Windows ou falha ao abrir a janela: usa a notificação nativa.

### Textos exatos
`Atenção · N`, `Aprovação pendente`, `Pergunta aguardando resposta`, `Credenciais solicitadas`, `Worktree aguardando aprovação`, `Cofre aguardando autorização`, `Falha em um agente`, `Abrir`, `Dispensar aviso`, `Fechar`.

---

## Ditado por voz (desenho baseado no T3 Code, aprovado)

- Botão de microfone no rodapé do composer e `Ctrl+Shift+M`: um toque alterna; segurar grava até soltar. Limite de 5 minutos.
- Gravando: ponto vermelho, onda do volume, tempo e "Esc descarta", numa linha acima dos botões; o microfone vira "parar".
- O texto entra no cursor do composer para revisar; nada é enviado sozinho. Enviar durante a gravação transcreve e envia.
- Tudo local: `arecord` captura, Silero corta o silêncio, `transcribe.cpp` com Parakeet Ultra transcreve e hesitações são removidas. O áudio não é gravado em disco.
- Primeiro uso: baixa os modelos (cerca de 740 MB) para `$XDG_DATA_HOME/flux/speech`, com progresso e conferência de SHA-256. O modelo sai da memória após 15 minutos parado.

## Seleção e cópia no terminal (aprovado)

Mockup: [flux-v27-selecao-terminal.html](mockups/flux-v27-selecao-terminal.html). Vale no terminal principal, no lateral e no de login. Sem botão, menu ou aviso: só o fundo das células (`#24426E` escuro, `#C5D8FB` claro), mantendo a cor do texto.

- Arrastar seleciona; duplo clique, palavra (`:` não separa); triplo, linha; `Shift+clique` estende; arrastar acima ou abaixo rola o histórico.
- Soltar copia para a área de transferência e para a seleção primária. `Ctrl+Shift+C` copia de novo; botão do meio cola a seleção primária (Linux).
- Clique simples ou digitação limpa a seleção e não copia.
- Linha quebrada pela largura é copiada inteira, sem espaços no fim.

## Atualizações (mockup `mockups/flux-v29-atualizacoes.html`, aprovado)

- **Configurações → Atualizações**: versão instalada com "Verificar atualização", cartão da versão nova (data, tamanho, resumo das notas, "Instalar e reiniciar", "Ver notas no GitHub") e a lista "Todas as versões" com "Baixar .deb".
- **Aviso ao abrir**: cartão no canto com "Depois" e "Ver atualização", só quando há versão nova. Falha na verificação silenciosa não aparece. Um ponto marca a seção enquanto houver versão nova.
- **Estados**: verificando, atualizado, erro, baixando (com "Cancelar"), instalando, instalado (aguardando reinício, com a contagem de agentes e terminais que serão encerrados), baixado e falha.
- **Bloqueios**: com arquivo não salvo não há reinício. Build que não seja `/usr/bin/flux-app` em Linux x86_64 verifica e baixa, mas não instala.
