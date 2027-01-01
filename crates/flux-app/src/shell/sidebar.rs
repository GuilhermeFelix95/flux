//! Barra lateral: marca, bots, projetos com suas conversas e rodapé.

use super::*;
use crate::components::{dot, hover_action};
use flux_protocol::tr;

/// Coluna de ícones: mantém os textos de todas as linhas alinhados.
fn lead() -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(18.))
}

/// Nome de um grupo: mesmo corpo dos itens, em destaque por peso, não por tamanho menor.
fn group_title(theme: Theme, text: String) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme.fg))
        .child(text)
}

/// Chave da seção "Projetos" no abrir e fechar; nenhum projeto usa esse id.
const SECTION: &str = "::projects";

/// Grupo a meio caminho: corta a altura sem espremer as linhas.
fn folding(rows: Vec<AnyElement>, full: f32, shown: f32) -> AnyElement {
    div()
        .flex_none()
        .overflow_hidden()
        .max_h(px(full * shown))
        .opacity(shown)
        .child(div().flex().flex_col().gap(px(2.)).children(rows))
        .into_any_element()
}

/// Setinha de abrir e recolher um grupo.
fn chevron(theme: Theme, id: String, open: bool) -> Stateful<Div> {
    let selector = id.clone();
    let glyph = if open {
        "chevron-down"
    } else {
        "chevron-right"
    };
    div()
        .id(SharedString::from(id))
        .debug_selector(move || selector)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(18.))
        .rounded(px(crate::theme::radius::SM))
        .cursor_pointer()
        .hover(|b| b.bg(rgb(theme.raise)))
        .child(icon(glyph, 12., theme.mut_))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// Onde o braço da árvore encontra o cartão da conversa.
pub(super) const TREE_END: f32 = 28.;

/// Liga a conversa à pasta: um tronco sob o ícone e um braço até o título.
pub(super) fn tree_branch(theme: Theme, row: AnyElement, first: bool, last: bool) -> AnyElement {
    let half = crate::theme::size::ROW / 2.;
    // Cobre o vão entre as linhas; na primeira, sobe até logo abaixo do ícone.
    let rise = if first { half - 7. } else { 2. };
    let line = || {
        div()
            .absolute()
            // Centro da primeira coluna: recuo da linha mais metade dela.
            .left(px(17.))
            .bg(rgb(theme.mut_))
            .opacity(0.4)
    };
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .child(row)
        .child(line().top(px(-rise)).w(px(1.)).map(|trunk| match last {
            true => trunk.h(px(half + rise)),
            false => trunk.bottom_0(),
        }))
        .child(line().top(px(half)).h(px(1.)).w(px(TREE_END - 17.)))
        .into_any_element()
}

/// Projeto sendo arrastado; desenha o rótulo que segue o ponteiro.
#[derive(Clone)]
struct ProjectDrag {
    id: String,
    name: SharedString,
    pinned: bool,
    theme: Theme,
}

impl Render for ProjectDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.))
            .py(px(5.))
            .rounded(px(crate::theme::radius::MD))
            .bg(rgb(self.theme.raise))
            .border_1()
            .border_color(rgb(self.theme.line))
            .text_size(px(12.))
            .text_color(rgb(self.theme.fg))
            .child(self.name.clone())
    }
}

/// Ordem de exibição: fixados primeiro; dentro de cada grupo, a ordem arrastada e
/// depois a do daemon.
fn ordered_projects(mut ids: Vec<String>, pinned: &[String], order: &[String]) -> Vec<String> {
    ids.sort_by_key(|id| {
        (
            !pinned.contains(id),
            order.iter().position(|o| o == id).unwrap_or(usize::MAX),
        )
    });
    ids
}

/// Leva `from` para o lugar de `to`, como num arraste: depois dele ao descer.
fn move_project(ids: &mut Vec<String>, from: &str, to: &str) {
    let position = |id: &str| ids.iter().position(|i| i == id);
    if let (Some(a), Some(b)) = (position(from), position(to)) {
        let moved = ids.remove(a);
        ids.insert(b, moved);
    }
}

