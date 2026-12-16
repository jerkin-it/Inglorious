//! Everything that differs between operating systems, and nothing else.
//! Each file here provides the same items:
//!
//! - `AUTOSTART_LABEL`, `AUTOSTART_ON_MSG`, `AUTOSTART_OFF_MSG`
//! - `autostart_enabled`, `set_autostart`, `refresh_autostart_path`
//! - `claim_single_instance`, `watch_show_requests`
//! - `init_window`, `curl`, `open_url`
//! - `TrayBackend`: `new`, `render`, `set_tooltip`, `take_clicked`

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
mod imp;
pub use imp::*;
