# Changelog

Cada release do GitHub usa o texto da sua seção daqui.

## Próxima versão

## 1.7.1

- Na aba GitHub, **Revisar PR** manda a revisão para a conversa aberta e **Citar** só coloca o PR ou a issue no campo. Depois da revisão aparece um cartão para aprovar, pedir mudanças ou fazer merge, sempre por um clique seu.
- Ao aprovar, o PR sai na hora da lista de abertos e fica em **Aprovados**.

## 1.7.0

- O cartão de alterações tem a mesma largura e o mesmo alinhamento do painel de etapas.
- Novo provedor **Grok**: chat e terminal como os outros, com login, cota semanal, várias contas e instalação automática no Linux.

## 1.6.4

- As pílulas de subagente surgem e somem esmaecendo, em 600 ms.
- Instaladores para Windows e macOS (beta, sem assinatura).

## 1.6.3

- Ao terminar, as etapas não ficam mais repetidas num cartão na conversa: o chip "Concluído" já mostra isso.
- Instaladores para Windows e macOS (beta, sem assinatura) voltam a sair com a versão.

## 1.6.2

- Com a janela larga, o painel de etapas não empurra mais a conversa; ela só anda para o lado quando falta espaço.
- Com o cartão de alterações aberto, o painel de etapas fica abaixo dele.
- Imagem que o agente gera na pasta do projeto aparece no chat, e o painel Arquivos mostra imagens em vez de avisar que o arquivo é binário.

## 1.6.1

- Nova página **Computer use** nas Configurações: ligada, o agente usa a tela quando a tarefa pedir; desligada, só no pedido em que você citar `@computer` (antes, citar uma vez liberava a conversa inteira).
- O chip de ações só avisa quando uma falha fica sem solução: se o agente tentou de novo e deu certo, aparece "Concluído".
- O cartão de respostas enviadas ao agente ficou na mesma largura do campo de mensagem.
- Em tarefas de 3 passos ou mais, o agente monta as etapas e você acompanha num painel no canto da conversa, que abre ao lado do texto e recolhe numa pílula: o que já foi feito e o que está em andamento. O progresso aparece também na lista de conversas, e ao terminar as etapas ficam recolhidas na conversa.
- Nova aba **GitHub** no painel direito, com pull requests, issues e Actions do projeto atualizados em segundos: checks, commits, arquivos com diff, comentários, passos e log dos jobs.
- Na mesma aba dá para comentar, revisar, aprovar, fazer merge, fechar e reexecutar Actions, sempre por um clique seu, e levar falha de CI, comentários ou conflitos para o campo da conversa.
- Aviso quando o CI falha, chega um review ou há merge num PR seu.
- O plugin de exemplo `github-pr` saiu: a aba cobre o que ele fazia.
- O número do PR no card de alterações abre a aba, que usa o GitHub CLI (`gh`) já conectado.
- No chat, cada trecho novo da resposta esmaece em 600 ms, inclusive o primeiro, e um link que se completa não corta mais o efeito.
- A rolagem da conversa pela roda do mouse desliza em vez de saltar.
- Atualização de plugin ligado fica pendente, com aviso no botão de configurações, e a versão atual segue funcionando até você aplicar. Dá para restaurar a anterior.
- Trocar a imagem de fundo de um tema passa a valer sem reiniciar.
- Plugins do GitHub são verificados ao abrir o Flux e a cada 6 horas.
- `flux plugin test <pasta>` executa e confere um plugin antes de instalar.
- A instalação de plugins recusa valores inválidos e avisa sobre campos ignorados, conflitos de atalho e contraste baixo. Componentes desconhecidos e conteúdo cortado aparecem na tela.
- Configurações → Plugins mostra uma amostra das cores de cada tema.
- Os agentes consultam o guia de plugins pela ferramenta `flux_plugin_guide`, mesmo sem `@plugin-flux`.
- **Revisar alterações** fecha na hora, sem engasgar em diffs grandes.

## 1.6.0

