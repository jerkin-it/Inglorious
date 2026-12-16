//! Linux: StatusNotifierItem tray drawing, XDG autostart, single instance.

use crate::tray::{icon_rgba, Entry, MenuState, SendMsg, TrayMsg};
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, MenuItem, StandardItem};
use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::Sender;

pub const AUTOSTART_LABEL: &str = "Start on login";
pub const AUTOSTART_ON_MSG: &str = "Will start on login (in the tray)";
pub const AUTOSTART_OFF_MSG: &str = "Won't start on login";

/// Wayland takes the window icon from the .desktop file with this id.
pub fn init_window() -> Result<(), slint::PlatformError> {
    slint::set_xdg_app_id("inglorious")
}

pub fn curl() -> Command {
    Command::new("curl")
}

pub fn open_url(url: &str) {
    if let Ok(mut child) = Command::new("xdg-open").arg(url).spawn() {
        std::thread::spawn(move || child.wait()); // reap it
    }
}

// ---------------------------------------------------------------------------
// Tray (the menu's contents live in `tray.rs`)
// ---------------------------------------------------------------------------

struct Sni {
    send: SendMsg,
    menu: MenuState,
    tooltip: String,
}

impl ksni::Tray for Sni {
    fn id(&self) -> String {
        "inglorious".into()
    }

    fn title(&self) -> String {
        "Inglorious".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [22, 32, 64]
            .iter()
            .map(|&n: &u32| {
                let mut data = icon_rgba(n);
                for px in data.chunks_exact_mut(4) {
                    px.rotate_right(1); // RGBA -> ARGB
                }
                ksni::Icon { width: n as i32, height: n as i32, data }
            })
            .collect()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let (title, rest) = self.tooltip.split_once('\n').unwrap_or((&self.tooltip, ""));
        ksni::ToolTip {
            title: if title.is_empty() { "Inglorious".into() } else { title.into() },
            description: rest.into(),
            ..Default::default()
        }
    }

    // Left click.
    fn activate(&mut self, _x: i32, _y: i32) {
        (self.send)(TrayMsg::Toggle);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        self.menu
            .entries()
            .into_iter()
            .map(|entry| match entry {
                Entry::Item(label, a) => StandardItem {
                    label,
                    activate: Box::new(move |s: &mut Sni| (s.send)(a.msg())),
                    ..Default::default()
                }
                .into(),
                Entry::Check(label, checked, a) => CheckmarkItem {
                    label,
                    checked,
                    activate: Box::new(move |s: &mut Sni| (s.send)(a.msg())),
                    ..Default::default()
                }
                .into(),
                Entry::Separator => MenuItem::Separator,
            })
            .collect()
    }
}

pub struct TrayBackend(Handle<Sni>);

impl TrayBackend {
    pub fn new(send: SendMsg, menu: &MenuState) -> Option<Self> {
        let sni = Sni { send, menu: menu.clone(), tooltip: String::new() };
        sni.spawn().ok().map(TrayBackend)
    }

    pub fn render(&mut self, menu: &MenuState) {
        let menu = menu.clone();
        self.0.update(|s| s.menu = menu);
    }

    pub fn set_tooltip(&mut self, text: &str) {
        let text = text.to_string();
        self.0.update(|s| s.tooltip = text);
    }

    /// The menu is drawn from our state only, so clicks can't desync it.
    pub fn take_clicked(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Start on login (XDG autostart entry)
// ---------------------------------------------------------------------------

fn autostart_file() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("autostart").join("inglorious.desktop"))
}

/// A quoted `Exec=` argument, escaped as the Desktop Entry spec asks.
fn exec_quote(path: &str) -> String {
    let mut out = String::from("\"");
    for c in path.chars() {
        match c {
            // Escaped once for the quoted argument, then again for the string value.
            '"' | '`' | '$' => out.extend(['\\', '\\', c]),
            '\\' => out.push_str("\\\\\\\\"),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn autostart_entry() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!(
        "[Desktop Entry]\nType=Application\nName=Inglorious\nIcon=inglorious\nExec={} --tray\nTerminal=false\n",
        exec_quote(exe.to_str()?)
    ))
}

pub fn autostart_enabled() -> bool {
    autostart_file().is_some_and(|f| f.is_file())
}

pub fn set_autostart(on: bool) -> std::io::Result<()> {
    let path = autostart_file().ok_or_else(|| std::io::Error::other("cannot determine config directory"))?;
    if on {
        let entry = autostart_entry().ok_or_else(|| std::io::Error::other("cannot locate executable"))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, entry)
    } else {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }
}

/// If autostart is on but the binary has moved, point the entry at the current location.
pub fn refresh_autostart_path() {
    let (Some(path), Some(entry)) = (autostart_file(), autostart_entry()) else { return };
    if std::fs::read_to_string(&path).is_ok_and(|old| old != entry) {
        let _ = std::fs::write(path, entry);
    }
}

// ---------------------------------------------------------------------------
// Single instance: a second launch signals the first one to show its window.
// ---------------------------------------------------------------------------

pub struct InstanceHandles {
    /// Held for the life of the process.
    _lock: std::fs::File,
    listener: Option<UnixListener>,
}

/// Returns the handles if we're the first instance.
/// Otherwise wakes the running instance and returns `None`.
pub fn claim_single_instance() -> Option<InstanceHandles> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|| {
        let user = std::env::var("USER").unwrap_or_default();
        std::env::temp_dir().join(format!("inglorious-{user}"))
    });
    let _ = std::fs::create_dir_all(&dir);
    let sock = dir.join("inglorious.sock");
    let lock = std::fs::File::options().create(true).append(true).open(dir.join("inglorious.lock")).ok()?;
    match lock.try_lock() {
        Ok(()) => {
            let _ = std::fs::remove_file(&sock); // left over from a previous run
            Some(InstanceHandles { _lock: lock, listener: UnixListener::bind(sock).ok() })
        }
        Err(_) => {
            if let Ok(mut s) = UnixStream::connect(sock) {
                let _ = s.write_all(b"show");
            }
            None
        }
    }
}

/// Background thread: whenever another launch signals us, ask the UI to show itself.
pub fn watch_show_requests<F>(handles: InstanceHandles, tx: Sender<TrayMsg>, wake: F)
where
    F: Fn() + Send + Sync + 'static,
{
    std::thread::spawn(move || {
        let InstanceHandles { _lock, listener } = handles;
        let Some(listener) = listener else {
            loop {
                std::thread::park(); // keep the lock
            }
        };
        for _ in listener.incoming().flatten() {
            let _ = tx.send(TrayMsg::Show);
            wake();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_paths_are_quoted() {
        assert_eq!(exec_quote("/opt/my apps/inglorious"), "\"/opt/my apps/inglorious\"");
        assert_eq!(exec_quote("/a$b%c"), "\"/a\\\\$b%%c\"");
    }
}
