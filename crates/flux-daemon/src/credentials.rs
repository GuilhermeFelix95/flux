//! Arquivos temporários privados e execução isolada para pedidos de credenciais.

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering, compiler_fence},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use flux_protocol::{CredentialStatus, tr, trf};

const CREDS_SUBDIR: &str = "creds";
const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::process::CommandExt;

/// Limpa diretórios temporários de credenciais deixados por uma execução anterior,
/// validando que pertencem ao usuário atual antes de remover.
pub(crate) fn cleanup_stale_root(runtime_dir: &Path) {
    let root = runtime_dir.join(CREDS_SUBDIR);
    let Ok(meta) = fs::symlink_metadata(&root) else {
        return;
    };
    #[cfg(unix)]
    {
        let uid = unsafe { libc::geteuid() };
        if meta.uid() != uid {
            return;
        }
    }
    if meta.file_type().is_symlink() {
        let _ = fs::remove_file(&root);
        return;
    }
    let _ = fs::remove_dir_all(&root);
}

/// Sobrescreve os bytes em memória com zeros.
pub(crate) fn zeroize_bytes(bytes: &mut [u8]) {
    for b in bytes {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

/// Sobrescreve os bytes em memória com zeros antes de esvaziar a `String`.
pub(crate) fn zeroize_string(s: &mut String) {
    // SAFETY: escrever bytes 0x00 produz UTF-8 válido.
    let bytes = unsafe { s.as_bytes_mut() };
    zeroize_bytes(bytes);
    s.clear();
}

/// Guarda RAII para zerar um `serde_json::Value` mesmo em retornos antecipados (`?`).
pub(crate) struct ZeroizeJson(pub(crate) serde_json::Value);

impl Drop for ZeroizeJson {
    fn drop(&mut self) {
        zeroize_json_value(&mut self.0);
    }
}

/// Sobrescreve e limpa strings contidas em um `serde_json::Value`.
pub(crate) fn zeroize_json_value(val: &mut serde_json::Value) {
    match val {
        serde_json::Value::String(s) => zeroize_string(s),
        serde_json::Value::Array(arr) => {
            for item in arr {
                zeroize_json_value(item);
            }
        }
        serde_json::Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                zeroize_json_value(v);
            }
        }
        _ => {}
    }
}

/// Sobrescreve e limpa todos os valores de um mapa de credenciais.
pub(crate) fn zeroize_map(map: &mut HashMap<String, String>) {
    for val in map.values_mut() {
        zeroize_string(val);
    }
    map.clear();
}

/// Extrai `HashMap<String, String>` movendo cada string diretamente do `Value::Object`,
/// zerando qualquer valor inválido ou parcial em erro (evita vazamento ao falhar
/// `serde_json::from_value` após `std::mem::take`).
pub(crate) fn take_secret_string_map(
    val: &mut serde_json::Value,
    strict: bool,
) -> Result<HashMap<String, String>> {
    let mut out = HashMap::new();
    match val {
        serde_json::Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for key in keys {
                if let Some(mut entry) = map.remove(&key) {
                    match entry {
                        serde_json::Value::String(s) => {
                            out.insert(key, s);
                        }
                        _ => {
                            zeroize_json_value(&mut entry);
                            if strict {
                                zeroize_map(&mut out);
                                zeroize_json_value(val);
                                bail!(
                                    "{}",
                                    tr!(
                                        "values inválidos: todos os valores devem ser strings",
                                        "invalid values: all values must be strings"
                                    )
                                );
                            }
                        }
                    }
                }
            }
            Ok(out)
        }
        serde_json::Value::Null if !strict => Ok(out),
        _ => {
            zeroize_json_value(val);
            if strict {
                bail!(
                    "{}",
                    tr!(
                        "values inválidos: esperado objeto JSON",
                        "invalid values: expected JSON object"
                    )
                );
            }
            Ok(out)
        }
    }
}

/// Comparação em tempo constante para tokens efêmeros de autorização.
pub(crate) fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    ab.iter()
        .zip(bb.iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

/// Gera identificador imprevisível em hexadecimal para diretórios, arquivos e tokens privados.
pub(crate) fn random_hex(bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; bytes];
    #[cfg(unix)]
    {
        use std::io::Read;
        File::open("/dev/urandom")
            .context(tr!(
                "falha ao abrir /dev/urandom",
                "failed to open /dev/urandom"
            ))?
            .read_exact(&mut buf)
            .context(tr!(
                "falha ao ler bytes aleatórios",
                "failed to read random bytes"
            ))?;
    }
    #[cfg(not(unix))]
    {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        for (i, b) in buf.iter_mut().enumerate() {
            *b = ((nanos >> ((i % 16) * 8)) ^ (i as u128 * 31)) as u8;
        }
    }
    let mut out = String::with_capacity(bytes * 2);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    Ok(out)
}

