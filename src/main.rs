#![cfg_attr(not(test), windows_subsystem = "windows")]

mod export_docx;
mod export_text;
mod manifest;
mod merger;
mod ui;

use gpui::{
    actions, px, size, App, AppContext, Application, Bounds, KeyBinding, TitlebarOptions, WindowBounds,
    WindowOptions,
};

use crate::ui::AppView;

actions!(docs_4_agent, [Quit, OpenProject, AddFiles, ExportBundle]);

fn main() {
    Application::new().run(|cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("ctrl-q", Quit, None),
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("ctrl-o", OpenProject, None),
            KeyBinding::new("cmd-o", OpenProject, None),
            KeyBinding::new("ctrl-shift-o", AddFiles, None),
            KeyBinding::new("cmd-shift-o", AddFiles, None),
            KeyBinding::new("ctrl-e", ExportBundle, None),
            KeyBinding::new("cmd-e", ExportBundle, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);

        let bounds = Bounds::centered(None, size(px(960.), px(680.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("docs-4-agent".into()),
                ..Default::default()
            }),
            app_id: Some("docs-4-agent".to_string()),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| cx.new(|cx| AppView::new(window, cx)))
            .expect("failed to open window");
    });
}