- Enquanto o agente trabalha, a lista de tarefas dele aparece acima do campo de mensagem.
- Selecione um trecho da conversa e use **Citar seleção** para levá-lo à mensagem.
- Revisar alterações: clique numa linha do diff, escreva um comentário e envie direto ao agente, com o arquivo e o número da linha.
- O agente pode fixar na conversa um endereço, arquivo ou comando para você abrir: o comando é digitado num terminal e só roda quando você aperta Enter.
- `flux chat ls` e `flux chat send <id> "mensagem"`: um agente (ou você, no terminal) lista as conversas e manda mensagem a outra; ocupada, a mensagem entra na fila.
- No macOS o editor volta a salvar arquivos. Arquivos com ACL ou atributo estendido continuam somente leitura.
- **Computer use:** cite `@computer` numa conversa para o agente ver e controlar a sua tela, com botão **Parar** flutuante. Linux (Wayland), Windows (beta) e macOS (beta). Detalhes em [docs/computer-use.md](docs/computer-use.md).
- O seletor de branch também lista as branches que só existem no remoto (`origin/…`) e busca as novidades ao abrir. Escolher uma delas cria a branch local correspondente.
- O modelo e o raciocínio escolhidos numa conversa valem só para ela. Conversas novas começam no padrão do agente; as que já existiam mantêm a escolha.
- Arquivos, PRs e commits citados na resposta do agente viram links: o arquivo abre no editor; PR e commit, na página do repositório.

## 1.5.0

- O seletor de branch funciona como no Claude Code: numa conversa nova, ligue **Worktree** e escolha a branch; a conversa passa a trabalhar numa pasta própria, sem tocar nas alterações da pasta do projeto. Depois da primeira mensagem, a pasta dela fica fixa.
- `@reload` recarrega configuração, plugins, skills, agentes e o estado da tela sem parar o que está rodando.
- Erros longos, como o do Git ao trocar de branch, ficam numa caixa com rolagem e botão de fechar, e somem ao trocar de conversa.

## 1.4.0

- **Revisar alterações** segue a pasta e a branch da conversa, inclusive quando o agente trabalha em outra worktree, e ganhou a visão **Branch inteira**, com o que já foi enviado.
- Cada conversa, de projeto ou de bot, mostra um anel girando enquanto o agente trabalha, com uma piscada sutil ao terminar.
- Trocar para uma branch presa numa worktree do Flux sem alterações agora muda a pasta atual, sem abrir outra: a worktree antiga solta a branch.
- **Nova worktree** já leva os arquivos `.env` do projeto (ou os listados em `.worktreeinclude`) e pode rodar um comando de preparação, como `npm ci`. Ao excluir a última conversa dela, a pasta é apagada se não houver alterações sem commit nem `.env` editado; a branch fica.
- O canal de atualização beta foi removido: há uma versão só, a estável. Quem estava numa versão antiga de teste passa para a próxima estável.

## 1.3.0

- **Windows (beta):** instalador para Windows 10 e 11 x64. Ainda sem instalação de agentes pelo Flux, cofre, Navegador, ditado, notificações e atualização pelo app; o instalador não é assinado e o SmartScreen avisa na primeira execução. Ele foi compilado depois da tag `v1.3.0` e inclui uma correção só do Windows (pasta do terminal de projeto).
- **macOS (beta):** `.dmg` para Apple Silicon, ainda não testado em um Mac. Sem instalação automática de agentes; o app não é assinado pela Apple.
- Citar `@browseros-neo` numa mensagem libera o BrowserOS neo naquela conversa, seja de projeto ou de bot. Antes só o botão do bot liberava.
- No primeiro acesso, o Flux guia em três passos: idioma e tema, agentes e pasta do projeto.
- Claude Code, Codex, OpenCode, Antigravity e Pi podem ser instalados pelo próprio Flux, sem terminal nem senha de administrador (Linux x86_64), no primeiro acesso ou em **Configurações → Provedores**.
- Ao abrir, o Flux atualiza sozinho os agentes que ele instalou e avisa quando os instalados por fora têm versão nova, com botão **Atualizar**.
- As CLIs em `~/.local/bin` e `~/.opencode/bin` são encontradas mesmo fora do `PATH` da sessão.

## 1.2.4

- Cada bot tem função, instruções e memória própria, editáveis pelo botão de ajustes da conversa; o bot anota o que aprende, e um bot criado sem instruções entrevista você.
- Na criação de um bot há modelos prontos (revisor de PR, triagem e resumo do dia) e a escolha do projeto.
- Cada bot pode ter skills próprias e rotinas diárias, com execução manual, pausa e histórico em **Trabalho do bot**. Horários perdidos são registrados, não executados depois.
- É possível repassar uma tarefa a outro bot; um bot também pode propor um repasse, que só roda com a sua aprovação.
- Um bot pode executar uma tarefa de código numa worktree e branch próprias, sem mexer na sua cópia de trabalho; nada é enviado ao GitHub automaticamente.
- As Configurações foram reorganizadas em Geral, Agentes e Sistema, com páginas próprias para Geral, Orquestração e Navegador.
- A resposta do agente surge palavra por palavra, com um esmaecimento suave, em vez de pular em blocos.
- Mais telas e menus abrem e fecham com animação, e a velocidade de todas elas vem de um único ajuste.
- A conversa em andamento na barra lateral não tem mais o fio de luz na borda; o ponto azul continua indicando o trabalho.

