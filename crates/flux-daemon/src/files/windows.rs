//! Editor seguro no Windows: recusa links e junções, confere o caminho canônico e troca o
//! arquivo de forma atômica.
use flux_protocol::os::Canonical as _;

use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{FileContent, FileWriteResult, MAX_EDITOR_FILE_BYTES, tr, trf};
use sha2::{Digest, Sha256};

/// Caminho do arquivo dentro de `dir`. Cada segmento existente precisa ser real.
fn resolve(dir: &Path, rel: &str, parts: &[&str], create_parents: bool) -> Result<PathBuf> {
    let mut path = dir
        .canonical()
        .with_context(|| format!("abrir {}", dir.display()))?;
    for (index, part) in parts.iter().enumerate() {
        // `:` abre fluxos alternativos; ponto ou espaço no fim e `GIT~1` são apelidos.
        ensure!(
            !part.contains(':')
                && !part.ends_with(['.', ' '])
                && !part.to_ascii_lowercase().starts_with("git~"),
            trf!("caminho inválido: {rel}", "invalid path: {rel}")
        );
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => bail!(trf!(
                "symlinks não são permitidos: {rel}",
                "symlinks are not allowed: {rel}"
            )),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if create_parents && index + 1 < parts.len() {
                    fs::create_dir(&path).with_context(|| format!("criar {rel}"))?;
                }
            }
            Err(error) => return Err(error).with_context(|| format!("abrir {rel}")),
        }
    }
    Ok(path)
}

fn read(path: &Path, rel: &str) -> Result<FileContent> {
    let meta = fs::metadata(path)
        .with_context(|| trf!("arquivo não encontrado: {rel}", "file not found: {rel}"))?;
    ensure!(
        meta.is_file(),
        trf!(
            "não é um arquivo regular: {rel}",
            "not a regular file: {rel}"
        )
    );
    let mut raw = Vec::new();
    fs::File::open(path)?
        .take(MAX_EDITOR_FILE_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .with_context(|| format!("ler {rel}"))?;
    let truncated = raw.len() > MAX_EDITOR_FILE_BYTES;
    raw.truncate(MAX_EDITOR_FILE_BYTES);
    let binary = raw.contains(&0);
    let utf8_valid = std::str::from_utf8(&raw).is_ok();
    let readonly_reason = meta
        .permissions()
        .readonly()
        .then(|| tr!("Arquivo somente leitura.", "The file is read-only.").to_owned());
    let version =
        (!truncated && !binary && utf8_valid && readonly_reason.is_none()).then(|| hash(&raw));
    Ok(FileContent {
        path: rel.to_owned(),
        content: if binary {
            String::new()
        } else {
            String::from_utf8_lossy(&raw).into_owned()
        },
        truncated,
        binary,
        utf8_valid,
        version,
        readonly_reason,
    })
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn read_file_safe(dir: &Path, rel: &str, parts: &[&str]) -> Result<FileContent> {
    read(&resolve(dir, rel, parts, false)?, rel)
}

pub fn write_file_safe(
    dir: &Path,
    rel: &str,
    parts: &[&str],
    content: &str,
    expected_version: Option<&str>,
    create_new: bool,
) -> Result<FileWriteResult> {
    let path = resolve(dir, rel, parts, create_new)?;
    let saved = FileWriteResult::Saved {
        path: rel.to_owned(),
        version: hash(content.as_bytes()),
    };
    if create_new {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .with_context(|| {
                trf!(
                    "já existe um arquivo neste caminho: {rel}",
                    "a file already exists at this path: {rel}"
                )
            })?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        return Ok(saved);
    }
    let disk = path.is_file().then(|| read(&path, rel)).transpose()?;
    match disk {
        Some(disk) if disk.version.is_some() && disk.version.as_deref() == expected_version => {}
        disk => {
            return Ok(FileWriteResult::Conflict {
                path: rel.to_owned(),
                reason: tr!("O arquivo mudou no disco.", "The file changed on disk.").into(),
                actual_version: disk.as_ref().and_then(|d| d.version.clone()),
                disk_content: disk
                    .as_ref()
                    .filter(|d| !d.binary)
                    .map(|d| d.content.clone()),
                disk_truncated: disk.as_ref().is_some_and(|d| d.truncated),
                disk_binary: disk.as_ref().is_some_and(|d| d.binary),
                disk_utf8_valid: disk.as_ref().is_none_or(|d| d.utf8_valid),
            });
        }
    }
    let temp = path.with_extension("flux-tmp");
    let write = || -> io::Result<()> {
        let mut file = fs::File::create_new(&temp)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, &path)
    };
    if let Err(error) = write() {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("gravar {rel}"));
    }
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_detects_external_changes() {
        let dir = tempfile::tempdir().unwrap();
        let parts = ["src", "a.txt"];
        let save = |content, version, new| {
            write_file_safe(dir.path(), "src/a.txt", &parts, content, version, new)
        };
        assert!(matches!(
            save("um", None, true),
            Ok(FileWriteResult::Saved { .. })
        ));
        assert!(save("outro", None, true).is_err());
        let version = read_file_safe(dir.path(), "src/a.txt", &parts)
            .unwrap()
            .version
            .unwrap();
        assert!(matches!(
            save("dois", Some(&version), false),
            Ok(FileWriteResult::Saved { .. })
        ));
        assert!(matches!(
            save("três", Some(&version), false),
            Ok(FileWriteResult::Conflict { .. })
        ));
    }

    #[test]
    fn refuses_links_and_windows_aliases() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.txt:fluxo", "GIT~1", "a."] {
            assert!(read_file_safe(dir.path(), name, &[name]).is_err(), "{name}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", dir.path().join("fora")).unwrap();
            assert!(read_file_safe(dir.path(), "fora/hosts", &["fora", "hosts"]).is_err());
        }
    }
}
