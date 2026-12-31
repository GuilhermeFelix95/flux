# Trabalho dos bots

Abra a conversa de um bot e clique em **Trabalho do bot**. A página reúne suas skills, rotinas e as 40 execuções mais recentes. A conversa continua sendo o lugar para responder perguntas e aprovar ações. O resumo acima dela indica quando o bot precisa de você.

## Criar e testar um resumo diário

1. Crie um bot ou abra um existente e escolha seu projeto em **Editar bot**.
2. Em **Trabalho do bot**, escolha **Usar modelo: Resumo do dia**.
3. Revise a tarefa e o horário local, no formato `09:00`, e salve.
4. Clique em **Executar agora** para testar a rotina. O resultado aparece em **Execuções e entregas** e na conversa.
5. Use **Editar** para ajustar a tarefa ou o horário e **Pausar** para interromper os próximos disparos.

As rotinas desta versão são diárias, no fuso do computador. Usam o projeto, o provedor, o modelo e as permissões atuais do bot. Uma rotina em “Perguntar” continua pedindo as aprovações necessárias. Trocar o projeto do bot altera também o projeto das próximas execuções.

O computador e o Flux precisam estar em execução. Há uma tolerância de 90 segundos para o disparo. Atrasos maiores, inclusive suspensão e desligamento, ficam registrados no histórico e não são executados automaticamente. Use **Executar agora** para retomar uma tarefa perdida. Se vários dias passaram, um registro representa o intervalo perdido; a próxima execução segue no horário habitual.

Um bot ocupado não recebe outra rotina na fila: o horário fica registrado como perdido, com o motivo. Uma rotina pausada ainda permite testes manuais. Após uma interrupção do daemon, execuções sem conclusão são marcadas como interrompidas; nenhuma ação é repetida automaticamente.

## Skills por bot

Em **Nova skill**, escreva o nome e as instruções reutilizáveis. Também é possível adicionar uma skill instalada, dentre as disponíveis no projeto do bot. Nesse caso, o bot recebe uma referência ao `SKILL.md` instalado; o arquivo precisa continuar disponível.

Na conversa, ensine uma tarefa e peça **“salve isso como skill”**. O bot usa `flux_bot_save_skill`, e a sugestão fica desativada. Revise as instruções na página e clique em **Ativar**. Skills ativadas acompanham os próximos pedidos desse bot e as execuções de suas rotinas. É possível editar, desativar ou remover cada uma.

A seleção de skills adiciona instruções ao bot; as permissões continuam sendo configuradas separadamente. Skills não são uma restrição de acesso às ferramentas. Não armazene segredos nas instruções.

## Histórico e limites

O histórico distingue execuções em andamento, aguardando aprovação, concluídas, falhas, canceladas, interrompidas e horários perdidos. As entregas aparecem como prévia; **Abrir conversa** dá acesso ao relatório completo e ao histórico anterior.

Remover uma rotina preserva as execuções anteriores. Remover o bot apaga suas skills, rotinas e execuções. Há um limite de 20 skills e 20 rotinas por bot. O banco tem uma nova migração e uma cópia de segurança é feita antes de atualizar bancos existentes.

## Delegar uma tarefa para outro bot

1. Abra **Trabalho do bot** na conversa do bot de origem e escolha **Delegar tarefa**.
2. Descreva a tarefa completa, as fontes, a entrega e o que exige aprovação.
3. Clique em **Delegar para…** no bot destinatário. A lista mostra somente outros bots do mesmo workspace e com o mesmo modo de permissão.
4. Consulte **Repasses entre bots**, disponível na página de trabalho dos dois bots. O registro mostra origem, destino, tarefa, estado, erro e prévia do resultado. **Abrir conversa** leva à conversa do destinatário, onde ficam a execução completa, perguntas, aprovações e o cancelamento.

Este primeiro recorte é um repasse único iniciado pelo usuário na interface autenticada. O MCP não pode executar repasses; apenas registrar propostas. A execução usa a conversa, o modelo, as instruções, a memória e as skills do destinatário; somente o texto da tarefa é repassado pela origem. O histórico e a memória da origem não são copiados. Bots sem projeto próprio também podem compartilhar o workspace hospedeiro; confira o projeto em **Editar bot** antes de delegar.

Os dois bots precisam estar livres: sem turno, fila, pergunta, aprovação, rotina em execução, subagente ou follow-up pendente. Enquanto o repasse está ativo, ambos ficam reservados: novos pedidos e rotinas são recusados, assim como exclusão do bot/projeto/workspace, mudança de projeto, provedor, modelo ou permissão e reinício/retorno da conversa. O destinatário não pode criar subagentes nem follow-ups. Essas regras também impedem A→B→A e repasses simultâneos que envolvam o mesmo bot. Outros trabalhos no workspace continuam seguindo as regras já existentes do Flux; este recurso não isola arquivos em uma worktree.

