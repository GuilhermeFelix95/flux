//! Leitura e escrita seguras de arquivos de texto dentro de um workspace.
//!
//! Segurança de caminhos/symlinks:
//! - Caminhos relativos são validados diretamente nos segmentos brutos sem
//!   `..`, `.`, segmentos vazios (`a//b`), barra invertida (`\`), raiz nem byte NUL.
//! - Qualquer segmento `.git` (case-insensitive) é bloqueado para proteger metadados
//!   e hooks do repositório.
//! - No Unix, a travessia parte de um `dirfd` aberto na raiz canonicalizada e usa
//!   `openat` com `O_NOFOLLOW | O_CLOEXEC` em cada segmento e no arquivo final.
//! - Leituras usam `O_NONBLOCK` antes de `fstat` (`S_ISREG`) para não travar em FIFOs.
//!
//! Integridade e limites POSIX:
//! - A versão do arquivo é o SHA-256 em hex dos bytes UTF-8 lidos (limite 512 KiB).
//! - Arquivos somente leitura (`(mode & 0o222) == 0`), com múltiplos hardlinks
//!   (`st_nlink > 1`) ou bits especiais (`setuid`/`setgid`/`sticky`) têm escrita
//!   bloqueada para não violar permissões nem quebrar metadados via `renameat`.
//! - Os bits de permissão `0o777` são restaurados com `fchmod` no arquivo temporário
//!   para não sofrerem redução silenciosa pelo `umask`.
//! - **Não há garantia absoluta contra TOCTOU externo**: o POSIX não possui uma
//!   syscall `rename_if_target_hash_equals`. Há uma janela residual mínima entre a
//!   reconferência de hash e o `renameat` para processos externos ao `flux-daemon`.
//!   Atributos estendidos (xattrs), ACLs e dono especial também podem não ser
//!   preservados em `renameat`. Entre clientes do daemon, as escritas são
//!   serializadas por um mutex dedicado (`Daemon::file_write_lock`).
//! - No Windows, `files/windows.rs` recusa links e junções e confere o caminho canônico.

use flux_protocol::{tr, trf};
use std::path::Path;

use anyhow::{Result, bail, ensure};
use flux_protocol::{FileContent, FileWriteResult, MAX_EDITOR_FILE_BYTES};

/// Valida o caminho relativo nos segmentos brutos e devolve os nomes normalizados.
pub(crate) fn validate_relative_segments(rel: &str) -> Result<Vec<&str>> {
    ensure!(!rel.is_empty(), "caminho vazio");
    ensure!(
        !rel.contains('\0'),
        tr!("caminho inválido: byte NUL", "invalid path: NUL byte")
    );
    ensure!(
        !rel.contains('\\'),
        tr!(
            "caminho inválido: barra invertida não permitida",
            "invalid path: backslash not allowed"
        )
    );
    ensure!(
        !rel.starts_with('/') && !rel.ends_with('/'),
        trf!(
            "caminho deve ser relativo e sem barra inicial/final: {rel}",
            "path must be relative, without a leading or trailing slash: {rel}"
        )
    );
    let mut parts = Vec::new();
    for seg in rel.split('/') {
        ensure!(
            !seg.is_empty(),
            trf!(
                "caminho ambíguo (barra duplicada): {rel}",
                "ambiguous path (double slash): {rel}"
            )
        );
        ensure!(
            seg != ".",
            trf!(
                "caminho ambíguo (segmento '.'): {rel}",
                "ambiguous path ('.' segment): {rel}"
            )
        );
        ensure!(
            seg != "..",
            trf!(
                "caminho fora do workspace: {rel}",
                "path outside the workspace: {rel}"
            )
        );
        if seg.eq_ignore_ascii_case(".git") {
            bail!("acesso negado a metadados Git (.git): {rel}");
        }
        parts.push(seg);
    }
    ensure!(
        !parts.is_empty(),
        trf!("caminho inválido: {rel}", "invalid path: {rel}")
    );
    Ok(parts)
}

fn validate_write_content(content: &str) -> Result<()> {
    ensure!(
        content.len() <= MAX_EDITOR_FILE_BYTES,
        tr!(
            "conteúdo excede o limite de 512 KiB",
            "content exceeds the 512 KiB limit"
        )
    );
    ensure!(
        !content.as_bytes().contains(&0),
        tr!(
            "conteúdo contém byte NUL (binário)",
            "content contains a NUL byte (binary)"
        )
    );
    Ok(())
}

