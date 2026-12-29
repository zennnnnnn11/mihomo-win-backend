//! A fixed-time contact sheet using the same paths and frame samples as the shell.
use crate::{
    components::{column, row},
    kinetic::{Mark, Symbol},
    motion::Frame,
    squircle::Surface,
    theme::{BACKGROUND, GRAPHITE, INK},
    typography::{caption, display, ui},
};
use gpui::{
    AnyWindowHandle, AppContext, AsyncApp, Context, Render, Window, prelude::*, px, rgb, size,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

struct Sheet;

impl Render for Sheet {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let panel = |name: &'static str| {
            row()
                .relative()
                .w_full()
                .h(px(67.))
                .px(px(24.))
                .justify_between()
                .child(Surface::glass(0.4).layer(16.))
                .child(caption(name).text_color(rgb(GRAPHITE)).w(px(64.)))
        };
        let resting = panel("静态").children(
            [
                (Symbol::Rule, "规则"),
                (Symbol::Global, "全局"),
                (Symbol::Direct, "直连"),
                (Symbol::Stopped, "已停止"),
                (Symbol::Offline, "未连接"),
            ]
            .map(|(symbol, text)| {
                let mut mark = Mark::default();
                mark.advance(symbol, &mut Frame::at(now, true));
                row().gap(px(6.)).child(mark.logo(0.)).child(caption(text))
            }),
        );
        column()
            .size_full()
            .bg(rgb(BACKGROUND))
            .font(ui())
            .text_color(rgb(INK))
            .p(px(32.))
            .gap(px(13.))
            .child(display("Meridian", 26.))
            .child(resting)
            .children(
                [
                    (Symbol::Breath, "启动"),
                    (Symbol::Sweep, "测速"),
                    (Symbol::Orbit, "更新"),
                    (Symbol::Star, "查询"),
                    (Symbol::Swap, "编译"),
                ]
                .map(|(symbol, label)| {
                    let mut mark = Mark::default();
                    mark.advance(symbol, &mut Frame::at(now, true));
                    panel(label)
                        .children([0, 180, 240, 320, 480, 690, 780, 960].map(|ms| {
                            mark.advance(
                                symbol,
                                &mut Frame::at(now + Duration::from_millis(ms), false),
                            );
                            mark.logo(0.)
                        }))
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
    let image = raw.update(cx, |_, window, cx| {
        window.bounds_changed(cx);
        window.draw(cx).clear(cx);
        let image = window.render_to_image();
        window.remove_window();
        image
    })??;
    if let Some(dir) = std::env::var_os("MERIDIAN_FRAME_DIR") {
        image.save(PathBuf::from(dir).join("Kinetic.png"))?;
    }
    Ok(())
}
