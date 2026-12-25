//! USB DualSense output framing from documented hardware observations, not fork code.
//! References and verification boundaries are recorded in README.md.
use crate::*;

/// USB report ID 2 with 47-byte controller payload. Reserved bytes stay zero.
#[derive(Clone, Debug)]
pub struct DualSenseUsbReport {
    bytes: [u8; 48],
}
impl Default for DualSenseUsbReport {
    fn default() -> Self {
        let mut bytes = [0; 48];
        bytes[0] = 2;
        Self { bytes }
    }
}
impl DualSenseUsbReport {
    pub fn bytes(&self) -> [u8; 48] {
        self.bytes
    }
    pub fn with_feedback(mut self, feedback: &Feedback) -> Result<Self> {
        feedback.validate()?;
        match feedback {
            Feedback::LayoutMotion => {}
            Feedback::Rumble { strong, weak, .. } => {
                self.bytes[1] |= 3;
                self.bytes[3] = (*weak >> 8) as u8;
                self.bytes[4] = (*strong >> 8) as u8;
            }
            Feedback::AdaptiveTriggers { left, right } => {
                // An empty side is left unchanged (its flag stays clear); `validate` allows 0 or 11.
                for (side, flag, at) in [(right, 0x04, 11), (left, 0x08, 22)] {
                    let Some(&mode) = side.first() else { continue };
                    // Reserved/unknown modes are not passed to physical hardware.
                    ensure!(
                        [0, 1, 2, 5, 6, 0x21, 0x22, 0x25, 0x26].contains(&mode),
                        "unsupported trigger mode"
                    );
                    self.bytes[1] |= flag;
                    self.bytes[at..at + 11].copy_from_slice(side);
                }
            }
            Feedback::Light { rgb } => {
                self.bytes[2] |= 4;
                self.bytes[45..48].copy_from_slice(rgb);
            }
            Feedback::PlayerLeds { mask } => {
                self.bytes[2] |= 0x10;
                self.bytes[44] = *mask;
            }
            Feedback::RawHid { .. } => {
                bail!("raw HID requires the native physical output transport")
            }
            Feedback::HdHaptics { .. } => {
                bail!("HD haptics require a separate verified controller audio path")
            }
            Feedback::TriggerRumble { .. } => {
                bail!("this feedback kind is not applied to physical DualSense hardware yet")
            }
        }
        Ok(self)
    }
}
