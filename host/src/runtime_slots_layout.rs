//! One mapper and its last physical state per seat. Desktop output is a union of holds
//! and a sum of steps, so a release from one seat cannot clear another seat's key.
use super::*;
use crate::controller_layouts::Active;
use myinput::{
    kinds::dualsense::{calibrated_sony_motion, decode_sony, rewrite_sony},
    mapping::{GyroMode, Mapped, Mapper},
    raw_family::RawFamily,
    virtual_dualsense::MotionCalibration,
};

#[derive(Default)]
pub(super) struct SeatLayout {
    state: Option<ControllerState>,
    mapper: Mapper,
    output: Mapped,
    raw: Option<[u8; 64]>,
    calibration: Option<MotionCalibration>,
    motion_sent: Option<Instant>,
}

impl Slot {
    pub(super) fn renew_layout_motion(
        &mut self,
        extension: Option<&Profile>,
        layouts: &Active,
        now: Instant,
    ) -> bool {
        if self.device.raw_lane()
            || !self.pad.is_some_and(|(_, motion)| motion)
            || self
                .layout
                .motion_sent
                .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_millis(250))
            || !Controllers::layout_for(extension, layouts, self.pad)
                .is_some_and(|p| matches!(p.gyro, GyroMode::Mouse { .. } | GyroMode::Stick { .. }))
        {
            return false;
        }
        self.layout.motion_sent = Some(now);
        true
    }

    pub(super) fn apply_layout(
        &mut self,
        profile: Option<&Profile>,
        state: &ControllerState,
        now: Instant,
    ) -> Result<()> {
        self.layout.state = Some(state.clone());
        let input = self.subs.apply(state, now);
        if profile.is_none()
            && input.trackpads.is_empty()
            && self.layout.output.controller.trackpads.is_empty()
        {
            return self.device.apply(&input);
        }
        let mapped = self
            .layout
            .mapper
            .apply(profile.unwrap_or(identity()), &input, now, true);
        self.device.apply(&mapped.controller)?;
        self.layout.set_output(mapped);
        Ok(())
    }

    pub(super) fn apply_raw_layout(
        &mut self,
        frame: &MediaFrame,
        epoch: u64,
        profile: Option<&Profile>,
    ) -> Result<Option<(Instant, bool)>> {
        let Device::Relay(raw, None) = &mut self.device else {
            return Ok(None);
        };
        let Some(family) = raw.family() else {
            return Ok(Some((raw.input(frame, epoch)?, false)));
        };
        let now = Instant::now();
        let moved = crate::pad_check::raw_moved(family.layout, &frame.payload);
        let profile = profile.filter(|p| !p.is_identity());
        let calibration =
            profile.and_then(|_| self.layout.calibration.or_else(|| raw.layout_calibration()));
        let written = raw.input_with(frame, epoch, &mut |report| {
            self.layout.calibration = calibration;
            self.layout.raw = Some(*report);
            if let Some(profile) = profile {
                self.layout
                    .evaluate_raw(family, profile, &mut self.subs, report, now, true)?;
            }
            Ok(())
        })?;
        Ok(Some((written, moved)))
    }

    pub(super) fn neutral_layout(&mut self) {
        self.layout = SeatLayout::default();
    }
}

fn identity() -> &'static Profile {
    static IDENTITY: std::sync::LazyLock<Profile> = std::sync::LazyLock::new(Profile::default);
    &IDENTITY
}

impl SeatLayout {
    fn evaluate_raw(
        &mut self,
        family: &RawFamily,
        profile: &Profile,
        subs: &mut Substitutes,
        report: &mut [u8; 64],
        now: Instant,
        fresh: bool,
    ) -> Result<bool> {
        let edge = family.kind == ControllerType::DualsenseEdge;
        let mut state = decode_sony(family.layout, edge, report)?;
        if let Some(calibration) = &self.calibration {
            calibrated_sony_motion(family.layout, report, calibration, &mut state);
        }
        let input = subs.apply(&state, now);
        let mapped = self.mapper.apply(profile, &input, now, fresh);
        let changed = self.output.controller != mapped.controller;
        rewrite_sony(
            family.layout,
            edge,
            report,
            &state,
            &mapped.controller,
            self.calibration.as_ref(),
        );
        self.set_output(mapped);
        Ok(changed)
    }

    fn set_output(&mut self, mut next: Mapped) {
        for i in 0..2 {
            next.mouse_delta[i] = next.mouse_delta[i].saturating_add(self.output.mouse_delta[i]);
            next.mouse_scroll[i] = next.mouse_scroll[i].saturating_add(self.output.mouse_scroll[i]);
        }
        self.output = next;
    }
}

