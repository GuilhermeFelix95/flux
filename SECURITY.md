# Segurança

## Relatar uma falha

**Não abra uma issue pública.** Use o relato privado do GitHub:
[Security → Report a vulnerability](https://github.com/GuilhermeFelix95/flux/security/advisories/new).

Inclua a versão, o sistema, os passos para reproduzir e o impacto. Não envie chaves nem tokens
reais. O relato é respondido assim que possível; a correção sai em uma release e o aviso é publicado
depois dela.

## Versões atendidas

Só a release estável mais recente e a beta mais recente recebem correções.

## Sobre as releases

Cada pacote publicado tem um arquivo `.sha256` e uma atestação de origem do GitHub
(`gh attestation verify ARQUIVO.deb --repo GuilhermeFelix95/flux`). A assinatura própria do pacote
ainda não está ativa.
