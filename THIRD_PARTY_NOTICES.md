# Componentes de terceiros

Baixados somente quando o usuário instala o plugin oficial Navegador; não vão no binário do Flux.

| Componente | Autor | Licença | Origem |
|---|---|---|---|
| agent-browser 0.45.1 | Vercel Labs | Apache-2.0 | https://github.com/vercel-labs/agent-browser |
| Chrome headless shell 159.0.8154.112 (Chrome for Testing) | Google e autores do Chromium | BSD-3-Clause e outras (arquivo de licença no pacote) | https://googlechromelabs.github.io/chrome-for-testing/ |
| Obscura 0.3.0 | h4ckf0r0day e colaboradores | Apache-2.0 | https://github.com/h4ckf0r0day/obscura |

## Ditado por voz

No binário do `flux-app`:

| Componente | Autor | Licença | Origem |
|---|---|---|---|
| transcribe.cpp 0.6.0 (inclui ggml) | Handy e autores do ggml | MIT | https://github.com/handy-computer/transcribe.cpp |
| TinyASR (motor Rust, revisão `c2e03f2`) | Dmytro Karaush e colaboradores | Apache-2.0 | https://github.com/dkaraush/tinyasr/tree/c2e03f26442ab2e4b9e14c3919a85eede2f86d84 |

Baixados no primeiro uso do microfone:

| Componente | Autor | Licença | Origem |
|---|---|---|---|
| Parakeet Ultra (GGUF Q8) | moondream; conversão da Handy | CC-BY-4.0 | https://huggingface.co/handy-computer/parakeet-ultra-gguf |
| Silero VAD 6.2 (GGUF) | Silero; conversão da Handy | MIT | https://huggingface.co/handy-computer/silero-vad-v6.2-gguf |
| TinyASR (pacote `en-es-it-pt`) | Telegram Messenger | Apache-2.0 | https://huggingface.co/TelegramMessenger/TinyASR |
| Silero VAD (ONNX) | Silero | MIT | https://github.com/snakers4/silero-vad |

## Interface

Desenho de componentes (bandeja, cartão de ação, interruptor e botões) recriado em GPUI a partir do affectUI; nenhum código React vai no binário.

| Componente | Autor | Licença | Origem |
|---|---|---|---|
| affectUI | Florian Höller (adfects) | MIT | https://github.com/flohoeller/affectui |
