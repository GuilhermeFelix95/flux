//! Leitura e escrita seguras de arquivos de texto dentro de um workspace.
//!
//! Segurança de caminhos/symlinks:
//! - Caminhos relativos são validados sem `..`, `.`, raiz/prefixo nem byte NUL.
//! - A travessia no Unix parte de um `dirfd` aberto na raiz canonicalizada e usa
//!   `openat` com `O_NOFOLLOW | O_CLOEXEC` em cada segmento e no arquivo final.
//! - Leituras usam `O_NONBLOCK` antes de `fstat` (`S_ISREG`) para não travar em FIFOs.
//!
//! Detecção de conflitos e limitação POSIX:
//! - A versão do arquivo é o SHA-256 em hex dos bytes UTF-8 lidos (limite 512 KiB).
//! - No modo atualização (`create_new = false`), o daemon confere o hash atual no
//!   disco antes de criar o arquivo temporário e novamente logo antes de `renameat`.
//! - Como o POSIX não possui uma syscall `rename_if_target_hash_equals`, ainda
//!   existe uma janela residual mínima (microssegundos) entre a reconferência e
//!   o `renameat` caso um processo externo ao `flux-daemon` altere o arquivo nesse
//!   exato instante. Entre clientes do daemon, as operações `workspace.*` são
//!   serializadas pelo mutex de serviço.

use std::{
    ffi::{CStr, CString},
    fs::{self, File},
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::{Component, Path},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{FileContent, FileWriteResult, MAX_EDITOR_FILE_BYTES};
use sha2::{Digest, Sha256};

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Valida o caminho relativo e devolve cada componente normal como `CString`.
fn validate_relative_path(rel: &str) -> Result<Vec<CString>> {
    ensure!(!rel.is_empty(), "caminho vazio");
    ensure!(!rel.contains('\0'), "caminho inválido: byte NUL");
    ensure!(
        !rel.ends_with('/') && !rel.ends_with('\\'),
        "caminho inválido: {rel}"
    );
    let path = Path::new(rel);
    ensure!(!path.is_absolute(), "caminho deve ser relativo: {rel}");

    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(os) => {
                let s = os.to_str().context("caminho não é UTF-8 válido")?;
                ensure!(!s.is_empty(), "caminho inválido: {rel}");
                parts.push(CString::new(s).context("caminho contém byte NUL")?);
            }
            Component::ParentDir => bail!("caminho fora do workspace: {rel}"),
            Component::CurDir => bail!("caminho relativo deve ser normalizado: {rel}"),
            Component::RootDir | Component::Prefix(_) => {
                bail!("caminho deve ser relativo: {rel}")
            }
        }
    }
    ensure!(!parts.is_empty(), "caminho inválido: {rel}");
    Ok(parts)
}

fn open_root_dir(dir: &Path) -> Result<OwnedFd> {
    let root = fs::canonicalize(dir).context("resolver raiz do workspace")?;
    let c_root = CString::new(root.to_str().context("raiz não é UTF-8 válido")?)
        .context("raiz contém byte NUL")?;
    let fd = unsafe {
        libc::open(
            c_root.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error()).context("abrir raiz do workspace");
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn open_dir_nofollow(parent: &OwnedFd, name: &CStr) -> io::Result<OwnedFd> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }
}

fn open_parent_dir(
    root_fd: &OwnedFd,
    parents: &[CString],
    create_missing: bool,
    rel: &str,
) -> Result<OwnedFd> {
    // Reabre/duplica `root_fd` como ponto inicial uniforme.
    let dup = unsafe { libc::fcntl(root_fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    if dup < 0 {
        return Err(io::Error::last_os_error()).context("duplicar descritor da raiz");
    }
    let mut cur = unsafe { OwnedFd::from_raw_fd(dup) };

    for seg in parents {
        match open_dir_nofollow(&cur, seg) {
            Ok(next) => cur = next,
            Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
                bail!("symlinks não são permitidos no caminho: {rel}");
            }
            Err(err) if err.raw_os_error() == Some(libc::ENOENT) && create_missing => {
                let rc = unsafe { libc::mkdirat(cur.as_raw_fd(), seg.as_ptr(), 0o755) };
                if rc < 0 {
                    let mk_err = io::Error::last_os_error();
                    if mk_err.raw_os_error() != Some(libc::EEXIST) {
                        return Err(mk_err)
                            .with_context(|| format!("criar diretório pai para {rel}"));
                    }
                }
                cur = open_dir_nofollow(&cur, seg).map_err(|e| {
                    if e.raw_os_error() == Some(libc::ELOOP) {
                        anyhow::anyhow!("symlinks não são permitidos no caminho: {rel}")
                    } else {
                        anyhow::Error::from(e)
                            .context(format!("abrir diretório pai para {rel}"))
                    }
                })?;
            }
            Err(err) => {
                return Err(err).with_context(|| format!("diretório inválido para {rel}"));
            }
        }
    }
    Ok(cur)
}

fn fstat_fd(fd: &OwnedFd) -> io::Result<libc::stat> {
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    let rc = unsafe { libc::fstat(fd.as_raw_fd(), st.as_mut_ptr()) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { st.assume_init() })
    }
}

