# Windows

Não há artefato `.msi` nesta versão: o código atual não compila nem opera no Windows.

- `crates/flux-daemon` e `crates/flux-client` usam `std::os::unix::net::{UnixListener, UnixStream}`
  e FDs Unix sem variante Windows (Named Pipe com DACL não implementado).
- `flux-app` depende de `gpui-kit` com a feature `x11` e não tem backend DirectX/Windows validado.
- Cofre retorna `unsupported`; Credential Manager/DPAPI não implementados.
- Terminal precisa de ConPTY (`portable-pty` não validado no Windows).

Critérios para criar um instalador Windows:

1. Transporte IPC por Named Pipe com DACL restrita ao usuário (protocolo NDJSON mantido).
2. Backend GPUI/DirectX compilando e abrindo janela; atalhos e ícone no instalador.
3. ConPTY validado no terminal e Credential Manager/DPAPI no cofre.
4. Empacotamento `.msi` (ex.: WiX) com `flux-app`, `flux-daemon`, `flux` no mesmo diretório,
   assinatura Authenticode e teste em máquina Windows limpa.

Até esses itens existirem, não gere um instalador vazio ou um `.msi` que falha ao iniciar.