## 1.2.3

- O card de alterações minimizado agora fica no cabeçalho, e a lista continua leve com muitos arquivos.
- Na barra lateral, dá para recolher as conversas de um projeto ou a seção "Projetos" inteira, deixando só os bots.
- O selo de branch abaixo do chat segue a worktree em que o agente está trabalhando.

## 1.2.2

- O painel direito abre e fecha separadamente em cada projeto.
- A importação do navegador agora encontra Zen, LibreWolf, BrowserOS, BrowserClaw e instalações Flatpak/Snap.
- Senhas salvas em navegadores baseados no Chromium agora são importadas; no painel do navegador, "Entrar como" preenche e envia o login do site aberto.

- Na barra lateral, o nome do projeto ganhou destaque e as conversas e terminais começam alinhados, todos com ícone.

- Os cartões de conversa saíram do topo: a troca, o nome e o fechamento ficam na barra lateral, que recolhida passa a mostrar todas as conversas.

- O painel lateral abre e fecha com um movimento mais suave, sem reorganizar o conteúdo dele a cada quadro.

- Arquivos agora aparecem em árvore, com pastas; o arquivo aberto usa o painel inteiro, com um botão para voltar, e o editor segue as cores do painel.

- O painel de arquivos ficou mais leve em projetos grandes e passa a listar todos os arquivos, não só os 100 primeiros.

- Com um agente trabalhando, o Flux redesenha a tela cerca de 20 vezes por segundo em vez de 90.
- Abrir uma conversa com muitas ações transfere bem menos dados.

- O botão `Atenção · N` e a lista de pendências saíram da tela. As notificações com o Flux em segundo plano continuam.

## 1.2.1

- Plugins criados pelo agente com `@plugin-flux` são instalados pelo próprio Flux e aparecem em Configurações → Plugins, sem copiar pastas nem rodar comandos.
- Respostas longas no chat ficam mais leves durante o streaming: as imagens citadas no texto são analisadas só quando o texto muda, e só as linhas novas são processadas.

## 1.2.0

- Na conversa de um bot, o botão do globo abre o navegador ao lado, na sessão que o bot usa.
- Cada bot pode usar o navegador do Flux ou o BrowserOS neo, escolhido por você, com qualquer modelo.
- Criar um bot pela tela voltou a funcionar, sem travar o envio de mensagens ao Flux Bot depois.

## 1.1.0

- Mensagem enviada durante o trabalho chega ao agente na hora, mesmo com outra na fila; se for uma tarefa à parte, o agente a guarda na fila.
- O Flux experimental também recebe mensagens no meio do turno.
- O chat mostra a resposta; os avisos que o agente escreve entre as ações ficam no cartão de atividade, e só o mais recente aparece durante o trabalho.
- Textos longos com mais hierarquia: títulos maiores, mais espaço entre blocos e código no meio do texto mais discreto.
- Plugins podem enviar instruções aos agentes enquanto estiverem ligados, e a tela de Plugins avisa quais fazem isso.

## 1.0.0

Primeira versão estável.

