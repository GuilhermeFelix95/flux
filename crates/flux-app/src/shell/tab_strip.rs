//! Faixa rolável das abas, com setas quando há mais abas do que cabe.

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{components::icon_button, theme::Theme};
use flux_protocol::tr;

const STEP: f32 = 200.;

/// Novo deslocamento horizontal (sempre entre `-max` e zero).
fn stepped(offset: Pixels, max: Pixels, direction: f32) -> Pixels {
    (offset - px(STEP * direction)).clamp(-max, px(0.))
}

fn arrow(
    id: &'static str,
    name: &str,
    tip: &'static str,
    direction: f32,
    handle: &ScrollHandle,
    theme: Theme,
) -> Stateful<Div> {
    let at_end = if direction < 0. {
        handle.offset().x >= px(0.)
    } else {
        handle.offset().x <= -handle.max_offset().x
    };
    let handle = handle.clone();
    icon_button(id, theme, name, tip)
        .debug_selector(|| id.to_owned())
        .when(at_end, |b| b.opacity(0.3))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, _| {
            let mut offset = handle.offset();
            offset.x = stepped(offset.x, handle.max_offset().x, direction);
            handle.set_offset(offset);
            window.refresh();
        })
}

pub(crate) fn tab_strip(
    handle: &ScrollHandle,
    tabs: Vec<AnyElement>,
    theme: Theme,
    window: &mut Window,
) -> Div {
    let overflow = handle.max_offset().x > px(0.);
    // A sobra só é conhecida depois do layout: redesenha se ela mudou.
    let measured = handle.clone();
    window.on_next_frame(move |window, _| {
        if (measured.max_offset().x > px(0.)) != overflow {
            window.refresh();
        }
    });
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(2.))
        .when(overflow, |row| {
            row.child(arrow(
                "tabs-prev",
                "chevron-left",
                tr!("Abas anteriores", "Previous tabs"),
                -1.,
                handle,
                theme,
            ))
        })
        .child(
            div()
                .id("tabbar-tabs-scroll")
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(6.))
                .overflow_x_scroll()
                .track_scroll(handle)
                .children(tabs),
        )
        .when(overflow, |row| {
            row.child(arrow(
                "tabs-next",
                "chevron-right",
                tr!("Próximas abas", "Next tabs"),
                1.,
                handle,
                theme,
            ))
        })
}

#[cfg(test)]
mod tests {
    use gpui_kit::prelude::*;
    use gpui_kit::{
        Context, IntoElement, Modifiers, Render, ScrollHandle, TestAppContext, Window, div, px,
        size,
    };

    use super::{stepped, tab_strip};
    use crate::theme::DARK;

    struct Strip {
        handle: ScrollHandle,
        count: usize,
    }

    impl Render for Strip {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let tabs = (0..self.count)
                .map(|_| div().flex_none().w(px(120.)).h(px(30.)).into_any_element())
                .collect();
            div()
                .flex()
                .w(px(400.))
                .child(tab_strip(&self.handle, tabs, DARK, window))
        }
    }

    #[core::prelude::v1::test]
    fn step_stays_inside_the_content() {
        assert_eq!(stepped(px(0.), px(500.), -1.), px(0.));
        assert_eq!(stepped(px(0.), px(500.), 1.), px(-200.));
        assert_eq!(stepped(px(-400.), px(500.), 1.), px(-500.));
    }

    #[gpui::test]
    fn arrows_appear_only_on_overflow_and_scroll(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let handle = ScrollHandle::new();
        let shown = handle.clone();
        let (view, cx) = cx.add_window_view(|_, _| Strip {
            handle: shown,
            count: 2,
        });
        cx.simulate_resize(size(px(600.), px(100.)));
        let redraw = |cx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..3 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
        };
        redraw(cx);
        assert!(cx.debug_bounds("tabs-next").is_none());

        view.update(cx, |strip, cx| {
            strip.count = 8;
            cx.notify();
        });
        redraw(cx);
        let next = cx.debug_bounds("tabs-next").expect("seta direita");
        assert!(cx.debug_bounds("tabs-prev").is_some());

        cx.simulate_click(next.center(), Modifiers::default());
        eprintln!("offset após a seta: {:?}", handle.offset());
        assert!(handle.offset().x < px(0.));
    }
}
