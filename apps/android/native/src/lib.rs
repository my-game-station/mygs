//! Independently implemented Android receiver bridge and media parsing.
mod attach;
mod bridge;
mod calls;
mod close_game;
pub mod demux;
mod feature_pool;
mod group;
mod locate;

mod audio;
mod cpu_diagnostics;
mod delivery;
mod drop_log;
mod microphone;

mod playing_display;
mod recovery;
mod sps_patch;

mod stats;