impl Shell {
    /// Ids dos projetos na ordem em que a barra lateral os mostra.
    fn sidebar_projects(&self, store: &Store) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for w in &store.workspaces {
            if !ids.contains(&w.project_id) {
                ids.push(w.project_id.clone());
            }
        }
        ordered_projects(ids, &self.prefs.pinned_projects, &self.prefs.project_order)
    }

    fn drop_project(&mut self, from: &str, to: &str, cx: &mut Context<Self>) {
        let mut ids = self.sidebar_projects(self.store.read(cx));
        move_project(&mut ids, from, to);
        self.prefs.project_order = ids;
        self.persist_prefs(cx);
        cx.notify();
    }

    fn toggle_project_pin(&mut self, id: &str, cx: &mut Context<Self>) {
        let pinned = &mut self.prefs.pinned_projects;
        match pinned.iter().position(|p| p == id) {
            Some(at) => {
                pinned.remove(at);
            }
            None => pinned.push(id.to_owned()),
        }
        self.persist_prefs(cx);
        cx.notify();
    }

    /// Cabeçalho de um projeto (ou worktree), com as ações à vista no hover.
    /// Quanto do grupo que está abrindo ou fechando aparece; `None` quando parado.
    fn fold_progress(&self, key: &str, open: bool, cx: &App) -> Option<f32> {
        let (folding, since) = self.sidebar_fold.as_ref()?;
        let total = if open {
            motion::REVEAL_MS
        } else {
            motion::CLOSE_MS
        };
        let t = since.elapsed().as_secs_f32() / Duration::from_millis(total).as_secs_f32();
        if folding != key || t >= 1. || self.exit_still(cx) {
            return None;
        }
        self.moving.set(true);
        let eased = motion::ease_out_expo(t);
        Some(if open { eased } else { 1. - eased })
    }

    fn toggle_project_tabs(&mut self, id: &str, cx: &mut Context<Self>) {
        self.sidebar_fold = Some((id.to_owned(), Instant::now()));
        let closed = &mut self.prefs.closed_projects;
        match closed.iter().position(|p| p == id) {
            Some(i) => {
                closed.remove(i);
            }
            None => closed.push(id.to_owned()),
        }
        self.prefs.save();
        cx.notify();
    }

    fn project_row(
        &self,
        store: &Store,
        w: &Workspace,
        children: &[&Tab],
        wide: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let name = workspace_name(store, w);
        let id = w.id.clone();
        let project_id = w.project_id.clone();
        let is_wt = w.is_worktree;
        let selected = store.project_of(store.workspace.as_deref()) == Some(w.project_id.as_str())
            && !self.assistant_open
            && !self.settings_open;
        let hover_group = SharedString::from(format!("ws-row-{}", w.id));
        let wt_action = if is_wt {
            let rm_id = w.id.clone();
            hover_action(SharedString::from(format!("rm-wt-{}", w.id)), theme, "x")
                .invisible()
                .group_hover(hover_group.clone(), |b| b.visible())
                .tooltip(|window, cx| {
                    Tooltip::new(tr!("Remover worktree", "Remove worktree")).build(window, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.ask_remove_worktree(rm_id.clone(), cx);
                }))
        } else {
            hover_action(
                SharedString::from(format!("new-wt-{}", w.id)),
                theme,
                "branch",
            )
            .invisible()
            .group_hover(hover_group.clone(), |b| b.visible())
            .tooltip(|window, cx| {
                Tooltip::new(tr!("Nova worktree Git", "New Git worktree")).build(window, cx)
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.open_worktree_modal(project_id.clone(), window, cx);
            }))
        };
        let rm_project = (!is_wt).then(|| {
            let pid = w.project_id.clone();
            let selector = format!("rm-project-{pid}");
            hover_action(SharedString::from(selector.clone()), theme, "trash")
                .debug_selector(move || selector)
                .invisible()
                .group_hover(hover_group.clone(), |b| b.visible())
                .tooltip(|window, cx| {
                    Tooltip::new(tr!("Remover projeto do Flux", "Remove project from Flux"))
                        .build(window, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.ask_remove_project(pid.clone(), cx);
                }))
        });
        let pinned = self.prefs.pinned_projects.contains(&w.project_id);
        let pin = (!is_wt).then(|| {
            let pid = w.project_id.clone();
            let selector = format!("pin-project-{pid}");
            hover_action(SharedString::from(selector.clone()), theme, "pin")
                .debug_selector(move || selector)
                // Fixado: o alfinete fica sempre à vista.
                .when(!pinned, |b| {
                    b.invisible()
                        .group_hover(hover_group.clone(), |b| b.visible())
                })
                .tooltip(move |window, cx| {
                    Tooltip::new(if pinned {
                        tr!("Desafixar projeto", "Unpin project")
                    } else {
                        tr!("Fixar projeto no topo", "Pin project to top")
                    })
                    .build(window, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_project_pin(&pid, cx);
                }))
        });
        let open = !self.prefs.closed_projects.contains(&w.project_id);
        let count = children.len();
        let fold = (count > 0).then(|| {
            let pid = w.project_id.clone();
            chevron(theme, format!("fold-project-{pid}"), open).on_click(cx.listener(
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_project_tabs(&pid, cx);
                },
            ))
        });
        // Recolhido, o projeto mostra quantas conversas guarda; o estado fica nelas.
        let hidden = (!open && count > 0).then(|| {
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(rgb(theme.mut_))
                .child(count.to_string())
        });
        let hover_id = w.id.clone();
        let drag = ProjectDrag {
            id: w.project_id.clone(),
            name: name.clone().into(),
            pinned,
            theme,
        };
        let target = w.project_id.clone();
        let over = target.clone();
        row(SharedString::from(w.id.clone()), theme, false)
            .debug_selector({
                let id = w.project_id.clone();
                move || format!("project-{id}")
            })
            .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
            // Fixados e soltos não se misturam ao arrastar.
            .drag_over::<ProjectDrag>(move |style, drag, _, _| {
                if drag.pinned == pinned && drag.id != over {
                    style.bg(rgb(theme.raise))
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |this, drag: &ProjectDrag, _, cx| {
                if drag.pinned == pinned {
                    this.drop_project(&drag.id, &target, cx);
                }
            }))
            .relative()
            .group(hover_group.clone())
            .mt_2()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.assistant_open = false;
                this.memory_open = false;
                this.vault_open = false;
                this.vault_form.clear_secret(window, cx);
                this.close_settings(cx);
                this.store.update(cx, |s, cx| {
                    s.select_workspace(Some(id.clone()), cx);
                    if this.review_open {
                        s.refresh_review();
                    }
                });
                cx.notify();
            }))
            .when(!wide, |r| {
                let id = hover_id.clone();
                r.px_0()
                    .justify_center()
                    .child(square(theme, &name))
                    .on_hover(cx.listener(move |this, hovered, window, cx| {
                        this.hover_rail(hovered, &id, window, cx);
                    }))
            })
            .when(wide, |r| {
                let mark = if is_wt { "branch" } else { "folder" };
                let tint = if selected { theme.fg } else { theme.mut_ };
                r.child(lead().child(icon(mark, 14., tint)))
                    .child(group_title(theme, name.clone()))
                    // Fixado, o alfinete ocupa lugar; as demais ações flutuam no
                    // hover, para o nome usar a linha toda.
                    .map(|r| {
                        let (kept, floating) = if pinned { (pin, None) } else { (None, pin) };
                        r.children(kept).child(
                            div()
                                .absolute()
                                .right(px(if count > 0 { 30. } else { 6. }))
                                .flex()
                                .items_center()
                                .rounded(px(crate::theme::radius::MD))
                                // Cada botão se esconde; o fundo só surge no hover.
                                .group_hover(hover_group.clone(), |b| b.bg(rgb(theme.hover)))
                                .children(rm_project)
                                .child(wt_action)
                                .children(floating),
                        )
                    })
                    .children(hidden)
                    .children(fold)
            })
            .into_any_element()
    }

    /// Uma conversa, terminal ou bloco de plugin dentro do projeto.
    fn tab_row(
        &self,
        store: &Store,
        t: &Tab,
        on: bool,
        wide: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let id = t.id.clone();
        let drag_id = t.id.clone();
        let rename_id = t.id.clone();
        let menu_id = t.id.clone();
        let plugin = t.plugin;
        let close_id = t.id.clone();
        let chat_tab = t.chat;
        let worktree = store
            .workspaces
            .iter()
            .any(|w| w.is_worktree && Some(&w.id) == t.workspace_id.as_ref());
        let target = self.store.clone();
        let renaming = self.renaming_tab.as_deref() == Some(t.id.as_str());
        let title_el: AnyElement = if renaming {
            div()
                .id(SharedString::from(format!("side-rename-wrap-{}", t.id)))
                .flex_1()
                .min_w_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(Input::new(&self.rename_tab_input).appearance(false))
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(t.title.clone())
                .into_any_element()
        };
        let group = SharedString::from(format!("side-row-{}", t.id));
        let glyph = state_glyph(theme, &t.id, t.state, store.finished_at.get(&t.id).copied());
        // O botão de fechar aparece à esquerda do indicador de estado, sem cobri-lo.
        let close_right = if glyph.is_some() { 20. } else { 4. };
        row(SharedString::from(format!("side-tab-{}", t.id)), theme, on)
            .debug_selector({
                let id = t.id.clone();
                move || format!("side-tab-{id}")
            })
            .relative()
            .group(group.clone())
            .when(!wide, |r| r.px_0().justify_center())
            // O cartão começa onde o braço da árvore termina, sem cobrir as linhas.
            .when(wide, |r| r.ml(px(TREE_END)).pl(px(7.)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if event.click_count >= 2 && !plugin {
                        this.start_tab_rename(rename_id.clone(), window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    let start = (event.position.x.into(), event.position.y.into());
                    this.pane_drag = Some(PaneDrag::TabToPane {
                        tab_id: drag_id.clone(),
                        start,
                        active: false,
                        hover_idx: None,
                    });
                    cx.stop_propagation();
                }),
            )
            .when(!plugin, |tab| {
                tab.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.tab_menu = Some((menu_id.clone(), event.position));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.renaming_tab.is_some() {
                    return;
                }
                this.close_settings(cx);
                this.assistant_open = false;
                this.memory_open = false;
                this.vault_open = false;
                this.vault_form.clear_secret(window, cx);
                target.update(cx, |s, cx| s.select_tab(&id, cx));
                cx.notify();
            }))
            .when(!wide, |r| {
                // A conversa mostra o painel do projeto a que pertence.
                let id = store
                    .project_of(t.workspace_id.as_deref())
                    .and_then(|project| {
                        store
                            .workspaces
                            .iter()
                            .find(|w| !w.is_worktree && w.project_id == project)
                    })
                    .map(|w| w.id.clone());
                r.when_some(id, |r, id| {
                    r.on_hover(cx.listener(move |this, hovered, window, cx| {
                        this.hover_rail(hovered, &id, window, cx);
                    }))
                })
                .map(|r| {
                    if chat_tab {
                        r.child(square(theme, &t.title))
                    } else {
                        r.child(icon(tab_icon(store, t), 14., theme.mut_))
                    }
                })
            })
            .when(wide, |r| {
                // Todas as linhas têm ícone: os nomes começam no mesmo ponto.
                r.child(lead().child(icon(tab_icon(store, t), 13., theme.mut_)))
                    .child(title_el)
                    .when(worktree, |r| r.child(icon("branch", 11., theme.acc)))
                    // Etapas do pedido em andamento, para acompanhar sem abrir.
                    .children(
                        store
                            .chats
                            .get(&t.id)
                            .and_then(crate::blocks::plan::progress)
                            .map(|(done, total)| {
                                let id = t.id.clone();
                                div()
                                    .debug_selector(move || format!("side-steps-{id}"))
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme.mut_))
                                    .child(format!("{done}/{total}"))
                            }),
                    )
                    .child(
                        hover_action(
                            SharedString::from(format!("side-close-{}", t.id)),
                            theme,
                            if chat_tab { "trash" } else { "x" },
                        )
                        // Sobre o fim da linha: o hover não refaz o layout, só revela.
                        .absolute()
                        .right(px(close_right))
                        .bg(rgb(theme.hover))
                        .invisible()
                        .group_hover(group, |b| b.visible())
                        .tooltip(move |window, cx| {
                            Tooltip::new(if chat_tab {
                                tr!("Excluir conversa", "Delete chat")
                            } else {
                                tr!("Fechar terminal", "Close terminal")
                            })
                            .build(window, cx)
                        })
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(close_id.clone(), window, cx);
                            },
                        )),
                    )
            })
            // Recolhida, o estado vira um selo no canto.
            .children(glyph.map(|glyph| {
                if wide {
                    glyph
                } else {
                    div()
                        .absolute()
                        .top(px(3.))
                        .right(px(3.))
                        .child(glyph)
                        .into_any_element()
                }
            }))
            .into_any_element()
    }

    pub(super) fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let wide = !self.collapsed;
        let store = self.store.read(cx);
        let resizing_sidebar = self.drag.is_some_and(|(e, ..)| e == Edge::Sidebar);
        let animate_sidebar = docks::should_animate_panel(
            self.sidebar_animate,
            self.sidebar_anim,
            resizing_sidebar,
            false,
        );
        let fade_sidebar_text = wide && animate_sidebar;
        let label = |text: String| div().flex_1().overflow_hidden().text_ellipsis().child(text);

        // Conversas de bot ficam na página Bots, não na lista dos projetos.
        let visible = store.visible();
        let on_stage = !self.settings_open && !self.assistant_open;
        let tabs: Vec<Tab> = store
            .all_tabs()
            .into_iter()
            .filter(|t| {
                store.assistant_thread_id.as_ref() != Some(&t.id)
                    && !store.bot_threads.iter().any(|bot| bot.id == t.id)
            })
            .collect();
        let mut groups: Vec<AnyElement> = Vec::new();
        // Uma pasta por projeto: as conversas das worktrees ficam sob ela.
        let order = self.sidebar_projects(store);
        let mut workspaces: Vec<&Workspace> = store.workspaces.iter().collect();
        workspaces.sort_by_key(|w| order.iter().position(|id| id == &w.project_id));
        for w in workspaces {
            let has_main = store
                .workspaces
                .iter()
                .any(|m| !m.is_worktree && m.project_id == w.project_id);
            if w.is_worktree && has_main {
                continue;
            }
            let children: Vec<_> = tabs
                .iter()
                .filter(|t| {
                    store.project_of(t.workspace_id.as_deref()) == Some(w.project_id.as_str())
                })
                .collect();
            groups.push(self.project_row(store, w, &children, wide, cx));
            // Na barra estreita não há setinha: tudo continua à vista.
            let open = !wide || !self.prefs.closed_projects.contains(&w.project_id);
            let fold = self.fold_progress(&w.project_id, open, cx);
            if !open && fold.is_none() {
                continue;
            }
            let first = groups.len();
            for (index, tab) in children.iter().enumerate() {
                let on = on_stage && visible.contains(&tab.id);
                let row = self.tab_row(store, tab, on, wide, cx);
                groups.push(if wide {
                    tree_branch(theme, row, index == 0, index + 1 == children.len())
                } else {
                    row
                });
            }
            if let Some(shown) = fold {
                let rows = groups.split_off(first);
                let full = children.len() as f32 * (crate::theme::size::ROW + 2.);
                groups.push(folding(rows, full, shown));
            }
        }
        let loose: Vec<_> = tabs.iter().filter(|t| t.workspace_id.is_none()).collect();
        if !loose.is_empty() {
            let target = self.store.clone();
            groups.push(
                row("loose", theme, false)
                    .mt_2()
                    .on_click(move |_, _, cx| {
                        target.update(cx, |s, cx| s.select_workspace(None, cx))
                    })
                    .when(!wide, |r| r.px_0().justify_center())
                    .child(icon("folder", 13., theme.mut_))
                    .when(wide, |r| {
                        r.child(group_title(theme, tr!("Sem projeto", "No project").into()))
                    })
                    .into_any_element(),
            );
            for (index, tab) in loose.iter().enumerate() {
                let on = on_stage && visible.contains(&tab.id);
                let row = self.tab_row(store, tab, on, wide, cx);
                groups.push(if wide {
                    tree_branch(theme, row, index == 0, index + 1 == loose.len())
                } else {
                    row
                });
            }
        }
        let section_open = !wide || !self.prefs.projects_section_closed;
        let section = (wide && !groups.is_empty()).then(|| {
            let count = self.sidebar_projects(store).len();
            row("projects-section", theme, false)
                .debug_selector(|| "projects-section".to_owned())
                .text_color(rgb(theme.mut_))
                .child(chevron(theme, "fold-projects".to_owned(), section_open))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(11.5))
                        .child(tr!("Projetos", "Projects")),
                )
                .when(!section_open, |r| {
                    r.child(div().text_size(px(11.)).child(count.to_string()))
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_fold = Some((SECTION.to_owned(), Instant::now()));
                    this.prefs.projects_section_closed = !this.prefs.projects_section_closed;
                    this.prefs.save();
                    cx.notify();
                }))
        });
        match self.fold_progress(SECTION, section_open, cx) {
            Some(shown) => {
                let full = groups.len() as f32 * (crate::theme::size::ROW + 10.);
                groups = vec![folding(std::mem::take(&mut groups), full, shown)];
            }
            None if !section_open => groups.clear(),
            None => {}
        }
        let followup_rows: Vec<_> = if wide && section_open {
            store
                .followups
                .values()
                .flatten()
                .filter(|t| !t.hidden)
                .map(|task| {
                    let tid = task.thread_id.clone();
                    let waiting = task.status == "waiting";
                    let badge_color = if waiting { theme.warn } else { theme.info };
                    let badge_text = if waiting {
                        tr!("Aguardando", "Waiting")
                    } else {
                        tr!("Paralelo", "Parallel")
                    };
                    row(SharedString::from(format!("fu-{}", task.id)), theme, false)
                        .pl(px(22.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.store
                                .update(cx, |s, cx| s.open_followup_history(&tid, cx));
                        }))
                        .child(
                            div()
                                .flex_none()
                                .size(px(6.))
                                .rounded_full()
                                .bg(rgb(badge_color)),
                        )
                        .child(label(task.title.clone()))
                        .child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(crate::theme::radius::SM))
                                .bg(rgb(theme.raise))
                                .text_size(px(9.5))
                                .text_color(rgb(badge_color))
                                .child(badge_text),
                        )
                })
                .collect()
        } else {
            Vec::new()
        };
        let toggle = icon_button(
            "collapse",
            theme,
            "side",
            tr!("Recolher barra lateral", "Collapse sidebar"),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.collapsed = !this.collapsed;
            this.sidebar_anim += 1;
            this.sidebar_animate = true;
            this.persist_prefs(cx);
            cx.notify();
        }));
        let mascot = img("brand/flux-icon.png")
            .flex_none()
            .size(px(22.))
            .rounded(px(crate::theme::radius::MD));
        let side_grip = div()
            .id("drag-sidebar-region")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .px(px(3.))
            .h(px(22.))
            .rounded(px(crate::theme::radius::SM))
            .opacity(0.)
            .cursor_grab()
            .hover(|b| b.opacity(1.0).bg(rgb(theme.hover)))
            .tooltip(|window, cx| {
                Tooltip::new(tr!(
                    "Arraste para mover a sidebar (esquerda ↔ direita)",
                    "Drag to move the sidebar (left ↔ right)"
                ))
                .build(window, cx)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.region_drag = Some((RegionDrag::Sidebar, None));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(icon("grip", 11., theme.mut_));

        // Bloco da marca Flux: SEMPRE renderizado e protegido pelo núcleo.
        let brand = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .mb_2()
            .when(!wide, |brand| brand.flex_col().gap(px(4.)).child(mascot))
            .when(wide, |brand| {
                brand.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(8.))
                        .pl_1()
                        .child(
                            img("brand/flux-icon.png")
                                .flex_none()
                                .size(px(22.))
                                .rounded(px(crate::theme::radius::MD)),
                        )
                        .child({
                            // O Flux Dev se identifica ao lado do nome, para não ser confundido com o instalado.
                            let dev =
                                std::env::var("FLUX_APP_ID").is_ok_and(|id| id.ends_with("-dev"));
                            let title = div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Flux")
                                .when(dev, |title| {
                                    title.child(
                                        div()
                                            .px(px(5.))
                                            .rounded(px(crate::theme::radius::MD))
                                            .border_1()
                                            .border_color(rgb(theme.line))
                                            .text_size(px(10.))
                                            .text_color(rgb(theme.mut_))
                                            .child("DEV"),
                                    )
                                });
                            if fade_sidebar_text {
                                title
                                    .with_animation(
                                        SharedString::from(format!(
                                            "brand-label-{}",
                                            self.sidebar_anim
                                        )),
                                        motion::anim(motion::POPOVER_MS),
                                        |el, delta| el.opacity(delta),
                                    )
                                    .into_any_element()
                            } else {
                                title.into_any_element()
                            }
                        }),
                )
            })
            .child(side_grip)
            .child(toggle);

        let usage_btn = icon_button("usage", theme, "usage", tr!("Uso das CLIs", "CLI usage"))
            .when(self.usage_open && !self.usage_closing, |b| {
                b.bg(rgb(theme.raise))
            })
            .on_click(cx.listener(|this, _, _, cx| {
                let just_closed = this
                    .usage_closed_at
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(180));
                if just_closed {
                    return;
                }
                this.usage_closed_at = None;
                if this.usage_open && !this.usage_closing {
                    this.close_usage(cx);
                } else {
                    this.open_usage(cx);
                }
            }));
        let settings_btn = icon_button(
            "settings",
            theme,
            "settings",
            tr!("Configurações", "Settings"),
        )
        .when(self.settings_open, |b| b.bg(rgb(theme.raise)))
        .when(store.plugin_update_pending(), |b| {
            b.relative().child(
                div()
                    .debug_selector(|| "plugin-update-dot".into())
                    .absolute()
                    .top(px(3.))
                    .right(px(3.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(theme.fg)),
            )
        })
        .on_click(cx.listener(|this, _, _, cx| {
            if this.settings_open {
                this.close_settings(cx);
            } else {
                this.open_settings(cx);
            }
        }));
        let add_btn = icon_button(
            "add-project",
            theme,
            "plus",
            tr!("Adicionar repositório", "Add repository"),
        )
        .on_click(cx.listener(|this, _, _, cx| this.add_project(cx)));
        // Só aparece quando há algo errado; conectado é o normal.
        let offline = (!store.connected).then(|| {
            div()
                .id("daemon")
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .text_size(px(11.5))
                .text_color(rgb(theme.warn))
                .tooltip(|window, cx| {
                    Tooltip::new(tr!("Reconectando", "Reconnecting")).build(window, cx)
                })
                .child(dot(theme.warn))
                .when(wide, |d| d.child(tr!("Reconectando", "Reconnecting")))
        });
        let foot = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .mt_2()
            .when(!wide, |foot| foot.flex_col())
            .child(add_btn)
            .child(div().flex_1())
            .children(offline)
            .child(usage_btn)
            .child(settings_btn);

        let bots = self.bots_entry(wide, cx);

        let custom_sidebar = self.active_slot_view(flux_protocol::SlotKind::Sidebar, cx);
        let target_w = if wide { self.sidebar_width } else { 48. };
        let (from_w, to_w) = if !animate_sidebar {
            (target_w, target_w)
        } else if wide {
            (48., self.sidebar_width)
        } else {
            (self.sidebar_width, 48.)
        };
        let anim_id = SharedString::from(format!("side-w-{}", self.sidebar_anim));

        let side = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(to_w))
            .h_full()
            .p_2()
            .rounded(px(crate::theme::radius::XL))
            .bg(rgb(theme.pane))
            .overflow_hidden()
            .child(brand);

        let side = match custom_sidebar {
            Some(plugin_el) => side.child(
                div()
                    .id("sidebar-plugin-slot")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(plugin_el),
            ),
            None => side
                .child(
                    div()
                        .id("sidebar")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .gap(px(2.))
                        .overflow_y_scroll()
                        .children(section)
                        .children(groups)
                        .children(followup_rows)
                        .child(div().flex_none().h(px(12.)))
                        .child(bots),
                )
                .child(foot),
        };

        if !animate_sidebar {
            side.into_any_element()
        } else {
            side.with_animation(anim_id, motion::anim(motion::STAGE_MS), move |el, delta| {
                el.w(px(from_w + (to_w - from_w) * delta))
            })
            .into_any_element()
        }
    }

    pub(super) fn tab_context_menu(
        &self,
        id: String,
        at: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let view = window.viewport_size();
        let max_left = (f32::from(view.width) - 172.).max(12.);
        let max_top = (f32::from(view.height) - 60.).max(12.);
        div()
            .id("tab-menu")
            .occlude()
            .absolute()
            .left(px(f32::from(at.x).clamp(12., max_left)))
            .top(px(f32::from(at.y).clamp(12., max_top)))
            .w(px(160.))
            .p(px(6.))
            .rounded(px(crate::theme::radius::LG))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.line))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.tab_menu = None;
                cx.notify();
            }))
            .child(
                row("tab-menu-rename", theme, false)
                    .debug_selector(|| "tab-menu-rename".to_owned())
                    .child(tr!("Renomear", "Rename"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_tab_rename(id.clone(), window, cx);
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{move_project, ordered_projects};

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[core::prelude::v1::test]
    fn pinned_projects_come_first_then_the_dragged_order() {
        let order = ordered_projects(ids(&["a", "b", "c", "d"]), &ids(&["c"]), &ids(&["b", "a"]));
        assert_eq!(order, ids(&["c", "b", "a", "d"]));
    }

    #[core::prelude::v1::test]
    fn dragging_moves_a_project_up_or_down() {
        let mut list = ids(&["a", "b", "c"]);
        move_project(&mut list, "a", "c");
        assert_eq!(list, ids(&["b", "c", "a"]));
        move_project(&mut list, "a", "b");
        assert_eq!(list, ids(&["a", "b", "c"]));
    }
}
