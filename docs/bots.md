# Trabalho recorrente dos bots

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
