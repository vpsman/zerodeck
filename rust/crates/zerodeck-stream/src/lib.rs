//! zerodeck's Moonlight client. `gamestream` (pairing and the host API) and
//! the stream itself only build for the device; `hosts`, `http` and `xml`
//! are plain Rust and tested everywhere.

#[cfg(target_arch = "aarch64")]
pub mod audio;
#[cfg(target_arch = "aarch64")]
pub mod gamestream;
pub mod hosts;
pub mod http;
#[cfg(target_arch = "aarch64")]
pub mod input;
#[cfg(any(test, target_arch = "aarch64"))]
mod panel;
#[cfg(target_arch = "aarch64")]
mod plane;
pub mod route_settings;
pub mod settings;
#[cfg(target_arch = "aarch64")]
mod stats;
#[cfg(target_arch = "aarch64")]
pub mod stream;
#[cfg(target_arch = "aarch64")]
mod v4l2;
pub mod vban;
#[cfg(target_arch = "aarch64")]
pub mod video;
pub mod xml;