- Canais de atualização estável e beta, escolhidos em Configurações → Atualizações.
- Configurações → Atualizações mostra o que há na sua versão, no lugar da lista de versões anteriores.
- Novo e experimental: o agente próprio do Flux ("Flux experimental" no seletor) e o SDK `flux-agent`, com o plano do ChatGPT ou chave de API (OpenAI, OpenCode, OpenKodo, OpenRouter ou endereço próprio), várias contas ao mesmo tempo e a conta no nome de cada modelo.
- `!` chama um modelo; `@` fica com comandos e skills.
- O menu do `@` abre acima da caixa de mensagem, com animação suave.
- O botão de dividir abre um painel por clique, até quatro. Abrir um chat ou terminal pelo "+" não divide a tela.
- Endereços no terminal são clicáveis e abrem no navegador do Flux.
- O Flux experimental retoma a conversa depois de reiniciar, com comandos e resultados.
- Em um projeto sem nenhum commit, o cartão de ambiente explica por que não há branches.
- As releases podem ser assinadas; com a chave pública configurada, o app só instala pacote assinado.
- No seletor, clicar em uma branch aberta em outra worktree leva àquela pasta no Flux.
- Os agentes sabem que, para rodar subagentes em paralelo, cada um precisa de sua worktree.
- Em conversas muito longas, os turnos antigos mantêm a resposta, em vez de aparecerem vazios.
- Voltar a conversa devolve também os anexos da mensagem.
- Os desenhos são gerados em segundo plano e uma vez só, sem travar a interface.
- A conversa consulta o disco bem menos ao redesenhar mensagens que citam imagens.
- Subagentes já encerrados aparecem na lista de atividade do turno; o clique abre a conversa de cada um.
- A opção de reduzir movimento não cita mais o grafo de orquestração, que foi removido.
- Em conversas que pedem aprovação, só o aplicativo aprova, muda o modo ou exclui; um agente não consegue mais liberar a si mesmo.
- Com a barra lateral recolhida, passar o mouse sobre um projeto ou conversa abre um painel com o nome do projeto e as conversas dele.
- O agente pode desenhar diagramas e mockups dentro da resposta, em SVG, com qualquer modelo; dá para copiar como imagem, baixar e expandir.
- Nas listas de alterações, os códigos do Git (como "?") viraram ícones com o nome do estado na dica; arquivos em conflito aparecem marcados.
- O seletor de branch mostra todas as branches locais; a que está em uso em outra worktree aparece marcada, em vez de sumir.
- Cada subagente em execução aparece em uma pílula, lado a lado, que some quando ele termina; o clique abre uma janela com o chat dele, para acompanhar a tarefa ou escrever direto a ele, com escolha de modelo.
- Blocos de código têm um botão de copiar no canto.
- Com a barra lateral recolhida, a atividade aparece como um ponto no canto da conversa, sem o fio de luz deformado.
- A atividade do agente virou uma pílula abaixo da resposta, com o que está sendo feito, a contagem e o tempo; o clique mostra as ações.
- Com um painel de plugin aberto, os botões da janela ficam no canto superior direito e o painel se recolhe por uma seta, sem um segundo X.
- O botão de voltar na sua mensagem agora volta a conversa: remove a mensagem e as respostas seguintes, restaura os arquivos e devolve o texto ao campo.
- Escolher uma branch no seletor troca a branch da pasta atual; worktree só em "Nova worktree".
- O Flux de desenvolvimento mostra "DEV" ao lado do nome na barra lateral.
- O painel de orquestração saiu. Os subagentes aparecem em um card flutuante acima da conversa, que abre uma janela com os detalhes.
- Na barra lateral, o botão de excluir não cobre mais o indicador de atividade.
- Vários subagentes na mesma pasta não travam mais: eles entram em fila e cada um roda na sua vez.
- Enquanto um subagente trabalha, o Flux continua atendendo as outras chamadas do agente.

## 0.0.11-beta

- Sem mudanças no aplicativo em relação à 0.0.10-beta: só um novo teste automático da retomada de um agente que aguarda permissão.

## 0.0.10-beta

- Interface redesenhada: superfícies arredondadas, cores neutras e conversas em árvore na barra lateral.
- Flux Bot é um chat único, com `#` para o projeto e `@` para o bot. Cada bot ganha um personagem animado, pode começar uma nova conversa e pode ser removido.
- Projetos podem ser fixados no topo da barra lateral e reordenados arrastando o nome. "Ditado" agora se chama "Voz".
- O seletor de branch abre sem espera, mesmo com milhares de branches, e ganhou animação própria.
- O Flux pode ser usado em inglês: escolha o idioma em Configurações → Aparência, ou deixe seguir o do sistema.
- Memória e Cofre ficam em um painel só.
- As perguntas de agentes que limpam o ambiente, como o Codex, voltam a aparecer.
- Fechar e reabrir o Flux com um agente trabalhando não deixa mais o app sem canal privado: a janela nova o retoma sem interromper o agente.
- O navegador do painel ocupa todo o espaço, sem faixas em volta da página.
- Imagens citadas pelo agente viram miniatura no chat, sem o nome do arquivo; o clique abre em tela cheia e Esc fecha.

## 0.0.9-beta

