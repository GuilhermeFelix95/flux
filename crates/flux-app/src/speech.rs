//! Ditado local: microfone (`arecord`), corte de silêncio (Silero) e transcrição
//! (`transcribe.cpp`). O áudio não sai da máquina nem é gravado em disco.

use std::{
    env,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread,
    time::Duration,
};

use flux_protocol::{tr, trf};
use transcribe_cpp::{Model, RunOptions, Session, VadOptions, VadSession};

const RATE: usize = 16_000;
/// Duração máxima de uma gravação.
pub const MAX_SECONDS: u64 = 5 * 60;
/// Bloco lido do microfone: 40 ms, um ponto da onda na tela.
const CHUNK: usize = RATE * 4 / 100;
/// Quantos pontos da onda ficam guardados.
pub const LEVELS: usize = 48;
/// Modelo parado há este tempo sai da memória.
const IDLE: Duration = Duration::from_secs(15 * 60);

struct ModelFile {
    repo: &'static str,
    revision: &'static str,
    name: &'static str,
    size: u64,
    sha256: &'static str,
}

/// Parakeet Ultra (moondream, CC-BY-4.0): multilíngue e rápido em CPU.
const MODEL: ModelFile = ModelFile {
    repo: "handy-computer/parakeet-ultra-gguf",
    revision: "39eeb55181f0d354fd934f06e92fd8d5037fed8e",
    name: "parakeet-ultra-Q8_0.gguf",
    size: 740_363_168,
    sha256: "007a59761e9258779f189df396b50d12b83bb5b79e66df4b955c230d2f2a0a59",
};
/// Silero VAD (MIT): acha os trechos com fala.
const VAD: ModelFile = ModelFile {
    repo: "handy-computer/silero-vad-v6.2-gguf",
    revision: "97bbd75179f535e4708bccdf61e9278b8b60dfc7",
    name: "silero-vad-v6.2-F32.gguf",
    size: 1_241_056,
    sha256: "0d871a800c420fdd5d1b17a3aea4296d1c39608f0ff4a9295eb76457eb1c88e6",
};

const TINY_MODEL: ModelFile = ModelFile {
    repo: "TelegramMessenger/TinyASR",
    revision: "0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239",
    name: "models/en-es-it-pt.tzf.gz",
    size: 32_201_841,
    sha256: "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20",
};
const TINY_VAD: ModelFile = ModelFile {
    repo: TINY_MODEL.repo,
    revision: TINY_MODEL.revision,
    name: "models/silero_vad.onnx.gz",
    size: 1_936_861,
    sha256: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13",
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceModel {
    #[default]
    Parakeet,
    TinyAsr,
}

impl VoiceModel {
    pub const ALL: [Self; 2] = [Self::Parakeet, Self::TinyAsr];

    pub fn name(self) -> &'static str {
        match self {
            Self::Parakeet => "Parakeet Ultra",
            Self::TinyAsr => "TinyASR · Telegram",
        }
    }

    pub fn languages(self) -> &'static str {
        match self {
            Self::Parakeet => tr!("Multilíngue", "Multilingual"),
            Self::TinyAsr => tr!("Português", "Portuguese"),
        }
    }

    fn files(self) -> [&'static ModelFile; 2] {
        match self {
            Self::Parakeet => [&VAD, &MODEL],
            Self::TinyAsr => [&TINY_VAD, &TINY_MODEL],
        }
    }

    pub fn ready(self) -> bool {
        self.files().iter().all(|file| installed(file))
    }

    pub fn megabytes(self) -> u64 {
        self.files().iter().map(|file| file.size).sum::<u64>() / 1_000_000
    }

    pub fn download_percent(self) -> u64 {
        let files = self.files();
        let total: u64 = files.iter().map(|file| file.size).sum();
        let bytes: u64 = files
            .iter()
            .map(|file| {
                if installed(file) {
                    file.size
                } else {
                    std::fs::metadata(part_path(file))
                        .map_or(0, |m| m.len().min(file.size.saturating_sub(1)))
                }
            })
            .sum();
        bytes * 100 / total
    }
}

fn dir() -> PathBuf {
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(".local/share")
        })
        .join("flux/speech")
}

fn installed(file: &ModelFile) -> bool {
    std::fs::metadata(dir().join(file.name)).is_ok_and(|m| m.len() == file.size)
}

fn part_path(file: &ModelFile) -> PathBuf {
    dir().join(format!("{}.part", file.name))
}

