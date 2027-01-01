# Plataformas e distribuição

Estado da versão `1.2.4` no repositório. Os scripts de empacotamento ficam em
`packaging/` e não publicam nada: apenas gravam artefatos locais (por padrão em `dist/`,
ou no diretório de `FLUX_DIST_DIR`).

## Matriz

| Plataforma | Pacote/repositório | Estado | Observações |
| --- | --- | --- | --- |
| Linux x86_64 | `.deb` (`packaging/linux/build-deb.sh`) | Funcional localmente | Exige glibc >= 2.43 (compilado no Ubuntu 26.04) |
| Linux x86_64 | AppImage (`packaging/appimage/build-appimage.sh`) | Funcional localmente | Executa com FUSE ou `--appimage-extract-and-run`; sem auto-atualização |
| Linux (APT) | Repositório estático (`packaging/apt/build-repo.sh`) | Funcional localmente | Gera `pool/` + `dists/<suite>/`; assinatura GPG opcional/obrigatória para publicar |
| Qualquer (assinatura) | GPG detached + `SHA256SUMS` (`packaging/sign/`) | Funcional localmente | Usa `FLUX_GPG_KEY` e o `GNUPGHOME` ativo; não publica |
| macOS (Apple Silicon) | `.app` + `.dmg` (`packaging/macos/`) | Beta | Compila no runner do GitHub; não testado em um Mac; assinatura ad-hoc |
| Windows 10/11 x64 | `.exe` (`packaging/windows/`) | Beta | Instalador por usuário, sem assinatura; limites em `packaging/windows/README.md` |

Todas as peças Linux assumem build no host e estão limitadas à arquitetura de
`uname -m` (x86_64/amd64 nesta entrega). Para distros mais antigas que o Ubuntu 26.04 é
preciso compilar em uma base com glibc mais antiga.

## Linux — AppImage

```bash
packaging/appimage/build-appimage.sh            # compila release e gera dist/*.AppImage
packaging/appimage/build-appimage.sh --no-build # reutiliza target/release
```

- Requer `cargo`, `mksquashfs` (`squashfs-tools`) e `appimagetool` no `PATH` ou em
  `APPIMAGETOOL=/caminho/appimagetool`. O script não baixa ferramentas; o `appimagetool`
  baixa o runtime type2 em `continuous` na primeira execução, salvo se
  `FLUX_APPIMAGE_RUNTIME=<runtime-x86_64>` for informado (use um runtime verificado).
  O build não fixa checksum desse runtime externo.
- Em container sem FUSE: `APPIMAGE_EXTRACT_AND_RUN=1 packaging/appimage/build-appimage.sh`
  e, para executar o artefato, `./flux-ade_...AppImage --appimage-extract-and-run`.
- Conteúdo: `AppRun`, `flux-app`, `flux-daemon`, `flux`, `.desktop`, ícone 256 px,
  licenças (`LICENSE`, `THIRD_PARTY_NOTICES.md`, `OFL.txt`), `docs/plugins.md` e plugins de
  exemplo em `usr/share/flux/plugins` (não carregados automaticamente; use
  `plugins.extra_paths` ou copie para `~/.config/flux/plugins`).
- Gera também `<arquivo>.AppImage.sha256`.
- Limites: o atualizador do app só instala `.deb` em `/usr/bin/flux-app`; AppImage não se
  auto-atualiza. O daemon iniciado pelo app continua rodando depois de fechar a janela (e o
  caminho montado do AppImage pode desaparecer); feche-o antes de trocar de versão. Não há
  `.zsync`, AppStream nem integração de desktop automática.
- O mount FUSE real não foi validado neste ambiente; o teste local usou extração
  (`--appimage-extract-and-run`) em container limpo.

## Linux — repositório APT

```bash
FLUX_GPG_KEY=<fingerprint> packaging/apt/build-repo.sh repo dist/flux-ade_1.2.4_amd64.deb
packaging/apt/verify-repo.sh repo chave-publica.asc stable
```

- `build-repo.sh` aceita vários `.deb` (inclusive versões diferentes), monta
  `pool/<component>/<letra>/<pacote>/` e `dists/<suite>/<component>/binary-<arch>/Packages{,.gz}`,
  gera `Release` (MD5/SHA1/SHA256/SHA512) e assina `Release.gpg` e `InRelease` quando
  `FLUX_GPG_KEY` está definido. Sem chave, exige `--unsigned` e emite aviso.
- As suítes e componentes são isolados: o `Packages` de cada arquitetura só lista os `.deb`
  adicionados àquela suíte/componente (o pool é compartilhado no layout Debian) e cada suíte
  aceita um único componente — misturar componentes falha com erro. Arquiteturas já
  presentes na suíte são preservadas ao adicionar outra.
- Antes de copiar, o script confere o SHA256 do `.deb` no pool e recusa sobrescrever um
  arquivo de mesmo nome com conteúdo diferente; depois valida tamanho/SHA256 de cada stanza
  do `Packages` contra o arquivo no pool e o inventário de pacotes da suíte.
- Variáveis: `FLUX_APT_SUITE` (padrão `stable`), `FLUX_APT_COMPONENT` (`main`),
  `FLUX_APT_ORIGIN` (`Flux`), `FLUX_APT_LABEL` (`Flux ADE`).
