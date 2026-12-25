//! Paste as typing (Ctrl+Alt+Shift+V, to a host listing `text-input-v1`).
use myinput::{MAX_TEXT_CHARS, TextInput};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Each typed character rides along this long, so a lost datagram only delays it.
const TEXT_REPEAT: Duration = Duration::from_secs(1);

/// Left and right Ctrl, Shift and Alt as evdev codes.
const MODIFIERS: [u16; 6] = [29, 42, 56, 97, 54, 100];

/// Text to type on the host, sent as `InputState::text` (the Android receiver does the same).
#[derive(Default)]
pub struct TypedText {
    end: u64,
    window: VecDeque<(Instant, char)>,
    /// Pasted text waiting for the paste chord's modifiers to be released.
    pending: String,
}
impl TypedText {
    /// The host types on the keyboard that holds the sent keys, so text pasted with
    /// Ctrl+Alt+Shift+V waits here until none of them is held.
    pub fn paste(&mut self, text: &str) {
        self.pending.push_str(text);
    }
    /// [`Self::current`] for a state holding `keys`, releasing a waiting paste first.
    pub fn current_with(&mut self, keys: &[u16], now: Instant) -> Option<TextInput> {
        if !self.pending.is_empty() && !keys.iter().any(|key| MODIFIERS.contains(key)) {
            let text = std::mem::take(&mut self.pending);
            self.push(&text, now);
        }
        self.current(now)
    }
    pub fn push(&mut self, text: &str, now: Instant) {
        for c in text.chars() {
            self.window.push_back((now, c));
            self.end += 1;
        }
        while self.window.len() > MAX_TEXT_CHARS {
            self.window.pop_front();
        }
    }
    /// The characters still repeating, ending at the running count.
    pub fn current(&mut self, now: Instant) -> Option<TextInput> {
        while self
            .window
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) > TEXT_REPEAT)
        {
            self.window.pop_front();
        }
        (!self.window.is_empty()).then(|| TextInput {
            end: self.end,
            chars: self.window.iter().map(|(_, c)| c).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_text_repeats_for_a_second_and_keeps_the_running_count() {
        let start = Instant::now();
        let mut typed = TypedText::default();
        assert_eq!(typed.current(start), None);
        typed.push("ab", start);
        typed.push("ü", start + Duration::from_millis(600));
        let text = typed.current(start + Duration::from_millis(700)).unwrap();
        assert_eq!((text.end, text.chars.as_str()), (3, "abü"));
        let text = typed.current(start + Duration::from_millis(1200)).unwrap();
        assert_eq!((text.end, text.chars.as_str()), (3, "ü"));
        assert_eq!(typed.current(start + Duration::from_secs(2)), None);
        // A long paste keeps only the newest window; the count still covers all of it.
        typed.push(
            &"x".repeat(MAX_TEXT_CHARS + 10),
            start + Duration::from_secs(3),
        );
        let text = typed.current(start + Duration::from_secs(3)).unwrap();
        assert_eq!(text.end, 3 + MAX_TEXT_CHARS as u64 + 10);
        assert_eq!(text.chars.chars().count(), MAX_TEXT_CHARS);
    }

    #[test]
    fn a_paste_waits_until_the_chord_modifiers_are_released() {
        let start = Instant::now();
        let mut typed = TypedText::default();
        typed.paste("hi");
        // Ctrl, Alt and Shift are still down, then only right Alt.
        assert_eq!(typed.current_with(&[29, 56, 42], start), None);
        assert_eq!(typed.current_with(&[100, 30], start), None);
        let later = start + Duration::from_secs(5);
        let text = typed.current_with(&[30], later).unwrap();
        assert_eq!((text.end, text.chars.as_str()), (2, "hi"));
        // Once released, the text repeats whatever is held, from the release on.
        let text = typed.current_with(&[29], later + TEXT_REPEAT).unwrap();
        assert_eq!(text.chars.as_str(), "hi");
        assert_eq!(typed.current_with(&[], later + TEXT_REPEAT * 2), None);
    }
}
