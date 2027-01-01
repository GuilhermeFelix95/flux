# Computer use

O agente vê e controla a sua tela. Em **Configurações → Computer use** você escolhe:

- **Ligado:** qualquer agente, em qualquer conversa (inclusive bots e subagentes), usa a tela
  quando a tarefa pedir.
- **Desligado (padrão):** só no pedido em que você citar `@computer`. Terminada a resposta, o
  acesso acaba.

## Como ele age

1. `computer_open` abre um app ou o traz para a frente.
2. `computer_elements`, `computer_press` e `computer_set_text` usam a árvore de acessibilidade.
3. `computer_screenshot`, mouse e teclado entram quando a árvore não basta (páginas web, por
   exemplo).

Ao terminar, ele fecha com `computer_close` apenas as janelas que ele abriu.

## Controle e privacidade

- Enquanto ele usa a tela aparece um botão **Parar** flutuante; o atalho é `Ctrl+Alt+Esc`.
- Uma conversa usa a tela por vez; as outras esperam.
- As capturas ficam numa pasta temporária, são apagadas no fim da resposta e não entram no
  banco do Flux. O provedor do modelo as recebe, e o Claude Code ou o Codex podem guardar o
  próprio histórico.

## Sistemas

- **Linux:** GNOME ou KDE em Wayland, pelos portais (controle remoto, captura e atalho). Na
  primeira vez o sistema pede autorização. Testado no GNOME 50.
- **Windows (beta):** testado só no GitHub (captura, clique e digitação no Bloco de Notas).
- **macOS (beta):** compilado no GitHub, ainda não testado num Mac de verdade. No primeiro
  uso o Flux abre os Ajustes: ligue o Flux em **Acessibilidade** e em **Gravação de Tela** e
  mande a mensagem de novo. Como o app não é assinado pela Apple, depois de atualizar pode ser
  preciso remover o Flux dessas listas e adicionar de novo.

## Limites conhecidos

- No Wayland a acessibilidade não informa a posição dos elementos: eles são acionados direto.
- Alguns itens de lista do GTK4 (como a barra lateral das Configurações) não aceitam ação.
- Navegadores Chromium não publicam o conteúdo das páginas na árvore.
- Acentos são digitados por tecla morta, como num teclado ABNT2.
