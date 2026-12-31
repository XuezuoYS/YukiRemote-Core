//! YukiRemote 的可裁剪远控 SDK。

#[cfg(any(feature = "input", feature = "json"))]
pub mod bindings;
pub mod session;
pub mod signaling;

#[cfg(feature = "input")]
pub mod input;

#[cfg(feature = "media")]
pub mod media;

#[cfg(feature = "network")]
pub mod network;

#[cfg(feature = "json")]
pub mod desktop;

#[cfg(feature = "json")]
pub mod operations;

#[cfg(feature = "json")]
pub mod clipboard;
