# Instalação e operação no Linux

Este documento cobre o pacote `.deb` local do Flux ADE (`flux-ade`). O pacote é
gerado por `packaging/linux/build-deb.sh` e validado por
`packaging/linux/test-deb.sh`.

## Plataforma suportada

- Linux `amd64` com glibc **>= 2.43** (base de build: Ubuntu 26.04).
- Sessão gráfica com Vulkan (Mesa) em X11 ou Wayland. Em Xvfb/software o app
  abre, mas não há validação de GPU real.
- Distribuições mais antigas exigem recompilar em uma base com glibc mais
  antiga.
- Somente `.deb`: não há AppImage, ARM, repositório APT nem atualização
  automática de sistema.
- Assinatura das releases: rode uma vez `scripts/release-key.sh
  /caminho/seguro/flux-release.pem` e commite `packaging/release-key.pub`. A
  partir daí o `release.yml` publica o `.deb.sig` e o app só instala pacote
  assinado. Sem a chave, a conferência é só a do `.sha256`.

O binário `flux-app` declara `GLIBC_2.43`; `flux` e `flux-daemon` exigem
`GLIBC_2.39`. O `dpkg-shlibdeps` registra a dependência efetiva no controle do
pacote (`libc6 (>= 2.43)` nesta build).

## Arquivos instalados e nomes dos executáveis

O pacote não instala `/usr/bin/flux` para não colidir com a CLI do **FluxCD**.
Se o FluxCD estiver instalado em `/usr/bin/flux` ou `/usr/local/bin/flux`, ele
permanece intacto; use `flux-ade` para esta aplicação.

| Caminho | Função |
| --- | --- |
| `/usr/bin/flux-ade` | CLI do Flux (symlink para `/usr/lib/flux-ade/flux`) |
| `/usr/bin/flux-daemon` | daemon local (symlink para `/usr/lib/flux-ade/flux-daemon`) |
| `/usr/bin/flux-app` | aplicativo desktop GPUI |
| `/usr/lib/flux-ade/flux` | CLI real; o daemon a encontra ao lado do próprio executável para o servidor MCP interno |
| `/usr/share/flux/plugins/` | plugins de exemplo (`github-pr`, `hello-ts`, `temas`) |
| `/usr/share/applications/flux.desktop` | entrada de menu |
| `/usr/share/doc/flux-ade/` | `linux.md`, `plugins.md`, `copyright`, `changelog.Debian.gz`, `changelog.gz`, `THIRD_PARTY_NOTICES.md`, `OFL.txt` |
| `/usr/share/man/man1/` | páginas de manual de `flux-ade`, `flux-daemon` e `flux-app` |

Como a CLI e o daemon ficam em `/usr/lib/flux-ade`, o daemon resolve
`/usr/lib/flux-ade/flux` mesmo quando existe um `flux` do FluxCD no `PATH`.
Os exemplos da documentação de plugins que usam `flux ...` devem ser trocados
por `flux-ade ...` quando instalado pelo `.deb`.

### Atualização de versões anteriores

O atualizador desta versão chama `/usr/bin/flux-ade daemon stop` ao reiniciar.
Ao migrar de um pacote antigo, feche o aplicativo e pare o daemon com a CLI
da versão instalada antes de atualizar. Confira se o executável pertence ao
Flux ADE com `dpkg -S /usr/bin/flux` antes de usar o nome antigo. Depois da
migração, use `flux-ade daemon stop` antes de remover ou trocar o pacote.

## Instalar, atualizar e remover

```bash
sha256sum -c flux-ade_0.0.9~beta_amd64.deb.sha256
sudo apt install ./flux-ade_0.0.9~beta_amd64.deb
```

Antes da primeira execução, de uma atualização ou de uma remoção, pare o daemon
que estiver rodando (inclusive um daemon antigo de build de desenvolvimento):

```bash
flux-ade daemon stop
pgrep -a flux-daemon   # não deve mostrar nada
```

O pacote não instala serviço systemd e não encerra o daemon do usuário
automaticamente. Remover ou reinstalar o `.deb` com o daemon ativo substitui os
arquivos, mas deixa o processo antigo rodando com o socket e o banco abertos;
ele continuaria sendo reutilizado pelo app novo. Por isso:

- pare o daemon antes de atualizar ou remover;
- depois de remover, confira `pgrep -a flux-daemon`;
- se o pacote foi atualizado com o daemon ativo, rode `flux-ade daemon stop`
  (ou mate o processo antigo) antes de abrir a versão nova.

A remoção do pacote não apaga dados do usuário.

## Dados do usuário e backup

- Configuração: `~/.config/flux/` (`config.toml`, `ui.json`, `plugins/`).
- Dados: `~/.local/share/flux/` (`flux.db`, `attachments/`, `worktrees/`,
  `run/` quando `XDG_RUNTIME_DIR` não está definido).
- Estado: `~/.local/state/flux/` (scrollback e logs).
- Runtime: `$XDG_RUNTIME_DIR/flux/daemon.sock` (diretório `0700`, socket
  `0600`).

O backup automático cobre apenas o `flux.db` e somente quando há migração
pendente (`flux.db.v<versão>.bak`). Antes de trocar de versão, pare o daemon e
copie integralmente os três diretórios acima. A migração do banco real não foi
executada nesta entrega; teste primeiro com uma cópia descartável.

## Notificações