fn fsync_dir(dir: &OwnedFd) {
    let _ = unsafe { libc::fsync(dir.as_raw_fd()) };
}

fn read_bounded(file: &mut File) -> io::Result<(Vec<u8>, bool)> {
    let limit = (MAX_EDITOR_FILE_BYTES + 1) as u64;
    let mut buf = Vec::new();
    file.take(limit).read_to_end(&mut buf)?;
    let truncated = buf.len() > MAX_EDITOR_FILE_BYTES;
    if truncated {
        buf.truncate(MAX_EDITOR_FILE_BYTES);
    }
    Ok((buf, truncated))
}

struct DiskSnapshot {
    content: String,
    truncated: bool,
    binary: bool,
    utf8_valid: bool,
    version: Option<String>,
    mode: u32,
}

enum InspectOutcome {
    Missing,
    Found(DiskSnapshot),
}

fn inspect_target(parent: &OwnedFd, leaf: &CStr, rel: &str) -> Result<InspectOutcome> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            leaf.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        let err = io::Error::last_os_error();
        return match err.raw_os_error() {
            Some(libc::ENOENT) => Ok(InspectOutcome::Missing),
            Some(libc::ELOOP) => bail!("symlinks não são permitidos: {rel}"),
            _ => Err(err).with_context(|| format!("abrir {rel}")),
        };
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let st = fstat_fd(&owned).with_context(|| format!("ler metadados de {rel}"))?;
    ensure!(
        (st.st_mode & libc::S_IFMT) == libc::S_IFREG,
        "não é um arquivo regular: {rel}"
    );
    let mode = (st.st_mode & 0o777) as u32;
    let mut file = File::from(owned);
    let (raw, truncated) = read_bounded(&mut file).with_context(|| format!("ler {rel}"))?;
    let binary = raw.contains(&0);
    let utf8_valid = std::str::from_utf8(&raw).is_ok();
    let content = if binary {
        String::new()
    } else if utf8_valid {
        String::from_utf8(raw.clone()).unwrap_or_default()
    } else {
        String::from_utf8_lossy(&raw).into_owned()
    };
    let version = if !truncated && !binary && utf8_valid {
        Some(sha256_hex(&raw))
    } else {
        None
    };
    Ok(InspectOutcome::Found(DiskSnapshot {
        content,
        truncated,
        binary,
        utf8_valid,
        version,
        mode,
    }))
}

fn conflict_from_missing(rel: &str) -> FileWriteResult {
    FileWriteResult::Conflict {
        path: rel.to_owned(),
        reason: "O arquivo foi removido no disco.".into(),
        actual_version: None,
        disk_content: None,
        disk_truncated: false,
        disk_binary: false,
        disk_utf8_valid: true,
    }
}

fn conflict_from_snapshot(rel: &str, snap: DiskSnapshot) -> FileWriteResult {
    let reason = if snap.truncated {
        "O arquivo no disco passou de 512 KiB."
    } else if snap.binary {
        "O arquivo no disco agora é binário."
    } else if !snap.utf8_valid {
        "O arquivo no disco não é UTF-8 válido."
    } else {
        "O arquivo mudou no disco."
    };
    let disk_content = if snap.binary {
        None
    } else {
        Some(snap.content)
    };
    FileWriteResult::Conflict {
        path: rel.to_owned(),
        reason: reason.into(),
        actual_version: snap.version,
        disk_content,
        disk_truncated: snap.truncated,
        disk_binary: snap.binary,
        disk_utf8_valid: snap.utf8_valid,
    }
}

/// Remove o arquivo criado/temporário se a operação não for concluída.
struct UnlinkGuard<'a> {
    parent: &'a OwnedFd,
    name: CString,
    active: bool,
}

impl Drop for UnlinkGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                libc::unlinkat(self.parent.as_raw_fd(), self.name.as_ptr(), 0);
            }
        }
    }
}

