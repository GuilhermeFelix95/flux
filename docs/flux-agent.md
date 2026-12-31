# Flux experimental (`flux-agent`)

O agente de código próprio do Flux, e o SDK que o forma. Experimental.

## Conectar

```bash
flux agent login          # pergunta: assinatura do ChatGPT ou chave de API
flux agent status
flux agent logout
```

No app: **Configurações → Flux experimental** conecta, desconecta e, se você quiser, fixa o
modelo das conversas novas (nada vem marcado).

No pacote `.deb` o executável é `flux-ade`. A credencial fica em `~/.config/flux/agent/auth/`
(só o dono lê; `FLUX_AGENT_HOME` muda a pasta). Contas extras: Configurações → Contas.

- **ChatGPT:** usa o [Sign in with ChatGPT para apps de código aberto](https://developers.openai.com/siwc/token-sharing-open-source),
  com os limites do seu plano (Plus ou Pro).
- **Chave de API:** cobrada por uso na sua conta da OpenAI.

No Flux, escolha **Flux experimental** no seletor de modelos.

## Várias contas

Cada conta fica em `auth/<conta>.json` e todas aparecem juntas no seletor, como
`modelo · conta`. Entrar em uma não desconecta as outras; `flux agent logout openkodo` sai de uma.
Em `FLUX_AGENT_MODEL`, use `conta:modelo` (sem a conta, vale a primeira ligada).

## Provedores da chave de API

Em Configurações → Flux experimental → Chave de API: OpenAI, OpenCode, OpenCode Go, OpenKodo, OpenRouter ou outro
endereço compatível com a API Responses. A chave é conferida com o provedor antes de ser gravada
(`auth/<conta>.json`, 0600) e só é enviada ao endereço dele. Pelo terminal:

```
flux agent login key opencode            # a chave é lida da entrada
flux agent login key custom https://servidor/v1
```

Fora da OpenAI as ferramentas vão sem `namespace` e sem `include`/`prompt_cache_key`. Os modelos
gratuitos do OpenCode não aparecem: o serviço só os atende dentro do próprio OpenCode.

## Terminal

```bash
flux agent run "corrija o teste que falha"      # pergunta antes de editar ou rodar comandos
flux agent run --yes "..."                       # aprova tudo: só em pasta descartável
```

`FLUX_AGENT_MODEL` (obrigatório no `run`) e `FLUX_AGENT_EFFORT` (`low`, `medium`, `high`)
escolhem modelo e esforço.

## Como SDK (Rust)

```rust
use flux_agent::{Agent, AllowAll, Auth, Event, Options};

let auth = Auth::api_key(std::env::var("OPENAI_API_KEY")?);
let mut agent = Agent::new(auth, Options::new("MODELO", "."))?;
agent
    .run("Corrija os testes", &AllowAll, &mut |event| {
        if let Event::Text(delta) = event {
            print!("{delta}");
        }
    })
    .await?;
println!("{:?}", agent.usage());
```

Implemente `Approver` para decidir o que pode rodar.

## Ferramentas do Flux

No app, o Flux experimental recebe o mesmo servidor MCP dos outros agentes: desenhos, perguntas,
credenciais, subagentes e bots. Delegar, criar ou cancelar tarefas pede permissão; desenhar e
perguntar não. No terminal: `flux agent run --flux-tools`.

**Modelo:** não há padrão; você escolhe no seletor. Um subagente herda o modelo da conversa;
outro só quando você o cita pelo nome.

## Onde economiza tokens

- Instruções curtas e quatro ferramentas próprias (`read`, `edit`, `write`, `bash`).
- Cabeçalho `session-id` fixo, como o Codex: sem ele o plano do ChatGPT quase nunca reaproveita
  o cache (medido: 8 pedidos idênticos, 0 tokens do cache; com ele, 6011 de 6014).
- Instruções, ferramentas e histórico antigo não mudam entre pedidos: o cache de prompt vale.
- Saídas com teto (~4 mil tokens), guardando começo e fim.
- Reler um trecho sem mudança devolve um aviso de uma linha.
- Acima de 60% da janela, saídas antigas saem; acima de 80%, a conversa é resumida.

## Limites conhecidos

- Só modelos da OpenAI.
- Só servidores MCP por stdio.
- Não lê imagens anexadas.
- A janela de contexto é presumida em 200 mil tokens (`FLUX_AGENT_WINDOW`).
- O daemon reenvia o histórico ao reabrir uma conversa (não há retomada de sessão).

## Comparativo

`scripts/agent-bench.py` roda as mesmas tarefas no Flux experimental e no Codex.

Medido em 31/12/2026 com `gpt-6-luna`, esforço médio, 5 tarefas pequenas, 2 vezes cada:

| Agente | Certas | Entrada (do cache) | Entrada nova | Saída | Tempo |
| --- | --- | --- | --- | --- | --- |
| Flux | 10/10 | 52 mil (0) | 52 mil | 5,1 mil | 186 s |
| Codex | 10/10 | 959 mil (909 mil) | 50 mil | 12,4 mil | 322 s |

As tarefas são pequenas demais para separar a qualidade dos dois, e o Flux ficou abaixo do mínimo
de tokens do cache de prompt da OpenAI.
