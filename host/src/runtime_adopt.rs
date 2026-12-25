//! A `RunningGame` around a compositor MyGS did not start: a game played on the host's own
//! screen that another device now plays. Capture, encoder and input are the
//! stream session's own; the compositor and the game belong to the local launch and are never
//! signalled (`CompositorProcess::Adopted`).
use super::*;

/// What a take-over found and built before the session exists.
pub struct Adoption {
    /// The local launch's instance id, so joined controllers keep naming the same game.
    pub instance_id: String,
    pub compositor: GamescopeSession,
    /// The private graph the compositor's capture node is on, as for a stream session.
    pub sink: PrivateAudioSink,
    /// The user's sound server and the sink the game's streams were moved to.
    pub audio_source: (String, String),
    pub config: crate::HostConfig,
    pub gpu_capture: bool,
    /// The local game's allow list: under local takeover its device view shows only what is
    /// granted there, so this session's emulators are made in it.
    pub devices: crate::stream_controller_devices::SessionDevices,
}

impl RunningGame {
    pub async fn adopt(adoption: Adoption) -> Result<Self> {
        let Adoption {
            instance_id,
            compositor,
            mut sink,
            audio_source,
            config,
            gpu_capture,
            devices,
        } = adoption;
        // A raw DualSense of the device finds its lane's sink, as in any session.
        let controller_sink = sink.add_controller_sink()?;
        let session_id = crate::random_token()?;
        // The device's own pads are this session's virtual pads; the game, started without a
        // device view, sees them beside the host's own.
        let mut controller =
            Controllers::for_session_with(&session_id, Vec::new(), None, Vec::new(), devices);
        // The game reads the seat file its local launch named; `own_seat_file` hands it over.
        controller.follow_seat_file(&instance_id);
        let isolated_input = Some(
            IsolatedInput::connect(&compositor.eis_socket)
                .await
                .context("connect keyboard and mouse to the game's compositor")?,
        );
        let mut running = Self::assemble(
            session_id,
            instance_id,
            compositor,
            sink,
            controller,
            controller_sink,
            isolated_input,
        );
        running.game_screen_size = config.game_screen;
        running.keep_game_screen = true;
        running.audio_source = Some(audio_source);
        running.gpu_capture = gpu_capture;
        running.fec_enabled = config.fec_enabled;
        running.capture_clock = config.capture_clock;
        Ok(running)
    }

    /// Keys, buttons and pads the device held are let go: the game keeps running on the
    /// host's screen after this session.
    pub fn release_input(&mut self) {
        if let Some(input) = &mut self.isolated_input {
            let _ = input.release();
        }
        self.pad_mouse.release();
        let _ = self.controller.release_screen();
    }

    /// The local game's seat file is this session's while true (`LocalPads::own_seat_file`).
    pub fn own_seat_file(&mut self, owned: bool) {
        self.controller.own_seat_file(owned);
    }
    /// The taking device's seats from the window game (`LocalPads::hand_off`).
    pub fn carry_in(&mut self, seats: Vec<(u8, CarriedSeat)>) {
        self.controller.carry_in(seats);
    }

    /// Whether this session captures a compositor it does not own.
    pub fn adopted(&self) -> bool {
        self.compositor.process.is_adopted()
    }
}
