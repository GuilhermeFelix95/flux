# Flux experimental e o SDK `flux-agent`

O `flux-agent` é o agente de código próprio do Flux e o SDK em Rust que o forma. Licença
[Apache 2.0](../LICENSE). Está **experimental**: a API pode mudar entre versões.

- [Conectar uma conta](#conectar-uma-conta)
- [Usar no app](#usar-no-app)
- [Usar no terminal](#usar-no-terminal)
- [Usar como SDK](#usar-como-sdk)
- [Como o motor funciona](#como-o-motor-funciona)
- [Segurança](#segurança)
- [Testes realizados](#testes-realizados)
- [Limites conhecidos](#limites-conhecidos)

## Conectar uma conta

No app: **Configurações → Flux experimental**. No terminal:

```bash
flux agent login                          # pergunta: assinatura do ChatGPT ou chave de API
flux agent login key openrouter           # chave de um provedor; lida da entrada
flux agent login key custom https://servidor/v1
flux agent status
flux agent logout [conta]                 # sem a conta, sai de todas
```

No pacote `.deb` o executável é `flux-ade`.

| Conta | Como é cobrada | Observação |
| --- | --- | --- |
| `chatgpt` | limites do seu plano | [Sign in with ChatGPT para apps de código aberto](https://developers.openai.com/siwc/token-sharing-open-source) |
| `openai` | por uso | chave de platform.openai.com |
| `opencode` | créditos | os modelos gratuitos só funcionam dentro do próprio OpenCode |
| `opencode-go` | assinatura Go | |
| `openkodo` | assinatura ou créditos | |
| `openrouter` | créditos | |
| `custom` | do servidor | qualquer endereço compatível com a API Responses |

Várias contas ficam ligadas ao mesmo tempo, uma por provedor.

## Usar no app

Escolha **Flux experimental** no seletor. Cada modelo aparece como `modelo · conta`. Não há modelo
padrão: você escolhe na conversa, ou fixa um em Configurações para as conversas novas. Um subagente
herda o modelo da conversa; outro só quando você o cita pelo nome. Trocar de conta no meio da
conversa mantém o histórico (menos o raciocínio cifrado, que só a conta de origem lê).

## Usar no terminal

```bash
export FLUX_AGENT_MODEL=conta:modelo      # sem o valor, o comando lista as opções
flux agent run "corrija o teste que falha"    # pergunta antes de editar ou rodar comandos
flux agent run --yes "..."                    # aprova tudo: só em pasta descartável
flux agent run --flux-tools "..."             # com as ferramentas do Flux
flux agent acp                                # fala ACP em stdio
```

| Variável | Efeito |
| --- | --- |
| `FLUX_AGENT_MODEL` | `conta:modelo` |
| `FLUX_AGENT_EFFORT` | nível de esforço aceito pelo modelo |
| `FLUX_AGENT_WINDOW` | janela de contexto, em tokens |
| `FLUX_AGENT_HOME` | pasta das contas (padrão `~/.config/flux/agent`) |
| `FLUX_AGENT_TRACE=1` | mostra entrada e cache de cada pedido |

## Usar como SDK

```toml
[dependencies]
flux-agent = { git = "https://github.com/GuilhermeFelix95/flux", tag = "v1.0.0" }
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
anyhow = "1"
```

```rust
use flux_agent::{Agent, AllowAll, Auth, Event, Options};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let auth = Auth::api_key(std::env::var("OPENAI_API_KEY")?);
    let mut agent = Agent::new(auth, Options::new("SEU_MODELO", "."))?;
    agent
        .run("Corrija os testes", &AllowAll, &mut |event| {
            if let Event::Text(delta) = event {
                print!("{delta}");
            }
        })
        .await?;
    println!("{:?}", agent.usage());
    Ok(())
}
```

Outro provedor: `Auth::provider_key(chave, "openrouter", "")?`, ou
`Auth::provider_key(chave, "custom", "https://servidor/v1")?`.

| Tipo | Para quê |
| --- | --- |
| `Agent` | a conversa: `run`, `compact`, `connect` (servidor MCP), `usage` |
| `Options` | `model`, `root` (pasta do projeto), `effort`, `window` |
| `Approver` | decide se uma ação que mexe na máquina pode rodar; `AllowAll` aprova tudo |
| `Event` | texto e raciocínio em fluxo, início e fim de ferramenta, uso do contexto, avisos |
| `Outcome` | `Done` ou `Truncated` (limite de saída ou de passos) |
| `Auth`, `Api`, `Model` | credencial, cliente HTTP e modelos da conta |
| `McpServer` | comando de um servidor MCP por stdio |

```rust
use flux_agent::Approver;

struct OnlyReads;

impl Approver for OnlyReads {
    async fn approve(&self, _id: &str, _title: &str, kind: &str) -> bool {
        kind == "read"
    }
}
```

Descartar o futuro de `run` cancela o turno; o histórico continua válido para o próximo.

## Como o motor funciona

```
mensagem → pedido à Responses API → o modelo pede ferramentas → Approver → executa
              ↑_____________________________ resultados ______________|
           até o modelo responder sem pedir nada (no máximo 100 passos)
```

| Arquivo em `crates/flux-agent/src` | Responsabilidade |
| --- | --- |
| `agent.rs` | o laço, permissões e contexto |
| `api.rs` | HTTP e SSE, provedores, lista de modelos |
| `auth.rs`, `oauth.rs` | contas em disco e login com ChatGPT |
| `tools.rs` | `read`, `edit`, `write`, `bash` |
| `context.rs` | limpeza de saídas antigas |
| `mcp.rs` | cliente MCP por stdio |
| `acp.rs` | o agente visto pelo app (ACP) |
| `cli.rs` | `flux agent …` |

O `AGENTS.md` (ou `CLAUDE.md`) da pasta do projeto entra no contexto, até 16 mil caracteres.

### Onde economiza tokens

- Instruções curtas e quatro ferramentas próprias.
- Prefixo estável: instruções, ferramentas e histórico antigo não mudam entre pedidos, para o cache
  de prompt valer.
- Cabeçalho `session-id` fixo: no plano do ChatGPT, sem ele o cache quase nunca era reaproveitado
  (8 pedidos idênticos, 0 tokens do cache; com ele, 6011 de 6014).
- Leitura de até 400 linhas e saídas com teto de 16 mil caracteres, guardando começo e fim.
- Reler um trecho sem mudança devolve um aviso de uma linha.
- Acima de 60% da janela saem saídas antigas (só se o corte for grande); acima de 80%, a conversa é
  resumida.

### Fora da OpenAI

As ferramentas vão sem `namespace` e o pedido sem `include` e `prompt_cache_key`. O esforço é
trocado pelo mais próximo que o modelo aceita.

### Ferramentas do Flux

No app, o agente recebe o mesmo servidor MCP dos outros: desenhos, perguntas, credenciais,
subagentes e bots. Delegar, criar ou cancelar tarefas pede permissão; desenhar e perguntar não.

### Retomada

A conversa é gravada a cada passo em `sessions/` (dentro da pasta das contas, legível só pelo dono),
com os comandos e os resultados. Depois de reiniciar, o agente continua de onde parou. Arquivos sem
uso há 60 dias são apagados. No SDK: `agent.persist_to("conversa.json")?`.

## Segurança

- Credenciais em `~/.config/flux/agent/auth/<conta>.json`, legíveis só pelo dono (0600).
- A chave é conferida com o provedor antes de gravar e só é enviada ao endereço dele. Endereço
  próprio exige `https`, salvo em `localhost`.
- No app, a chave digitada passa só pelo canal privado da janela até o `flux agent`, pela entrada
  padrão: não vai em argumentos nem em registros.
- O histórico em `sessions/` contém o que o agente leu do projeto.
- Editar e rodar comandos passam pelo `Approver`. `--yes` e `AllowAll` aprovam tudo, e o agente
  então roda comandos com as suas permissões.

Para relatar uma falha, veja [SECURITY.md](../SECURITY.md).

## Testes realizados

### Suíte automática

`cargo test --workspace --locked` cobre o SDK sem rede e sem gastar cota: um servidor falso da
Responses API confere o que é enviado (cabeçalhos, ferramentas, histórico) e o que volta. Os casos
incluem o laço de ferramentas, permissão negada, cancelamento, limpeza e resumo de contexto,
servidores MCP, várias contas, provedores fora da OpenAI e a validação do endereço próprio.

### Flux experimental e Codex nas mesmas tarefas

`scripts/agent-bench.py` cria um repositório descartável por tarefa e confere o resultado com um
teste que o agente não vê. Medição de 31/12/2026, com o mesmo modelo e o mesmo nível de esforço
nos dois agentes, ferramentas do Flux ligadas em ambos, 7 tarefas, 2 vezes cada.

| Agente | Certas | Entrada | Do cache | Entrada nova | Saída | Tempo total |
| --- | --- | --- | --- | --- | --- | --- |
| Flux | 14/14 | 471,7 mil | 95,1% | 23,0 mil | 11,3 mil | 409 s |
| Codex | 14/14 | 2199,1 mil | 95,9% | 89,6 mil | 25,1 mil | 659 s |

Médias por execução:

| Tarefa | Agente | Certas | Entrada | Do cache | Saída | Tempo |
| --- | --- | --- | --- | --- | --- | --- |
| Corrigir um bug | Flux | 2/2 | 14,0 mil | 94% | 0,4 mil | 28 s |
| Corrigir um bug | Codex | 2/2 | 116,4 mil | 96% | 1,4 mil | 39 s |
| Implementar uma função a partir do README | Flux | 2/2 | 11,7 mil | 92% | 0,6 mil | 17 s |
| Implementar uma função a partir do README | Codex | 2/2 | 111,1 mil | 95% | 1,5 mil | 38 s |
| Renomear em vários arquivos | Flux | 2/2 | 13,9 mil | 94% | 0,4 mil | 22 s |
| Renomear em vários arquivos | Codex | 2/2 | 88,8 mil | 94% | 1,2 mil | 32 s |
| Achar um valor em 40 arquivos | Flux | 2/2 | 9,8 mil | 96% | 0,2 mil | 11 s |
| Achar um valor em 40 arquivos | Codex | 2/2 | 93,6 mil | 95% | 0,7 mil | 23 s |
| Depurar um teste que falha | Flux | 2/2 | 17,7 mil | 95% | 0,6 mil | 20 s |
| Depurar um teste que falha | Codex | 2/2 | 110,4 mil | 95% | 1,5 mil | 40 s |
| Sessão longa: editar 10 arquivos, um a um | Flux | 2/2 | 145,7 mil | 97% | 2,2 mil | 68 s |
| Sessão longa: editar 10 arquivos, um a um | Codex | 2/2 | 433,0 mil | 97% | 3,4 mil | 88 s |
| Vários bugs no mesmo projeto | Flux | 2/2 | 22,9 mil | 89% | 1,2 mil | 38 s |
| Vários bugs no mesmo projeto | Codex | 2/2 | 146,4 mil | 95% | 2,8 mil | 69 s |

Como ler: as tarefas são pequenas e sintéticas, e os dois acertaram todas, então o teste **não
compara a qualidade** dos agentes. Ele mostra o gasto de tokens e o tempo nessas tarefas. Resultados
variam entre execuções e entre modelos.

Para repetir (gasta a cota da sua conta):

```bash
cargo build --release -p flux-cli
scripts/agent-bench.py --flux target/release/flux --model SEU_MODELO --runs 2
```

## Limites conhecidos

- Provedores de chave precisam falar a API Responses.
- Só servidores MCP por stdio.
- Não lê imagens anexadas.
- Quando o provedor não informa a janela de contexto, ela é presumida em 200 mil tokens.
