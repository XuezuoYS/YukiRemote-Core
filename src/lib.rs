//! YukiRemote 的可裁剪远控 SDK。

pub mod session;
pub mod signaling;

#[cfg(feature = "input")]
pub mod input;

#[cfg(feature = "media")]
pub mod media;

#[cfg(feature = "network")]
pub mod network;
