#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod claunch_ini;
mod config;
mod model;
mod platform;
mod screenshot;
mod theme;
mod ui;

use gpui::{
    App, AppContext, Application, Bounds, Focusable, KeyBinding, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, point, px, size,
};

fn main() {
    platform::log::init();
    std::panic::set_hook(Box::new(|info| {
        platform::log::write(&format!("PANIC: {info}"));
    }));
    platform::log::write("=== claunch2 0.19.53 starting ===");
    platform::win::set_app_user_model_id("claunch2");

    let Some(instance) = platform::single_instance::attach_or_signal() else {
        platform::log::write("another instance is running; signaled and exiting");
        std::process::exit(0);
    };

    let open_settings_on_start = std::env::args().any(|arg| arg == "--settings");
    let capture_on_start = std::env::args().any(|arg| arg == "--capture");
    let boot_config = config::load_or_create();
    platform::clipboard::configure(&boot_config);
    let (clip_tx, clip_rx) = async_channel::unbounded::<platform::clipboard::ClipboardEvent>();
    platform::clipboard::spawn(clip_tx);

    let (hotkey_tx, hotkey_rx) = async_channel::unbounded::<platform::hotkey::HotkeyEvent>();
    platform::hotkey::start(hotkey_tx);

    let (show_tx, show_rx) = async_channel::unbounded::<platform::monitor::MonitorEvent>();
    platform::single_instance::spawn_wait_thread(instance.show_event, show_tx.clone());
    platform::monitor::spawn(show_tx.clone());
    platform::tray::spawn(show_tx.clone());
    platform::log::write("first instance; waiting for activation events");

    Application::new().run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("backspace", ui::text_input::Backspace, None),
            KeyBinding::new("delete", ui::text_input::Delete, None),
            KeyBinding::new("left", ui::text_input::Left, None),
            KeyBinding::new("right", ui::text_input::Right, None),
            KeyBinding::new("shift-left", ui::text_input::SelectLeft, None),
            KeyBinding::new("shift-right", ui::text_input::SelectRight, None),
            // On Windows GPUI's "cmd" modifier is the Windows key, not Ctrl.
            // Use explicit Ctrl bindings so Ctrl+A/C/V/X work in every TextInput.
            KeyBinding::new("ctrl-a", ui::text_input::SelectAll, None),
            KeyBinding::new("ctrl-v", ui::text_input::Paste, None),
            KeyBinding::new("ctrl-c", ui::text_input::Copy, None),
            KeyBinding::new("ctrl-x", ui::text_input::Cut, None),
            KeyBinding::new("home", ui::text_input::Home, None),
            KeyBinding::new("end", ui::text_input::End, None),
        ]);

        let options = WindowOptions {
            // Off-screen until we place it next to the taskbar.
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(-4000.), px(-4000.)),
                size: size(px(960.), px(272.)),
            })),
            titlebar: None,
            focus: false,
            // Start truly hidden. `place_and_show` shows it with SetWindowPos.
            show: false,
            kind: WindowKind::PopUp,
            // Dragging is implemented explicitly from the custom title bar by
            // posting WM_NCLBUTTONDOWN; leaving this false avoids GPUI's client
            // top-edge resize hit testing.
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Opaque,
            app_id: Some("claunch2".to_string()),
            ..Default::default()
        };

        let flyout_tx = show_tx.clone();
        let handle = cx
            .open_window(options, move |window, cx| {
                cx.new(|cx| ui::Flyout::new(window, cx, flyout_tx))
            })
            .expect("failed to open popup window");

        // Start hidden. The popup is shown by the bottom-edge monitor or by
        // launching the exe again (pinned taskbar icon / second instance).
        if open_settings_on_start {
            let _ = show_tx.try_send(platform::monitor::MonitorEvent::OpenSettings { item: None });
        }

        let settings_tx = show_tx.clone();
        cx.spawn(async move |cx| {
            let mut settings_handle: Option<gpui::WindowHandle<ui::settings::SettingsView>> = None;
            while let Ok(event) = show_rx.recv().await {
                match event {
                    platform::monitor::MonitorEvent::Screenshot => {
                        platform::log::write("activation event: Screenshot");
                        cx.update(|cx| screenshot::session::start(cx)).ok();
                    }
                    platform::monitor::MonitorEvent::Show => {
                        platform::log::write("activation event: Show");
                        let _ = handle.update(cx, |view, window, cx| {
                            view.show_popup(window, cx);
                        });
                    }
                    platform::monitor::MonitorEvent::Hide => {
                        platform::log::write("activation event: Hide");
                        let _ = handle.update(cx, |view, window, cx| {
                            view.hide_popup(window, cx);
                        });
                    }
                    platform::monitor::MonitorEvent::ReloadConfig => {
                        platform::log::write("activation event: ReloadConfig");
                        let config = crate::config::load_or_create();
                        platform::clipboard::configure(&config);
                        let _ = handle.update(cx, |view, window, cx| {
                            view.apply_config(config, window, cx);
                        });
                    }
                    platform::monitor::MonitorEvent::OpenItemDialog { page, index } => {
                        platform::log::write(&format!(
                            "activation event: OpenItemDialog page {page} index {index}"
                        ));
                        let config = crate::config::load_or_create();
                        if config
                            .pages
                            .get(page)
                            .and_then(|page| page.items.get(index))
                            .is_none()
                        {
                            platform::log::write("item dialog: target no longer exists");
                            continue;
                        }
                        if config.pinned {
                            platform::log::write(
                                "item dialog: keeping popup visible because panel is pinned",
                            );
                        } else {
                            let _ = handle.update(cx, |view, window, cx| {
                                view.hide_popup(window, cx);
                            });
                        }
                        let sender = settings_tx.clone();
                        let displays = cx.update(|cx| cx.displays()).ok().unwrap_or_default();
                        let display_bounds = displays.first().map(|display| display.bounds());
                        let (w, h, origin) = if let Some(bounds) = display_bounds {
                            let screen_w = f32::from(bounds.size.width);
                            let screen_h = f32::from(bounds.size.height);
                            let w = 560.0_f32.min((screen_w - 40.0).max(480.0));
                            let h = 430.0_f32.min((screen_h - 80.0).max(380.0));
                            (
                                w,
                                h,
                                point(
                                    px(f32::from(bounds.origin.x) + (screen_w - w) / 2.0),
                                    px(f32::from(bounds.origin.y) + (screen_h - h) / 2.0),
                                ),
                            )
                        } else {
                            (560.0, 430.0, point(px(160.), px(100.)))
                        };
                        let options = WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds {
                                origin,
                                size: size(px(w), px(h)),
                            })),
                            window_min_size: Some(size(px(480.), px(380.))),
                            titlebar: Some(TitlebarOptions {
                                title: Some("程序属性".into()),
                                ..Default::default()
                            }),
                            focus: true,
                            show: true,
                            kind: WindowKind::Normal,
                            is_movable: true,
                            is_resizable: true,
                            is_minimizable: false,
                            window_background: WindowBackgroundAppearance::Opaque,
                            app_id: Some("claunch2".to_string()),
                            ..Default::default()
                        };
                        match cx.open_window(options, move |window, cx| {
                            let view = cx.new(move |cx| {
                                ui::item_dialog::ItemPropertiesView::new(
                                    &config, page, index, sender, cx,
                                )
                            });
                            window.activate_window();
                            window.focus(&view.read(cx).focus_handle(cx));
                            view
                        }) {
                            Ok(_) => platform::log::write("item dialog opened"),
                            Err(err) => platform::log::write(&format!(
                                "failed to open item dialog: {err:?}"
                            )),
                        }
                    }
                    platform::monitor::MonitorEvent::OpenSettings { item } => {
                        platform::log::write("activation event: OpenSettings");
                        if let Some(settings) = settings_handle {
                            if settings
                                .update(cx, move |view, window, cx| {
                                    if let Some((page, index)) = item {
                                        view.open_item(page, index, cx);
                                    }
                                    window.activate_window();
                                })
                                .is_ok()
                            {
                                platform::log::write("focused existing settings window");
                                continue;
                            }
                            settings_handle = None;
                        }

                        let _ = handle.update(cx, |view, window, cx| {
                            view.hide_popup(window, cx);
                        });

                        let config = crate::config::load_or_create();
                        let sender = settings_tx.clone();
                        let displays = cx.update(|cx| cx.displays()).ok().unwrap_or_default();
                        let display_bounds = displays.first().map(|display| display.bounds());
                        let (settings_w, settings_h, settings_origin) =
                            if let Some(bounds) = display_bounds {
                                let screen_w = f32::from(bounds.size.width);
                                let screen_h = f32::from(bounds.size.height);
                                let w = 960.0_f32.min((screen_w - 40.0).max(780.0));
                                let h = 640.0_f32.min((screen_h - 80.0).max(520.0));
                                let x = f32::from(bounds.origin.x) + (screen_w - w) / 2.0;
                                let y = f32::from(bounds.origin.y) + (screen_h - h) / 2.0;
                                (w, h, point(px(x), px(y)))
                            } else {
                                (960.0, 640.0, point(px(120.), px(80.)))
                            };
                        let settings_options = WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds {
                                origin: settings_origin,
                                size: size(px(settings_w), px(settings_h)),
                            })),
                            window_min_size: Some(size(px(780.), px(520.))),
                            titlebar: Some(TitlebarOptions {
                                title: Some("claunch2 选项".into()),
                                ..Default::default()
                            }),
                            focus: true,
                            show: true,
                            kind: WindowKind::Normal,
                            is_movable: true,
                            is_resizable: true,
                            is_minimizable: true,
                            window_background: WindowBackgroundAppearance::Opaque,
                            app_id: Some("claunch2".to_string()),
                            ..Default::default()
                        };

                        match cx.open_window(settings_options, move |window, cx| {
                            let view = cx.new(move |cx| {
                                ui::settings::SettingsView::new(config, item, sender, cx)
                            });
                            window.activate_window();
                            window.focus(&view.read(cx).focus_handle(cx));
                            view
                        }) {
                            Ok(handle) => {
                                platform::log::write("settings window opened");
                                settings_handle = Some(handle);
                            }
                            Err(err) => {
                                platform::log::write(&format!(
                                    "failed to open settings window: {err:?}"
                                ));
                            }
                        }
                    }
                    platform::monitor::MonitorEvent::Quit => {
                        platform::log::write("activation event: Quit");
                        platform::tray::remove();
                        std::process::exit(0);
                    }
                }
            }
        })
        .detach();

        cx.spawn(async move |cx| {
            let mut clipboard_handle: Option<gpui::WindowHandle<ui::clipboard::ClipboardView>> =
                None;
            while let Ok(event) = clip_rx.recv().await {
                match event {
                    platform::clipboard::ClipboardEvent::Changed => {
                        if let Some(active) = clipboard_handle {
                            let _ = active.update(cx, |view, _window, cx| view.reload(cx));
                        }
                    }
                    platform::clipboard::ClipboardEvent::Search(command) => {
                        if let Some(active) = clipboard_handle {
                            let _ = active.update(cx, |view, window, cx| {
                                view.apply_search_command(command, window, cx);
                            });
                        }
                    }
                    platform::clipboard::ClipboardEvent::Hide => {
                        if let Some(active) = clipboard_handle.take() {
                            let _ = active.update(cx, |_view, window, _cx| {
                                crate::platform::clipboard::clear_panel_hwnd();
                                window.remove_window();
                            });
                        }
                    }
                    platform::clipboard::ClipboardEvent::Show => {
                        let config = config::load_or_create();
                        if !config.clipboard_enabled {
                            continue;
                        }
                        // Capture the target first, before SQLite work or any
                        // window creation, so the active find/search field does
                        // not move under us.
                        let target = platform::win::focused_target_bounds();
                        let entry_count = platform::clipboard::load_entries(config.clipboard_max_entries).len();
                        let clipboard_height = ui::clipboard::preferred_window_height(
                            config.clipboard_display_count,
                            entry_count,
                            config.clipboard_item_font_size,
                        );
                        let placement = target
                            .and_then(|bounds| {
                                platform::win::clipboard_bounds_for_target_checked(
                                    bounds, 440.0, clipboard_height,
                                )
                            })
                            .or_else(|| {
                                platform::win::clipboard_fallback_bounds(440.0, clipboard_height)
                            });
                        if let Some((x, y, w, h)) = placement {
                            platform::log::write(&format!(
                                "clipboard: opening near paste target at ({x:.0}, {y:.0}), {w:.0}x{h:.0}"
                            ));
                        } else {
                            platform::log::write("clipboard: no paste target; using default position");
                        }

                        if let Some(active) = clipboard_handle {
                            let hwnd_bits = active
                                .update(cx, |_view, window, _cx| {
                                    platform::win::hwnd_isize(window)
                                })
                                .ok()
                                .flatten();
                            if let Some(hwnd_bits) = hwnd_bits {
                                if let Some((x, y, w, h)) = placement {
                                    platform::win::place_clipboard_at_hwnd(
                                        hwnd_bits, x, y, w, h, false,
                                    );
                                }
                                let _ = active.update(cx, |view, window, cx| {
                                    window.refresh();
                                    view.focus_search(window, cx);
                                });
                                platform::win::invalidate_hwnd(hwnd_bits);
                                platform::clipboard::note_panel_hwnd(hwnd_bits);
                                continue;
                            }
                            platform::clipboard::clear_panel_hwnd();
                            clipboard_handle = None;
                        }
                        let entries =
                            platform::clipboard::load_entries(config.clipboard_max_entries);
                        let theme = crate::theme::by_id(&config.theme);
                        let displays = cx.update(|cx| cx.displays()).ok().unwrap_or_default();
                        let display_bounds = displays.first().map(|display| display.bounds());
                        let display_id = placement.and_then(|(x, y, _, _)| {
                            platform::win::display_for_point(&displays, x, y)
                        });
                        let (w, h, origin) = if let Some((x, y, w, h)) = placement {
                            (w, h, point(px(x), px(y)))
                        } else if let Some(bounds) = display_bounds {
                            let screen_w = f32::from(bounds.size.width);
                            let screen_h = f32::from(bounds.size.height);
                            let width = 440.0_f32.min(screen_w - 32.0).max(320.0);
                            let height = clipboard_height.min(screen_h - 80.0).max(160.0);
                            (
                                width,
                                height,
                                point(
                                    px(f32::from(bounds.origin.x) + screen_w - width - 16.0),
                                    px(f32::from(bounds.origin.y) + screen_h - height - 48.0),
                                ),
                            )
                        } else {
                            (440.0, clipboard_height, point(px(120.), px(80.)))
                        };
                        let options = WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds {
                                origin,
                                size: size(px(w), px(h)),
                            })),
                            window_min_size: Some(size(px(320.), px(160.))),
                            titlebar: Some(TitlebarOptions {
                                title: Some("剪贴板历史".into()),
                                ..Default::default()
                            }),
                            focus: false,
                            show: false,
                            kind: WindowKind::Normal,
                            is_movable: true,
                            is_resizable: true,
                            is_minimizable: false,
                            window_background: WindowBackgroundAppearance::Opaque,
                            display_id,
                            app_id: Some("claunch2".to_string()),
                            ..Default::default()
                        };
                        let show_bounds = placement.unwrap_or((f32::from(origin.x), f32::from(origin.y), w, h));
                        match cx.open_window(options, move |window, cx| {
                            let view = cx.new(|cx| {
                                ui::clipboard::ClipboardView::new(
                                    entries.clone(),
                                    config.clipboard_max_entries,
                                    config.clipboard_item_font_size,
                                    config.clipboard_sensitive_mask,
                                    theme,
                                    cx,
                                )
                            });
                            // Keep the native window hidden until open_window has
                            // attached this root view. The handle.update branch below
                            // shows it and forces the first presented frame.
                            view
                        }) {
                            Ok(handle) => {
                                let hwnd_bits = handle
                                    .update(cx, |_view, window, _cx| {
                                        platform::win::hwnd_isize(window)
                                    })
                                    .ok()
                                    .flatten();
                                if let Some(hwnd_bits) = hwnd_bits {
                                    // Show OUTSIDE handle.update: SetWindowPos sends
                                    // WM_SIZE/WM_SHOWWINDOW synchronously, and GPUI's
                                    // callbacks need to borrow App again to update
                                    // viewport_size. Showing while App is borrowed made
                                    // those callbacks fail and left the first frame
                                    // transparent until a later activation.
                                    platform::win::place_new_clipboard_window_hwnd(
                                        hwnd_bits,
                                        show_bounds.0,
                                        show_bounds.1,
                                        show_bounds.2,
                                        show_bounds.3,
                                    );
                                    let _ = handle.update(cx, |view, window, cx| {
                                        window.refresh();
                                        view.focus_search(window, cx);
                                    });
                                    platform::win::invalidate_hwnd(hwnd_bits);
                                    platform::clipboard::note_panel_hwnd(hwnd_bits);
                                }
                                clipboard_handle = Some(handle);
                            }
                            Err(err) => platform::log::write(&format!(
                                "failed to open clipboard window: {err:?}"
                            )),
                        }
                    }
                }
            }
        })
        .detach();

        cx.spawn(async move |cx| {
            // Give the hotkey window thread a moment to create its HWND.
            std::thread::sleep(std::time::Duration::from_millis(200));
            let binding = platform::hotkey::binding_from_config();
            let enabled = config::screenshot_hotkey_enabled();
            platform::log::write(&format!("hotkey: screenshot binding = {} enabled={}", platform::hotkey::format_binding(&binding), enabled));
            if enabled {
                if !platform::hotkey::apply(&[Some(binding), None, None, None]) {
                    platform::log::write("hotkey: failed to register screenshot shortcut");
                }
            } else {
                platform::hotkey::apply(&[None, None, None, None]);
                platform::log::write("hotkey: screenshot hotkey disabled by settings");
            }
            if capture_on_start {
                platform::log::write("--capture: starting screenshot on launch");
                cx.update(|cx| screenshot::session::start(cx)).ok();
            }
            while let Ok(event) = hotkey_rx.recv().await {
                match event {
                    platform::hotkey::HotkeyEvent::Screenshot => {
                        if !config::screenshot_hotkey_enabled() { continue; }
                        platform::log::write("hotkey: screenshot triggered");
                        cx.update(|cx| screenshot::session::start(cx)).ok();
                    }
                    _ => {}
                }
            }
        })
        .detach();
    });
}