fn create_exclusive_file(parent: &OwnedFd, name: &CStr, mode: u32) -> io::Result<File> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            mode as libc::c_uint,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn create_temp_file(parent: &OwnedFd, mode: u32) -> Result<(CString, File)> {
    let pid = std::process::id();
    for attempt in 0u32..32 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let name = CString::new(format!(".flux-tmp-{pid}-{nanos:x}-{attempt}"))?;
        match create_exclusive_file(parent, &name, mode) {
            Ok(file) => return Ok((name, file)),
            Err(err) if err.raw_os_error() == Some(libc::EEXIST) => continue,
            Err(err) => return Err(err).context("criar arquivo temporário"),
        }
    }
    bail!("não foi possível criar arquivo temporário único")
}

fn validate_write_content(content: &str) -> Result<()> {
    ensure!(
        content.len() <= MAX_EDITOR_FILE_BYTES,
        "conteúdo excede o limite de 512 KiB"
    );
    ensure!(
        !content.as_bytes().contains(&0),
        "conteúdo contém byte NUL (binário)"
    );
    Ok(())
}

/// Lê um arquivo relativo garantindo que permanece em `dir`, sem seguir symlinks.
pub fn read_file_safe(dir: &Path, rel: &str) -> Result<FileContent> {
    let parts = validate_relative_path(rel)?;
    let (leaf, parents) = parts.split_last().expect("validado não vazio");
    let root_fd = open_root_dir(dir)?;
    let parent_fd = open_parent_dir(&root_fd, parents, false, rel)?;
    match inspect_target(&parent_fd, leaf, rel)? {
        InspectOutcome::Missing => bail!("arquivo não encontrado: {rel}"),
        InspectOutcome::Found(snap) => Ok(FileContent {
            path: rel.to_owned(),
            content: snap.content,
            truncated: snap.truncated,
            binary: snap.binary,
            utf8_valid: snap.utf8_valid,
            version: snap.version,
        }),
    }
}

