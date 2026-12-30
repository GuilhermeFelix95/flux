# Changelog

Cada release do GitHub usa o texto da sua seção daqui.

## Não lançado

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
