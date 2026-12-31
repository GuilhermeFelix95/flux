# Como contribuir

Qualquer pessoa pode abrir uma issue ou um pull request. Quem decide o que entra e faz o merge é o
mantenedor, [@GuilhermeFelix95](https://github.com/GuilhermeFelix95).

## Antes de começar

Para mudanças grandes (nova funcionalidade, protocolo, dependência), abra uma issue antes: evita
trabalho que não vai entrar.

## Fluxo

1. Faça um fork e crie uma branch a partir da `main`, uma por assunto.
2. Faça a mudança pequena e focada, com teste quando houver comportamento novo.
3. Rode as verificações abaixo.
4. Abra o pull request descrevendo o que mudou, por quê e como foi testado.

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

O CI roda `lint`, `test`, `audit` (licenças e vulnerabilidades) e `package`; os quatro precisam
passar. A `main` não aceita push direto nem force push.

## Regras do projeto

- Arquitetura e regras em [`specs/`](specs/); interface em [DESIGN.md](DESIGN.md).
- Textos da interface em português e inglês (`tr!` e `trf!`).
- Nada de chaves, tokens ou dados pessoais em código, testes, registros ou capturas de tela.
- Ao contribuir, você concorda em licenciar a contribuição sob a [Apache 2.0](LICENSE) (seção 5).