- Conversas longas voltam a abrir. O histórico passava do limite de uma mensagem, a aba ficava vazia e aparecia o aviso de canal privado indisponível.
- Um serviço que sobrou sem canal privado é trocado sozinho ao abrir o Flux, se estiver ocioso.
- Imagens citadas pelo agente viram miniatura no chat, sem o nome do arquivo; o clique abre em tela cheia e Esc fecha.
- O botão Push funciona em branch que rastreava outra, como a criada a partir de `origin/main`.

## 0.0.8-beta

- Flux Bot abre como uma página, e os bots que ele cria aparecem na barra lateral com conversa própria. No painel compacto ficam empilhados, com o estado de cada um, o seletor de modelo e o microfone.
- Bots usam o navegador do Flux por padrão e perguntam antes de usar outro. Os logins agora ficam salvos, e cada bot só os usa depois de autorizado em "Meus logins".
- Importe cookies e favoritos de outro navegador em Configurações → Plugins, e apague tudo quando quiser. Senhas não são importadas.
- O pacote instala um perfil AppArmor para o Chromium do plugin abrir no Ubuntu com o sandbox ligado.
- O card de alterações mostra os checks do GitHub, com o botão "Corrigir CI" para enviar as falhas à conversa.
- O card Ambiente abre outra branch local em uma worktree, sem mexer na atual.
- Fila de mensagens do bot visível, e um segundo modelo de ditado em português (TinyASR) em Configurações → Ditado.
- Links locais abrem no navegador integrado, e as imagens do chat podem ser ampliadas.
- A memória do assistente começa desligada: ative no popover Memória. Quem já usava precisa ativar de novo.
- Perguntas do agente voltam a aparecer mesmo quando chegam antes de a conversa carregar.

## 0.0.7-beta

- Notificações com som quando um agente termina, falha ou espera você e o Flux está em segundo plano; dá para desligar o aviso e o som em Configurações → Notificações.
- Conversas longas deixam de pesar a janela: só as mensagens perto da área visível são montadas, o que alivia a rolagem, o painel direito e as animações.
- Ditado por voz no campo de mensagem (microfone ou `Ctrl+Shift+M`), transcrito no próprio computador; o modelo é baixado no primeiro uso.
- Mensagem enviada enquanto o agente trabalha vai direto a ele, que decide se a inclui na tarefa atual ou deixa para depois. A fila continua para agentes sem esse suporte.
- Fechar o painel de uso e limites deixa de ter atraso.
- Plugins ativos com item na barra (como um medidor de TPS) voltam sozinhos ao reabrir o Flux.
- Menos consumo de tokens: o perfil de orquestração e a memória deixam de ser repetidos a cada mensagem.
- Suas conversas deixam de ter o teto de 400 mil do Flux: a compactação é a que você configurar no agente, e o medidor mostra esse limite (ou a janela inteira do modelo). O teto vale só para subagentes, que agora compactam antes de serem interrompidos.
- O card de alterações agora faz commit, push, criação de PR e merge. A mensagem do commit pode ser escrita à mão ou pedida ao agente da conversa. PR e merge usam a CLI `gh` autenticada.
- Renomeie uma aba também pelo botão direito.

## 0.0.6-beta

- O chat agora mostra os subagentes em uma faixa expansível acima da mensagem. Acompanhe o modelo e a atividade, abra a conversa delegada ou cancele uma tarefa em execução. Chamadas internas aparecem quando o provedor envia esses dados.
- A orquestração recupera delegações ao reconectar, coordena tarefas por workspace e protege o checkout principal quando falta a worktree de uma conversa.
- O terminal mostra avisos OSC 9 e 777 na lista de atenção. Os plugins ganham gráficos, painéis divididos, limite de tempo para respostas e reinícios automáticos limitados.
- O repositório inclui scripts de backup e restauração do perfil Linux e de controle do cache de compilação.

**Atualização no Linux** — A CLI do pacote Debian passa de `flux` para `flux-ade` para evitar conflito com o FluxCD. Antes de atualizar, feche o app e pare o daemon com a CLI da versão instalada. Se o pacote anterior fornece `/usr/bin/flux`, use `/usr/bin/flux daemon stop`. Depois da atualização, use `flux-ade daemon stop`. Atualize também os atalhos e scripts que usam o nome antigo.

## 0.0.5-beta

- Branch ou worktree da conversa sempre visível, com o card Ambiente.
- Correção de falhas de segurança em uma dependência (zbus).

## 0.0.4-beta

- Abertura mais rápida: projetos e conversas não esperam a consulta de consumo das contas.
- Ao voltar para uma aba, a conversa aparece no fim.
- Uma luz circula a borda da aba enquanto o agente trabalha.
