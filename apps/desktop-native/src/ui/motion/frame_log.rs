//! Log observed redraw intervals for active transitions. Disabled mode has
//! no clock reads, allocation or formatting.
use iced::time::Instant;
use std::{cell::RefCell, collections::HashMap, sync::OnceLock};

#[derive(Clone, Copy)]
struct Run {
    input: Instant,
    last: Instant,
    frame: u64,
}

static ENABLED: OnceLock<bool> = OnceLock::new();
thread_local! {
    static RUNS: RefCell<HashMap<&'static str, Run>> = RefCell::new(HashMap::new());
}

pub(crate) fn frame(name: &'static str, now: Instant, input: Option<Instant>) {
    if !*ENABLED.get_or_init(|| std::env::var_os("MYGS_FRAME_LOG").is_some_and(|v| v == "1")) {
        return;
    }
    RUNS.with_borrow_mut(|runs| {
        let input = input.filter(|at| *at <= now);
        if let Some(run) = runs.get_mut(name) {
            if now == run.last {
                return;
            }
            let delta = now.saturating_duration_since(run.last);
            // An active transition emits one redraw per refresh. A newer
            // input starts another run, even if the old run was interrupted.
            if input.is_none_or(|at| at <= run.input) && delta.as_millis() < 150 {
                run.last = now;
                run.frame += 1;
                mygs_library::log::line(
                    "motion",
                    &format!(
                        "{name} frame={} frame_ms={:.3}",
                        run.frame,
                        delta.as_secs_f64() * 1000.
                    ),
                );
                return;
            }
        }
        let start = input.unwrap_or(now);
        runs.insert(
            name,
            Run {
                input: start,
                last: now,
                frame: 1,
            },
        );
        mygs_library::log::line(
            "motion",
            &format!(
                "{name} frame=1 start_latency_ms={:.3}",
                now.duration_since(start).as_secs_f64() * 1000.
            ),
        );
    });
}
