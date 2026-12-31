//! A fixed-time contact sheet using the same paths and frame samples as the shell.
use crate::{
    components::{column, row},
    kinetic::{Mark, Symbol},
    motion::Frame,
    surface,
    theme::Palette,
    typography::{caption, title, ui},
};
use gpui::WindowAppearance::{Dark, Light};
use gpui::{AnyWindowHandle, AppContext, AsyncApp, Context, Render, Window, prelude::*, px, size};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

struct Sheet;

impl Render for Sheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window, cx);
        let now = Instant::now();
        let panel = |name: &'static str| {
            row()
                .relative()
                .w_full()
                .h(px(67.))
                .px(px(24.))
                .justify_between()
                .child(surface::card(p))
                .child(caption(name).text_color(p.secondary).w(px(64.)))
        };
        let resting = panel("静态").children(
            [
                (Symbol::Rule, "规则"),
                (Symbol::Global, "全局"),
                (Symbol::Direct, "直连"),
                (Symbol::Stopped, "已停止"),
                (Symbol::Offline, "未连接"),
                (Symbol::Error, "故障"),
            ]
            .map(|(symbol, text)| {
                let mark = Mark::still(symbol);
                row()
                    .gap(px(6.))
                    .child(mark.hero(0., 48.))
                    .child(caption(text))
            }),
        );
        column()
            .size_full()
            .bg(p.base)
            .font(ui())
            .text_color(p.primary)
            .p(px(32.))
            .gap(px(13.))
            .child(title("Meridian"))
            .child(resting)
            .children(
                [
                    (Symbol::Working, "处理中"),
                    (Symbol::Probing, "探测"),
                    (Symbol::Syncing, "同步"),
                    (Symbol::Retrying, "重试"),
                ]
                .map(|(symbol, label)| {
                    let mut mark = Mark::still(symbol);
                    mark.advance(symbol, &mut Frame::at(now, false));
                    panel(label)
                        .children((0..8).map(|sample| {
                            let at = now + Duration::from_millis(symbol.period_ms() * sample / 8);
                            mark.advance(symbol, &mut Frame::at(at, false));
                            mark.hero(0., 48.)
                        }))
                        .child(mark.logo(0.))
                        .child(mark.indicator())
                }),
            )
    }
}

pub(super) async fn capture(cx: &mut AsyncApp) -> Result<(), Box<dyn std::error::Error>> {
    let handle = cx
        .update(|cx| {
            let mut options = crate::window_options(cx, true);
            options.show = false;
            options.focus = false;
            cx.open_window(options, |_, cx| cx.new(|_| Sheet))
        })
        .await?;
    let raw = AnyWindowHandle::from(handle);
    raw.update(cx, |_, window, _| window.resize(size(px(820.), px(580.))))?;
    cx.background_executor()
        .timer(Duration::from_millis(120))
        .await;
    for (appearance, name) in [(Light, "Kinetic.png"), (Dark, "KineticDark.png")] {
        handle.update(cx, |_, _, cx| {
            cx.set_global(super::Appearance(appearance));
            cx.notify();
        })?;
        let image = raw.update(cx, |_, window, cx| {
            window.bounds_changed(cx);
            window.draw(cx).clear(cx);
            window.render_to_image()
        })??;
        if let Some(dir) = std::env::var_os("MERIDIAN_FRAME_DIR") {
            image.save(PathBuf::from(dir).join(name))?;
        }
    }
    raw.update(cx, |_, window, cx| {
        cx.remove_global::<super::Appearance>();
        window.remove_window();
    })?;
    Ok(())
}
