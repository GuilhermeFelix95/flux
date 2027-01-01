//! Com a barra recolhida, o mouse sobre um item mostra o projeto e as conversas dele.

use super::*;
use flux_protocol::tr;

/// Tempo para o mouse atravessar da barra até o painel sem que ele feche.
pub(super) const CLOSE_DELAY_MS: u64 = 180;
const ROW_HEIGHT: f32 = 30.;

pub(super) struct RailFlyout {
    workspace_id: String,
    /// Altura do mouse ao abrir: o painel nasce ao lado do item.
    top: f32,
}

impl Shell {
    pub(super) fn hover_rail(
        &mut self,
        hovered: &bool,
        workspace_id: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if *hovered {
            let top = f32::from(window.mouse_position().y);
            self.show_rail_flyout(workspace_id.to_owned(), top);
            cx.notify();
        } else {
            self.hide_rail_flyout_later(cx);
        }
    }

    pub(super) fn show_rail_flyout(&mut self, workspace_id: String, top: f32) {
        self.rail_flyout_gen += 1;
        if self
            .rail_flyout
            .as_ref()
            .is_none_or(|open| open.workspace_id != workspace_id)
        {
            self.rail_flyout = Some(RailFlyout { workspace_id, top });
        }
    }

    /// Fecha depois de um instante; voltar o mouse ao item ou ao painel cancela.
    pub(super) fn hide_rail_flyout_later(&mut self, cx: &mut Context<Self>) {
        self.rail_flyout_gen += 1;
        let generation = self.rail_flyout_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(CLOSE_DELAY_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.rail_flyout_gen == generation {
                    this.rail_flyout = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn rail_flyout_view(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let current = self
            .collapsed
            .then_some(self.rail_flyout.as_ref())
            .flatten()
            .map(|f| (f.workspace_id.clone(), f.top));
        let still = self.exit_still(cx);
        let ((workspace_id, flyout_top), opacity) =
            self.leaving.borrow_mut().rail.follow(current, still)?;
        let theme = self.theme;
        let store = self.store.read(cx);
        let workspace = store.workspaces.iter().find(|w| w.id == workspace_id)?;
        let name = workspace_name(store, workspace);
        let project = workspace.project_id.clone();
        let visible = store.visible();
        let tabs: Vec<Tab> = store
            .all_tabs()
            .into_iter()
            .filter(|t| {
                store.project_of(t.workspace_id.as_deref()) == Some(project.as_str())
                    && store.assistant_thread_id.as_ref() != Some(&t.id)
                    && !store.bot_threads.iter().any(|bot| bot.id == t.id)
            })
            .collect();
        // Cabeçalho, linhas e a ação de nova conversa, sem passar do pé da janela.
        let height = (tabs.len() as f32 + 2.) * ROW_HEIGHT + 16.;
        let window_height = f32::from(window.viewport_size().height);
        let top = (flyout_top - ROW_HEIGHT / 2.)
            .min(window_height - height - 8.)
            .max(8.);

        let item = |id: SharedString| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .h(px(ROW_HEIGHT))
                .px(px(8.))
                .rounded(px(crate::theme::radius::MD))
                .cursor_pointer()
                .hover(|r| r.bg(rgb(theme.hover)))
        };
        let rows: Vec<AnyElement> = tabs
            .into_iter()
            .map(|tab| {
                let on = visible.contains(&tab.id);
                let id = tab.id.clone();
                let selector = format!("rail-row-{id}");
                item(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .when(on, |r| r.bg(rgb(theme.raise)))
                    .when(!on, |r| r.text_color(rgb(theme.mut_)))
                    .child(div().flex_1().min_w_0().truncate().child(tab.title.clone()))
                    .children(state_glyph(
                        theme,
                        &tab.id,
                        tab.state,
                        store.finished_at.get(&tab.id).copied(),
                    ))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.leave_pages(window, cx);
                        this.store.update(cx, |s, cx| s.select_tab(&id, cx));
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        let new_chat = item("rail-new-chat".into())
            .text_color(rgb(theme.mut_))
            .child(icon("plus", 12., theme.mut_))
            .child(tr!("Nova conversa", "New chat"))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.leave_pages(window, cx);
                let workspace_id = workspace_id.clone();
                this.store.update(cx, |s, cx| {
                    s.select_workspace(Some(workspace_id), cx);
                    s.new_default_thread();
                });
                cx.notify();
            }));

        let flyout = div()
            .id("rail-flyout")
            .debug_selector(|| "rail-flyout".into())
            .absolute()
            .left(px(54.))
            .top(px(top))
            .w(px(230.))
            .max_h(px(window_height - 16.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(px(6.))
            .rounded(px(crate::theme::radius::XL))
            .border_1()
            .border_color(rgb(theme.line))
            .bg(rgb(theme.pane))
            .shadow_lg()
            .occlude()
            .text_size(px(12.))
            .text_color(rgb(theme.fg))
            .on_hover(cx.listener(|this, hovered, _, cx| {
                if *hovered {
                    this.rail_flyout_gen += 1;
                } else {
                    this.hide_rail_flyout_later(cx);
                }
            }))
            .child(
                div()
                    .flex_none()
                    .px(px(8.))
                    .py(px(5.))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .children(rows)
            .child(new_chat)
            .into_any_element();
        Some(self.fade(super::exit::entering(flyout, "rail-flyout-in"), opacity))
    }

    fn leave_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rail_flyout = None;
        self.close_settings(cx);
        self.assistant_open = false;
        self.memory_open = false;
        self.vault_open = false;
        self.vault_form.clear_secret(window, cx);
    }
}
