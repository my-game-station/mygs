// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, s: u32) {
    p.yes("is_hwnd_static");
    p.choice(s&31,"left center right icon blackrect grayrect whiterect blackframe grayframe whiteframe useritem simple leftnowordwrap ownerdraw bitmap enhmetafile etchedhorz etchedvert etchedframe");
    p.put("label image filler drawing_area drawingarea", Bool(false));
    p.role(match s & 31 {
        0..=2 | 11 | 12 => "label static",
        3 => "icon static",
        4..=9 | 16..=18 => "filler static",
        13 => "drawing_area drawingarea static",
        14 | 15 => "image static",
        _ => "static",
    });
    p.bits(
        s >> 6,
        "realsizecontrol noprefix notify centerimage rightjust realsizeimage sunken editcontrol",
    );
    p.choice((s >> 14) & 3, "- endellipsis pathellipsis wordellipsis");
}