fn fetch(file: &ModelFile) -> Result<(), String> {
    if installed(file) {
        return Ok(());
    }
    let target = dir().join(file.name);
    let part = part_path(file);
    let parent = target
        .parent()
        .ok_or_else(|| tr!("diretório de voz inválido", "invalid voice directory"))?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let url = format!(
        "https://huggingface.co/{}/resolve/{}/{}",
        file.repo, file.revision, file.name
    );
    // `-C -` retoma um download interrompido. Se ele já terminou, só falta validar.
    if !std::fs::metadata(&part).is_ok_and(|metadata| metadata.len() == file.size) {
        let status = Command::new("curl")
            .args([
                "-fsSL",
                "--retry",
                "2",
                "--connect-timeout",
                "15",
                "-C",
                "-",
                "-o",
            ])
            .arg(&part)
            .arg(url)
            .status()
            .map_err(|e| {
                trf!(
                    "Não foi possível executar o curl: {}",
                    "Could not run curl: {}",
                    e
                )
            })?;
        if !status.success() {
            return Err(tr!(
                "Falha ao baixar o modelo de voz. Verifique a conexão.",
                "Failed to download the voice model. Check your connection."
            )
            .into());
        }
    }
    if sha256(&part)? != file.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err(tr!(
            "O modelo baixado veio corrompido. Tente de novo.",
            "The downloaded model is corrupted. Try again."
        )
        .into());
    }
    std::fs::rename(&part, target).map_err(|e| e.to_string())
}

fn sha256(path: &Path) -> Result<String, String> {
    let output = Command::new("sha256sum").arg(path).output().map_err(|e| {
        trf!(
            "Não foi possível executar o sha256sum: {}",
            "Could not run sha256sum: {}",
            e
        )
    })?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_owned())
}

/// Baixa os modelos que faltam. Bloqueia: chame fora da thread da interface.
pub fn download(model: VoiceModel) -> Result<(), String> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _download = LOCK.lock().unwrap_or_else(|error| error.into_inner());
    for file in model.files() {
        fetch(file)?;
    }
    Ok(())
}

#[derive(Default)]
struct Captured {
    samples: Vec<f32>,
    levels: Vec<f32>,
}

#[derive(Clone)]
pub struct Meter(Arc<Mutex<Captured>>);

impl Meter {
    pub fn levels(&self) -> Vec<f32> {
        let captured = self.0.lock().unwrap_or_else(|e| e.into_inner());
        captured.levels.clone()
    }
}

/// Gravação em andamento. Largar encerra o microfone e descarta o áudio.
pub struct Recording {
    child: Child,
    captured: Arc<Mutex<Captured>>,
    reader: Option<thread::JoinHandle<()>>,
}

impl Recording {
    pub fn start() -> Result<Self, String> {
        let mut child = Command::new("arecord")
            .args(["-q", "-t", "raw", "-f", "S16_LE", "-c", "1", "-r", "16000"])
            // Sem isto o áudio chega em rajadas a cada 130 ms e a onda anda aos saltos.
            .args(["--period-time=20000", "--buffer-time=200000"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                trf!(
                    "Não foi possível abrir o microfone (arecord): {}",
                    "Could not open the microphone (arecord): {}",
                    e
                )
            })?;
        let mut output = child
            .stdout
            .take()
            .ok_or_else(|| tr!("microfone sem saída", "microphone has no output"))?;
        let captured = Arc::new(Mutex::new(Captured::default()));
        let shared = Arc::clone(&captured);
        let reader = thread::spawn(move || {
            let mut bytes = [0u8; CHUNK * 2];
            while output.read_exact(&mut bytes).is_ok() {
                let chunk: Vec<f32> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| f32::from(i16::from_le_bytes(*b)) / 32_768.0)
                    .collect();
                let mut captured = shared.lock().unwrap_or_else(|e| e.into_inner());
                captured.levels.push(level(&chunk));
                let extra = captured.levels.len().saturating_sub(LEVELS);
                captured.levels.drain(..extra);
                captured.samples.extend(chunk);
            }
        });
        Ok(Self {
            child,
            captured,
            reader: Some(reader),
        })
    }

    /// Volume recente, para a onda ler sem parar a gravação.
    pub fn meter(&self) -> Meter {
        Meter(Arc::clone(&self.captured))
    }

    /// O `arecord` sai sozinho quando não há microfone disponível.
    pub fn failed(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    pub fn finish(mut self) -> Vec<f32> {
        self.stop();
        let mut captured = self.captured.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut captured.samples)
    }

    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Volume de um bloco, de 0 a 1, com ganho para a fala normal aparecer.
fn level(chunk: &[f32]) -> f32 {
    let power = chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len().max(1) as f32;
    (power.sqrt() * 6.0).min(1.0)
}

type Reply = mpsc::Sender<Result<String, String>>;
type VoiceRequest = (VoiceModel, Vec<f32>, Reply);

