//! Estado de rascunhos, conflitos e utilitários do editor de arquivos do painel direito.

use std::cmp::min;

/// Estado de um rascunho em memória (`(workspace_id, rel_path)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftStatus {
    Unsaved,
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileConflict {
    pub reason: String,
    pub actual_version: Option<String>,
    pub disk_content: Option<String>,
    pub disk_truncated: bool,
    pub disk_binary: bool,
    pub disk_utf8_valid: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDraft {
    pub workspace_id: String,
    pub path: String,
    /// Versão (SHA-256 hex) do disco na qual este rascunho se baseia.
    pub base_version: String,
    /// Conteúdo salvo conhecido quando o rascunho foi iniciado ou salvo por último.
    pub base_content: String,
    /// Conteúdo atual em memória.
    pub content: String,
    pub status: DraftStatus,
    pub conflict: Option<FileConflict>,
    pub error: Option<String>,
    pub saving: bool,
    pub save_id: Option<u64>,
    pub save_content: Option<String>,
    pub show_diff: bool,
    pub save_as_open: bool,
    pub save_as_error: Option<String>,
}

/// Sugere um caminho relativo para `Salvar como novo arquivo` (ex.: `src/a.rs` -> `src/a.copia.rs`).
pub fn suggest_copy_path(path: &str) -> String {
    let (dir, file) = match path.rsplit_once('/') {
        Some((d, f)) => (Some(d), f),
        None => (None, path),
    };
    let copied = match file.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            format!("{stem}.copia.{ext}")
        }
        _ => format!("{file}.copia"),
    };
    match dir {
        Some(d) => format!("{d}/{copied}"),
        None => copied,
    }
}

/// Gera uma prévia leve de diferença (`' '` contexto, `'-'` disco, `'+'` rascunho)
/// usando prefixo e sufixo comuns — O(N), segura mesmo perto de 512 KiB.
pub fn simple_line_diff(disk: &str, draft: &str, max_lines: usize) -> Vec<(char, String)> {
    if disk == draft || max_lines == 0 {
        return Vec::new();
    }
    let old_lines: Vec<&str> = disk.lines().collect();
    let new_lines: Vec<&str> = draft.lines().collect();

    let mut prefix = 0usize;
    let common_cap = min(old_lines.len(), new_lines.len());
    while prefix < common_cap && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    let rem_cap = min(old_lines.len() - prefix, new_lines.len() - prefix);
    while suffix < rem_cap
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mut out = Vec::new();
    if prefix > 0 {
        out.push((' ', old_lines[prefix - 1].to_owned()));
    }
    let old_end = old_lines.len() - suffix;
    let new_end = new_lines.len() - suffix;
    for line in &old_lines[prefix..old_end] {
        if out.len() >= max_lines {
            break;
        }
        out.push(('-', (*line).to_owned()));
    }
    for line in &new_lines[prefix..new_end] {
        if out.len() >= max_lines {
            break;
        }
        out.push(('+', (*line).to_owned()));
    }
    if suffix > 0 && out.len() < max_lines {
        out.push((' ', old_lines[old_end].to_owned()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_copy_paths_preserving_dir_and_extension() {
        assert_eq!(suggest_copy_path("src/main.rs"), "src/main.copia.rs");
        assert_eq!(suggest_copy_path("README.md"), "README.copia.md");
        assert_eq!(suggest_copy_path("Makefile"), "Makefile.copia");
        assert_eq!(suggest_copy_path(".env"), ".env.copia");
        assert_eq!(suggest_copy_path("a/b/c.test.ts"), "a/b/c.test.copia.ts");
    }

    #[test]
    fn simple_line_diff_highlights_changed_region_with_context() {
        let disk = "a\nb\nc\nd\n";
        let draft = "a\nB\nc2\nd\n";
        let rows = simple_line_diff(disk, draft, 20);
        assert_eq!(
            rows,
            vec![
                (' ', "a".into()),
                ('-', "b".into()),
                ('-', "c".into()),
                ('+', "B".into()),
                ('+', "c2".into()),
                (' ', "d".into()),
            ]
        );
        assert!(simple_line_diff("x", "x", 20).is_empty());
    }
}
