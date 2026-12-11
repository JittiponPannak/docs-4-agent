#![cfg_attr(not(test), windows_subsystem = "windows")]

mod ui;

use std::io::Write;

use gpui::{
    actions, px, size, App, AppContext, Application, Bounds, KeyBinding, TitlebarOptions,
    WindowBounds, WindowOptions,
};

use crate::ui::AppView;

actions!(docs_4_agent, [Quit, OpenProject, AddFiles, ExportBundle, DismissMenus]);

#[cfg(windows)]
fn attach_parent_console() {
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
    }
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() {
    let cli_args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if !cli_args.is_empty() {
        #[cfg(windows)]
        attach_parent_console();
        let code = docs_4_agent_core::cli::run(&cli_args);
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        std::process::exit(code);
    }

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
            KeyBinding::new("escape", DismissMenus, None),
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