/// Thread dona do motor: um pedido por vez, com o modelo em uso mantido em memória.
fn engine() -> &'static mpsc::Sender<VoiceRequest> {
    static ENGINE: OnceLock<mpsc::Sender<VoiceRequest>> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let (sender, requests) = mpsc::channel::<VoiceRequest>();
        thread::spawn(move || {
            transcribe_cpp::disable_logging();
            let mut parakeet = None;
            let mut tiny = None;
            loop {
                match requests.recv_timeout(IDLE) {
                    Ok((VoiceModel::Parakeet, pcm, reply)) => {
                        tiny = None;
                        let _ = reply.send(run(&mut parakeet, &pcm));
                    }
                    Ok((VoiceModel::TinyAsr, pcm, reply)) => {
                        parakeet = None;
                        let _ = reply.send(run_tiny(&mut tiny, &pcm));
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        parakeet = None;
                        tiny = None;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        sender
    })
}

fn unpack(file: &ModelFile, limit: u64) -> Result<Vec<u8>, String> {
    let input = std::fs::File::open(dir().join(file.name)).map_err(|e| e.to_string())?;
    let mut output = Vec::new();
    flate2::read::GzDecoder::new(input)
        .take(limit + 1)
        .read_to_end(&mut output)
        .map_err(|e| e.to_string())?;
    if output.len() as u64 > limit {
        return Err(tr!(
            "O modelo de voz local excedeu o tamanho esperado.",
            "The local voice model exceeded the expected size."
        )
        .into());
    }
    Ok(output)
}

fn load_tiny() -> Result<tinyasr::Models, String> {
    let asr = unpack(&TINY_MODEL, 128 * 1024 * 1024)?;
    let vad = unpack(&TINY_VAD, 8 * 1024 * 1024)?;
    let mut models = tinyasr::Models::load(tinyasr::Files {
        asr: &asr,
        vad: &vad,
    })
    .map_err(|error| {
        trf!(
            "Falha ao carregar o TinyASR: {}",
            "Failed to load TinyASR: {}",
            error
        )
    })?;
    models.set_threads(thread::available_parallelism().map_or(1, |count| count.get().min(4)));
    Ok(models)
}

fn run_tiny(loaded: &mut Option<tinyasr::Models>, pcm: &[f32]) -> Result<String, String> {
    if loaded.is_none() {
        *loaded = Some(load_tiny()?);
    }
    let models = loaded
        .as_ref()
        .ok_or_else(|| tr!("TinyASR indisponível", "TinyASR unavailable"))?;
    if pcm.is_empty() {
        return Ok(String::new());
    }
    let mut transcription = tinyasr::Transcription::new(models, "pt", tinyasr::DEFAULT_BEAM)?;
    transcription.push(pcm);
    transcription.finish();
    let mut text = String::new();
    for word in transcription.flatten() {
        if !word.join && !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
    Ok(remove_fillers(&text))
}

fn load() -> Result<(Session, VadSession), String> {
    let fail = |e: transcribe_cpp::Error| {
        trf!(
            "Falha ao carregar o modelo de voz: {}",
            "Failed to load the voice model: {}",
            e
        )
    };
    let session = Model::load(dir().join(MODEL.name))
        .and_then(|m| m.session())
        .map_err(fail)?;
    let vad = Model::load(dir().join(VAD.name))
        .and_then(|m| m.vad_session())
        .map_err(fail)?;
    Ok((session, vad))
}

fn run(loaded: &mut Option<(Session, VadSession)>, pcm: &[f32]) -> Result<String, String> {
    if loaded.is_none() {
        *loaded = Some(load()?);
    }
    let Some((session, vad)) = loaded.as_mut() else {
        return Err(tr!("modelo de voz indisponível", "voice model unavailable").into());
    };
    if pcm.is_empty() {
        return Ok(String::new());
    }
    // `VadOptions` não aceita construção literal fora da biblioteca.
    #[allow(clippy::field_reassign_with_default)]
    let options = {
        let mut options = VadOptions::default();
        options.min_silence_ms = 600;
        options.speech_pad_ms = 300;
        options
    };
    let speech = vad.run(pcm, &options).map_err(|e| {
        trf!(
            "Falha ao analisar o áudio: {}",
            "Failed to analyze audio: {}",
            e
        )
    })?;
    let spans = speech
        .segments
        .iter()
        .map(|s| (s.start_sample, s.end_sample));
    let voiced = keep_speech(pcm, spans);
    if voiced.is_empty() {
        return Ok(String::new());
    }
    let result = session
        .run(&voiced, &RunOptions::default())
        .map_err(|e| trf!("Falha na transcrição: {}", "Transcription failed: {}", e))?;
    Ok(remove_fillers(&result.text))
}

/// Só os trechos com fala, sem repetir amostras quando as margens se sobrepõem.
fn keep_speech(pcm: &[f32], spans: impl Iterator<Item = (i64, i64)>) -> Vec<f32> {
    let mut out = Vec::new();
    let mut done = 0;
    for (start, end) in spans {
        let start = usize::try_from(start).unwrap_or(0).max(done);
        let end = usize::try_from(end).unwrap_or(0).min(pcm.len());
        if start < end {
            out.extend_from_slice(&pcm[start..end]);
            done = end;
        }
    }
    out
}

/// Carrega o modelo enquanto a pessoa ainda fala, para o texto sair mais cedo.
pub fn warm_up(model: VoiceModel) {
    let (reply, _ignored) = mpsc::channel();
    let _ = engine().send((model, Vec::new(), reply));
}

/// Bloqueia até o texto sair: chame fora da thread da interface.
pub fn transcribe(model: VoiceModel, pcm: Vec<f32>) -> Result<String, String> {
    let (reply, answer) = mpsc::channel();
    engine()
        .send((model, pcm, reply))
        .map_err(|_| tr!("motor de voz encerrado", "voice engine stopped").to_owned())?;
    answer
        .recv()
        .map_err(|_| tr!("motor de voz encerrado", "voice engine stopped").to_owned())?
}

/// Hesitações sem significado. "um" e "é" ficam: são palavras em português.
const FILLERS: [&str; 14] = [
    "uh", "uhm", "umm", "uhh", "ehh", "ehm", "ahm", "hmm", "hm", "mmm", "ãh", "ãhn", "ahn", "éé",
];

fn remove_fillers(text: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut capitalize = false;
    for word in text.split_whitespace() {
        let bare = word.trim_matches(|c: char| !c.is_alphanumeric());
        if FILLERS.contains(&bare.to_lowercase().as_str()) {
            // A pontuação final da hesitação passa para a palavra anterior.
            let ending = word.chars().last().filter(|c| matches!(c, '.' | '?' | '!'));
            if let (Some(mark), Some(last)) = (ending, words.last_mut())
                && !last.ends_with(['.', '?', '!'])
            {
                *last = last.trim_end_matches(',').to_owned();
                last.push(mark);
            }
            // Hesitação abrindo a frase: a seguinte herda a maiúscula.
            capitalize |= bare.starts_with(char::is_uppercase);
            continue;
        }
        let mut word = word.to_owned();
        if std::mem::take(&mut capitalize) {
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                word = first.to_uppercase().chain(chars).collect();
            }
        }
        words.push(word);
    }
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hesitations_leave_the_sentence_readable() {
        assert_eq!(
            remove_fillers("Uhm, abre o uh, terminal hmm. Depois roda."),
            "Abre o terminal. Depois roda."
        );
        // Palavras de verdade continuam.
        assert_eq!(remove_fillers("É um teste."), "É um teste.");
        assert_eq!(remove_fillers("Hmm."), "");
    }

    #[test]
    fn silence_is_cut_without_repeating_audio() {
        let pcm: Vec<f32> = (0..10).map(|n| n as f32).collect();
        let kept = keep_speech(&pcm, [(1, 4), (3, 5), (8, 40)].into_iter());
        assert_eq!(kept, [1.0, 2.0, 3.0, 4.0, 8.0, 9.0]);
        assert!(keep_speech(&pcm, std::iter::empty()).is_empty());
    }

    /// Medição manual: `FLUX_SPEECH_WAV=fala.wav cargo test -p flux-app --release
    /// transcribes_a_real_file -- --ignored --nocapture` (WAV 16 kHz mono PCM 16).
    #[test]
    #[ignore = "baixa o modelo e precisa de um WAV"]
    fn transcribes_a_real_file() {
        let wav = std::fs::read(env::var("FLUX_SPEECH_WAV").expect("FLUX_SPEECH_WAV")).unwrap();
        let data = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
        let pcm: Vec<f32> = wav[data..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| f32::from(i16::from_le_bytes(*b)) / 32_768.0)
            .collect();
        download(VoiceModel::Parakeet).unwrap();
        let seconds = pcm.len() as f32 / RATE as f32;
        for round in ["carregando o modelo", "modelo em memória"] {
            let started = std::time::Instant::now();
            let text = transcribe(VoiceModel::Parakeet, pcm.clone()).unwrap();
            println!(
                "{round}: {seconds:.1}s de áudio em {:?}\n{text}",
                started.elapsed()
            );
        }
    }
}
