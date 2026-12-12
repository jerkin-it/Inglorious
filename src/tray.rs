//! System tray icon, "Start with Windows" and single-instance support.

use std::sync::mpsc::Sender;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

pub enum TrayMsg {
    Toggle,
    Show,
    Profile(u8),
    Autostart,
    UpdateCheck,
    OpenUpdate,
    /// A newer release exists: (tag, release page).
    UpdateFound(String, String),
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    menu: Menu,
    profiles: Vec<CheckMenuItem>,
    /// Which profile items are currently in the menu.
    profile_shown: Vec<bool>,
    profile_sep: PredefinedMenuItem,
    autostart: CheckMenuItem,
    update_check: CheckMenuItem,
    update_item: Option<MenuItem>,
    /// Set once the "Update available" item exists, so the menu handler can recognise it.
    update_id: std::sync::Arc<std::sync::OnceLock<tray_icon::menu::MenuId>>,
    tooltip: String,
}

impl Tray {
    pub fn new<F>(tx: Sender<TrayMsg>, wake: F, autostart_on: bool, update_check_on: bool) -> Option<Self>
    where
        F: Fn() + Send + Sync + Clone + 'static,
    {
        let open = MenuItem::new("Open Inglorious", true, None);
        let profiles: Vec<CheckMenuItem> = (1..=inglorious::PROFILES)
            .map(|p| CheckMenuItem::new(format!("Profile {p}"), true, false, None))
            .collect();
        let autostart = CheckMenuItem::new("Start with Windows", true, autostart_on, None);
        let update_check = CheckMenuItem::new("Check for updates on launch", true, update_check_on, None);
        let quit = MenuItem::new("Quit", true, None);

        let menu = Menu::new();
        menu.append(&open).ok()?;
        let profile_sep = PredefinedMenuItem::separator();
        if !profiles.is_empty() {
            menu.append(&profile_sep).ok()?;
        }
        for p in &profiles {
            menu.append(p).ok()?;
        }
        menu.append(&PredefinedMenuItem::separator()).ok()?;
        menu.append(&autostart).ok()?;
        menu.append(&update_check).ok()?;
        menu.append(&PredefinedMenuItem::separator()).ok()?;
        menu.append(&quit).ok()?;

        let rgba = icon_rgba(32);
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .with_tooltip("Inglorious")
            .with_icon(Icon::from_rgba(rgba, 32, 32).ok()?)
            .build()
            .ok()?;

        let (tx2, wake2) = (tx.clone(), wake.clone());
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                let _ = tx2.send(TrayMsg::Toggle);
                wake2();
            }
        }));

        let open_id = open.id().clone();
        let auto_id = autostart.id().clone();
        let check_id = update_check.id().clone();
        let quit_id = quit.id().clone();
        let update_id = std::sync::Arc::new(std::sync::OnceLock::new());
        let update_id2 = update_id.clone();
        let profile_ids: Vec<_> = profiles.iter().map(|p| p.id().clone()).collect();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
            let msg = if e.id == open_id {
                TrayMsg::Show
            } else if e.id == auto_id {
                TrayMsg::Autostart
            } else if e.id == check_id {
                TrayMsg::UpdateCheck
            } else if update_id2.get() == Some(&e.id) {
                TrayMsg::OpenUpdate
            } else if e.id == quit_id {
                TrayMsg::Quit
            } else if let Some(i) = profile_ids.iter().position(|id| *id == e.id) {
                TrayMsg::Profile(i as u8 + 1)
            } else {
                return;
            };
            let _ = tx.send(msg);
            wake();
        })));

        let profile_shown = vec![true; profiles.len()];
        Some(Tray { icon, menu, profiles, profile_shown, profile_sep, autostart, update_check, update_item: None, update_id, tooltip: String::new() })
    }

    /// Tick the profile that's active on the mouse (0 = none known).
    pub fn set_profile(&self, current: u8) {
        for (i, p) in self.profiles.iter().enumerate() {
            p.set_checked(i as u8 + 1 == current);
        }
    }

    /// Show one menu item per onboard profile (none for single-profile mice).
    pub fn set_profile_count(&mut self, count: u8) {
        let n = if count > 1 { count as usize } else { 0 };
        // A separator under "Open" only while profile items follow it.
        let had = self.profile_shown.iter().any(|&b| b);
        if n > 0 && !had {
            let _ = self.menu.insert(&self.profile_sep, 1);
        } else if n == 0 && had {
            let _ = self.menu.remove(&self.profile_sep);
        }
        for i in 0..self.profiles.len() {
            let want = i < n;
            if want == self.profile_shown[i] {
                continue;
            }
            // Profile items sit right after "Open" and a separator, and are always contiguous.
            let ok = if want {
                self.menu.insert(&self.profiles[i], 2 + i).is_ok()
            } else {
                self.menu.remove(&self.profiles[i]).is_ok()
            };
            if ok {
                self.profile_shown[i] = want;
            }
        }
    }

    pub fn set_autostart(&self, on: bool) {
        self.autostart.set_checked(on);
    }

    pub fn set_update_check(&self, on: bool) {
        self.update_check.set_checked(on);
    }

    /// Add "Update available" above the last separator.
    pub fn show_update(&mut self, tag: &str) {
        if self.update_item.is_some() {
            return;
        }
        let item = MenuItem::new(format!("Update available: {tag} (open download page)"), true, None);
        let at = self.menu.items().len().saturating_sub(2);
        if self.menu.insert(&item, at).is_ok() {
            let _ = self.update_id.set(item.id().clone());
            self.update_item = Some(item);
        }
    }

    pub fn set_tooltip(&mut self, text: String) {
        if text != self.tooltip {
            let _ = self.icon.set_tooltip(Some(&text));
            self.tooltip = text;
        }
    }
}

// ---------------------------------------------------------------------------
// Icon: a small mouse silhouette, drawn procedurally (anti-aliased).
// ---------------------------------------------------------------------------

pub fn icon_rgba(size: u32) -> Vec<u8> {
    let s = size as f32;
    let (cx, cy) = (s / 2.0, s / 2.0);
    let (hw, hh) = (s * 0.29, s * 0.44); // half extents of the body
    let r = hw; // fully rounded ends
    let body = [139u8, 92, 246];
    let mut out = vec![0u8; (size * size * 4) as usize];
    const SS: u32 = 4;
    for y in 0..size {
        for x in 0..size {
            let (mut cov_body, mut cov_line) = (0.0f32, 0.0f32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let px = x as f32 + (sx as f32 + 0.5) / SS as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / SS as f32;
                    // rounded-rect SDF
                    let qx = (px - cx).abs() - (hw - r);
                    let qy = (py - cy).abs() - (hh - r);
                    let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
                    if d <= 0.0 {
                        cov_body += 1.0;
                        // button split line + wheel
                        let split = (px - cx).abs() < s * 0.03 && py < cy - s * 0.06;
                        let wheel = (px - cx).abs() < s * 0.06 && (py - (cy - s * 0.2)).abs() < s * 0.09;
                        let seam = (py - (cy - s * 0.06)).abs() < s * 0.025;
                        if split || wheel || seam {
                            cov_line += 1.0;
                        }
                    }
                }
            }
            let n = (SS * SS) as f32;
            let a = cov_body / n;
            let l = if cov_body > 0.0 { cov_line / cov_body } else { 0.0 };
            let i = ((y * size + x) * 4) as usize;
            for c in 0..3 {
                out[i + c] = (body[c] as f32 * (1.0 - l) + 255.0 * l) as u8;
            }
            out[i + 3] = (a * 255.0) as u8;
        }
    }
    out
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
