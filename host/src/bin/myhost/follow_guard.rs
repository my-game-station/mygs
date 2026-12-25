//! Which reported sizes Follow the game may follow. The size reporters name the
//! program that draws; a launcher's window (Ubisoft Connect's 960x540 before Rayman) must not
//! shrink the screen the game then starts on.
//!
//! Per route: the game's own program is the launched `.exe` (Proton, Wine) or the launched
//! native binary; a Steam client launch, a shell wrapper or Steam itself leaves it unknown.
//! Even when known it is not proof on its own (an Unreal stub `.exe` starts a `-Shipping.exe`,
//! a wrapper execs another binary), so other programs are ignored only after the game's own
//! program has been followed. Before that, and on every route, the fallback guard holds:
//! known launchers and sizes under 720 lines are ignored, and a new program first brings the
//! screen back to full size.
pub(super) use mygs_host::game_program::game_program;
use mygs_host::game_program::is_launcher;

/// The shortest size Follow the game follows; a smaller one keeps the current screen.
pub(super) const MIN_HEIGHT: u32 = 720;

/// The verdict's reason when another program than the one followed reports.
pub(super) const PROGRAM_CHANGED: &str = "program changed";

/// One size report: the size, and the program that drew it when the reporter names one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Report {
    pub size: (u32, u32),
    pub program: Option<String>,
}

