//! The MyGS desktop app, drawn with iced and connected to the host through the in-process bridge.
mod accessibility;
mod app;
mod art_fit;
mod background;
mod bridge;
mod components;
mod forward;
#[cfg(feature = "frame-benchmark")]
mod frame_benchmark;
#[cfg(test)]
mod gallery;
mod graphics_policy;
#[cfg(test)]
mod motion_tests;
// The screens (C3 to C6) use the rest of this module.
#[allow(dead_code)]
mod focus;
// The screens (C3 to C6) use the rest of this module.
#[allow(dead_code)]
mod i18n;
// The screens (C3 to C6) use the rest of this module.
#[allow(dead_code)]
mod icons;
// The screens (C5) use the hover actions.
#[allow(dead_code)]
mod input;
// The screens (C3 to C6) use the rest of this module.
#[allow(dead_code)]
mod tokens;
// The screens use the rest of these view models as they are ported.
mod osk;
mod overlay;
mod palette;
mod shell;
mod sign_in_helper;
#[allow(dead_code)]
mod state;
#[cfg(test)]
mod test_support;
mod tray;
mod tray_process;
// The screens use the rest of the component library as they are ported.
#[allow(dead_code)]
mod ui;
mod views;
mod window;

use mygs_bridge::{
    cli::{self, Command, Role},
    single_instance::{self, Claim},
};
use mygs_library::log::line;

fn main() -> iced::Result {
    #[cfg(feature = "frame-benchmark")]
    match std::env::args().nth(1).as_deref() {
        Some("--frame-benchmark") => return frame_benchmark::run(),
        Some("--renderer-probe") => return graphics_policy::probe_renderer(true),
        Some("--renderer-probe-default") => return graphics_policy::probe_renderer(false),
        _ => {}
    }
    let args = std::env::args().collect::<Vec<_>>();
    let cli = cli::parse(&args);
    let overlay = args.get(1).is_some_and(|arg| arg == overlay::CHILD);
    if !cli.quit && (cli.role != Role::Tray || overlay) {
        graphics_policy::configure();
    }
    mygs_bridge::set_app_version(env!("CARGO_PKG_VERSION"));
    mygs_bridge::bridge::initialize_log();
    mygs_library::log::install_panic_hook("mygs");
    let instance = match mygs_bridge::instance() {
        Ok(instance) => instance,
        Err(error) => {
            mygs_library::log::line("native", &format!("{error}"));
            std::process::exit(1);
        }
    };
    let runtime = single_instance::runtime_dir();
    if cli.quit {
        std::process::exit(single_instance::quit(
            runtime.as_deref(),
            &instance,
            cli.role,
        ));
    }
    let exe = mygs_bridge::app::own_exe().unwrap_or_else(|error| {
        line("native", &format!("cannot locate executable: {error}"));
        std::process::exit(1)
    });
    mygs_bridge::bridge::configure_helpers(exe.parent().unwrap_or(std::path::Path::new("/")), None);
    if overlay {
        return overlay::run();
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    if let Some(id) = &cli.notification {
        let _ = tx.send(Command::Notification(id.clone()));
    }
    if let Some(link) = &cli.play {
        let _ = tx.send(Command::Play(link.clone()));
    }
    let primary = match single_instance::claim(runtime.as_deref(), &instance, cli.role, tx.clone())
    {
        Ok(Claim::Primary(primary)) => primary,
        Ok(Claim::Running) => {
            if cli.role == Role::Tray && !cli.overlay {
                line("native", "tray exit reason=duplicate-tray");
            } else if let Err(error) =
                single_instance::forward(&instance, cli.role, &Command::for_cli(&cli))
            {
                line("native", &format!("instance forwarding failed: {error:#}"));
                std::process::exit(1);
            }
            return Ok(());
        }
        Err(error) => {
            line("native", &format!("instance lock failed: {error}"));
            std::process::exit(1)
        }
    };
    if cli.role == Role::Tray {
        tray_process::run(cli, primary, rx);
    }
    forward::install(tx, rx);
    mygs_bridge::bridge::repoint_entries();
    // Web sign-in runs in mygs-sign-in beside this binary.
    mygs_bridge::bridge::set_web_sign_in(Box::new(sign_in_helper::Helper::new(
        sign_in_helper::program(&exe),
    )));
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if let Some(lock) = single_instance::current_lock(Role::Tray)
        && let Err(error) = single_instance::start_tray_with(&STARTED, &lock, || {
            mygs_bridge::app::spawn_detached(&exe, &["--tray", cli::FROM_APP_ARG])
        })
    {
        line("native", &format!("tray start failed: {error}"));
    }
    let title = instance.title;
    let mut application = iced::application(
        move || {
            let (mut app, task) = app::App::boot();
            app.accessibility.title = title;
            (app, task)
        },
        app::App::update,
        app::App::view,
    )
    .title(instance.title)
    .theme(app::App::theme)
    .subscription(app::App::subscription)
    .default_font(tokens::FONT)
    .window(window::settings(&instance));
    for face in tokens::FONT_FILES {
        application = application.font(face);
    }
    let result = application.run();
    if let Err(error) = &result {
        mygs_library::log::line("native", &format!("app run failed: {error}"));
    }
    mygs_bridge::exit_log::exited(Role::App);
    drop(primary);
    result
}
