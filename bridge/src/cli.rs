//! The command line both desktop apps share: which process this is (the app or the tray) and
//! what a second start asks the running one to do.

/// Opens the app at one host notification; the tray passes it when a notification is clicked.
pub const NOTIFICATION_ARG: &str = "--notification";
/// Opens the live overlay; it belongs to the tray, never to the launcher window.
pub const OVERLAY_ARG: &str = "--overlay";
/// Passed by the app to the tray it starts: the app connects to the host itself.
pub const FROM_APP_ARG: &str = "--from-app";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    App,
    Tray,
}

/// What a second start forwards to the running process.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Command {
    Raise,
    Notification(String),
    Quit,
    Overlay,
    /// An `mygs://play` link (a desktop shortcut): play that game on that device.
    Play(String),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Cli {
    pub role: Role,
    pub quit: bool,
    pub notification: Option<String>,
    pub overlay: bool,
    pub from_app: bool,
    /// A well-formed `mygs://play` link among the arguments.
    pub play: Option<String>,
}

/// `args` is the whole argv, program name first.
pub fn parse(args: &[String]) -> Cli {
    let has = |flag: &str| args.iter().skip(1).any(|a| a == flag);
    let overlay = has(OVERLAY_ARG);
    // `--start-minimized` is the older autostart's tray start (no window should show).
    let tray = has("--tray") || has("--start-minimized") || overlay;
    Cli {
        role: if tray { Role::Tray } else { Role::App },
        quit: has("--quit"),
        notification: args
            .iter()
            .position(|a| a == NOTIFICATION_ARG)
            .and_then(|at| args.get(at + 1))
            .filter(|id| valid_notification_id(id))
            .cloned(),
        overlay,
        from_app: has(FROM_APP_ARG),
        play: args.iter().skip(1).find(|a| play_link(a)).cloned(),
    }
}

/// A host notification id: short, letters, digits, `-` and `_`, and never an option.
pub fn valid_notification_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn play_link(text: &str) -> bool {
    mygs_library::launch_link::LaunchLink::parse(text).is_some()
}

impl Command {
    pub fn wire(&self) -> String {
        match self {
            Command::Raise => "raise".into(),
            Command::Quit => "quit".into(),
            Command::Overlay => "overlay".into(),
            Command::Notification(id) => format!("notification:{id}"),
            Command::Play(link) => format!("play:{link}"),
        }
    }

    pub fn from_wire(s: &str) -> Option<Self> {
        match s {
            "raise" => Some(Command::Raise),
            "quit" => Some(Command::Quit),
            "overlay" => Some(Command::Overlay),
            _ => s
                .strip_prefix("notification:")
                .filter(|id| valid_notification_id(id))
                .map(|id| Command::Notification(id.into()))
                .or_else(|| {
                    s.strip_prefix("play:")
                        .filter(|link| play_link(link))
                        .map(|link| Command::Play(link.into()))
                }),
        }
    }

    pub fn for_cli(cli: &Cli) -> Self {
        if cli.quit {
            Command::Quit
        } else if cli.overlay {
            Command::Overlay
        } else if let Some(id) = &cli.notification {
            Command::Notification(id.clone())
        } else if let Some(link) = &cli.play {
            Command::Play(link.clone())
        } else {
            Command::Raise
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance_for;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn tray_identity_and_lock_differ_from_the_app() {
        for value in [None, Some(std::ffi::OsStr::new("steam-standalone"))] {
            let instance = instance_for(value).unwrap();
            assert_eq!(instance.tray_id, format!("{}.tray", instance.app_id));
            assert_ne!(instance.tray_lock, instance.lock_name);
            assert!(instance.tray_lock.ends_with(".lock"));
        }
        let (hybrid, standalone) = (
            instance_for(None).unwrap(),
            instance_for(Some(std::ffi::OsStr::new("steam-standalone"))).unwrap(),
        );
        assert_ne!(hybrid.tray_lock, standalone.tray_lock);
        assert_ne!(hybrid.tray_id, standalone.tray_id);
        assert_eq!(parse(&args(&["mygs", "--tray"])).role, Role::Tray);
        assert_eq!(parse(&args(&["mygs", "--quit"])).role, Role::App);
        assert_eq!(parse(&args(&["mygs"])).role, Role::App);
        // The program name is never read as a flag.
        assert_eq!(parse(&args(&["--tray"])).role, Role::App);
    }

    #[test]
    fn start_minimized_and_overlay_are_tray_role() {
        assert_eq!(
            parse(&args(&["mygs", "--start-minimized"])).role,
            Role::Tray
        );
        let overlay = parse(&args(&["mygs", OVERLAY_ARG]));
        assert_eq!(overlay.role, Role::Tray);
        assert_eq!(Command::for_cli(&overlay), Command::Overlay);
        let tray_quit = parse(&args(&["mygs", "--tray", "--quit"]));
        assert_eq!((tray_quit.role, tray_quit.quit), (Role::Tray, true));
        assert_eq!(Command::for_cli(&tray_quit), Command::Quit);
        assert!(parse(&args(&["mygs", "--tray", FROM_APP_ARG])).from_app);
        assert!(!parse(&args(&["mygs", "--tray"])).from_app);
    }

    #[test]
    fn a_play_link_reaches_the_running_app() {
        let link = format!("mygs://play?host=den&source=steam&game={}", "a".repeat(64));
        let launch = parse(&args(&["mygs", &link]));
        assert_eq!(launch.play.as_deref(), Some(link.as_str()));
        let command = Command::for_cli(&launch);
        assert_eq!(command, Command::Play(link.clone()));
        assert_eq!(Command::from_wire(&command.wire()), Some(command));
        assert_eq!(parse(&args(&["mygs", "mygs://play?host=den"])).play, None);
        assert_eq!(Command::from_wire("play:mygs://other"), None);
    }

    #[test]
    fn a_clicked_notification_opens_the_app_with_a_safe_id() {
        let id = "0b6c3f6e-5d1a-4f6e-9a51-6f0c2b1d9e77";
        let launch = parse(&args(&["mygs", NOTIFICATION_ARG, id]));
        assert_eq!(launch.notification.as_deref(), Some(id));
        assert_eq!(Command::for_cli(&launch), Command::Notification(id.into()));
        assert_eq!(parse(&args(&["mygs"])).notification, None);
        assert_eq!(parse(&args(&["mygs", NOTIFICATION_ARG])).notification, None);
        // Never an option, a path or anything long.
        for bad in [
            "--quit",
            "--tray",
            "-x",
            "a/b",
            "a b",
            "",
            "é",
            &"x".repeat(65),
        ] {
            assert_eq!(
                parse(&args(&["mygs", NOTIFICATION_ARG, bad])).notification,
                None
            );
            assert!(!valid_notification_id(bad));
        }
        // The id is not mistaken for the tray or a quit.
        assert_eq!(launch.role, Role::App);
        assert!(!launch.quit);
        assert_eq!(Command::for_cli(&parse(&args(&["mygs"]))), Command::Raise);
    }

    #[test]
    fn wire_round_trips_and_rejects_bad_ids() {
        for command in [
            Command::Raise,
            Command::Quit,
            Command::Overlay,
            Command::Notification("abc-1_2".into()),
        ] {
            assert_eq!(Command::from_wire(&command.wire()), Some(command));
        }
        for bad in ["notification:--quit", "notification:", "Raise", "", "exit"] {
            assert_eq!(Command::from_wire(bad), None, "{bad}");
        }
    }
}
