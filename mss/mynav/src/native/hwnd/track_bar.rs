// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, s: u32) {
    p.yes("is_hwnd_track_bar is_hwnd_trackbar");
    p.role("slider");
    p.style("autoticks", s & 1 != 0);
    p.choice(s >> 1 & 1, "horizontal vertical");
    p.choice(s >> 1 & 7, "bottom right top left");
    p.bits(s>>3,"both noticks enableselrange fixedlength nothumb tooltips reversed downisleft notifybeforeremove transparentbkgnd");
}
