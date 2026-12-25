//! The named stages of a stream start. myclient prints `MyGS connect stage: <id>` as each
//! begins and `MyGS connect failed: <id>` when the start fails there; the app picks its text
//! from the id. Local lines only, nothing here crosses the network.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConnectStage {
    ReachHost,
    QuicHandshake,
    PairingCheck,
    Launch,
    UdpMediaPath,
    FirstFrame,
}
impl ConnectStage {
    pub const ALL: [Self; 6] = [
        Self::ReachHost,
        Self::QuicHandshake,
        Self::PairingCheck,
        Self::Launch,
        Self::UdpMediaPath,
        Self::FirstFrame,
    ];
    pub fn id(self) -> &'static str {
        match self {
            Self::ReachHost => "reach-host",
            Self::QuicHandshake => "quic-handshake",
            Self::PairingCheck => "pairing-check",
            Self::Launch => "launch",
            Self::UdpMediaPath => "udp-media-path",
            Self::FirstFrame => "first-frame",
        }
    }
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.id() == id)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::ReachHost => "Reach host",
            Self::QuicHandshake => "QUIC handshake",
            Self::PairingCheck => "Pairing check",
            Self::Launch => "Launch",
            Self::UdpMediaPath => "UDP media path",
            Self::FirstFrame => "First frame",
        }
    }
    /// One sentence on what to check when the start stopped at this stage.
    pub fn hint(self) -> &'static str {
        match self {
            Self::ReachHost => {
                "Check that the host is awake and on this network, and that its firewall allows the MyGS port."
            }
            Self::QuicHandshake => {
                "The host answered but the secure link failed. Update MyGS on both devices, or pair again if the host was reinstalled."
            }
            Self::PairingCheck => "The host did not accept this device. Pair it again.",
            Self::Launch => "The host could not start the game.",
            Self::UdpMediaPath => {
                "The direct media path is blocked, so the slower QUIC path is in use. Allow UDP on the host firewall."
            }
            Self::FirstFrame => {
                "No picture arrived. Check the host firewall, or switch the video transport."
            }
        }
    }
    /// The failure text: the stage and its hint.
    pub fn failure(self) -> String {
        format!("{} failed. {}", self.label(), self.hint())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_round_trip_and_text_is_plain() {
        for s in ConnectStage::ALL {
            assert_eq!(ConnectStage::from_id(s.id()), Some(s));
            assert!(!s.failure().contains('\u{2014}'));
        }
        assert_eq!(ConnectStage::from_id("other"), None);
        assert!(ConnectStage::ReachHost < ConnectStage::FirstFrame);
    }
}