/// Diretório temporário privado (`0700`) com arquivos (`0600`) limpos automaticamente no `Drop`.
pub(crate) struct TempSecretDir {
    dir: PathBuf,
    files: Vec<(PathBuf, usize)>,
}

impl TempSecretDir {
    pub(crate) fn create(runtime_dir: &Path) -> Result<Self> {
        Self::validate_parent_dir(runtime_dir)?;
        let root = runtime_dir.join(CREDS_SUBDIR);
        Self::ensure_private_dir(&root)?;
        let dir = root.join(format!("req_{}", random_hex(16)?));
        #[cfg(unix)]
        {
            fs::DirBuilder::new().mode(0o700).create(&dir).context(tr!(
                "falha ao criar diretório privado da solicitação",
                "failed to create request private directory"
            ))?;
            Self::verify_and_chmod_fd(&dir)?;
        }
        #[cfg(not(unix))]
        {
            fs::create_dir(&dir).context(tr!(
                "falha ao criar diretório privado da solicitação",
                "failed to create request private directory"
            ))?;
        }
        Ok(Self {
            dir,
            files: Vec::new(),
        })
    }

    fn validate_parent_dir(path: &Path) -> Result<()> {
        let meta = fs::symlink_metadata(path).with_context(|| {
            trf!(
                "runtime_dir inválido: {}",
                "invalid runtime_dir: {}",
                path.display()
            )
        })?;
        #[cfg(unix)]
        {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                bail!(
                    "{}",
                    tr!(
                        "runtime_dir deve ser um diretório real (não symlink)",
                        "runtime_dir must be a real directory (not a symlink)"
                    )
                );
            }
            let uid = unsafe { libc::geteuid() };
            if meta.uid() != uid {
                bail!(
                    "{}",
                    tr!(
                        "runtime_dir pertence a outro usuário",
                        "runtime_dir belongs to another user"
                    )
                );
            }
        }
        let _ = meta;
        Ok(())
    }

    #[cfg(unix)]
    fn verify_and_chmod_fd(path: &Path) -> Result<()> {
        let dir_fd = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)
            .context(tr!(
                "falha ao abrir diretório privado sem seguir symlinks",
                "failed to open private directory without following symlinks"
            ))?;
        let meta = dir_fd.metadata()?;
        let uid = unsafe { libc::geteuid() };
        if meta.uid() != uid {
            bail!(
                "{}",
                tr!(
                    "diretório de credenciais pertence a outro usuário",
                    "credentials directory belongs to another user"
                )
            );
        }
        dir_fd
            .set_permissions(fs::Permissions::from_mode(0o700))
            .context(tr!(
                "falha ao aplicar permissão 0700 via fd",
                "failed to apply 0700 permission via fd"
            ))?;
        Ok(())
    }

    fn ensure_private_dir(path: &Path) -> Result<()> {
        if fs::symlink_metadata(path).is_err() {
            #[cfg(unix)]
            {
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                builder.create(path).context(tr!(
                    "falha ao criar diretório raiz de credenciais",
                    "failed to create credentials root directory"
                ))?;
            }
            #[cfg(not(unix))]
            {
                fs::create_dir(path).context(tr!(
                    "falha ao criar diretório raiz de credenciais",
                    "failed to create credentials root directory"
                ))?;
            }
        }
        #[cfg(unix)]
        Self::verify_and_chmod_fd(path)?;
        Ok(())
    }

    /// Grava um campo em um arquivo novo (`create_new`, `0600`, sem seguir symlinks).
    pub(crate) fn write_field(&mut self, value: &str) -> Result<PathBuf> {
        let path = self.dir.join(format!("f_{}", random_hex(12)?));
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = opts.open(&path).context(tr!(
            "falha ao criar arquivo temporário privado",
            "failed to create private temporary file"
        ))?;
        let bytes = value.as_bytes();
        file.write_all(bytes).context(tr!(
            "falha ao gravar campo em arquivo temporário privado",
            "failed to write field to private temporary file"
        ))?;
        file.flush().context(tr!(
            "falha ao concluir gravação de arquivo temporário privado",
            "failed to finish writing private temporary file"
        ))?;
        self.files.push((path.clone(), bytes.len()));
        Ok(path)
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &Path {
        &self.dir
    }

    /// Sobrescreve os arquivos gravados com zeros e apaga arquivos e diretório.
    pub(crate) fn wipe_and_remove(&mut self) {
        for (path, len) in self.files.drain(..) {
            if len > 0 {
                let mut opts = OpenOptions::new();
                opts.write(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    opts.custom_flags(libc::O_NOFOLLOW);
                }
                if let Ok(mut file) = opts.open(&path) {
                    let zeros = vec![0u8; len.min(4096)];
                    let mut remaining = len;
                    while remaining > 0 {
                        let chunk = remaining.min(zeros.len());
                        if file.write_all(&zeros[..chunk]).is_err() {
                            break;
                        }
                        remaining -= chunk;
                    }
                    let _ = file.flush();
                }
            }
            let _ = fs::remove_file(&path);
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Drop for TempSecretDir {
    fn drop(&mut self) {
        self.wipe_and_remove();
    }
}

/// Substitui marcadores `{{nome}}` pelos caminhos dos arquivos temporários privados.
/// Nunca coloca valores secretos nos argumentos.
pub(crate) fn replace_placeholders(
    command: &[String],
    paths: &HashMap<String, PathBuf>,
) -> Result<Vec<String>> {
    let mut out = Vec::with_capacity(command.len());
    for arg in command {
        let mut rebuilt = String::with_capacity(arg.len());
        let mut rest = arg.as_str();
        while let Some(start) = rest.find("{{") {
            rebuilt.push_str(&rest[..start]);
            let after_open = &rest[start + 2..];
            let Some(end) = after_open.find("}}") else {
                bail!(
                    "{}",
                    tr!(
                        "marcador `{` sem fechamento `}` em `command`",
                        "placeholder `{` without closing `}` in `command`"
                    )
                );
            };
            let name = &after_open[..end];
            let path = paths.get(name).with_context(|| {
                trf!(
                    "campo ausente para o marcador `{{{{{name}}}}}`",
                    "field missing for placeholder `{{{{{name}}}}}`"
                )
            })?;
            rebuilt.push_str(&path.to_string_lossy());
            rest = &after_open[end + 2..];
        }
        rebuilt.push_str(rest);
        out.push(rebuilt);
    }
    Ok(out)
}

fn kill_process_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        if pid > 0 {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Executa o comando diretamente (sem shell) em grupo de processos próprio,
/// descartando stdin/stdout/stderr. Retorna somente o estado final.
pub(crate) fn execute_command(
    command: &[String],
    cwd: &Path,
    timeout: Duration,
    cancel: &Arc<AtomicBool>,
    expired: &Arc<AtomicBool>,
) -> CredentialStatus {
    execute_command_inner(command, cwd, timeout, cancel, expired, false)
}

/// Variante endurecida usada pelo cofre persistente: limpa todo o ambiente (`env_clear`),
/// define apenas `PATH=/usr/bin:/bin`, `LC_ALL=C` e `LANG=C`, e mantém o restante das
/// proteções de grupo de processos e descarte de stdio.
pub(crate) fn execute_command_sanitized(
    command: &[String],
    cwd: &Path,
    timeout: Duration,
    cancel: &Arc<AtomicBool>,
    expired: &Arc<AtomicBool>,
) -> CredentialStatus {
    execute_command_inner(command, cwd, timeout, cancel, expired, true)
}

fn execute_command_inner(
    command: &[String],
    cwd: &Path,
    timeout: Duration,
    cancel: &Arc<AtomicBool>,
    expired: &Arc<AtomicBool>,
    sanitize_env: bool,
) -> CredentialStatus {
    let Some((program, args)) = command.split_first() else {
        return CredentialStatus::Failed;
    };
    if expired.load(Ordering::SeqCst) {
        return CredentialStatus::Expired;
    }
    if cancel.load(Ordering::SeqCst) {
        return CredentialStatus::Cancelled;
    }

    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if sanitize_env && cfg!(unix) {
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C")
            .env("LANG", "C");
    }
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return CredentialStatus::Failed,
    };

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    CredentialStatus::Completed
                } else {
                    CredentialStatus::Failed
                };
            }
            Ok(None) => {
                if expired.load(Ordering::SeqCst) || Instant::now() >= deadline {
                    kill_process_group(&mut child);
                    return CredentialStatus::Expired;
                }
                if cancel.load(Ordering::SeqCst) {
                    kill_process_group(&mut child);
                    return CredentialStatus::Cancelled;
                }
                thread::sleep(POLL_INTERVAL);
            }
            Err(_) => {
                kill_process_group(&mut child);
                return CredentialStatus::Failed;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_secret_dir_sets_private_permissions_and_wipes_on_drop() {
        let base = std::env::temp_dir().join(format!("flux-cred-test-{}", random_hex(8).unwrap()));
        fs::create_dir_all(&base).unwrap();
        let file_path;
        let dir_path;
        {
            let mut dir = TempSecretDir::create(&base).unwrap();
            dir_path = dir.path().to_path_buf();
            file_path = dir.write_field("top-secret-value").unwrap();
            assert!(file_path.is_file());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let dir_mode = fs::metadata(&dir_path).unwrap().permissions().mode() & 0o777;
                let file_mode = fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
                assert_eq!(dir_mode, 0o700);
                assert_eq!(file_mode, 0o600);
            }
        }
        assert!(!file_path.exists());
        assert!(!dir_path.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn replace_placeholders_maps_names_to_paths() {
        let mut paths = HashMap::new();
        paths.insert("token".into(), PathBuf::from("/run/flux/creds/f_1"));
        let cmd = vec![
            "curl".into(),
            "-H".into(),
            "@{{token}}".into(),
            "https://example.com".into(),
        ];
        let out = replace_placeholders(&cmd, &paths).unwrap();
        assert_eq!(
            out,
            vec!["curl", "-H", "@/run/flux/creds/f_1", "https://example.com"]
        );
        assert!(replace_placeholders(&["{{missing}}".into()], &paths).is_err());
    }

    #[test]
    fn execute_command_handles_cancel_expired_and_subprocesses() {
        let cwd = std::env::temp_dir();
        let cancel = Arc::new(AtomicBool::new(false));
        let expired = Arc::new(AtomicBool::new(false));
        let ok = execute_command(
            &["sh".into(), "-c".into(), "echo secret; exit 0".into()],
            &cwd,
            Duration::from_secs(5),
            &cancel,
            &expired,
        );
        assert_eq!(ok, CredentialStatus::Completed);

        let exp_res = execute_command(
            &["sleep".into(), "5".into()],
            &cwd,
            Duration::from_millis(120),
            &cancel,
            &expired,
        );
        assert_eq!(exp_res, CredentialStatus::Expired);

        // Quando tanto `expired` quanto `cancel` estão ativos, `Expired` prevalece.
        let both_cancel = Arc::new(AtomicBool::new(true));
        let both_expired = Arc::new(AtomicBool::new(true));
        assert_eq!(
            execute_command(
                &["sleep".into(), "5".into()],
                &cwd,
                Duration::from_secs(5),
                &both_cancel,
                &both_expired,
            ),
            CredentialStatus::Expired
        );

        let cancel_flag = Arc::new(AtomicBool::new(true));
        let cancelled = execute_command(
            &["sleep".into(), "5".into()],
            &cwd,
            Duration::from_secs(5),
            &cancel_flag,
            &expired,
        );
        assert_eq!(cancelled, CredentialStatus::Cancelled);

        // Grupo de processos: subfilho criado em background deve morrer ao expirar.
        let pid_file = cwd.join(format!("flux-subpid-{}", random_hex(6).unwrap()));
        let spawn_sub = format!("sleep 30 & echo $! > {:?}; wait", pid_file);
        let res = execute_command(
            &["sh".into(), "-c".into(), spawn_sub],
            &cwd,
            Duration::from_millis(200),
            &cancel,
            &expired,
        );
        assert_eq!(res, CredentialStatus::Expired);
        if let Ok(text) = fs::read_to_string(&pid_file)
            && let Ok(sub_pid) = text.trim().parse::<i32>()
        {
            #[cfg(unix)]
            {
                // O filho órfão some quando o init o recolhe: espera até um prazo.
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while unsafe { libc::kill(sub_pid, 0) } == 0 {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "subprocesso filho {sub_pid} sobreviveu ao killpg!"
                    );
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
        let _ = fs::remove_file(&pid_file);
    }

    #[test]
    fn cleanup_stale_root_removes_leftover_dir() {
        let base = std::env::temp_dir().join(format!("flux-cred-stale-{}", random_hex(8).unwrap()));
        let stale = base.join(CREDS_SUBDIR).join("old");
        fs::create_dir_all(&stale).unwrap();
        fs::write(stale.join("secret"), "x").unwrap();
        cleanup_stale_root(&base);
        assert!(!base.join(CREDS_SUBDIR).exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn take_secret_string_map_zeroes_on_partial_error() {
        let mut obj = serde_json::json!({
            "first": "SECRET_ALPHA_123",
            "second": 999,
            "third": "SECRET_BETA_456"
        });
        assert!(take_secret_string_map(&mut obj, true).is_err());
        assert_eq!(obj["third"].as_str().unwrap_or_default(), "");

        let mut lenient = serde_json::json!({
            "first": "OK_VAL",
            "second": 999
        });
        let map = take_secret_string_map(&mut lenient, false).unwrap();
        assert_eq!(map.get("first").map(String::as_str), Some("OK_VAL"));
        assert!(!map.contains_key("second"));
    }

    #[cfg(unix)]
    #[test]
    fn ensure_private_dir_rejects_symlink() {
        let base = std::env::temp_dir().join(format!("flux-cred-sym-{}", random_hex(8).unwrap()));
        let real = base.join("real");
        fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, base.join(CREDS_SUBDIR)).unwrap();
        assert!(TempSecretDir::create(&base).is_err());
        let _ = fs::remove_dir_all(&base);
    }
}
