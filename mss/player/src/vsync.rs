//! Settings `streaming.vsync` and `streaming.vrr`: how the live player's SDR presenter
//! waits for the screen. `MYGS_VSYNC` still overrides the choice.
use anyhow::{Result, bail};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Vsync {
    #[default]
    Auto,
    On,
    Off,
}
impl Vsync {
    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "auto" => Self::Auto,
            "on" => Self::On,
            "off" => Self::Off,
            _ => bail!("--vsync must be auto, on or off"),
        })
    }
}

/// This process's presentation choice and the requested stream rate in millihertz.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Presentation {
    pub vsync: Vsync,
    pub vrr: bool,
    pub stream_millihz: Option<u32>,
}

static PRESENTATION: Mutex<Presentation> = Mutex::new(Presentation {
    vsync: Vsync::Auto,
    vrr: false,
    stream_millihz: None,
});

/// Apply the settings for this process.
pub fn set_presentation(presentation: Presentation) {
    *PRESENTATION.lock().unwrap_or_else(|e| e.into_inner()) = presentation;
}
pub(crate) fn presentation() -> Presentation {
    *PRESENTATION.lock().unwrap_or_else(|e| e.into_inner())
}

/// The display refreshes slower than the stream (a 60 Hz laptop getting 120 fps):
/// a FIFO vsync wait would then queue frames and the delay would grow.
pub(crate) fn display_slower(display_millihz: Option<u32>, stream_millihz: Option<u32>) -> bool {
    // One percent of slack: 59.94 Hz shows a 60 fps stream without a growing queue
    // worth avoiding vsync for.
    matches!((display_millihz, stream_millihz),
        (Some(display), Some(stream)) if (display as u64) * 101 < (stream as u64) * 100)
}

/// SDL vsync interval: 1 on, 0 off, -1 adaptive. `env` is a parsed `MYGS_VSYNC`.
pub(crate) fn interval(
    env: Option<i32>,
    choice: Presentation,
    smoothest: bool,
    display_millihz: Option<u32>,
) -> i32 {
    if let Some(env) = env {
        return env;
    }
    match choice.vsync {
        Vsync::Off => 0,
        _ if choice.vrr => -1,
        Vsync::On => 1,
        // A Wayland compositor already latches the newest buffer at its own vblank (no
        // tearing); FIFO vsync on top measured +20 ms at 60 fps on GNOME. Only Smoothest,
        // which paces by PTS, uses it, and not when the screen is slower than the stream.
        Vsync::Auto => {
            i32::from(smoothest && !display_slower(display_millihz, choice.stream_millihz))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(vsync: Vsync, vrr: bool, stream: Option<u32>) -> Presentation {
        Presentation {
            vsync,
            vrr,
            stream_millihz: stream,
        }
    }

    #[test]
    fn auto_decision_table() {
        let hz = |n: u32| Some(n * 1000);
        // (env, setting, vrr, smoothest, display, stream) -> interval
        let table = [
            // Auto behaves as before on a screen at least as fast as the stream.
            (None, Vsync::Auto, false, false, hz(60), hz(60), 0),
            (None, Vsync::Auto, false, true, hz(60), hz(60), 1),
            (None, Vsync::Auto, false, true, hz(144), hz(120), 1),
            (None, Vsync::Auto, false, true, None, hz(120), 1),
            (None, Vsync::Auto, false, true, hz(60), None, 1),
            (None, Vsync::Auto, false, true, Some(59_940), hz(60), 1),
            // A slower screen turns it off, also on Smoothest.
            (None, Vsync::Auto, false, true, hz(60), hz(120), 0),
            (None, Vsync::Auto, false, false, hz(60), hz(120), 0),
            // Explicit choices.
            (None, Vsync::On, false, false, hz(60), hz(120), 1),
            (None, Vsync::Off, false, true, hz(60), hz(60), 0),
            // VRR asks for adaptive sync unless V-Sync is Off.
            (None, Vsync::Auto, true, false, hz(60), hz(120), -1),
            (None, Vsync::On, true, true, hz(60), hz(60), -1),
            (None, Vsync::Off, true, true, hz(60), hz(60), 0),
            // The environment variable wins.
            (Some(1), Vsync::Off, false, false, hz(60), hz(120), 1),
            (Some(0), Vsync::On, true, true, hz(60), hz(60), 0),
        ];
        for (env, vsync, vrr, smoothest, display, stream, want) in table {
            assert_eq!(
                interval(env, choice(vsync, vrr, stream), smoothest, display),
                want,
                "{env:?} {vsync:?} vrr={vrr} smoothest={smoothest} {display:?} {stream:?}"
            );
        }
    }

    #[test]
    fn vsync_values_parse() {
        assert_eq!(Vsync::parse("auto").unwrap(), Vsync::Auto);
        assert_eq!(Vsync::parse("on").unwrap(), Vsync::On);
        assert_eq!(Vsync::parse("off").unwrap(), Vsync::Off);
        assert!(Vsync::parse("adaptive").is_err());
    }
}