/// Lê um arquivo relativo garantindo que permanece em `dir`, sem seguir symlinks.
pub fn read_file_safe(dir: &Path, rel: &str) -> Result<FileContent> {
    let parts = validate_relative_segments(rel)?;
    platform::read_file_safe(dir, rel, &parts)
}

/// Salva um arquivo de texto dentro de `dir` com proteção contra symlinks,
/// validação de metadados e detecção de modificação externa (SHA-256).
pub fn write_file_safe(
    dir: &Path,
    rel: &str,
    content: &str,
    expected_version: Option<&str>,
    create_new: bool,
) -> Result<FileWriteResult> {
    validate_write_content(content)?;
    let parts = validate_relative_segments(rel)?;
    platform::write_file_safe(dir, rel, &parts, content, expected_version, create_new)
}

#[cfg(windows)]
#[path = "files/windows.rs"]
mod platform;

// O editor do Windows é só `std`: os testes dele também rodam no Linux.
#[cfg(all(test, unix))]
#[path = "files/windows.rs"]
mod windows_editor;

#[cfg(unix)]
mod platform {
    use super::*;
    use std::{
        ffi::{CStr, CString},
        fs::File,
        io::{self, Read, Write},
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        time::{SystemTime, UNIX_EPOCH},
    };

    use anyhow::Context;
    use sha2::{Digest, Sha256};

    pub(super) const SPECIAL_MODE_BITS: libc::mode_t = libc::S_ISUID as libc::mode_t
        | libc::S_ISGID as libc::mode_t
        | libc::S_ISVTX as libc::mode_t;