/// `W H`, then the program on the next line (older reporters write only the size).
pub(super) fn parse_report(text: &str) -> Option<Report> {
    let mut lines = text.lines();
    let mut numbers = lines
        .next()?
        .split_whitespace()
        .map(|value| value.parse::<u32>().ok());
    let size = (numbers.next()??, numbers.next()??);
    if size.0 < 320 || size.1 < 180 {
        return None;
    }
    let program = lines
        .next()
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.chars().any(char::is_control))
        .map(str::to_owned);
    Some(Report { size, program })
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// What to do with a settled report.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// The follow rules weigh it.
    Weigh,
    /// Kept out: the screen stays as it is.
    Ignore(&'static str),
    /// The screen goes back to full size; the report's program is followed from then on.
    FullSize(&'static str),
}

/// `game`: the game's own program when known. `followed`: the program followed last, and
/// whether that was the game's own.
pub(super) fn verdict(report: &Report, game: Option<&str>, followed: Option<&str>) -> Verdict {
    let program = report.program.as_deref();
    let is_game = program.zip(game).is_some_and(|(p, g)| same(p, g));
    let game_followed = followed.zip(game).is_some_and(|(f, g)| same(f, g));
    if game_followed && !is_game {
        return Verdict::Ignore("ignored, not the game");
    }
    if !is_game && program.is_some_and(is_launcher) {
        return Verdict::FullSize("ignored launcher");
    }
    if report.size.1 < MIN_HEIGHT {
        return Verdict::Ignore("ignored below 720");
    }
    if program.zip(followed).is_some_and(|(p, f)| !same(p, f)) {
        return Verdict::FullSize(PROGRAM_CHANGED);
    }
    Verdict::Weigh
}

#[cfg(test)]
mod tests {
    use super::*;
    use mss_session::Game;
    use std::collections::BTreeMap;

    fn report(w: u32, h: u32, program: Option<&str>) -> Report {
        Report {
            size: (w, h),
            program: program.map(str::to_owned),
        }
    }

    #[test]
    fn a_report_names_its_program_on_the_second_line() {
        assert_eq!(
            parse_report("1920 1080\nRayman Legends.exe\n"),
            Some(report(1920, 1080, Some("Rayman Legends.exe")))
        );
        // An older reporter writes only the size.
        assert_eq!(parse_report("1920 1080\n"), Some(report(1920, 1080, None)));
        assert_eq!(
            parse_report("1920 1080\n\n"),
            Some(report(1920, 1080, None))
        );
        assert_eq!(parse_report("64 64\nx\n"), None);
        assert_eq!(parse_report(""), None);
    }

    #[test]
    fn sizes_below_720_are_ignored_and_720_or_taller_are_followed() {
        assert_eq!(
            verdict(&report(960, 540, None), None, None),
            Verdict::Ignore("ignored below 720")
        );
        assert_eq!(
            verdict(&report(1279, 719, Some("game")), None, Some("game")),
            Verdict::Ignore("ignored below 720")
        );
        assert_eq!(
            verdict(&report(1280, 720, None), None, None),
            Verdict::Weigh
        );
        assert_eq!(
            verdict(&report(1920, 1080, Some("game")), None, Some("game")),
            Verdict::Weigh
        );
    }

    #[test]
    fn a_new_program_returns_the_screen_to_full_size_first() {
        assert_eq!(
            verdict(&report(1920, 1080, Some("b.exe")), None, Some("a.exe")),
            Verdict::FullSize("program changed")
        );
        // Below 720 the new program is ignored, so the screen stays.
        assert_eq!(
            verdict(&report(960, 540, Some("b.exe")), None, Some("a.exe")),
            Verdict::Ignore("ignored below 720")
        );
        // Names differ only in case on Windows.
        assert_eq!(
            verdict(&report(1920, 1080, Some("A.EXE")), None, Some("a.exe")),
            Verdict::Weigh
        );
    }

    #[test]
    fn a_launcher_brings_the_screen_back_to_full_size() {
        // Ubisoft Connect before Rayman Legends Retold, at any size.
        for size in [(960, 540), (1920, 1080)] {
            assert_eq!(
                verdict(
                    &report(size.0, size.1, Some("UbisoftConnect.exe")),
                    None,
                    None
                ),
                Verdict::FullSize("ignored launcher")
            );
        }
        // A game whose own program carries a launcher's name is still the game.
        assert_eq!(
            verdict(
                &report(1920, 1080, Some("steam.exe")),
                Some("steam.exe"),
                None
            ),
            Verdict::Weigh
        );
    }

    #[test]
    fn once_the_game_is_followed_other_programs_are_ignored() {
        let game = Some("Rayman Legends.exe");
        assert_eq!(
            verdict(&report(1920, 1080, Some("crashreporter.exe")), game, game),
            Verdict::Ignore("ignored, not the game")
        );
        assert_eq!(
            verdict(&report(2560, 1440, Some("rayman legends.exe")), game, game),
            Verdict::Weigh
        );
        // A launcher's window beside the followed game leaves the screen as it is.
        assert_eq!(
            verdict(&report(960, 540, Some("upc.exe")), game, game),
            Verdict::Ignore("ignored, not the game")
        );
        // Until the game's own program is followed, a stub's real game (Unreal's
        // -Shipping.exe) is followed like any program.
        assert_eq!(
            verdict(
                &report(1920, 1080, Some("Game-Win64-Shipping.exe")),
                Some("Game.exe"),
                None
            ),
            Verdict::Weigh
        );
    }

    #[test]
    fn the_game_program_is_the_launched_exe_or_native_binary() {
        let game = |executable: &str, args: &[&str]| Game {
            id: "g".into(),
            name: "G".into(),
            executable: executable.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: None,
            env: BTreeMap::new(),
            process_visibility: Default::default(),
        };
        assert_eq!(
            game_program(&game(
                "/opt/proton",
                &["waitforexitandrun", "/games/Rayman/Rayman Legends.EXE"]
            ))
            .as_deref(),
            Some("Rayman Legends.EXE")
        );
        assert_eq!(
            game_program(&game("/games/portal2/portal2_linux", &[])).as_deref(),
            Some("portal2_linux")
        );
        for starter in ["/usr/bin/steam", "/games/start.sh", "/usr/bin/umu-run"] {
            assert_eq!(game_program(&game(starter, &["-applaunch", "620"])), None);
        }
    }
}
