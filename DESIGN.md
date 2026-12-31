# Design do Flux

Direção aprovada em 2026-12-30: **A · Calma** (`specs/mockups/flux-v30-minimalista.html`).
Detalhes e tokens em `specs/04-ui-design-system.md`.

## Regras

- Minimalista: um lugar para cada coisa; o secundário aparece no hover ou sob demanda.
- Neutro: botões, avatares, chips e iniciais são monocromáticos. Cor só indica estado
  (azul trabalhando/foco, âmbar precisa de você, verde concluído, vermelho erro).
- Sem gradientes decorativos nem paletas coloridas "de IA".
- Ações por ícone com dica; botões de texto só em decisões.
- Cores, raios e medidas vêm de `crates/flux-app/src/theme.rs`.
- Peças repetidas vivem em `crates/flux-app/src/components/`; telas não as recriam.

## Alinhamento

- Barra lateral: ícone em coluna de 18px; o texto de todas as linhas começa no mesmo ponto.
- Conversa: texto, cartões e caixa de mensagem na mesma coluna; o marcador do turno fica na margem.
- Horário, copiar e voltar aparecem no hover.
- Nada flutua sobre texto: card e pílula de alterações têm coluna ou faixa própria.
- Um título por tela.

## Componentes

| Arquivo | Peças |
| --- | --- |
| `icon.rs` | `icon`, `icon_button` |
| `button.rs` | `button` (`Primary`, `Secondary`, `Danger`) |
| `row.rs` | `row`, `hover_action` |
| `status.rs` | `dot`, `state_glyph`, `spinner` |
| `avatar.rs` | `avatar`, `square` |
| `surface.rs` | `backdrop`, `dialog`, `card`, `tray` |
| `layout.rs` | `section_label` |
| `switch.rs` | `switch_track` |
