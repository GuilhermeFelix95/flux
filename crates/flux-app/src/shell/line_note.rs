//! Comentário numa linha do diff, enviado direto à conversa.

use flux_protocol::{tr, trf};
use gpui_kit::*;

use super::Shell;
use crate::blocks::review::DiffKind;

/// Linha do diff escolhida para comentar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinePick {
    pub file: String,
    pub line: Option<u32>,
    pub kind: DiffKind,
    pub text: String,
}

#[derive(Debug, Clone)]
pub(crate) struct LineNote {
    pub pick: LinePick,
    pub sent: bool,
}

fn message(pick: &LinePick, comment: &str) -> String {
    let sign = match pick.kind {
        DiffKind::Add => "+",
        DiffKind::Del => "-",
        DiffKind::Context => " ",
    };
    let place = match pick.line {
        Some(line) => format!("{}:{line}", pick.file),
        None => pick.file.clone(),
    };
    // Linha removida conta pela numeração antiga do arquivo.
    let removed = if pick.kind == DiffKind::Del {
        tr!(" (linha removida)", " (removed line)")
    } else {
        ""
    };
    trf!(
        "Comentário em `{place}`{removed}:\n\n```diff\n{sign}{}\n```\n\n{comment}",
        "Comment on `{place}`{removed}:\n\n```diff\n{sign}{}\n```\n\n{comment}",
        pick.text
    )
}

impl Shell {
    pub(crate) fn open_line_note(
        &mut self,
        pick: LinePick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.line_note_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        self.line_note = Some(LineNote { pick, sent: false });
        cx.notify();
    }

    pub(crate) fn send_line_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let comment = self.line_note_input.read(cx).value().trim().to_owned();
        let Some(note) = self.line_note.as_mut() else {
            return;
        };
        if comment.is_empty() || note.sent {
            return;
        }
        let text = message(&note.pick, &comment);
        // A conversa em foco; com um terminal em foco, a última do mesmo local.
        let store = self.store.read(cx);
        let here = store.focused_workspace();
        let thread = store
            .focused
            .as_ref()
            .filter(|id| store.threads.iter().any(|t| &t.id == *id))
            .cloned()
            .or_else(|| {
                let mine = |t: &&flux_protocol::Thread| Some(&t.workspace_id) == here.as_ref();
                store.threads.iter().rev().find(mine).map(|t| t.id.clone())
            });
        let Some(thread) = thread else {
            self.store.update(cx, |store, cx| {
                store.error = Some(
                    tr!(
                        "Abra uma conversa neste projeto para enviar o comentário.",
                        "Open a conversation in this project to send the comment."
                    )
                    .into(),
                );
                cx.notify();
            });
            return;
        };
        note.sent = true;
        self.line_note_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.focus.focus(window, cx);
        self.store.update(cx, |store, cx| {
            store.prompt(&thread, &text, &[]);
            cx.notify();
        });
        cx.notify();
    }
}