Os modos persistentes não são alterados. Aprovações anteriores de ferramentas válidas para a sessão não autorizam automaticamente ações do repasse. Durante essa execução, **aprovar na sessão** vale apenas para a ação atual. Cancelar na conversa destinatária libera os dois bots quando o turno termina. O repasse não é reenviado automaticamente para um modelo reserva. Se a conexão cair antes da confirmação, tentar novamente o mesmo repasse no app aberto não cria outra execução. Falhas de envio liberam a reserva e ficam registradas; um daemon reiniciado marca repasses inconclusos como interrompidos, sem repetir ações automaticamente. O histórico dos dois bots mostra quando o destinatário aguarda aprovação. Repasses concluídos preservam uma prévia do resultado mesmo se o turno for removido da conversa; excluir um dos bots remove seus registros de repasse.

### Propostas feitas pelo bot

Na conversa de um bot persistente, peça para ele propor um repasse a outro bot. A ferramenta `flux_propose_bot_handoff` lista destinatários do mesmo workspace e modo de permissão e registra a tarefa sem executá-la. Em **Trabalho do bot** da origem, leia a tarefa e escolha **Aprovar e executar** ou **Descartar**. Aguarde o turno da origem terminar antes de aprovar. Se o destino estiver ocupado, a proposta não entra na fila. Mudanças de workspace ou modo de permissão podem invalidar a proposta; nesse caso, descarte e peça outra. Cada bot pode ter até cinco propostas pendentes, e o destinatário só vê o repasse após a aprovação.

## Executar código em uma worktree

1. Abra **Trabalho do bot → Tarefa em worktree**, descreva a mudança e clique em **Executar em worktree**. O projeto precisa estar na raiz de um repositório Git com pelo menos um commit.
2. O Flux cria uma branch local `flux/bot-…` a partir do `HEAD` do workspace do bot. Alterações ainda não commitadas não são copiadas. A sessão separada usa o provedor, o modelo configurado, o perfil e as skills do bot.
3. Em **Tarefas em worktree**, confira o caminho, a branch, o estado, o resumo e o commit, se a branch avançou. **Abrir execução** leva à conversa da tarefa, inclusive para revisar aprovações. Se não houver commit, os arquivos editados ainda podem estar na worktree.

A branch e a worktree ficam no disco mesmo se a tarefa falhar, para que você possa revisar ou recuperar o trabalho. Não há push, merge nem PR automáticos. Uma worktree separa cópias de trabalho do Git; não é uma sandbox. Para essas tarefas, o modo Autônomo é reduzido a Autoeditar, de modo que comandos ainda exigem aprovação. O Flux não reenvia automaticamente uma tarefa de código para um modelo reserva.

### Implementação e validação do repasse

O contrato é `acp.bot_work_action` com `action: "delegate"`, `thread_id`, `target_thread_id`, `task` (até 4.000 caracteres, sem segredos) e `request_key` (a mesma chave ao repetir um envio sem confirmação). O servidor exige o canal autenticado da UI antes de executar qualquer ação de trabalho do bot. `acp/bot_delegation.rs` concentra admissão, reserva e histórico. As migrações `0008` a `0011` armazenam os repasses, suas entregas, as chaves de reenvio e o contexto das propostas, com backup automático antes de atualizar bancos existentes.

A admissão trava as sessões em ordem estável, revalida workspace e permissão persistidos e reserva ambos sob o mutex do banco. Um mutex de ciclo de vida serializa a admissão com exclusões, edição de perfil/projeto e criação de subagentes e follow-ups. Remover projeto ou workspace reserva o proprietário antes de qualquer efeito no cofre, nos agentes, nos terminais ou no Git. Gatilhos no banco também impedem exclusões por cascata enquanto há repasse ativo. O envio do prompt valida a reserva novamente sob o lock da sessão e associa o turno à execução. A finalização do turno e a recuperação do banco liberam a reserva. Se a gravação terminal falhar, o daemon tenta novamente só a persistência, sem reenviar o prompt. As barreiras nos caminhos de prompt, rotina, configuração e criação de subagente/follow-up mantêm as mesmas restrições fora da tela.

Testes direcionados:

```bash
cargo test -p flux-daemon bot_delegation --lib --offline
cargo test -p flux-daemon bot_ --lib --offline
cargo test -p flux-daemon db::tests --lib --offline
cargo test -p flux-app bot_work_ --offline
```

Os testes do daemon usam canais de comandos controlados, sem chamar um modelo externo, para verificar admissão concorrente, ciclos, permissões de sessão, bloqueio de edições, falha de envio, conclusão, cancelamento e recuperação após reinício. Os testes da tela verificam escolha do destinatário, envio único e preservação de rascunhos após falha.

No socket público, as operações MCP que criam subagentes, follow-ups ou bots exigem uma capacidade efêmera emitida pelo daemon para o servidor MCP stdio da sessão ACP. Informar apenas `parent_thread_id` não autentica a sessão. A capacidade pressupõe um provedor ACP confiável; não cria isolamento entre processos do próprio usuário.
