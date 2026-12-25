//! Quality refusals on the paired API and the owned receiver process boundary.
//! The desktop can recover a terminal refusal after the launch acknowledgement
//! even when the process exits before its output reader runs.
use serde::{Deserialize, Serialize};

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QualityRefusal {
    StreamDecoderUnavailable = 80,
    StreamEncoderUnavailable = 81,
    HdrDisplayUnavailable = 82,
    HdrCaptureUnavailable = 83,
    HdrSourceUnavailable = 84,
    StreamResumeMismatch = 85,
}
impl QualityRefusal {
    pub fn from_exit(code: Option<i32>) -> Option<Self> {
        use QualityRefusal::*;
        [
            StreamDecoderUnavailable,
            StreamEncoderUnavailable,
            HdrDisplayUnavailable,
            HdrCaptureUnavailable,
            HdrSourceUnavailable,
            StreamResumeMismatch,
        ]
        .into_iter()
        .find(|reason| Some(*reason as i32) == code)
    }
    pub fn wire(self) -> serde_json::Value {
        let category = if self == Self::StreamResumeMismatch {
            "conflict"
        } else {
            "unsupported"
        };
        serde_json::json!({"code":self, "category":category})
    }
    pub fn from_wire(value: &serde_json::Value) -> Option<Self> {
        let kind: Self = serde_json::from_value(value.get("code")?.clone()).ok()?;
        (kind.wire()["category"] == value["category"]).then_some(kind)
    }
    pub fn message(self) -> &'static str {
        match self {
            Self::StreamDecoderUnavailable => {
                "This device cannot decode the selected picture mode. Choose Auto codec or lower the resolution or frame rate."
            }
            Self::StreamEncoderUnavailable => {
                "The host cannot encode the selected picture mode. Choose Auto codec or lower the resolution or frame rate."
            }
            Self::HdrDisplayUnavailable => "Enable HDR on this display or turn off HDR streaming.",
            Self::HdrCaptureUnavailable => {
                "This capture setup cannot stream HDR. Turn off HDR streaming."
            }
            Self::HdrSourceUnavailable => {
                "The game and stream HDR modes differ. Match HDR in the game and in Picture settings."
            }
            Self::StreamResumeMismatch => {
                "This game is running with a different picture mode. Restore the previous settings or close the game and launch again."
            }
        }
    }
}
impl std::fmt::Display for QualityRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for QualityRefusal {}
