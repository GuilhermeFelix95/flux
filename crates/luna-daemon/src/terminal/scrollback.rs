//! Log append-only da saída, mantendo a metade mais recente ao estourar o limite.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub struct Scrollback {
    path: PathBuf,
    file: File,
    len: u64,
    max: u64,
}

impl Scrollback {
    pub fn create(dir: &Path, id: &str, max: u64) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        let path = dir.join(format!("{id}.log"));
        Ok(Self {
            file: open(&path)?,
            path,
            len: 0,
            max: max.max(2),
        })
    }

    pub fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)?;
        self.len += bytes.len() as u64;
        if self.len <= self.max {
            return Ok(());
        }
        let all = fs::read(&self.path)?;
        let half = all.len().saturating_sub(self.max as usize / 2);
        let start = all[half..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(half, |i| half + i + 1);
        fs::write(&self.path, &all[start..])?;
        self.file = open(&self.path)?;
        self.len = (all.len() - start) as u64;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_on_line_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Scrollback::create(dir.path(), "t", 20).unwrap();
        for line in ["aaaaaaa\n", "bbbbbbb\n", "ccccccc\n"] {
            log.append(line.as_bytes()).unwrap();
        }
        assert_eq!(fs::read_to_string(&log.path).unwrap(), "ccccccc\n");
    }
}
