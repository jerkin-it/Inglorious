//! The tray icon and its menu: what they contain is decided here, for every platform.
//! `platform` only draws it.

use crate::platform::TrayBackend;
use std::sync::mpsc::Sender;
use std::sync::Arc;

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

/// What a click in the menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Show,
    Profile(u8),
    Autostart,
    UpdateCheck,
    OpenUpdate,
    Quit,
}

impl Action {
    pub fn msg(self) -> TrayMsg {
        match self {
            Action::Show => TrayMsg::Show,
            Action::Profile(p) => TrayMsg::Profile(p),
            Action::Autostart => TrayMsg::Autostart,
            Action::UpdateCheck => TrayMsg::UpdateCheck,
            Action::OpenUpdate => TrayMsg::OpenUpdate,
            Action::Quit => TrayMsg::Quit,
        }
    }
}

pub enum Entry {
    Item(String, Action),
    Check(String, bool, Action),
    Separator,
}

/// Everything the menu shows.
#[derive(Clone)]
pub struct MenuState {
    profile_count: u8,
    current: u8,
    autostart: bool,
    update_check: bool,
    update_tag: Option<String>,
}

impl MenuState {
    /// The menu itself. Add or change items here.
    pub fn entries(&self) -> Vec<Entry> {
        let mut menu = vec![Entry::Item("Open Inglorious".into(), Action::Show)];
        // Single-profile mice have nothing to switch between.
        if self.profile_count > 1 {
            menu.push(Entry::Separator);
            for p in 1..=self.profile_count {
                menu.push(Entry::Check(format!("Profile {p}"), p == self.current, Action::Profile(p)));
            }
        }
        menu.push(Entry::Separator);
        menu.push(Entry::Check(crate::platform::AUTOSTART_LABEL.into(), self.autostart, Action::Autostart));
        menu.push(Entry::Check("Check for updates on launch".into(), self.update_check, Action::UpdateCheck));
        if let Some(tag) = &self.update_tag {
            menu.push(Entry::Item(format!("Update available: {tag} (open download page)"), Action::OpenUpdate));
        }
        menu.push(Entry::Separator);
        menu.push(Entry::Item("Quit".into(), Action::Quit));
        menu
    }
}

pub type SendMsg = Arc<dyn Fn(TrayMsg) + Send + Sync>;

pub struct Tray {
    backend: TrayBackend,
    state: MenuState,
    tooltip: String,
}

impl Tray {
    pub fn new<F>(tx: Sender<TrayMsg>, wake: F, autostart_on: bool, update_check_on: bool) -> Option<Self>
    where
        F: Fn() + Send + Sync + 'static,
    {
        let send: SendMsg = Arc::new(move |m| {
            let _ = tx.send(m);
            wake();
        });
        let state = MenuState {
            profile_count: inglorious::PROFILES,
            current: 0,
            autostart: autostart_on,
            update_check: update_check_on,
            update_tag: None,
        };
        // `None` when the desktop has no tray; the app then behaves like a normal window.
        let backend = TrayBackend::new(send, &state)?;
        Some(Tray { backend, state, tooltip: String::new() })
    }

    fn render(&mut self, changed: bool) {
        // A click can leave a native checkbox out of step with us, so redraw then too.
        if self.backend.take_clicked() || changed {
            self.backend.render(&self.state);
        }
    }

    /// Tick the profile that's active on the mouse (0 = none known).
    pub fn set_profile(&mut self, current: u8) {
        let changed = std::mem::replace(&mut self.state.current, current) != current;
        self.render(changed);
    }

    /// Show one menu item per onboard profile.
    pub fn set_profile_count(&mut self, count: u8) {
        let changed = std::mem::replace(&mut self.state.profile_count, count) != count;
        self.render(changed);
    }

    pub fn set_autostart(&mut self, on: bool) {
        let changed = std::mem::replace(&mut self.state.autostart, on) != on;
        self.render(changed);
    }

    pub fn set_update_check(&mut self, on: bool) {
        let changed = std::mem::replace(&mut self.state.update_check, on) != on;
        self.render(changed);
    }

    /// Add the "Update available" item.
    pub fn show_update(&mut self, tag: &str) {
        let changed = self.state.update_tag.is_none();
        self.state.update_tag.get_or_insert_with(|| tag.to_string());
        self.render(changed);
    }

    pub fn set_tooltip(&mut self, text: String) {
        if text != self.tooltip {
            self.backend.set_tooltip(&text);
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
