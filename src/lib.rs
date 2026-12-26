//! YukiRemote 的可裁剪远控 SDK。

pub mod session;

#[cfg(feature = "media")]
pub mod media;

#[cfg(feature = "network")]
pub mod network;
