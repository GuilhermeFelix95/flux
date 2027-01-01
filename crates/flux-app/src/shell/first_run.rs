//! Primeiro acesso: quando abrir e o que cada passo faz.

use std::path::PathBuf;

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::Shell;
use crate::{
    blocks::onboarding::{Folder, Onboarding, onboarding_view},
    state::Store,
    theme::Theme,
};

/// `~/Documentos/Flux/meu-primeiro-projeto`, ou o equivalente sem Documentos.
fn new_project_path() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let documents = ["Documentos", "Documents"]
        .map(|name| home.join(name))
        .into_iter()
        .find(|path| path.is_dir())
        .unwrap_or(home);
    let name = flux_protocol::tr!("meu-primeiro-projeto", "my-first-project");
    Some(documents.join("Flux").join(name))
}

impl Shell {
    /// Só no primeiro acesso: quem já tem projeto não vê. `FLUX_ONBOARDING=1` força.
    pub(super) fn maybe_start_onboarding(&mut self, store: &Entity<Store>, cx: &mut Context<Self>) {
        let store = store.read(cx);
        if !store.projects_loaded || self.onboarding.is_some() || self.prefs.onboarded {
            return;
        }
        if store.projects.is_empty() || std::env::var_os("FLUX_ONBOARDING").is_some() {
            self.onboarding = Some(Onboarding::default());
        } else {
            self.prefs.onboarded = true;
            self.prefs.save();
        }
        cx.notify();
    }

    pub(super) fn onboarding_layer(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let onboarding = self.onboarding.as_ref()?;
        let (agents, login) = {
            let store = self.store.read(cx);
            (store.agents.clone(), store.login_terminal.clone())
        };
        Some(onboarding_view(
            onboarding,
            &agents,
            login.as_deref(),
            self.prefs.language.as_deref(),
            self.theme_pref,
            &self.store,
            theme,
            cx,
        ))
    }

    pub(crate) fn onboarding_back(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| s.close_login_terminal(cx));
        if let Some(onboarding) = &mut self.onboarding {
            onboarding.step = onboarding.step.saturating_sub(1);
        }
        cx.notify();
    }

    pub(crate) fn onboarding_next(&mut self, cx: &mut Context<Self>) {
        let Some(onboarding) = &mut self.onboarding else {
            return;
        };
        if onboarding.step < 2 {
            onboarding.step += 1;
            self.store.update(cx, |s, cx| s.close_login_terminal(cx));
            cx.notify();
            return;
        }
        let path = match onboarding.folder.clone() {
            Some(Folder::Existing(path)) => path,
            Some(Folder::New(path)) => {
                if let Err(error) = std::fs::create_dir_all(&path) {
                    self.store
                        .update(cx, |s, _| s.error = Some(error.to_string()));
                }
                path
            }
            None => return,
        };
        self.onboarding = None;
        self.prefs.onboarded = true;
        self.prefs.save();
        self.store.update(cx, |s, _| s.add_project(path));
        cx.notify();
    }

    pub(crate) fn onboarding_new_folder(&mut self, cx: &mut Context<Self>) {
        if let (Some(onboarding), Some(path)) = (&mut self.onboarding, new_project_path()) {
            onboarding.folder = Some(Folder::New(path));
            cx.notify();
        }
    }

    pub(crate) fn onboarding_pick_folder(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(flux_protocol::tr!("Abrir pasta", "Open folder").into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    if let Some(onboarding) = &mut this.onboarding {
                        onboarding.folder = Some(Folder::Existing(path));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use flux_protocol::AgentTool;
    use gpui_kit::{AppContext, Entity, Modifiers, base::Root, px, size};

    use super::{Folder, Shell};

    fn draw(vcx: &mut gpui::VisualTestContext) {
        for _ in 0..2 {
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
        }
    }

    fn click(vcx: &mut gpui::VisualTestContext, selector: &'static str) {
        let bounds = vcx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} não foi desenhado"));
        vcx.simulate_click(bounds.center(), Modifiers::default());
        draw(vcx);
    }

    #[gpui::test]
    fn first_run_installs_an_agent_and_opens_a_new_project(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let prefs =
            std::env::temp_dir().join(format!("flux-first-run-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&prefs);
        crate::prefs::with_test_path(prefs.clone(), || {
            let slot = Rc::new(RefCell::new(None::<Entity<Shell>>));
            let out = slot.clone();
            let window = cx.open_window(size(px(1000.), px(760.)), move |window, cx| {
                let shell = cx.new(|cx| Shell::new(window, cx));
                *out.borrow_mut() = Some(shell.clone());
                Root::new(shell, window, cx)
            });
            let shell = slot.borrow().clone().unwrap();
            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            shell.update(&mut vcx, |shell, cx| {
                shell.store.update(cx, |s, cx| {
                    s.connected = true;
                    s.projects_loaded = true;
                    s.agents = vec![AgentTool {
                        id: "claude".into(),
                        name: "Claude Code".into(),
                        ..AgentTool::default()
                    }];
                    cx.notify();
                });
            });
            draw(&mut vcx);
            assert!(vcx.debug_bounds("onboarding").is_some());

            click(&mut vcx, "onb-next");
            shell.update(&mut vcx, |shell, cx| {
                shell.store.update(cx, |s, _| s.take_sent_messages());
            });
            click(&mut vcx, "agent-install-claude");
            let sent = shell.update(&mut vcx, |shell, cx| {
                shell.store.update(cx, |s, _| s.take_sent_messages())
            });
            assert!(
                sent.iter()
                    .any(|m| m["method"] == "tools.install" && m["params"]["id"] == "claude"),
                "{sent:?}"
            );

            click(&mut vcx, "onb-next");
            // Sem pasta escolhida, não entra.
            click(&mut vcx, "onb-next");
            assert!(vcx.debug_bounds("onboarding").is_some());
            shell.update(&mut vcx, |shell, cx| {
                shell.onboarding.as_mut().unwrap().folder =
                    Some(Folder::Existing("/tmp/flux-first-run".into()));
                cx.notify();
            });
            draw(&mut vcx);
            click(&mut vcx, "onb-next");
            assert!(vcx.debug_bounds("onboarding").is_none());
            assert!(crate::prefs::UiPrefs::load().onboarded);
            let sent = shell.update(&mut vcx, |shell, cx| {
                shell.store.update(cx, |s, _| s.take_sent_messages())
            });
            assert!(
                sent.iter().any(|m| m["method"] == "project.add"),
                "{sent:?}"
            );
        });
        let _ = std::fs::remove_file(&prefs);
    }
}
