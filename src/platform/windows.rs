//! Windows: tray drawing, "Start with Windows", single instance.

use crate::tray::{icon_rgba, Action, Entry, MenuState, SendMsg, TrayMsg};
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

pub const AUTOSTART_LABEL: &str = "Start with Windows";
pub const AUTOSTART_ON_MSG: &str = "Will start with Windows (in the tray)";
pub const AUTOSTART_OFF_MSG: &str = "Won't start with Windows";

pub fn init_window() -> Result<(), slint::PlatformError> {
    Ok(())
}

/// The system `curl`, without flashing a console window.
pub fn curl() -> Command {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut c = Command::new("curl.exe");
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

pub fn open_url(url: &str) {
    let _ = Command::new("explorer.exe").arg(url).spawn();
}

// ---------------------------------------------------------------------------
// Tray (the menu's contents live in `tray.rs`)
// ---------------------------------------------------------------------------

const ACTIONS: [Action; 5] = [Action::Show, Action::Autostart, Action::UpdateCheck, Action::OpenUpdate, Action::Quit];

fn action_id(a: Action) -> String {
    format!("{a:?}")
}

fn action_from_id(id: &str) -> Option<Action> {
    let profiles = (1..=inglorious::PROFILES).map(Action::Profile);
    ACTIONS.into_iter().chain(profiles).find(|&a| action_id(a) == id)
}

fn build_menu(state: &MenuState) -> Menu {
    let menu = Menu::new();
    for entry in state.entries() {
        let _ = match entry {
            Entry::Item(label, a) => menu.append(&MenuItem::with_id(action_id(a), label, true, None)),
            Entry::Check(label, on, a) => menu.append(&CheckMenuItem::with_id(action_id(a), label, true, on, None)),
            Entry::Separator => menu.append(&PredefinedMenuItem::separator()),
        };
    }
    menu
}

pub struct TrayBackend {
    icon: TrayIcon,
    clicked: Arc<AtomicBool>,
}

impl TrayBackend {
    pub fn new(send: SendMsg, state: &MenuState) -> Option<Self> {
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(build_menu(state)))
            .with_menu_on_left_click(false)
            .with_tooltip("Inglorious")
            .with_icon(Icon::from_rgba(icon_rgba(32), 32, 32).ok()?)
            .build()
            .ok()?;

        let send2 = send.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                send2(TrayMsg::Toggle);
            }
        }));

        let clicked = Arc::new(AtomicBool::new(false));
        let clicked2 = clicked.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            if let Some(a) = action_from_id(&e.id.0) {
                clicked2.store(true, Ordering::Relaxed);
                send(a.msg());
            }
        })));

        Some(TrayBackend { icon, clicked })
    }

    pub fn render(&mut self, state: &MenuState) {
        self.icon.set_menu(Some(Box::new(build_menu(state))));
    }

    pub fn set_tooltip(&mut self, text: &str) {
        let _ = self.icon.set_tooltip(Some(text));
    }

    pub fn take_clicked(&self) -> bool {
        self.clicked.swap(false, Ordering::Relaxed)
    }
}

// ---------------------------------------------------------------------------
// Start with Windows (HKCU Run key, no admin needed)
// ---------------------------------------------------------------------------

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "Inglorious";

fn autostart_command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\" --tray", exe.display()))
}

pub fn autostart_enabled() -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|k| k.get_value::<String, _>(RUN_NAME))
        .is_ok()
}

pub fn set_autostart(on: bool) -> std::io::Result<()> {
    let (key, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
    if on {
        let cmd = autostart_command().ok_or_else(|| std::io::Error::other("cannot locate exe"))?;
        key.set_value(RUN_NAME, &cmd)
    } else {
        match key.delete_value(RUN_NAME) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }
}

/// Startup entry name used before the app was renamed to Inglorious.
const LEGACY_RUN_NAME: &str = "GloriousTune";

/// If autostart is on but the exe has moved, point the entry at the current location.
/// Also migrates the pre-rename "GloriousTune" entry.
pub fn refresh_autostart_path() {
    let Some(cmd) = autostart_command() else { return };
    let key = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    if let Ok(k) = key.open_subkey_with_flags(RUN_KEY, winreg::enums::KEY_READ | winreg::enums::KEY_WRITE) {
        if k.get_value::<String, _>(LEGACY_RUN_NAME).is_ok() {
            let _ = k.delete_value(LEGACY_RUN_NAME);
            let _ = k.set_value(RUN_NAME, &cmd);
        }
        if let Ok(v) = k.get_value::<String, _>(RUN_NAME) {
            if v != cmd {
                let _ = k.set_value(RUN_NAME, &cmd);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Single instance: a second launch signals the first one to show its window.
// ---------------------------------------------------------------------------

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attr: *const u8, owner: i32, name: *const u16) -> isize;
    fn GetLastError() -> u32;
    fn CreateEventW(attr: *const u8, manual_reset: i32, initial: i32, name: *const u16) -> isize;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> isize;
    fn SetEvent(h: isize) -> i32;
    fn WaitForSingleObject(h: isize, ms: u32) -> u32;
    fn CloseHandle(h: isize) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const MUTEX_NAME: &str = "Local\\Inglorious.Instance";
const SHOW_EVENT: &str = "Local\\Inglorious.Show";

struct OwnedHandle(isize);

impl OwnedHandle {
    fn raw(&self) -> isize {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

pub struct InstanceHandles {
    _mutex: OwnedHandle,
    show_event: OwnedHandle,
}

/// Returns the "show window" event handle if we're the first instance.
/// Otherwise wakes the running instance and returns `None`.
pub fn claim_single_instance() -> Option<InstanceHandles> {
    unsafe {
        let event = CreateEventW(std::ptr::null(), 0, 0, wide(SHOW_EVENT).as_ptr());
        if event == 0 {
            return None;
        }
        let show_event = OwnedHandle(event);
        let m = CreateMutexW(std::ptr::null(), 0, wide(MUTEX_NAME).as_ptr());
        if m == 0 {
            return None;
        }
        let mutex = OwnedHandle(m);
        if GetLastError() == 183 {
            // ERROR_ALREADY_EXISTS
            let ev = OpenEventW(0x0002, 0, wide(SHOW_EVENT).as_ptr()); // EVENT_MODIFY_STATE
            if ev != 0 {
                let event = OwnedHandle(ev);
                SetEvent(event.raw());
            }
            return None;
        }
        Some(InstanceHandles { _mutex: mutex, show_event })
    }
}

/// Background thread: whenever another launch signals us, ask the UI to show itself.
pub fn watch_show_requests<F>(handles: InstanceHandles, tx: Sender<TrayMsg>, wake: F)
where
    F: Fn() + Send + Sync + 'static,
{
    std::thread::spawn(move || loop {
        if unsafe { WaitForSingleObject(handles.show_event.raw(), 0xFFFF_FFFF) } != 0 {
            return;
        }
        let _ = tx.send(TrayMsg::Show);
        wake();
    });
}