    fn sha256_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        let mut out = String::with_capacity(digest.len() * 2);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(out, "{b:02x}");
        }
        out
    }

    fn to_cstrings(parts: &[&str]) -> Result<Vec<CString>> {
        parts
            .iter()
            .map(|s| {
                CString::new(*s).context(tr!("caminho contém byte NUL", "path contains a NUL byte"))
            })
            .collect()
    }

    fn open_root_dir(dir: &Path) -> Result<OwnedFd> {
        let root = dunce::canonicalize(dir)
            .context(tr!("resolver raiz do workspace", "resolve workspace root"))?;
        let c_root = CString::new(
            root.to_str()
                .context(tr!("raiz não é UTF-8 válido", "root is not valid UTF-8"))?,
        )
        .context(tr!("raiz contém byte NUL", "root contains a NUL byte"))?;
        let fd = unsafe {
            libc::open(
                c_root.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error())
                .context(tr!("abrir raiz do workspace", "open workspace root"));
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
        let dup = unsafe { libc::fcntl(root_fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
        if dup < 0 {
            return Err(io::Error::last_os_error()).context(tr!(
                "duplicar descritor da raiz",
                "duplicate root descriptor"
            ));
        }
        let mut cur = unsafe { OwnedFd::from_raw_fd(dup) };

        for seg in parents {
            match open_dir_nofollow(&cur, seg) {
                Ok(next) => cur = next,
                Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
                    bail!(trf!(
                        "symlinks não são permitidos no caminho: {rel}",
                        "symlinks are not allowed in the path: {rel}"
                    ));
                }
                Err(err) if err.raw_os_error() == Some(libc::ENOENT) && create_missing => {
                    let rc = unsafe { libc::mkdirat(cur.as_raw_fd(), seg.as_ptr(), 0o755) };
                    if rc < 0 {
                        let mk_err = io::Error::last_os_error();
                        if mk_err.raw_os_error() != Some(libc::EEXIST) {
                            return Err(mk_err).with_context(|| {
                                trf!(
                                    "criar diretório pai para {rel}",
                                    "create parent directory for {rel}"
                                )
                            });
                        }
                    }
                    cur = open_dir_nofollow(&cur, seg).map_err(|e| {
                        if e.raw_os_error() == Some(libc::ELOOP) {
                            anyhow::anyhow!(trf!(
                                "symlinks não são permitidos no caminho: {rel}",
                                "symlinks are not allowed in the path: {rel}"
                            ))
                        } else {
                            anyhow::Error::from(e).context(trf!(
                                "abrir diretório pai para {rel}",
                                "open parent directory for {rel}"
                            ))
                        }
                    })?;
                }
                Err(err) => {
                    return Err(err).with_context(|| {
                        trf!(
                            "diretório inválido para {rel}",
                            "invalid directory for {rel}"
                        )
                    });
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

    fn fchmod_fd(fd: &File, mode: u32) -> io::Result<()> {
        let rc = unsafe { libc::fchmod(fd.as_raw_fd(), mode as libc::mode_t) };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn fchown_gid_fd(fd: &File, gid: u32) -> io::Result<()> {
        // Mantém o uid inalterado (u32::MAX / -1) e restaura o gid original exato.
        let rc =
            unsafe { libc::fchown(fd.as_raw_fd(), u32::MAX as libc::uid_t, gid as libc::gid_t) };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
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
        gid: u32,
        readonly_reason: Option<String>,
    }

    enum InspectOutcome {
        Missing,
        Found(DiskSnapshot),
    }

    #[cfg(target_os = "linux")]
    fn check_xattrs_and_acls(fd: &OwnedFd) -> Result<Option<String>> {
        let needed = unsafe { libc::flistxattr(fd.as_raw_fd(), std::ptr::null_mut(), 0) };
        if needed == 0 {
            return Ok(None);
        }
        if needed < 0 {
            let err = io::Error::last_os_error();
            return match err.raw_os_error() {
                Some(libc::ENOTSUP | libc::ENOSYS) => Ok(None),
                _ => Err(err).context("inspecionar atributos estendidos/ACLs"),
            };
        }
        let mut buf = vec![0u8; needed as usize];
        let got = unsafe {
            libc::flistxattr(
                fd.as_raw_fd(),
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
            )
        };
        if got < 0 {
            let err = io::Error::last_os_error();
            return match err.raw_os_error() {
                Some(libc::ENOTSUP | libc::ENOSYS) => Ok(None),
                _ => Err(err).context("ler atributos estendidos/ACLs"),
            };
        }
        for name in buf[..got as usize]
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
        {
            // Mantém compatibilidade com labels padrão SELinux; bloqueia ACLs e demais xattrs.
            if name != b"security.selinux" {
                let label = String::from_utf8_lossy(name);
                return Ok(Some(trf!(
                    "Arquivo possui atributo estendido ou ACL ({label}) — edição bloqueada para preservar integridade.",
                    "The file has an extended attribute or ACL ({label}) — editing blocked to preserve integrity."
                )));
            }
        }
        Ok(None)
    }

    #[cfg(target_os = "macos")]
    fn check_xattrs_and_acls(fd: &OwnedFd) -> Result<Option<String>> {
        const ACL_TYPE_EXTENDED: libc::c_int = 0x100;
        unsafe extern "C" {
            fn acl_get_fd_np(fd: libc::c_int, kind: libc::c_int) -> *mut libc::c_void;
            fn acl_free(object: *mut libc::c_void) -> libc::c_int;
        }
        let blocked = |label: &str| {
            Some(trf!(
                "Arquivo possui atributo estendido ou ACL ({label}) — edição bloqueada para preservar integridade.",
                "The file has an extended attribute or ACL ({label}) — editing blocked to preserve integrity."
            ))
        };
        // No macOS a ACL não aparece entre os atributos estendidos.
        let acl = unsafe { acl_get_fd_np(fd.as_raw_fd(), ACL_TYPE_EXTENDED) };
        if !acl.is_null() {
            unsafe { acl_free(acl) };
            return Ok(blocked("ACL"));
        }
        let err = io::Error::last_os_error();
        if !matches!(err.raw_os_error(), Some(libc::ENOENT | libc::ENOTSUP)) {
            return Err(err).context("inspecionar ACLs");
        }
        let needed = unsafe { libc::flistxattr(fd.as_raw_fd(), std::ptr::null_mut(), 0, 0) };
        let mut buf = vec![0u8; usize::try_from(needed).unwrap_or(0)];
        let got = if needed > 0 {
            unsafe { libc::flistxattr(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) }
        } else {
            needed
        };
        if got < 0 {
            let err = io::Error::last_os_error();
            return match err.raw_os_error() {
                Some(libc::ENOTSUP) => Ok(None),
                _ => Err(err).context("ler atributos estendidos"),
            };
        }
        // O sistema marca sozinho quem criou o arquivo, inclusive o que substituir este.
        Ok(buf[..got as usize]
            .split(|&b| b == 0)
            .find(|name| !name.is_empty() && *name != b"com.apple.provenance")
            .and_then(|name| blocked(&String::from_utf8_lossy(name))))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn check_xattrs_and_acls(_fd: &OwnedFd) -> Result<Option<String>> {
        // Falha fechado: verificação nativa de ACLs/xattrs fora do Linux ainda não
        // foi implementada/testada, evitando perda silenciosa de metadados em `renameat`.
        Ok(Some(
            tr!("Verificação de ACLs/xattrs ainda não implementada nesta plataforma — edição bloqueada para preservar integridade.", "ACL/xattr checking is not implemented on this platform yet — editing blocked to preserve integrity.").into(),
        ))
    }

    fn gid_is_preservable(target_gid: libc::gid_t) -> bool {
        let egid = unsafe { libc::getegid() };
        if target_gid == egid {
            return true;
        }
        let count = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
        if count <= 0 {
            return false;
        }
        let mut groups = vec![0 as libc::gid_t; count as usize];
        let got = unsafe { libc::getgroups(count, groups.as_mut_ptr()) };
        if got <= 0 {
            return false;
        }
        groups[..got as usize].contains(&target_gid)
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
                Some(libc::ELOOP) => bail!(trf!(
                    "symlinks não são permitidos: {rel}",
                    "symlinks are not allowed: {rel}"
                )),
                _ => Err(err).with_context(|| format!("abrir {rel}")),
            };
        }
        let owned = unsafe { OwnedFd::from_raw_fd(fd) };
        let st = fstat_fd(&owned)
            .with_context(|| trf!("ler metadados de {rel}", "read metadata of {rel}"))?;
        ensure!(
            (st.st_mode & libc::S_IFMT) == libc::S_IFREG,
            trf!(
                "não é um arquivo regular: {rel}",
                "not a regular file: {rel}"
            )
        );
        let mode = (st.st_mode & 0o777) as u32;
        let gid = st.st_gid as u32;
        let euid = unsafe { libc::geteuid() };
        let readonly_reason = if st.st_uid != euid {
            Some(trf!(
                "Arquivo pertence a outro usuário (uid {}) — edição bloqueada para preservar dono e permissões.",
                "The file belongs to another user (uid {}) — editing blocked to preserve owner and permissions.",
                st.st_uid
            ))
        } else if !gid_is_preservable(st.st_gid) {
            Some(trf!(
                "Não é possível preservar o grupo original (gid {}) — edição bloqueada para manter metadados.",
                "Cannot preserve the original group (gid {}) — editing blocked to keep metadata.",
                st.st_gid
            ))
        } else if (st.st_mode & 0o200) == 0 {
            Some(tr!("Arquivo somente leitura para o proprietário — edição bloqueada para respeitar permissões.", "The file is read-only for its owner — editing blocked to respect permissions.").into())
        } else if st.st_nlink > 1 {
            Some(trf!(
                "Arquivo possui múltiplos hardlinks ({}) — edição bloqueada para preservar integridade.",
                "The file has multiple hardlinks ({}) — editing blocked to preserve integrity.",
                st.st_nlink
            ))
        } else if (st.st_mode & SPECIAL_MODE_BITS) != 0 {
            Some(tr!("Arquivo possui bits especiais (setuid/setgid/sticky) — edição bloqueada para preservar integridade.", "The file has special bits (setuid/setgid/sticky) — editing blocked to preserve integrity.").into())
        } else {
            check_xattrs_and_acls(&owned)?
        };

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
        let version = if !truncated && !binary && utf8_valid && readonly_reason.is_none() {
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
            gid,
            readonly_reason,
        }))
    }

    fn conflict_from_missing(rel: &str) -> FileWriteResult {
        FileWriteResult::Conflict {
            path: rel.to_owned(),
            reason: tr!(
                "O arquivo foi removido no disco.",
                "The file was removed from disk."
            )
            .into(),
            actual_version: None,
            disk_content: None,
            disk_truncated: false,
            disk_binary: false,
            disk_utf8_valid: true,
        }
    }

    fn conflict_from_snapshot(rel: &str, snap: DiskSnapshot) -> FileWriteResult {
        let reason = if snap.truncated {
            tr!(
                "O arquivo no disco passou de 512 KiB.",
                "The file on disk grew past 512 KiB."
            )
            .to_owned()
        } else if snap.binary {
            tr!(
                "O arquivo no disco agora é binário.",
                "The file on disk is now binary."
            )
            .to_owned()
        } else if !snap.utf8_valid {
            tr!(
                "O arquivo no disco não é UTF-8 válido.",
                "The file on disk is not valid UTF-8."
            )
            .to_owned()
        } else if let Some(ro) = snap.readonly_reason {
            ro
        } else {
            "O arquivo mudou no disco.".to_owned()
        };
        let disk_content = if snap.binary {
            None
        } else {
            Some(snap.content)
        };
        FileWriteResult::Conflict {
            path: rel.to_owned(),
            reason,
            actual_version: snap.version,
            disk_content,
            disk_truncated: snap.truncated,
            disk_binary: snap.binary,
            disk_utf8_valid: snap.utf8_valid,
        }
    }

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

    fn create_temp_file(parent: &OwnedFd, mode: u32, gid: u32) -> Result<(CString, File)> {
        let pid = std::process::id();
        for attempt in 0u32..32 {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let name = CString::new(format!(".flux-tmp-{pid}-{nanos:x}-{attempt}"))?;
            // Cria inicialmente com 0o600 e restaura `gid` + `mode` exatos (setgid dir / umask).
            match create_exclusive_file(parent, &name, 0o600) {
                Ok(file) => {
                    let mut guard = UnlinkGuard {
                        parent,
                        name: name.clone(),
                        active: true,
                    };
                    fchown_gid_fd(&file, gid).with_context(|| {
                        trf!(
                            "preservar grupo (gid {gid}) no arquivo temporário",
                            "preserve group (gid {gid}) on the temporary file"
                        )
                    })?;
                    fchmod_fd(&file, mode).context(tr!(
                        "preservar permissões no arquivo temporário",
                        "preserve permissions on the temporary file"
                    ))?;
                    guard.active = false;
                    return Ok((name, file));
                }
                Err(err) if err.raw_os_error() == Some(libc::EEXIST) => continue,
                Err(err) => {
                    return Err(err)
                        .context(tr!("criar arquivo temporário", "create temporary file"));
                }
            }
        }
        bail!(tr!(
            "não foi possível criar arquivo temporário único",
            "could not create a unique temporary file"
        ))
    }

    pub fn read_file_safe(dir: &Path, rel: &str, parts: &[&str]) -> Result<FileContent> {
        let c_parts = to_cstrings(parts)?;
        let (leaf, parents) = c_parts.split_last().expect("validado não vazio");
        let root_fd = open_root_dir(dir)?;
        let parent_fd = open_parent_dir(&root_fd, parents, false, rel)?;
        match inspect_target(&parent_fd, leaf, rel)? {
            InspectOutcome::Missing => bail!(trf!(
                "arquivo não encontrado: {rel}",
                "file not found: {rel}"
            )),
            InspectOutcome::Found(snap) => Ok(FileContent {
                path: rel.to_owned(),
                content: snap.content,
                truncated: snap.truncated,
                binary: snap.binary,
                utf8_valid: snap.utf8_valid,
                version: snap.version,
                readonly_reason: snap.readonly_reason,
            }),
        }
    }

    pub fn write_file_safe(
        dir: &Path,
        rel: &str,
        parts: &[&str],
        content: &str,
        expected_version: Option<&str>,
        create_new: bool,
    ) -> Result<FileWriteResult> {
        let c_parts = to_cstrings(parts)?;
        let (leaf, parents) = c_parts.split_last().expect("validado não vazio");
        let root_fd = open_root_dir(dir)?;
        let bytes = content.as_bytes();
        let new_version = sha256_hex(bytes);

        if create_new {
            let parent_fd = open_parent_dir(&root_fd, parents, true, rel)?;
            let mut file = match create_exclusive_file(&parent_fd, leaf, 0o644) {
                Ok(f) => f,
                Err(err) if err.raw_os_error() == Some(libc::EEXIST) => {
                    bail!(trf!(
                        "já existe um arquivo neste caminho: {rel}",
                        "a file already exists at this path: {rel}"
                    ));
                }
                Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
                    bail!(trf!(
                        "symlinks não são permitidos: {rel}",
                        "symlinks are not allowed: {rel}"
                    ));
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

        let expected = expected_version.context(tr!(
            "versão esperada ausente para salvamento",
            "expected version missing for saving"
        ))?;
        let parent_fd = open_parent_dir(&root_fd, parents, false, rel)?;
        let (mode, gid) = match inspect_target(&parent_fd, leaf, rel)? {
            InspectOutcome::Missing => return Ok(conflict_from_missing(rel)),
            InspectOutcome::Found(snap) => {
                if let Some(reason) = snap.readonly_reason {
                    bail!("{reason}");
                }
                if snap.version.as_deref() != Some(expected) {
                    return Ok(conflict_from_snapshot(rel, snap));
                }
                (snap.mode, snap.gid)
            }
        };

        let (tmp_name, mut tmp_file) = create_temp_file(&parent_fd, mode, gid)?;
        let mut guard = UnlinkGuard {
            parent: &parent_fd,
            name: tmp_name.clone(),
            active: true,
        };
        tmp_file.write_all(bytes).with_context(|| {
            trf!(
                "gravar temporário de {rel}",
                "write temporary file of {rel}"
            )
        })?;
        tmp_file.sync_all().with_context(|| {
            trf!(
                "sincronizar temporário de {rel}",
                "sync temporary file of {rel}"
            )
        })?;
        drop(tmp_file);

        // Reconferência imediatamente antes do `renameat` para estreitar (não eliminar)
        // a janela TOCTOU contra processos externos ao `flux-daemon`.
        match inspect_target(&parent_fd, leaf, rel)? {
            InspectOutcome::Missing => return Ok(conflict_from_missing(rel)),
            InspectOutcome::Found(snap) => {
                if let Some(reason) = snap.readonly_reason {
                    bail!("{reason}");
                }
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
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };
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

        let created =
            write_file_safe(dir.path(), "sub/novo.txt", "conteudo novo\n", None, true).unwrap();
        assert!(matches!(created, FileWriteResult::Saved { .. }));
        assert!(write_file_safe(dir.path(), "sub/novo.txt", "x", None, true).is_err());
        let saved2 = write_file_safe(dir.path(), "hello.txt", "final\n", Some(&v2), false).unwrap();
        assert!(matches!(saved2, FileWriteResult::Saved { .. }));
    }

    #[test]
    fn detects_external_modification_deletion_and_non_editable_disk_states() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "base\n").unwrap();
        let v1 = read_file_safe(dir.path(), "a.txt")
            .unwrap()
            .version
            .unwrap();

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
    fn rejects_ambiguous_paths_git_metadata_and_symlinks() {
        let dir = tempdir().unwrap();
        let outside = tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "segredo").unwrap();
        fs::create_dir_all(dir.path().join("a")).unwrap();
        fs::write(dir.path().join("a/real.txt"), "ok").unwrap();
        fs::create_dir_all(dir.path().join(".git/hooks")).unwrap();
        fs::write(dir.path().join(".git/config"), "[core]\n").unwrap();

        for bad in [
            "",
            "../secret.txt",
            "a/../real.txt",
            "/etc/passwd",
            "./a/real.txt",
            "a/./real.txt",
            "a//real.txt",
            "a/real.txt/",
            "a\\real.txt",
            "a\0b",
            ".git/config",
            ".git/hooks/pre-commit",
            ".GIT/config",
            "a/.git/config",
        ] {
            assert!(
                read_file_safe(dir.path(), bad).is_err(),
                "leitura deveria rejeitar {bad:?}"
            );
            assert!(
                write_file_safe(dir.path(), bad, "x", None, true).is_err(),
                "escrita deveria rejeitar {bad:?}"
            );
        }

        symlink(
            outside.path().join("secret.txt"),
            dir.path().join("link.txt"),
        )
        .unwrap();
        assert!(read_file_safe(dir.path(), "link.txt").is_err());
        assert!(write_file_safe(dir.path(), "link.txt", "x", None, true).is_err());
        assert!(write_file_safe(dir.path(), "link.txt", "x", Some("abc"), false).is_err());

        symlink(
            dir.path().join("a/real.txt"),
            dir.path().join("internal.txt"),
        )
        .unwrap();
        assert!(read_file_safe(dir.path(), "internal.txt").is_err());
        assert!(write_file_safe(dir.path(), "internal.txt", "x", Some("abc"), false).is_err());

        symlink(outside.path(), dir.path().join("extdir")).unwrap();
        assert!(read_file_safe(dir.path(), "extdir/secret.txt").is_err());
        assert!(write_file_safe(dir.path(), "extdir/new.txt", "x", None, true).is_err());
    }

    #[test]
    fn preserves_exact_mode_against_umask_and_blocks_readonly_hardlinks_and_special_bits() {
        // O umask é alterado somente dentro de um subprocesso isolado para não afetar testes paralelos.
        if let Ok(exec_dir) = std::env::var("FLUX_UMASK_SUBPROCESS_DIR") {
            let dir = Path::new(&exec_dir);
            let exec_path = dir.join("script.sh");
            unsafe {
                libc::umask(0o077);
            }
            let v1 = read_file_safe(dir, "script.sh").unwrap().version.unwrap();
            let saved = write_file_safe(dir, "script.sh", "#!/bin/sh\necho ok\n", Some(&v1), false)
                .unwrap();
            assert!(matches!(saved, FileWriteResult::Saved { .. }));
            let mode = fs::metadata(&exec_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o775, "modo não foi preservado frente ao umask");
            return;
        }

        let dir = tempdir().unwrap();

        // Subprocesso com umask 0o077 preserva 0o775 no arquivo salvo.
        let exec_path = dir.path().join("script.sh");
        fs::write(&exec_path, "#!/bin/sh\necho hi\n").unwrap();
        fs::set_permissions(&exec_path, fs::Permissions::from_mode(0o775)).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "files::tests::preserves_exact_mode_against_umask_and_blocks_readonly_hardlinks_and_special_bits",
            ])
            .env("FLUX_UMASK_SUBPROCESS_DIR", dir.path())
            .status()
            .unwrap();
        assert!(status.success(), "subprocesso de umask falhou: {status}");

        // Dono sem permissão de escrita (mesmo com group/other writable: 0o466) é recusado!
        let owner_ro_path = dir.path().join("owner_ro.txt");
        fs::write(&owner_ro_path, "fixo\n").unwrap();
        fs::set_permissions(&owner_ro_path, fs::Permissions::from_mode(0o466)).unwrap();
        let owner_ro = read_file_safe(dir.path(), "owner_ro.txt").unwrap();
        assert!(!owner_ro.is_editable());
        assert!(
            owner_ro
                .readonly_reason
                .as_deref()
                .unwrap_or("")
                .contains("somente leitura")
        );
        assert!(write_file_safe(dir.path(), "owner_ro.txt", "novo\n", Some("abc"), false).is_err());

        // Arquivo 0o444 é marcado não editável e escrita é recusada.
        let ro_path = dir.path().join("ro.txt");
        fs::write(&ro_path, "fixo\n").unwrap();
        fs::set_permissions(&ro_path, fs::Permissions::from_mode(0o444)).unwrap();
        let ro = read_file_safe(dir.path(), "ro.txt").unwrap();
        assert!(!ro.is_editable());
        assert!(
            ro.readonly_reason
                .as_deref()
                .unwrap_or("")
                .contains("somente leitura")
        );
        assert!(write_file_safe(dir.path(), "ro.txt", "novo\n", Some("abc"), false).is_err());

        // Hardlink (st_nlink > 1) é marcado não editável e escrita é recusada.
        let hl_a = dir.path().join("hl_a.txt");
        let hl_b = dir.path().join("hl_b.txt");
        fs::write(&hl_a, "compartilhado\n").unwrap();
        fs::hard_link(&hl_a, &hl_b).unwrap();
        let hl = read_file_safe(dir.path(), "hl_a.txt").unwrap();
        assert!(!hl.is_editable());
        assert!(
            hl.readonly_reason
                .as_deref()
                .unwrap_or("")
                .contains("hardlink")
        );
        assert!(write_file_safe(dir.path(), "hl_a.txt", "novo\n", Some("abc"), false).is_err());

        // Bits especiais (sticky/setgid) bloqueiam edição para não perdê-los em renameat.
        let sp_path = dir.path().join("special.txt");
        fs::write(&sp_path, "especial\n").unwrap();
        fs::set_permissions(&sp_path, fs::Permissions::from_mode(0o1644)).unwrap();
        let sp = read_file_safe(dir.path(), "special.txt").unwrap();
        // `mode_t` tem 16 bits no macOS e 32 no Linux, onde a conversão sobra.
        #[allow(clippy::unnecessary_cast)]
        let special = platform::SPECIAL_MODE_BITS as u32;
        if (fs::metadata(&sp_path).unwrap().permissions().mode() & special) != 0 {
            assert!(!sp.is_editable());
            assert!(
                sp.readonly_reason
                    .as_deref()
                    .unwrap_or("")
                    .contains("bits especiais")
            );
            assert!(
                write_file_safe(dir.path(), "special.txt", "novo\n", Some("abc"), false).is_err()
            );
        }

        // No macOS, atributo estendido e ACL bloqueiam a edição.
        #[cfg(target_os = "macos")]
        for (file, program, args) in [
            (
                "xattr.txt",
                "xattr",
                ["-w", "user.flux_test", "1"].as_slice(),
            ),
            (
                "acl.txt",
                "chmod",
                ["+a", "everyone deny delete"].as_slice(),
            ),
        ] {
            let path = dir.path().join(file);
            fs::write(&path, "meta\n").unwrap();
            assert!(read_file_safe(dir.path(), file).unwrap().is_editable());
            let status = std::process::Command::new(program)
                .args(args)
                .arg(&path)
                .status()
                .unwrap();
            assert!(status.success());
            assert!(!read_file_safe(dir.path(), file).unwrap().is_editable());
            assert!(write_file_safe(dir.path(), file, "novo\n", Some("abc"), false).is_err());
        }

        // Atributo estendido `user.*` (quando suportado pelo FS) bloqueia edição.
        #[cfg(target_os = "linux")]
        {
            use std::ffi::CString;
            let xa_path = dir.path().join("xattr.txt");
            fs::write(&xa_path, "meta\n").unwrap();
            let c_path = CString::new(xa_path.to_str().unwrap()).unwrap();
            let c_name = CString::new("user.flux_test").unwrap();
            let val = b"1";
            let rc = unsafe {
                libc::setxattr(
                    c_path.as_ptr(),
                    c_name.as_ptr(),
                    val.as_ptr().cast(),
                    val.len(),
                    0,
                )
            };
            if rc == 0 {
                let xa = read_file_safe(dir.path(), "xattr.txt").unwrap();
                assert!(!xa.is_editable());
                assert!(
                    xa.readonly_reason
                        .as_deref()
                        .unwrap_or("")
                        .contains("atributo estendido")
                );
                assert!(
                    write_file_safe(dir.path(), "xattr.txt", "novo\n", Some("abc"), false).is_err()
                );
            }
        }
    }

    #[test]
    fn preserves_secondary_gid_when_environment_allows() {
        use std::ffi::CString;
        use std::os::unix::fs::MetadataExt;

        let egid = unsafe { libc::getegid() };
        let count = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
        if count <= 0 {
            eprintln!("skip: ambiente sem grupos suplementares");
            return;
        }
        let mut groups = vec![0 as libc::gid_t; count as usize];
        let got = unsafe { libc::getgroups(count, groups.as_mut_ptr()) };
        let Some(&sec_gid) = groups[..got.max(0) as usize].iter().find(|&&g| g != egid) else {
            eprintln!("skip: usuário não possui gid secundário distinto de egid={egid}");
            return;
        };

        let dir = tempdir().unwrap();
        // Subdiretório com bit setgid (2775) e gid=egid para garantir que o arquivo
        // NÃO herde o gid do diretório pai em vez do seu próprio gid secundário.
        let sub = dir.path().join("sgid");
        fs::create_dir(&sub).unwrap();
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o2775)).unwrap();

        let file_path = sub.join("team.txt");
        fs::write(&file_path, "v1\n").unwrap();
        let c_path = CString::new(file_path.to_str().unwrap()).unwrap();
        let rc = unsafe { libc::chown(c_path.as_ptr(), u32::MAX as libc::uid_t, sec_gid) };
        if rc != 0 {
            eprintln!("skip: chown para gid secundário {sec_gid} não permitido neste ambiente");
            return;
        }
        assert_eq!(fs::metadata(&file_path).unwrap().gid(), sec_gid);

        let loaded = read_file_safe(dir.path(), "sgid/team.txt").unwrap();
        assert!(loaded.is_editable(), "{:?}", loaded.readonly_reason);
        let v1 = loaded.version.unwrap();

        let saved = write_file_safe(dir.path(), "sgid/team.txt", "v2\n", Some(&v1), false).unwrap();
        assert!(matches!(saved, FileWriteResult::Saved { .. }));
        assert_eq!(
            fs::metadata(&file_path).unwrap().gid(),
            sec_gid,
            "gid secundário não foi preservado após renameat em diretório setgid"
        );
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