- `verify-repo.sh` usa `gpgv` com keyring temporário, confere os SHA256 do `Release`, exige
  que todo `Packages{,.gz}` esteja no `Release` e valida tamanho/SHA256 dos `.deb` do pool
  listados no `Packages`.
- Exemplo de fonte APT no cliente (servidor e chave são ilustrativos):

  ```text
  deb [signed-by=/usr/share/keyrings/flux-ade.gpg] https://exemplo.invalid/flux stable main
  ```

  Instale a chave pública em `/usr/share/keyrings/flux-ade.gpg` com
  `gpg --dearmor < chave-publica.asc > /usr/share/keyrings/flux-ade.gpg`.
- Limites: repositório estático sem hospedagem nem CI; não há `Sources`, `Contents` ou
  `Valid-Until`; pacotes `Architecture: all` são rejeitados; uma suíte só tem um componente
  (`main` ou `contrib`, não ambos). A assinatura cobre o índice, mas a publicação do
  repositório e a rotação de chaves são responsabilidade de quem hospeda.

## Assinatura de releases

```bash
FLUX_GPG_KEY=<fingerprint> packaging/sign/sign-release.sh \
  dist/flux-ade_1.2.4_amd64.deb \
  dist/flux-ade_1.2.4_amd64.deb.sha256 \
  dist/flux-ade_1.2.4_x86_64.AppImage \
  dist/flux-ade_1.2.4_x86_64.AppImage.sha256
packaging/sign/verify-release.sh chave-publica.asc dist
```

- `sign-release.sh` grava `SHA256SUMS`, `SHA256SUMS.asc` e um `<arquivo>.asc` por artefato
  informado. Todos os arquivos precisam estar no mesmo diretório.
- `verify-release.sh` importa a chave pública em `GNUPGHOME` temporário, valida todas as
  assinaturas e `SHA256SUMS`, e falha se houver artefato sem assinatura ou fora do índice.
  Para isso o diretório precisa conter só os artefatos daquela release.
- A chave privada nunca é copiada nem gerada pelos scripts; use `GNUPGHOME` isolado em testes.
  O workflow de release atual do GitHub ainda não chama estes scripts (fora do escopo desta
  entrega).

## macOS

```bash
packaging/macos/build-dmg.sh              # somente em macOS
packaging/macos/build-dmg.sh --no-build
```

- Estrutura montada por `packaging/macos/bundle.sh`: `Flux.app/Contents/MacOS/` com
  `flux-app`, `flux-daemon` e `flux` no mesmo diretório (o cliente procura o daemon ao lado
  do próprio executável), `Info.plist` (`dev.flux.ade`), `flux.icns`, licenças, `docs/plugins.md`
  e plugins de exemplo em `Contents/Resources/plugins` (não carregados automaticamente).
- `build-dmg.sh` gera `dist/flux-ade_<versão>_<arch>.dmg` com `Flux.app` e atalho
  `/Applications`, mais o `.sha256`. Usa a arquitetura do host (`arm64` ou `x86_64`); não
  gera binário universal.
- Assinatura: com `FLUX_MACOS_SIGN_IDENTITY` assina com hardened runtime e timestamp;
  sem ela usa assinatura ad-hoc e avisa que não serve para distribuição. Notarização só
  ocorre com `FLUX_NOTARY_PROFILE` (`xcrun notarytool` + `stapler`).
- Limites: nenhum passo foi executado em macOS real. `flux-app` depende de `gpui-kit` com
  feature `x11`; o build macOS/Metal não está comprovado. O ícone parte de PNG 256 px
  (upscale até 1024 px); falta arte de 1024 px. Cofre retorna `unsupported` no macOS;
  `osascript` não foi testado. O atualizador do app é exclusivo para `.deb` Linux.

## Windows

Não há suporte nem instalador `.msi` nesta versão. O código usa sockets Unix e FDs Unix
sem implementação de Named Pipe, o app não tem backend Windows validado, e ConPTY/DPAPI não
estão implementados/testados. Veja `packaging/windows/README.md` para os bloqueios e
critérios de aceitação.

## Testes locais sem publicar

- `bash -n` em todos os scripts.
- AppImage gerado com `--no-build` e `APPIMAGE_EXTRACT_AND_RUN=1`; executado extraído em
  container Ubuntu 26.04 limpo (sem montar `$HOME`), com Xvfb, verificando janela e daemon.
- APT gerado a partir de `.deb` real, verificado com `verify-repo.sh` e consumido por
  `apt-get update`/`apt-get download` em container limpo com fonte `file:` e chave pública.
  Coberto: suítes e componentes isolados, retenção de arquitetura anterior ao adicionar
  outra, recusa de mistura de componentes e detecção de `Packages.gz` ou `.deb` do pool
  corrompidos.
- Assinatura testada com chave GPG efêmera em `GNUPGHOME` temporário: assinatura, verificação
  e rejeição de artefato adulterado.
- Bundle macOS montado em Linux apenas para conferir estrutura/`Info.plist`, incluindo
  pastas intermediárias dos plugins aninhados; `hdiutil`, `codesign`, `iconutil`,
  notarização e execução não foram rodados.
- Nenhum artefato foi publicado, nenhum `.msi` foi gerado e nenhum dado real do usuário foi
  tocado.