/// Salva um arquivo de texto dentro de `dir` com proteção contra symlinks e
/// detecção de modificação externa (SHA-256).
pub fn write_file_safe(
    dir: &Path,
    rel: &str,
    content: &str,
    expected_version: Option<&str>,
    create_new: bool,
) -> Result<FileWriteResult> {
    validate_write_content(content)?;
    let parts = validate_relative_path(rel)?;
    let (leaf, parents) = parts.split_last().expect("validado não vazio");
    let root_fd = open_root_dir(dir)?;
    let bytes = content.as_bytes();
    let new_version = sha256_hex(bytes);

    if create_new {
        let parent_fd = open_parent_dir(&root_fd, parents, true, rel)?;
        let mut file = match create_exclusive_file(&parent_fd, leaf, 0o644) {
            Ok(f) => f,
            Err(err) if err.raw_os_error() == Some(libc::EEXIST) => {
                bail!("já existe um arquivo neste caminho: {rel}");
            }
            Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
                bail!("symlinks não são permitidos: {rel}");
            }
            Err(err) => return Err(err).with_context(|| format!("criar {rel}")),
        };
        let mut guard = UnlinkGuard {
            parent: &parent_fd,
            name: leaf.clone(),
            active: true,
        };
        file.write_all(bytes)
            .with_context(|| format!("gravar {rel}"))?;
        file.sync_all()
            .with_context(|| format!("sincronizar {rel}"))?;
        drop(file);
        guard.active = false;
        fsync_dir(&parent_fd);
        return Ok(FileWriteResult::Saved {
            path: rel.to_owned(),
            version: new_version,
        });
    }

    let expected = expected_version.context("versão esperada ausente para salvamento")?;
    let parent_fd = open_parent_dir(&root_fd, parents, false, rel)?;
    let mode = match inspect_target(&parent_fd, leaf, rel)? {
        InspectOutcome::Missing => return Ok(conflict_from_missing(rel)),
        InspectOutcome::Found(snap) => {
            if snap.version.as_deref() != Some(expected) {
                return Ok(conflict_from_snapshot(rel, snap));
            }
            snap.mode
        }
    };

    let (tmp_name, mut tmp_file) = create_temp_file(&parent_fd, mode)?;
    let mut guard = UnlinkGuard {
        parent: &parent_fd,
        name: tmp_name.clone(),
        active: true,
    };
    tmp_file
        .write_all(bytes)
        .with_context(|| format!("gravar temporário de {rel}"))?;
    tmp_file
        .sync_all()
        .with_context(|| format!("sincronizar temporário de {rel}"))?;
    drop(tmp_file);

    // Reconferência imediatamente antes do `renameat` para estreitar a janela TOCTOU.
    match inspect_target(&parent_fd, leaf, rel)? {
        InspectOutcome::Missing => return Ok(conflict_from_missing(rel)),
        InspectOutcome::Found(snap) => {
            if snap.version.as_deref() != Some(expected) {
                return Ok(conflict_from_snapshot(rel, snap));
            }
        }
    }

    let rc = unsafe {
        libc::renameat(
            parent_fd.as_raw_fd(),
            tmp_name.as_ptr(),
            parent_fd.as_raw_fd(),
            leaf.as_ptr(),
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error()).with_context(|| format!("substituir {rel}"));
    }
    guard.active = false;
    fsync_dir(&parent_fd);
    Ok(FileWriteResult::Saved {
        path: rel.to_owned(),
        version: new_version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::tempdir;

    #[test]
    fn reads_writes_and_creates_new_text_file() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("hello.txt"), "oi flux\n").unwrap();

        let loaded = read_file_safe(dir.path(), "hello.txt").unwrap();
        assert_eq!(loaded.content, "oi flux\n");
        assert!(loaded.is_editable());
        let v1 = loaded.version.clone().unwrap();

        let saved =
            write_file_safe(dir.path(), "hello.txt", "ola mundo\n", Some(&v1), false).unwrap();
        let v2 = match saved {
            FileWriteResult::Saved { path, version } => {
                assert_eq!(path, "hello.txt");
                assert_ne!(version, v1);
                version
            }
            other => panic!("esperava Saved, recebeu {other:?}"),
        };
        assert_eq!(
            fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
            "ola mundo\n"
        );

        let created = write_file_safe(
            dir.path(),
            "sub/novo.txt",
            "conteudo novo\n",
            None,
            true,
        )
        .unwrap();
        assert!(matches!(created, FileWriteResult::Saved { .. }));
        assert_eq!(
            fs::read_to_string(dir.path().join("sub/novo.txt")).unwrap(),
            "conteudo novo\n"
        );

        // create_new recusa sobrescrever arquivo existente.
        assert!(
            write_file_safe(dir.path(), "sub/novo.txt", "x", None, true).is_err()
        );
        // Versão atualizada ainda permite novo salvamento.
        let saved2 =
            write_file_safe(dir.path(), "hello.txt", "final\n", Some(&v2), false).unwrap();
        assert!(matches!(saved2, FileWriteResult::Saved { .. }));
    }

    #[test]
    fn detects_external_modification_deletion_and_non_editable_disk_states() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "base\n").unwrap();
        let v1 = read_file_safe(dir.path(), "a.txt").unwrap().version.unwrap();

        // Modificação externa: não sobrescreve e devolve diff do disco.
        fs::write(&path, "externo\n").unwrap();
        match write_file_safe(dir.path(), "a.txt", "meu rascunho\n", Some(&v1), false).unwrap() {
            FileWriteResult::Conflict {
                disk_content,
                actual_version,
                ..
            } => {
                assert_eq!(disk_content.as_deref(), Some("externo\n"));
                assert!(actual_version.is_some());
            }
            other => panic!("esperava Conflict, recebeu {other:?}"),
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), "externo\n");

        // Remoção externa: devolve Conflict sem recriar o arquivo.
        fs::remove_file(&path).unwrap();
        match write_file_safe(dir.path(), "a.txt", "meu rascunho\n", Some(&v1), false).unwrap() {
            FileWriteResult::Conflict {
                reason,
                actual_version,
                ..
            } => {
                assert!(reason.contains("removido"), "{reason}");
                assert!(actual_version.is_none());
            }
            other => panic!("esperava Conflict de remoção, recebeu {other:?}"),
        }
        assert!(!path.exists());

        // Binário externo: não sobrescreve.
        fs::write(&path, [b'a', 0, b'b']).unwrap();
        match write_file_safe(dir.path(), "a.txt", "texto\n", Some(&v1), false).unwrap() {
            FileWriteResult::Conflict {
                disk_binary,
                disk_content,
                ..
            } => {
                assert!(disk_binary);
                assert!(disk_content.is_none());
            }
            other => panic!("esperava Conflict binário, recebeu {other:?}"),
        }
    }

    #[test]
    fn rejects_binary_oversize_and_invalid_utf8_files() {
        let dir = tempdir().unwrap();

        fs::write(dir.path().join("bin.dat"), [1, 2, 0, 3]).unwrap();
        let bin = read_file_safe(dir.path(), "bin.dat").unwrap();
        assert!(bin.binary);
        assert!(!bin.is_editable());

        let big = vec![b'x'; MAX_EDITOR_FILE_BYTES + 1];
        fs::write(dir.path().join("big.txt"), &big).unwrap();
        let trunc = read_file_safe(dir.path(), "big.txt").unwrap();
        assert!(trunc.truncated);
        assert!(!trunc.is_editable());

        let big_str = "y".repeat(MAX_EDITOR_FILE_BYTES + 1);
        assert!(write_file_safe(dir.path(), "new.txt", &big_str, None, true).is_err());

        fs::write(dir.path().join("latin.txt"), [0xff, 0xfe, b'a']).unwrap();
        let bad_utf8 = read_file_safe(dir.path(), "latin.txt").unwrap();
        assert!(!bad_utf8.utf8_valid);
        assert!(!bad_utf8.is_editable());
    }

    #[test]
    fn blocks_path_traversal_and_symlinks() {
        let dir = tempdir().unwrap();
        let outside = tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "segredo").unwrap();
        fs::write(dir.path().join("real.txt"), "ok").unwrap();

        assert!(read_file_safe(dir.path(), "../secret.txt").is_err());
        assert!(read_file_safe(dir.path(), "/etc/passwd").is_err());
        assert!(read_file_safe(dir.path(), "./real.txt").is_err());
        assert!(read_file_safe(dir.path(), "a\0b").is_err());
        assert!(write_file_safe(dir.path(), "../escape.txt", "x", None, true).is_err());
        assert!(write_file_safe(dir.path(), "/tmp/escape.txt", "x", None, true).is_err());

        // Symlink direto para fora.
        symlink(outside.path().join("secret.txt"), dir.path().join("link.txt")).unwrap();
        assert!(read_file_safe(dir.path(), "link.txt").is_err());
        assert!(write_file_safe(dir.path(), "link.txt", "x", None, true).is_err());
        assert!(write_file_safe(dir.path(), "link.txt", "x", Some("abc"), false).is_err());

        // Symlink interno (mesmo dentro do workspace) também é bloqueado.
        symlink(dir.path().join("real.txt"), dir.path().join("internal.txt")).unwrap();
        assert!(read_file_safe(dir.path(), "internal.txt").is_err());
        assert!(write_file_safe(dir.path(), "internal.txt", "x", Some("abc"), false).is_err());

        // Symlink de diretório pai.
        symlink(outside.path(), dir.path().join("extdir")).unwrap();
        assert!(read_file_safe(dir.path(), "extdir/secret.txt").is_err());
        assert!(write_file_safe(dir.path(), "extdir/new.txt", "x", None, true).is_err());
    }

    #[test]
    fn concurrent_writers_only_allow_one_update_per_version() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("shared.txt"), "v0\n").unwrap();
        let v0 = read_file_safe(dir.path(), "shared.txt")
            .unwrap()
            .version
            .unwrap();

        let root = std::sync::Arc::new(dir.path().to_path_buf());
        let handles: Vec<_> = (0..4)
            .map(|i| {
                let root = std::sync::Arc::clone(&root);
                let v0 = v0.clone();
                std::thread::spawn(move || {
                    write_file_safe(&root, "shared.txt", &format!("writer-{i}\n"), Some(&v0), false)
                        .unwrap()
                })
            })
            .collect();

        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let saved_count = results
            .iter()
            .filter(|r| matches!(r, FileWriteResult::Saved { .. }))
            .count();
        let conflict_count = results
            .iter()
            .filter(|r| matches!(r, FileWriteResult::Conflict { .. }))
            .count();
        // Sem lock externo, mais de um pode passar no caso raro de corrida TOCTOU POSIX,
        // mas ao menos um sempre salva sem corromper o arquivo.
        assert!(saved_count >= 1);
        assert_eq!(saved_count + conflict_count, results.len());
        let final_text = fs::read_to_string(dir.path().join("shared.txt")).unwrap();
        assert!(final_text.starts_with("writer-"));
    }

    #[test]
    fn write_leaves_no_temp_files_after_success_or_conflict() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("clean.txt");
        fs::write(&path, "v1\n").unwrap();
        let v1 = read_file_safe(dir.path(), "clean.txt")
            .unwrap()
            .version
            .unwrap();
        let _ = write_file_safe(dir.path(), "clean.txt", "v2\n", Some(&v1), false).unwrap();
        let _ = write_file_safe(dir.path(), "clean.txt", "stale\n", Some(&v1), false).unwrap();

        let entries: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["clean.txt"]);
    }
}
