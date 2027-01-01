# Windows (beta)

```powershell
./packaging/windows/build-installer.ps1            # compila e gera dist/flux-ade_<versão>_x64-setup.exe
./packaging/windows/smoke.ps1 -Setup <setup.exe>   # só em máquina descartável
```

Requer Windows x64, Rust e NSIS. O instalador é por usuário (`%LOCALAPPDATA%\Programs\Flux`),
sem administrador, e não é assinado: o SmartScreen avisa na primeira execução.

## Como difere do Linux

- O daemon escuta só em `127.0.0.1`. A porta e um segredo novo a cada execução ficam em
  `%LOCALAPPDATA%\flux\run\daemon.sock`; o app é reconhecido pelo processo dono da conexão.
- Processos são encerrados pela árvore (`taskkill /T`).
- O editor de arquivos recusa links e junções, sem as garantias por descritor do Unix.

## Ainda não funciona no Windows

- Instalar e atualizar agentes pelo Flux (instale a CLI por fora; o Flux a encontra).
- Cofre de credenciais e Navegador embutido.
- Atualização pelo próprio app (baixe a nova release).
- Ditado por voz e notificações do sistema.
