//! Transforma em link o que a resposta do agente cita: arquivos do projeto, PRs e commits.
//! O endereço é interno (`flux:`) e só vira um destino de verdade no clique.

use std::borrow::Cow;

#[derive(Debug, PartialEq)]
pub(crate) enum Target<'a> {
    /// Caminho relativo à pasta da conversa.
    File(&'a str),
    Pr(u64),
    Commit(&'a str),
}

/// O que um link da conversa pede, quando não é um endereço comum.
pub(crate) fn target(link: &str) -> Option<Target<'_>> {
    if let Some(number) = link.strip_prefix("flux:pr/") {
        return number.parse().ok().map(Target::Pr);
    }
    if let Some(hash) = link.strip_prefix("flux:commit/") {
        return commit(hash).then_some(Target::Commit(hash));
    }
    let path = match link.strip_prefix("flux:file/") {
        Some(path) => path,
        // Link relativo escrito pelo próprio agente.
        None if !link.contains(':') || line_suffix(link) => link,
        None => return None,
    };
    let path = without_line(path);
    let inside = !path.starts_with(['/', '#', '\\']) && path.split('/').all(|part| part != "..");
    (inside && !path.is_empty()).then_some(Target::File(path))
}

fn line_suffix(path: &str) -> bool {
    without_line(path).len() < path.len() && !without_line(path).contains(':')
}

/// `src/a.rs:12:3` é o arquivo `src/a.rs`.
fn without_line(path: &str) -> &str {
    let mut path = path;
    while let Some((before, number)) = path.rsplit_once(':')
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
    {
        path = before;
    }
    path
}

fn file(code: &str) -> bool {
    let path = without_line(code);
    let extension = path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'));
    path.contains('/')
        && !path.starts_with('/')
        && !path.contains("..")
        && path
            .chars()
            .all(|c| c.is_alphanumeric() || "_-./".contains(c))
        && extension.is_some_and(|(stem, ext)| {
            !stem.is_empty()
                && (1..=8).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
        })
}

fn commit(code: &str) -> bool {
    (7..=40).contains(&code.len())
        && code.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && code.bytes().any(|b| b.is_ascii_digit())
        && code.bytes().any(|b| b.is_ascii_alphabetic())
}

/// Acrescenta os links ao markdown, sem mexer em blocos de código nem em links que já existem.
pub(crate) fn linkify(markdown: &str) -> Cow<'_, str> {
    if !markdown.contains(['`', '#']) {
        return Cow::Borrowed(markdown);
    }
    let mut out = String::with_capacity(markdown.len());
    let mut fenced = false;
    for line in markdown.split_inclusive('\n') {
        let start = line.trim_start();
        if start.starts_with("```") || start.starts_with("~~~") {
            fenced = !fenced;
            out.push_str(line);
        } else if fenced || line.starts_with("    ") {
            out.push_str(line);
        } else {
            link_line(line, &mut out);
        }
    }
    Cow::Owned(out)
}

fn link_line(line: &str, out: &mut String) {
    let mut rest = line;
    let mut before = ' ';
    while let Some(c) = rest.chars().next() {
        let taken = match c {
            '`' => {
                // Trecho com mais de uma crase fica como está.
                let ticks = rest.len() - rest.trim_start_matches('`').len();
                let fence = &rest[..ticks];
                match rest[ticks..].find(fence) {
                    Some(end) => {
                        let code = &rest[ticks..ticks + end];
                        let span = &rest[..ticks * 2 + end];
                        if ticks == 1 && file(code) {
                            out.push_str(&format!("[{span}](flux:file/{code})"));
                        } else if ticks == 1 && commit(code) {
                            out.push_str(&format!("[{span}](flux:commit/{code})"));
                        } else {
                            out.push_str(span);
                        }
                        span.len()
                    }
                    None => {
                        out.push_str(fence);
                        ticks
                    }
                }
            }
            '[' => match rest.find("](").and_then(|mid| {
                let end = rest[mid..].find(')')?;
                Some(mid + end + 1)
            }) {
                Some(end) => {
                    out.push_str(&rest[..end]);
                    end
                }
                None => {
                    out.push('[');
                    1
                }
            },
            '#' if before.is_whitespace() || before == '(' => {
                let digits: String = rest[1..].chars().take_while(char::is_ascii_digit).collect();
                let after = rest[1 + digits.len()..].chars().next();
                if !digits.is_empty() && !after.is_some_and(char::is_alphanumeric) {
                    out.push_str(&format!("[#{digits}](flux:pr/{digits})"));
                    1 + digits.len()
                } else {
                    out.push('#');
                    1
                }
            }
            _ => {
                out.push(c);
                c.len_utf8()
            }
        };
        before = rest[..taken].chars().next_back().unwrap_or(' ');
        rest = &rest[taken..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn files_prs_and_commits_become_links() {
        assert_eq!(
            linkify("Veja `src/a.rs:12` no PR #132 (`a1b2c3d`)."),
            "Veja [`src/a.rs:12`](flux:file/src/a.rs:12) no PR [#132](flux:pr/132) \
             ([`a1b2c3d`](flux:commit/a1b2c3d))."
        );
    }

    #[core::prelude::v1::test]
    fn code_blocks_existing_links_and_ordinary_words_stay() {
        for text in [
            "```\nsrc/a.rs #1\n```",
            "[issue #5](https://exemplo.test/a#5)",
            "`cargo test` e `main.rs` e `deadbeef` e `1234567`",
            "# Título\nhttps://exemplo.test/x#12 e a cor #12ab",
            "``uma `src/a.rs` dentro``",
        ] {
            assert_eq!(linkify(text), text);
        }
    }

    #[core::prelude::v1::test]
    fn clicks_resolve_only_inside_the_project() {
        assert_eq!(
            target("flux:file/src/a.rs:3"),
            Some(Target::File("src/a.rs"))
        );
        assert_eq!(target("src/b.rs"), Some(Target::File("src/b.rs")));
        assert_eq!(target("docs/x.md:9"), Some(Target::File("docs/x.md")));
        assert_eq!(target("flux:pr/7"), Some(Target::Pr(7)));
        assert_eq!(target("https://exemplo.test"), None);
        assert_eq!(target("mailto:a@b"), None);
        assert_eq!(target("flux:file/../segredo"), None);
        assert_eq!(target("/etc/passwd"), None);
        assert_eq!(target("#ancora"), None);
    }
}
