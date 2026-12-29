//! Opt in on a graphical Windows session. Render only our hidden D3D target.
//! Set `MERIDIAN_FRAME_DIR` to an existing directory to retain PNGs for review.
use crate::{
    BackendBridge,
    model::{Action, Page, Route, Setting},
    shell::Meridian,
    window_options,
};
use gpui::{
    AnyWindowHandle, App, AppContext, AsyncApp, MouseDownEvent, MouseUpEvent, PlatformInput,
    Window, WindowHandle, point, px, size,
};
use std::{cell::Cell, path::PathBuf, rc::Rc};

fn click(window: &mut Window, cx: &mut App, x: f32, y: f32) {
    let position = point(px(x), px(y));
    window.simulate_mouse_move(position, cx);
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            position,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            position,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
}

async fn review(
    handle: WindowHandle<Meridian>,
    compact: bool,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    let raw = AnyWindowHandle::from(handle);
    let viewport = if compact {
        size(px(760.), px(550.))
    } else {
        size(px(1080.), px(710.))
    };
    raw.update(cx, |_, window, _| window.resize(viewport))?;
    // A hidden HWND retains CW_USEDEFAULT until the posted resize takes effect.
    cx.background_executor()
        .timer(std::time::Duration::from_millis(120))
        .await;
    raw.update(cx, |_, window, cx| {
        window.bounds_changed(cx);
        assert!((window.viewport_size().width - viewport.width).abs() <= px(1.));
        assert!((window.viewport_size().height - viewport.height).abs() <= px(1.));
        window.draw(cx).clear(cx);
    })?;
    for page in Page::ALL {
        raw.update(cx, |_, window, cx| {
            let y = if compact {
                115. + 40. * f32::from(page as u8)
            } else {
                153. + 46. * f32::from(page as u8)
            };
            click(window, cx, 90., y);
            window.draw(cx).clear(cx);
        })?;
        handle.update(cx, |view, _, _| {
            assert_eq!(view.model.page, page);
            assert!(view.model.outgoing.is_none());
        })?;
        if page == Page::Overview {
            raw.update(cx, |_, window, cx| {
                click(
                    window,
                    cx,
                    if compact { 690. } else { 995. },
                    if compact { 407. } else { 525. },
                );
            })?;
            handle.update(cx, |view, _, _| {
                assert_eq!(view.model.enabled(Setting::Proxy), compact);
            })?;
        }
        if page == Page::Preferences {
            raw.update(cx, |_, window, cx| {
                let x = if compact { 690. } else { 995. };
                click(window, cx, x, if compact { 181. } else { 231. });
                click(window, cx, x, if compact { 246. } else { 310. });
                click(
                    window,
                    cx,
                    if compact { 622. } else { 927. },
                    if compact { 414. } else { 514. },
                );
            })?;
            handle.update(cx, |view, _, _| {
                assert_eq!(view.model.enabled(Setting::Mica), compact);
                assert_eq!(view.model.enabled(Setting::Grain), compact);
                assert_eq!(view.model.route, Route::Global);
            })?;
        }
        let image = raw.update(cx, |_, window, cx| {
            window.draw(cx).clear(cx);
            window.render_to_image()
        })??;
        assert!(
            image
                .pixels()
                .any(|p| p[0] > 160 && p[1] < 100 && p[2] < 100)
        );
        assert!(image.pixels().any(|p| p[0] < 80 && p[2] > 130));
        // A blank patch above the sidebar mark samples only the root, sidebar
        // wash and optional grain. DWM has not yet composited the wallpaper.
        let sample = image.get_pixel(8, 8);
        let mica = handle.update(cx, |view, _, _| view.model.enabled(Setting::Mica))?;
        assert_eq!(sample[3] < 255, mica, "{page:?} RGBA {sample:?}");
        if let Some(dir) = std::env::var_os("MERIDIAN_FRAME_DIR") {
            let width = image.width();
            image.save(PathBuf::from(dir).join(format!("{page:?}-{width}.png")))?;
        }
    }
    Ok(())
}

#[test]
fn preview_frames() {
    let complete = Rc::new(Cell::new(false));
    let finished = complete.clone();
    let (bridge, mut client) = BackendBridge::start(true).unwrap();
    gpui_platform::application().run(move |cx| {
        cx.spawn(async move |cx| {
            client.events.changed().await.unwrap();
            let mut options = cx.update(|cx| window_options(cx, true));
            options.show = false;
            options.focus = false;
            let handle = cx
                .update(|cx| {
                    cx.open_window(options, move |window, cx| {
                        cx.new(|cx| {
                            let mut view = Meridian::new(client, true, window, cx);
                            view.activate(Action::Toggle(Setting::Motion), window, cx);
                            view
                        })
                    })
                })
                .await
                .unwrap();
            review(handle, false, cx).await.unwrap();
            review(handle, true, cx).await.unwrap();
            // Drive the real render path with synthetic timing preferences only
            // inside this hidden fixture. Neither setting touches Windows.
            let raw = AnyWindowHandle::from(handle);
            raw.update(cx, |_, window, cx| {
                window.simulate_next_frame(cx);
            })
            .unwrap();
            handle
                .update(cx, |view, window, cx| {
                    view.model.system_motion = true;
                    view.activate(Action::Toggle(Setting::Motion), window, cx);
                    view.activate(Action::Navigate(Page::Overview), window, cx);
                })
                .unwrap();
            raw.update(cx, |_, window, cx| {
                window.draw(cx).clear(cx);
                assert_eq!(window.simulate_next_frame(cx), 1);
            })
            .unwrap();
            handle
                .update(cx, |view, window, cx| {
                    view.activate(Action::Toggle(Setting::Motion), window, cx);
                })
                .unwrap();
            raw.update(cx, |_, window, cx| {
                window.draw(cx).clear(cx);
                assert_eq!(window.simulate_next_frame(cx), 0);
            })
            .unwrap();
            finished.set(true);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    bridge.shutdown().unwrap();
    assert!(complete.get());
}