- O daemon envia a notificação nativa com `notify-send` para o serviço
  `org.freedesktop.Notifications` da sessão. Funciona em X11 e Wayland, desde
  que a sessão tenha um daemon de notificações (GNOME Shell, KDE, dunst etc.).
  `libnotify-bin` é dependência do pacote.
- A notificação nativa só é disparada quando o Flux não está em foco e cobre
  aprovações, perguntas, credenciais, worktree, cofre e falhas. O texto é fixo;
  conteúdo da conversa não é enviado.
- `FLUX_NOTIFY=off` desliga a notificação nativa (o `.cargo/config.toml` usa
  isso em executáveis de teste).
- A janela flutuante de atenção (`Abrir` / `Fechar`) existe apenas em X11 puro
  (`XDG_SESSION_TYPE=x11`). Em Wayland o app usa somente a notificação nativa.
- Sem `notify-send` ou sem serviço de notificações, restam o aviso interno do
  app e a lista de pendências; o daemon registra a falha em `stderr`.

O teste de pacote valida a chamada ao `notify-send` com um agente ACP falso e
um `notify-send` falso no `PATH`, além de confirmar que o binário real está
instalado. Notificação visível, clique, sessão Wayland real, GPU real e o aviso
flutuante X11 real ainda precisam de validação manual em desktop.

## Plugins de exemplo

Os exemplos são instalados em `/usr/share/flux/plugins/` e **não** são
carregados automaticamente. Duas opções:

1. Apontar o diretório em `~/.config/flux/config.toml`:

   ```toml
   [plugins]
   enabled = true
   extra_paths = ["/usr/share/flux/plugins"]
   ```

2. Copiar as pastas para `~/.config/flux/plugins/`:

   ```bash
   mkdir -p ~/.config/flux/plugins
   cp -r /usr/share/flux/plugins/* ~/.config/flux/plugins/
   ```

Depois:

```bash
flux-ade config reload
flux-ade plugin reload
flux-ade plugin list
flux-ade plugin list --json
```

Os plugins descobertos aparecem primeiramente como `disabled`; ative cada um em
**Configurações → Plugins**. `github-pr` precisa de `python3` e `gh`;
`hello-ts` precisa de `node`; `temas` é só de temas (sem processo). O diretório
do usuário tem precedência sobre `extra_paths` quando há o mesmo `id`.

## Cofre

A execução automática de comandos do cofre permanece desligada
(`VAULT_EXECUTION_ENABLED = false`); a política `authorized` é recusada e a
execução manual só existe quando houver isolamento imposto pelo sistema
operacional. A persistência depende de Secret Service ativo e desbloqueado
(por exemplo, `gnome-keyring`). O pacote recomenda `gnome-keyring`, mas a
persistência e o comportamento com chaveiro bloqueado não foram validados com
o `.deb` instalado.

## Build e validação do pacote

Requisitos de build: `cargo`, `mold`, `cmake`, um compilador C++, `dpkg-dev` e `gzip`; o alvo é `amd64`.

```bash
packaging/linux/build-deb.sh
packaging/linux/test-deb.sh dist/flux-ade_0.0.9~beta_amd64.deb
```

O contato do pacote (`Maintainer` e `Upstream-Contact`) é um endereço noreply do
projeto, configurável sem editar o script:

```bash
FLUX_DEB_MAINTAINER='Flux ADE <flux-ade@users.noreply.github.com>' \
FLUX_DEB_HOMEPAGE='https://github.com/GuilhermeFelix95/flux' \
packaging/linux/build-deb.sh
```

O padrão é `Flux ADE <flux-ade@users.noreply.github.com>`; não use e-mail pessoal
no pacote. `test-deb.sh` encaminha `FLUX_DEB_MAINTAINER` ao container e compara o
`Maintainer` instalado com esse valor (ou com o padrão). A CI de
`.github/workflows/ci.yml` (job `package`) chama exatamente
`packaging/linux/build-deb.sh` e `packaging/linux/test-deb.sh dist/*.deb`; o
teste valida o nome `flux-ade`, a ausência de `/usr/bin/flux` e o MCP interno
em `/usr/lib/flux-ade/flux`. O workflow de release publica os artefatos de
`dist/` produzidos pelo CI.

`test-deb.sh` sobe um Ubuntu 26.04 descartável no Docker e verifica:

- instalação limpa e dependências (`dpkg -s`, `ldd`, `desktop-file-validate`);
- `Maintainer` noreply configurável, `Homepage`, `copyright` DEP-5,
  `changelog.Debian.gz` e `lintian --fail-on error`;
- coexistência com um `/usr/bin/flux` existente (simulando FluxCD) e uso de
  `/usr/bin/flux-ade` pelo atualizador interno do app;
- descoberta de `github-pr`, `hello-ts` e `temas` via `extra_paths`;
- chamada da notificação nativa, usando agente ACP e `notify-send` falsos;
- resolução do MCP interno para `/usr/lib/flux-ade/flux`, sem cair no
  `/usr/bin/flux` do FluxCD;
- abertura da janela em Xvfb (renderização por software) e permanência do
  daemon após fechar o app;
- reinstalação com daemon ativo, parada manual, remoção e preservação dos
  dados e do `/usr/bin/flux` simulado;
- que `Maintainer` não é placeholder nem e-mail pessoal e que o contato/dados
  do pacote estão coerentes com o formato Debian.

Limites desta validação: o container não tem GPU, sessão Wayland, barramento de
notificações real nem Secret Service. Arch, assinatura, AppImage, repositório
APT, upgrade entre versões diferentes, macOS e Windows não são cobertos aqui.
