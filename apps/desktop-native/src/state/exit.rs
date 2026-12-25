//! Quit that is never droppable: port of `lib/exit.ts` (`performExit`).
//! A quit flushes pending saves, then exits; a failed flush keeps the app open for the
//! unsaved-exit dialog.
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExitOutcome {
    Exited,
    /// Saves did not flush: show the unsaved-exit dialog.
    Unsaved,
}

/// What a quit uses. Preserve the bridge error value for the UI.
pub trait ExitPorts {
    /// A native quit request is acknowledged before saves or any question.
    async fn acknowledge(&mut self) -> Result<(), Value> {
        Ok(())
    }
    /// True when everything is persisted.
    async fn flush(&mut self) -> bool;
    async fn exit(&mut self) -> Result<(), Value>;
}

/// `performExit`: depends only on whether saves flushed, never on a busy flag.
pub async fn perform_exit(ports: &mut impl ExitPorts) -> Result<ExitOutcome, Value> {
    ports.acknowledge().await?;
    if !ports.flush().await {
        return Ok(ExitOutcome::Unsaved);
    }
    finish_exit(ports).await
}

/// `finishExit`: leave without flushing (the unsaved question's Discard), so a flush that keeps
/// failing cannot hold the app open.
pub async fn finish_exit(ports: &mut impl ExitPorts) -> Result<ExitOutcome, Value> {
    ports.exit().await.map(|()| ExitOutcome::Exited)
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::futures::executor::block_on;

    #[derive(Default)]
    struct Ports {
        calls: Vec<&'static str>,
        acknowledge: Option<Result<(), Value>>,
        saved: Option<bool>,
        exit: Option<Result<(), Value>>,
    }

    impl ExitPorts for Ports {
        async fn acknowledge(&mut self) -> Result<(), Value> {
            let Some(result) = self.acknowledge.clone() else {
                return Ok(());
            };
            self.calls.push("acknowledge");
            result
        }
        async fn flush(&mut self) -> bool {
            self.calls.push("flush");
            self.saved.unwrap_or(true)
        }
        async fn exit(&mut self) -> Result<(), Value> {
            self.calls.push("exit");
            self.exit.clone().unwrap_or(Ok(()))
        }
    }

    #[test]
    fn flushes_then_exits_and_two_quits_in_a_row_both_run() {
        let mut ports = Ports::default();
        assert_eq!(block_on(perform_exit(&mut ports)), Ok(ExitOutcome::Exited));
        assert_eq!(block_on(perform_exit(&mut ports)), Ok(ExitOutcome::Exited));
        assert_eq!(ports.calls, ["flush", "exit", "flush", "exit"]);
    }

    #[test]
    fn a_failed_flush_stays_for_the_unsaved_dialog() {
        let mut ports = Ports {
            acknowledge: Some(Ok(())),
            saved: Some(false),
            ..Ports::default()
        };
        assert_eq!(block_on(perform_exit(&mut ports)), Ok(ExitOutcome::Unsaved));
        assert_eq!(ports.calls, ["acknowledge", "flush"]);
    }

    #[test]
    fn finishing_an_exit_skips_the_flush_so_discard_leaves() {
        let mut ports = Ports {
            saved: Some(false),
            ..Ports::default()
        };
        assert_eq!(block_on(finish_exit(&mut ports)), Ok(ExitOutcome::Exited));
        assert_eq!(ports.calls, ["exit"]);
    }

    #[test]
    fn a_failed_acknowledgement_neither_flushes_nor_exits() {
        let mut ports = Ports {
            acknowledge: Some(Err("IPC unavailable".into())),
            ..Ports::default()
        };
        assert_eq!(
            block_on(perform_exit(&mut ports)),
            Err("IPC unavailable".into())
        );
        assert_eq!(ports.calls, ["acknowledge"]);
    }
}