impl Controllers {
    pub(super) fn layout_for<'a>(
        extension: Option<&'a Profile>,
        layouts: &'a Active,
        pad: Option<Pad>,
    ) -> Option<&'a Profile> {
        extension.or_else(|| layouts.profile(Some(pad.map_or(ControllerType::Generic, |p| p.0))))
    }

    pub fn layouts(&self) -> &Active {
        &self.layouts
    }

    /// Rebuild each changed mapping from its last physical snapshot. Held outputs from the
    /// old mapping are discarded, and movement starts from the new mapping's own clock.
    pub fn set_layouts(&mut self, layouts: Active, now: Instant) -> Result<()> {
        layouts.validate()?;
        let old = std::mem::replace(&mut self.layouts, layouts);
        let mut result = Ok(());
        for slot in self.slots.values_mut() {
            let before = Self::layout_for(self.profile.as_ref(), &old, slot.pad);
            let after = Self::layout_for(self.profile.as_ref(), &self.layouts, slot.pad);
            if before == after {
                continue;
            }
            let state = slot.layout.state.take();
            let native = slot.layout.raw.take();
            slot.neutral_layout();
            if let (Device::Relay(raw, None), Some(mut report)) = (&mut slot.device, native) {
                if !raw.idle()
                    && let Some(family) = raw.family()
                {
                    slot.layout.raw = Some(report);
                    slot.layout.calibration = raw.layout_calibration();
                    let applied = if let Some(profile) = after.filter(|p| !p.is_identity()) {
                        slot.layout
                            .evaluate_raw(family, profile, &mut slot.subs, &mut report, now, true)
                            .map(|_| ())
                    } else {
                        Ok(())
                    };
                    result = result.and(applied.and_then(|()| raw.send_mapped_raw(&report)));
                }
            } else if let Some(state) = state {
                result = result.and(slot.apply_layout(after, &state, now));
            }
        }
        result
    }

    pub fn tick_layouts(&mut self, now: Instant) -> Result<()> {
        let mut result = Ok(());
        for slot in self.slots.values_mut() {
            if slot.device.idle() {
                slot.neutral_layout();
                continue;
            }
            let Some(profile) = Self::layout_for(self.profile.as_ref(), &self.layouts, slot.pad)
            else {
                continue;
            };
            if let (Device::Relay(raw, None), Some(mut report)) =
                (&mut slot.device, slot.layout.raw)
            {
                if !profile.is_identity()
                    && let Some(family) = raw.family()
                {
                    let applied = slot
                        .layout
                        .evaluate_raw(family, profile, &mut slot.subs, &mut report, now, false)
                        .and_then(|changed| {
                            if changed {
                                raw.send_mapped_raw(&report)
                            } else {
                                Ok(())
                            }
                        });
                    result = result.and(applied);
                }
                continue;
            }
            let Some(state) = slot.layout.state.as_ref() else {
                continue;
            };
            let input = slot.subs.apply(state, now);
            let mapped = slot.layout.mapper.apply(profile, &input, now, false);
            if !slot.device.raw_lane() && mapped.controller != slot.layout.output.controller {
                result = result.and(slot.device.apply(&mapped.controller));
            }
            slot.layout.set_output(mapped);
        }
        result
    }

    pub fn layout_desktop(&mut self, state: &InputState) -> InputState {
        let mut merged = InputState {
            keyboard_keys: state.keyboard_keys.clone(),
            mouse_buttons: state.mouse_buttons,
            mouse_delta: state.mouse_delta,
            mouse_scroll: state.mouse_scroll,
            scroll_hi_res: state.scroll_hi_res,
            pointer: state.pointer,
            touches: state.touches.clone(),
            ..Default::default()
        };
        let mut keys = std::collections::BTreeSet::new();
        for slot in self.slots.values_mut() {
            let out = &mut slot.layout.output;
            keys.extend(out.keys.iter().copied());
            merged.mouse_buttons |= out.mouse_buttons;
            let delta = std::mem::take(&mut out.mouse_delta);
            let scroll = std::mem::take(&mut out.mouse_scroll);
            for i in 0..2 {
                merged.mouse_delta[i] = merged.mouse_delta[i].saturating_add(delta[i]);
                merged.mouse_scroll[i] = merged.mouse_scroll[i].saturating_add(scroll[i]);
                if let Some(hi) = &mut merged.scroll_hi_res {
                    hi[i] = hi[i].saturating_add(scroll[i].saturating_mul(120));
                }
            }
        }
        let remaining = 128usize.saturating_sub(merged.keyboard_keys.len());
        keys.retain(|key| !merged.keyboard_keys.contains(key));
        merged
            .keyboard_keys
            .extend(keys.into_iter().take(remaining));
        merged.mouse_delta = merged.mouse_delta.map(|v| v.clamp(-32767, 32767));
        merged.mouse_scroll = merged.mouse_scroll.map(|v| v.clamp(-32767, 32767));
        merged.scroll_hi_res = merged
            .scroll_hi_res
            .map(|hi| hi.map(|v| v.clamp(-myinput::MAX_HI_RES_SCROLL, myinput::MAX_HI_RES_SCROLL)));
        merged
    }
}
