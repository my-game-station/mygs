//! Extensions (emulator, launcher, store): manifest, adapter protocol, supervision and
//! installation.
pub mod about;
pub mod adapter;
pub mod agreed;
pub(crate) mod appimage;
pub mod archive;
pub mod catalog;
pub mod channels;
pub mod forge;
pub mod frame;
pub mod install;
pub(crate) mod install_recomp;
pub mod manifest;
pub mod protocol;
pub mod protocol3;
pub mod recomp_changes;
pub(crate) mod recomp_reinstall;
pub(crate) mod release_tree;
pub mod sources;
pub mod supervisor;
pub mod sweep;
pub mod version;
