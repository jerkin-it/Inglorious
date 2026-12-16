//! Inglorious: a small, clean GUI for Glorious Mice.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod platform;
mod tray;
mod update;

slint::include_modules!();

use inglorious::*;
use slint::{CloseRequestResponse, Color, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, Timer, VecModel};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};
use std::time::{Duration, Instant};
use tray::TrayMsg;

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

const ACCENT_RGB: [u8; 3] = [139, 92, 246];
const TEXT_RGB: [u8; 3] = [232, 234, 240];
const GOOD_RGB: [u8; 3] = [52, 211, 153];
const WARN_RGB: [u8; 3] = [251, 191, 36];
const BAD_RGB: [u8; 3] = [248, 113, 113];

fn rgb(c: [u8; 3]) -> Color {
    Color::from_rgb_u8(c[0], c[1], c[2])
}

fn luminance(c: [u8; 3]) -> f32 {
    (0.2126 * c[0] as f32 + 0.7152 * c[1] as f32 + 0.0722 * c[2] as f32) / 255.0
}

fn on_color(bg: [u8; 3]) -> Color {
    if luminance(bg) > 0.6 {
        Color::from_rgb_u8(16, 17, 22)
    } else {
        Color::from_rgb_u8(255, 255, 255)
    }
}

fn dpi_to_slider(dpi: u16, min: u16, max: u16) -> f32 {
    let min = (min as f64).max(1.0);
    let max = (max as f64).max(min + 1.0);
    let d = (dpi as f64).clamp(min, max);
    ((d / min).ln() / (max / min).ln()) as f32
}

fn slider_to_dpi(pos: f32, min: u16, max: u16, step: u16) -> u16 {
    let min_f = (min as f64).max(1.0);
    let max_f = (max as f64).max(min_f + 1.0);
    let t = (pos as f64).clamp(0.0, 1.0);
    let raw = (min_f * (max_f / min_f).powf(t)).round() as u16;
    let step = step.max(50);
    ((raw + step / 2) / step * step).clamp(min, max)
}

// ---------------------------------------------------------------------------
// Worker thread (all HID I/O happens here so the UI never stalls)
// ---------------------------------------------------------------------------

enum Cmd {
    Refresh,
    Apply { changes: Vec<(u8, Profile, Profile)>, sleep: Option<Option<u16>>, lighting: Option<Lighting> },
    SwitchProfile(u8),
    QuickStage { profile: u8, index: usize },
}

enum Msg {
    Snapshot(Box<Snapshot>),
    /// `saved`: this profile was just written, so replace any edits with what the mouse reports.
    /// Otherwise unsaved edits to it are kept.
    Profile { number: u8, profile: Profile, current: u8, saved: bool },
    /// Connected, but the first read failed (usually the mouse is asleep). Retrying.
    Waiting(String),
    Sleep(Option<u16>),
    Lighting(Option<Lighting>),
    Battery(Battery),
    Busy(bool),
    Ok(String),
    Error(String),
    Disconnected(String),
}

fn worker<F: Fn() + Send + Sync + 'static>(rx: Receiver<Cmd>, tx: Sender<Msg>, wake: F) {
    let send = |m: Msg| {
        let _ = tx.send(m);
        wake();
    };
    let mut mouse: Option<Mouse> = None;
    let mut next: Option<Cmd> = Some(Cmd::Refresh);
    // Whether the UI has a full snapshot. Until it does, idle ticks retry the read.
    let mut loaded = false;

    loop {
        let cmd = match next.take() {
            Some(c) => Some(c),
            None => {
                let wait = if mouse.is_some() && loaded { Duration::from_secs(30) } else { Duration::from_secs(3) };
                match rx.recv_timeout(wait) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        };

        // (Re)connect if needed. A fresh connection always starts with a full read.
        let cmd = if mouse.is_none() {
            match Mouse::open() {
                Ok(m) => {
                    mouse = Some(m);
                    Some(Cmd::Refresh)
                }
                Err(e) => {
                    send(Msg::Disconnected(e.to_string()));
                    continue;
                }
            }
        } else if cmd.is_none() && !loaded {
            Some(Cmd::Refresh) // still waiting for the first full read
        } else {
            cmd
        };
        let m = mouse.as_ref().unwrap();

        let quiet = cmd.is_none();
        let first_read = !loaded && matches!(cmd, Some(Cmd::Refresh));
        if !quiet && !first_read {
            send(Msg::Busy(true));
        }
        let result: Result<()> = (|| {
            match cmd {
                None => send(Msg::Battery(m.battery()?)),
                Some(Cmd::Refresh) => {
                    send(Msg::Snapshot(Box::new(m.snapshot()?)));
                    loaded = true;
                }
                Some(Cmd::Apply { changes, sleep, lighting }) => {
                    let global = m.caps().global_performance;
                    // Apply profile by profile. If one fails, still re-read the ones that were
                    // written so the UI matches the mouse, then report the error.
                    let mut written = Vec::new();
                    let mut failure = None;
                    for (p, old, new) in &changes {
                        match m.apply_profile(*p, old, new) {
                            Ok(()) => written.push(*p),
                            Err(e) => {
                                failure = Some(e);
                                break;
                            }
                        }
                    }
                    if failure.is_none() {
                        if let Some(s) = sleep {
                            match m.set_sleep(s).and_then(|_| m.sleep_secs()) {
                                Ok(v) => send(Msg::Sleep(v)),
                                Err(e) => failure = Some(e),
                            }
                        }
                    }
                    if failure.is_none() {
                        if let Some(l) = lighting {
                            match m.set_lighting(&l) {
                                Ok(()) => send(Msg::Lighting(Some(l))),
                                Err(e) => failure = Some(e),
                            }
                        }
                    }
                    if failure.as_ref().is_some_and(|e| e.is_unreachable()) {
                        return Err(failure.unwrap());
                    }
                    let current = m.current_profile()?;
                    for p in &written {
                        send(Msg::Profile { number: *p, profile: m.read_profile(*p)?, current, saved: true });
                    }
                    // Polling rate / lift-off apply to every profile on some mice.
                    if global && !written.is_empty() {
                        for p in (1..=m.caps().profiles).filter(|p| !written.contains(p)) {
                            send(Msg::Profile { number: p, profile: m.read_profile(p)?, current, saved: false });
                        }
                    }
                    match failure {
                        Some(e) => return Err(e),
                        None => send(Msg::Ok("Saved to mouse".into())),
                    }
                }
                Some(Cmd::SwitchProfile(p)) => {
                    m.set_profile(p)?;
                    let current = m.current_profile()?;
                    send(Msg::Profile { number: p, profile: m.read_profile(p)?, current, saved: false });
                    send(Msg::Ok(format!("Switched to profile {p}")));
                }
                Some(Cmd::QuickStage { profile, index }) => {
                    m.set_active_stage(profile, index)?;
                    let current = m.current_profile()?;
                    send(Msg::Profile { number: profile, profile: m.read_profile(profile)?, current, saved: false });
                }
            }
            Ok(())
        })();
        if !quiet && !first_read {
            send(Msg::Busy(false));
        }

        if let Err(e) = result {
            if e.is_disconnect() {
                mouse = None;
                loaded = false;
                send(Msg::Disconnected(e.to_string()));
            } else if first_read {
                send(Msg::Waiting(e.to_string()));
            } else if !quiet {
                send(Msg::Error(e.to_string()));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------------

struct AppState {
    tx: Sender<Cmd>,
    rx: Receiver<Msg>,
    snap: Option<Snapshot>,
    edits: Vec<Profile>,
    sleep_edit: Option<u16>,
    lighting_edit: Option<Lighting>,
    view: u8,
    busy: bool,
    disconnected: Option<String>,
    /// Connected but the first read failed (mouse asleep); the worker keeps retrying.
    waiting: Option<String>,
    status: Option<(String, [u8; 3], Instant)>,
    // tray / window lifecycle
    tray: Option<tray::Tray>,
    tray_rx: Receiver<TrayMsg>,
    visible: bool,
    quitting: bool,
    autostart: bool,
    update_check: bool,
    update_url: Option<String>,
}

struct PoisonSafeMutex<T> {
    inner: StdMutex<T>,
}

struct SafeLockResult<'a, T> {
    guard: MutexGuard<'a, T>,
}

impl<'a, T> SafeLockResult<'a, T> {
    fn unwrap(self) -> MutexGuard<'a, T> {
        self.guard
    }
}

impl<T> PoisonSafeMutex<T> {
    fn new(value: T) -> Self {
        Self { inner: StdMutex::new(value) }
    }

    fn lock(&self) -> SafeLockResult<'_, T> {
        SafeLockResult {
            guard: match self.inner.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            },
        }
    }
}

// Safety: AppState contains the tray and is therefore Send only so Slint can deliver
// closures to the UI thread. All AppState access occurs on that UI thread while holding
// the mutex; worker threads communicate only through channels and never touch this type.
unsafe impl Send for AppState {}

impl AppState {
    fn target_accent(&self) -> [u8; 3] {
        let Some(p) = self.edits.get((self.view as usize).saturating_sub(1)) else { return ACCENT_RGB };
        let Some(s) = p.stages.get(p.active) else { return ACCENT_RGB };
        if luminance(s.color) < 0.06 { ACCENT_RGB } else { s.color }
    }
    fn set_status(&mut self, msg: String, color: [u8; 3]) {
        self.status = Some((msg, color, Instant::now()));
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Snapshot(s) => {
                let first = self.snap.is_none();
                self.edits = s.profiles.clone();
                self.sleep_edit = s.sleep_secs;
                self.lighting_edit = s.lighting;
                if first {
                    self.view = s.current_profile;
                }
                self.view = self.view.clamp(1, (s.profiles.len() as u8).max(1));
                self.snap = Some(*s);
                self.disconnected = None;
                self.waiting = None;
                self.busy = false;
            }
            Msg::Profile { number, profile, current, saved } => {
                if let Some(s) = &mut self.snap {
                    let Some(i) = (number as usize).checked_sub(1).filter(|&i| i < s.profiles.len()) else { return };
                    // Don't throw away unsaved edits because the mouse was changed from elsewhere.
                    let had_edits = self.edits.get(i) != Some(&s.profiles[i]);
                    s.profiles[i] = profile.clone();
                    s.current_profile = current;
                    if saved || !had_edits {
                        self.edits[i] = profile;
                    }
                }
            }
            Msg::Waiting(t) => {
                self.waiting = Some(t);
                self.disconnected = None;
                self.busy = false;
            }
            Msg::Sleep(v) => {
                if let Some(s) = &mut self.snap {
                    s.sleep_secs = v;
                }
                self.sleep_edit = v;
            }
            Msg::Lighting(l) => {
                if let Some(s) = &mut self.snap {
                    s.lighting = l;
                }
                self.lighting_edit = l;
            }
            Msg::Battery(b) => {
                if let Some(s) = &mut self.snap {
                    s.battery = Some(b);
                }
            }
            Msg::Busy(b) => self.busy = b,
            Msg::Ok(t) => self.set_status(t, GOOD_RGB),
            Msg::Error(t) => self.set_status(t, BAD_RGB),
            Msg::Disconnected(t) => {
                self.snap = None;
                self.busy = false;
                self.waiting = None;
                self.disconnected = Some(t);
            }
        }
    }

    fn dirty_profiles(&self) -> Vec<u8> {
        let Some(s) = &self.snap else { return vec![] };
        (0..s.profiles.len())
            .filter(|&i| s.profiles[i] != self.edits[i])
            .map(|i| i as u8 + 1)
            .collect()
    }

    fn sleep_dirty(&self) -> bool {
        self.snap.as_ref().is_some_and(|s| s.sleep_secs != self.sleep_edit)
    }

    fn lighting_dirty(&self) -> bool {
        self.snap.as_ref().is_some_and(|s| s.lighting != self.lighting_edit)
    }

    fn is_dirty(&self) -> bool {
        !self.dirty_profiles().is_empty() || self.sleep_dirty() || self.lighting_dirty()
    }

    fn apply(&mut self) {
        let Some(s) = &self.snap else { return };
        let changes = self
            .dirty_profiles()
            .into_iter()
            .map(|p| {
                let i = p as usize - 1;
                (p, s.profiles[i].clone(), self.edits[i].clone())
            })
            .collect();
        let sleep = self.sleep_dirty().then_some(self.sleep_edit);
        let lighting = if self.lighting_dirty() { self.lighting_edit } else { None };
        let _ = self.tx.send(Cmd::Apply { changes, sleep, lighting });
    }

    fn revert(&mut self) {
        if let Some(s) = &self.snap {
            self.edits = s.profiles.clone();
            self.sleep_edit = s.sleep_secs;
            self.lighting_edit = s.lighting;
        }
    }

    fn show_window(&mut self, ui: &AppWindow) {
        let _ = ui.show();
        ui.window().set_minimized(false);
        self.visible = true;
        // pick up anything that changed while hidden
        if !self.busy {
            let _ = self.tx.send(Cmd::Refresh);
        }
    }

    fn hide_window(&mut self, ui: &AppWindow) {
        let _ = ui.hide();
        self.visible = false;
    }

    fn toggle_autostart(&mut self) {
        let want = !self.autostart;
        match platform::set_autostart(want) {
            Ok(()) => {
                self.autostart = want;
                let msg = if want { platform::AUTOSTART_ON_MSG } else { platform::AUTOSTART_OFF_MSG };
                self.set_status(msg.into(), GOOD_RGB);
            }
            Err(e) => self.set_status(format!("Couldn't change startup setting: {e}"), BAD_RGB),
        }
        if let Some(t) = &mut self.tray {
            t.set_autostart(self.autostart);
        }
    }

    fn toggle_update_check(&mut self) {
        let want = !self.update_check;
        match update::set_check_enabled(want) {
            Ok(()) => {
                self.update_check = want;
                let msg = if want { "Will check for updates once at launch" } else { "Won't check for updates" };
                self.set_status(msg.into(), GOOD_RGB);
            }
            Err(e) => self.set_status(format!("Couldn't save the update setting: {e}"), BAD_RGB),
        }
        if let Some(t) = &mut self.tray {
            t.set_update_check(self.update_check);
        }
    }

    fn update_found(&mut self, tag: String, url: String) {
        self.update_url = Some(url);
        if let Some(t) = &mut self.tray {
            t.show_update(&tag);
        }
        self.set_status(format!("Update {tag} available: right-click the tray icon to download"), WARN_RGB);
    }

    fn sync_tray(&mut self) {
        let Some(t) = &mut self.tray else { return };
        let text = match &self.snap {
            Some(s) => {
                let dpi = s.profiles.get((s.current_profile as usize).saturating_sub(1)).map(|p| p.active_dpi()).unwrap_or(0);
                let bat = s.battery.map(|b| format!("  ·  {}%", b.percent)).unwrap_or_default();
                format!("{}  ·  {dpi} DPI\nProfile {}{bat}", s.model, s.current_profile)
            }
            None => match &self.disconnected {
                Some(_) => "Inglorious  ·  mouse not found".into(),
                None => "Inglorious".into(),
            },
        };
        t.set_tooltip(text);
        if let Some(s) = &self.snap {
            t.set_profile_count(s.caps.profiles);
        }
        t.set_profile(self.snap.as_ref().map(|s| s.current_profile).unwrap_or(0));
    }

    fn caps(&self) -> Caps {
        self.snap.as_ref().map(|s| s.caps).unwrap_or(MODELS[0].caps)
    }

    fn sync_ui(&self, ui: &AppWindow) {
        let accent = self.target_accent();
        ui.set_target_accent(rgb(accent));
        ui.set_accent_fg(on_color(accent));

        let title = self.snap.as_ref().map(|s| s.model).unwrap_or("Inglorious").to_uppercase();
        ui.set_header_title(title.into());
        let sub = match &self.snap {
            Some(s) => format!("{}  ·  {:04X}:{:04X}  ·  firmware {}", s.link, s.usb_id.0, s.usb_id.1, s.fw_mouse),
            None => "Inglorious".into(),
        };
        ui.set_header_sub(sub.into());

        if let Some(b) = self.snap.as_ref().and_then(|s| s.battery) {
            let col = if b.charging {
                GOOD_RGB
            } else if b.percent <= 15 {
                BAD_RGB
            } else if b.percent <= 30 {
                WARN_RGB
            } else {
                TEXT_RGB
            };
            ui.set_has_battery(true);
            ui.set_battery_percent(b.percent as i32);
            ui.set_battery_charging(b.charging);
            ui.set_battery_color(rgb(col));
        } else {
            ui.set_has_battery(false);
        }

        ui.set_busy(self.busy);
        ui.set_is_dirty(self.is_dirty());
        ui.set_disconnected_err(self.disconnected.as_deref().unwrap_or("").into());
        ui.set_waiting_err(self.waiting.as_deref().unwrap_or("").into());

        if let Some((t, c, at)) = &self.status {
            if at.elapsed() < Duration::from_secs(5) {
                ui.set_status_text(t.as_str().into());
                ui.set_status_color(rgb(*c));
            } else {
                ui.set_status_text("".into());
            }
        } else {
            ui.set_status_text("".into());
        }

        let Some(snap) = &self.snap else {
            ui.set_has_snapshot(false);
            return;
        };
        ui.set_has_snapshot(true);

        let reload_tip = if !snap.caps.readback {
            "Show the settings again. This mouse can't report its settings, so these are what Inglorious last wrote."
        } else {
            "Read settings back from the mouse"
        };
        ui.set_reload_tip(reload_tip.into());

        // Profile bar
        let dirty = self.dirty_profiles();
        let prof_opts: Vec<SegOption> = (1..=snap.caps.profiles)
            .map(|p| {
                let mut l = p.to_string();
                if p == snap.current_profile {
                    l.push_str("  •");
                }
                if dirty.contains(&p) {
                    l.push_str(" *");
                }
                SegOption { value: p as i32, label: l.into() }
            })
            .collect();
        ui.set_profile_options(ModelRc::new(VecModel::from(prof_opts)));
        ui.set_viewed_profile(self.view as i32);
        ui.set_current_profile(snap.current_profile as i32);

        // Viewed profile
        let v = (self.view as usize).saturating_sub(1).min(self.edits.len().saturating_sub(1));
        let prof = &self.edits[v];
        let caps = snap.caps;

        // Stages card
        ui.set_active_dpi(prof.active_dpi() as i32);
        let active_col = prof.stages.get(prof.active).map(|s| s.color).unwrap_or(ACCENT_RGB);
        ui.set_active_stage_color(rgb(active_col));
        ui.set_stage_summary(format!("Stage {} of {}", prof.active + 1, prof.stages.len()).into());
        ui.set_can_add_stage(prof.stages.len() < caps.max_stages);
        ui.set_add_stage_tip(
            format!(
                "Add another DPI step (up to {}). The DPI button on the mouse cycles through them in order.",
                caps.max_stages
            )
            .into(),
        );

        let step = caps.dpi_step.max(50);
        ui.set_slider_tip_body(
            format!("Drag to set this stage's sensitivity (snaps to {step}). For an exact number, type it in the box.").into(),
        );
        let exact_tip = if caps.dpi_step > 1 {
            format!(
                "Drag left/right or click to type a value from {} to {}. This mouse uses steps of {}, so other values are rounded when saved.",
                caps.dpi_min, caps.dpi_max, caps.dpi_step
            )
        } else {
            format!("Drag left/right or click to type any value from {} to {}.", caps.dpi_min, caps.dpi_max)
        };
        ui.set_exact_tip_body(exact_tip.into());

        let stage_items: Vec<StageItem> = prof
            .stages
            .iter()
            .enumerate()
            .map(|(i, s)| StageItem {
                index: i as i32,
                dpi: s.dpi as i32,
                dpi_str: SharedString::from(format!("{} dpi", s.dpi)),
                color: rgb(s.color),
                active: i == prof.active,
                slider_pos: dpi_to_slider(s.dpi, caps.dpi_min, caps.dpi_max),
            })
            .collect();

        // Update existing VecModel in-place when stage count matches so slider/box drags stay unbroken.
        let existing = ui.get_stages();
        if let Some(vm) = existing.as_any().downcast_ref::<VecModel<StageItem>>() {
            if vm.row_count() == stage_items.len() {
                for (i, item) in stage_items.into_iter().enumerate() {
                    vm.set_row_data(i, item);
                }
            } else {
                vm.set_vec(stage_items);
            }
        } else {
            ui.set_stages(ModelRc::new(VecModel::from(stage_items)));
        }

        // Performance card
        let global_note = if caps.global_performance { " On this mouse it applies to all profiles." } else { "" };
        ui.set_poll_tip_body(
            format!(
                "How often the mouse reports to your PC. 1000 Hz = every 1 ms (smoothest). Lower rates save a little battery.{global_note}"
            )
            .into(),
        );
        ui.set_lod_tip_body(
            format!(
                "How high you can lift the mouse before the sensor stops tracking. Low suits players who lift and reposition often, since the cursor won't drift.{global_note}"
            )
            .into(),
        );

        let poll_opts: Vec<SegOption> = caps
            .poll_rates
            .iter()
            .map(|&h| SegOption { value: h as i32, label: format!("{h} Hz").into() })
            .collect();
        ui.set_poll_options(ModelRc::new(VecModel::from(poll_opts)));
        ui.set_polling_hz(prof.polling.unwrap_or(1000) as i32);

        ui.set_has_lod(caps.lod);
        if caps.lod {
            let lod_opts = vec![
                SegOption { value: 0, label: caps.lod_labels[0].into() },
                SegOption { value: 1, label: caps.lod_labels[1].into() },
            ];
            ui.set_lod_options(ModelRc::new(VecModel::from(lod_opts)));
            ui.set_lod_value(prof.lod as i32);
        }

        ui.set_has_motion_sync(caps.motion_sync);
        ui.set_motion_sync(prof.motion_sync);

        if let Some((lo, hi, _step)) = caps.debounce {
            ui.set_has_debounce(true);
            let val = prof.debounce[0].clamp(lo, hi);
            let pos = if hi > lo { (val - lo) as f32 / (hi - lo) as f32 } else { 0.0 };
            ui.set_debounce_pos(pos);
            ui.set_debounce_label(format!("{val} ms").into());
        } else {
            ui.set_has_debounce(false);
        }

        // Device card
        ui.set_has_sleep(caps.sleep);
        if caps.sleep {
            let never = self.sleep_edit.is_none();
            let mins = self.sleep_edit.map(|s| (s / 60).clamp(1, 60)).unwrap_or(10);
            ui.set_sleep_never(never);
            ui.set_sleep_pos((mins - 1) as f32 / 59.0);
            ui.set_sleep_label(format!("{mins} min").into());
        }
        ui.set_has_lighting(caps.lighting && self.lighting_edit.is_some());
        if let Some(l) = self.lighting_edit {
            let opt = |e: &Effect| SegOption { value: e.id() as i32, label: e.label().into() };
            let all: Vec<SegOption> = caps.effects.iter().map(opt).collect();
            let split = all.len().min(5);
            ui.set_lighting_options_a(ModelRc::new(VecModel::from(all[..split].to_vec())));
            ui.set_lighting_options_b(ModelRc::new(VecModel::from(all[split..].to_vec())));
            ui.set_lighting_effect(l.effect.id() as i32);
            ui.set_lighting_color(rgb(l.color));
            ui.set_lighting_uses_color(l.effect.uses_color());
            ui.set_lighting_uses_speed(l.effect.uses_speed());
            ui.set_lighting_speed_pos(l.speed as f32 / 100.0);
            ui.set_lighting_speed_label(format!("{}%", l.speed).into());
            ui.set_lighting_brightness_pos(l.brightness as f32 / 100.0);
            ui.set_lighting_brightness_label(format!("{}%", l.brightness).into());
        }
        ui.set_autostart(self.autostart);

        let fw = match &snap.fw_dongle {
            Some(d) => format!("Mouse {}  ·  Dongle {}", snap.fw_mouse, d),
            None => format!("Mouse {}", snap.fw_mouse),
        };
        ui.set_firmware_text(fw.into());
        ui.set_has_readback(caps.readback);
    }
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // `inglorious --autostart on|off` changes the startup entry and exits.
    if let Some(i) = args.iter().position(|a| a == "--autostart") {
        // This is a GUI exe with no console, so report problems via the exit code.
        let on = match args.get(i + 1).map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("on") => true,
            Some("off") => false,
            _ => std::process::exit(2), // missing or misspelled value: change nothing
        };
        if platform::set_autostart(on).is_err() {
            std::process::exit(1);
        }
        return Ok(());
    }
    let start_hidden = args.iter().any(|a| a == "--tray" || a == "--minimized");

    // Already running? Bring that window forward instead of opening a second copy.
    let Some(instance_handles) = platform::claim_single_instance() else { return Ok(()) };

    let ui = AppWindow::new()?;
    platform::init_window()?;
    ui.set_autostart_label(platform::AUTOSTART_LABEL.into());
    ui.set_app_version(concat!("v", env!("CARGO_PKG_VERSION")).into());

    // Procedural mouse silhouette window icon
    let icon_rgba = tray::icon_rgba(64);
    let icon_buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&icon_rgba, 64, 64);
    ui.set_window_icon(Image::from_rgba8(icon_buf));

    let (tx, worker_rx) = mpsc::channel();
    let (worker_tx, rx) = mpsc::channel();

    platform::refresh_autostart_path();
    let autostart = platform::autostart_enabled();
    let (tray_tx, tray_rx) = mpsc::channel();

    // Shared state accessed on the Slint UI thread
    let state = Arc::new(PoisonSafeMutex::new(AppState {
        tx,
        rx,
        snap: None,
        edits: Vec::new(),
        sleep_edit: None,
        lighting_edit: None,
        view: 1,
        busy: true,
        disconnected: None,
        waiting: None,
        status: None,
        tray: None,
        tray_rx,
        visible: true,
        quitting: false,
        autostart,
        update_check: update::check_enabled(),
        update_url: None,
    }));

    let make_wake = {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        move || {
            let weak2 = weak.clone();
            let state2 = Arc::clone(&state);
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = weak2.upgrade() else { return };
                let mut st = state2.lock().unwrap();
                let mut msgs = Vec::new();
                while let Ok(m) = st.rx.try_recv() {
                    msgs.push(m);
                }
                for m in msgs {
                    st.handle(m);
                }
                let mut tmsgs = Vec::new();
                while let Ok(m) = st.tray_rx.try_recv() {
                    tmsgs.push(m);
                }
                for m in tmsgs {
                    match m {
                        TrayMsg::Toggle if st.visible => st.hide_window(&ui),
                        TrayMsg::Toggle | TrayMsg::Show => st.show_window(&ui),
                        TrayMsg::Profile(p) => {
                            let _ = st.tx.send(Cmd::SwitchProfile(p));
                        }
                        TrayMsg::Autostart => st.toggle_autostart(),
                        TrayMsg::UpdateCheck => st.toggle_update_check(),
                        TrayMsg::OpenUpdate => {
                            if let Some(u) = &st.update_url {
                                update::open_page(u);
                            }
                        }
                        TrayMsg::UpdateFound(tag, url) => st.update_found(tag, url),
                        TrayMsg::Quit => {
                            st.quitting = true;
                            let _ = ui.hide();
                            let _ = slint::quit_event_loop();
                        }
                    }
                }
                st.sync_tray();
                st.sync_ui(&ui);
            });
        }
    };

    // Start tray & single-instance watcher & worker thread
    platform::watch_show_requests(instance_handles, tray_tx.clone(), make_wake.clone());
    let tray_handle = tray::Tray::new(tray_tx.clone(), make_wake.clone(), autostart, update::check_enabled());
    let has_tray = tray_handle.is_some();
    let visible = !start_hidden || !has_tray;
    {
        let mut st = state.lock().unwrap();
        st.tray = tray_handle;
        st.visible = visible;
        st.sync_ui(&ui);
    }

    // One update check per launch, if enabled. Runs off the UI thread; any failure is silent.
    if update::check_enabled() {
        let (tx, wake) = (tray_tx.clone(), make_wake.clone());
        std::thread::spawn(move || {
            if let Some((tag, url)) = update::newer_release() {
                let _ = tx.send(TrayMsg::UpdateFound(tag, url));
                wake();
            }
        });
    }

    let wake_worker = make_wake.clone();
    std::thread::spawn(move || worker(worker_rx, worker_tx, wake_worker));

    // Periodic 500ms timer to clear expired 5s status banners even if no HID event arrives
    let expiry_timer = Timer::default();
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        expiry_timer.start(slint::TimerMode::Repeated, Duration::from_millis(500), move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            let expired = st.status.as_ref().is_some_and(|(_, _, at)| at.elapsed() >= Duration::from_secs(5));
            if expired {
                st.status = None;
                st.sync_ui(&ui);
            }
        });
    }

    // Window close button: hide to tray if tray exists, otherwise quit
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.window().on_close_requested(move || {
            let mut st = state.lock().unwrap();
            if !st.quitting && has_tray {
                st.visible = false;
                if let Some(ui) = weak.upgrade() {
                    let _ = ui.hide();
                }
                CloseRequestResponse::HideWindow
            } else {
                let _ = slint::quit_event_loop();
                CloseRequestResponse::HideWindow
            }
        });
    }

    // -----------------------------------------------------------------------
    // UI callbacks
    // -----------------------------------------------------------------------

    {
        let state = Arc::clone(&state);
        ui.on_retry_refresh(move || {
            let st = state.lock().unwrap();
            let _ = st.tx.send(Cmd::Refresh);
        });
    }
    {
        let state = Arc::clone(&state);
        ui.on_reload_clicked(move || {
            let st = state.lock().unwrap();
            let _ = st.tx.send(Cmd::Refresh);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_revert_clicked(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            st.revert();
            st.sync_ui(&ui);
        });
    }
    {
        let state = Arc::clone(&state);
        ui.on_apply_clicked(move || {
            let mut st = state.lock().unwrap();
            st.apply();
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_select_profile(move |p| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            st.view = p.clamp(1, PROFILES as i32) as u8;
            st.sync_ui(&ui);
        });
    }
    {
        let state = Arc::clone(&state);
        ui.on_switch_profile(move |p| {
            let st = state.lock().unwrap();
            let _ = st.tx.send(Cmd::SwitchProfile(p.clamp(1, PROFILES as i32) as u8));
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_add_stage(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            let caps = st.caps();
            let v = (st.view as usize).saturating_sub(1);
            if let Some(prof) = st.edits.get_mut(v) {
                if prof.stages.len() < caps.max_stages {
                    let last = prof.stages.last().map(|s| s.dpi).unwrap_or(800);
                    let n = prof.stages.len();
                    prof.stages.push(Stage {
                        dpi: (last.saturating_mul(2)).min(caps.dpi_max),
                        color: DEFAULT_COLORS[n % DEFAULT_COLORS.len()],
                    });
                }
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_activate_stage(move |idx| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            let v = (st.view as usize).saturating_sub(1);
            let idx = idx as usize;
            let stages_clean = st.snap.as_ref().is_some_and(|s| s.profiles[v].stages == st.edits[v].stages);
            let has_live = st.snap.is_some();
            if let Some(prof) = st.edits.get_mut(v) {
                if idx < prof.stages.len() {
                    prof.active = idx;
                }
            }
            if stages_clean && !st.busy && has_live {
                let _ = st.tx.send(Cmd::QuickStage { profile: st.view, index: idx });
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_stage_slider_changed(move |idx, pos| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            let caps = st.caps();
            let v = (st.view as usize).saturating_sub(1);
            let dpi = slider_to_dpi(pos, caps.dpi_min, caps.dpi_max, caps.dpi_step);
            if let Some(stage) = st.edits.get_mut(v).and_then(|p| p.stages.get_mut(idx as usize)) {
                stage.dpi = dpi;
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_stage_dpi_changed(move |idx, dpi| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            let caps = st.caps();
            let v = (st.view as usize).saturating_sub(1);
            let clamped = (dpi.max(0) as u16).clamp(caps.dpi_min, caps.dpi_max);
            if let Some(stage) = st.edits.get_mut(v).and_then(|p| p.stages.get_mut(idx as usize)) {
                stage.dpi = clamped;
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_open_color_picker(move |idx| {
            let Some(ui) = weak.upgrade() else { return };
            let st = state.lock().unwrap();
            let v = (st.view as usize).saturating_sub(1);
            let color = if idx < 0 {
                st.lighting_edit.map(|l| l.color)
            } else {
                st.edits.get(v).and_then(|p| p.stages.get(idx as usize)).map(|s| s.color)
            };
            if let Some([r, g, b]) = color {
                ui.set_picker_stage(idx);
                ui.set_picker_r(r as i32);
                ui.set_picker_g(g as i32);
                ui.set_picker_b(b as i32);
                ui.set_picker_preview(rgb([r, g, b]));
                ui.set_picker_hex(format!("#{r:02X}{g:02X}{b:02X}").into());
                ui.set_picker_open(true);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_picker_rgb_changed(move |idx, r, g, b| {
            let Some(ui) = weak.upgrade() else { return };
            let r = r.clamp(0, 255) as u8;
            let g = g.clamp(0, 255) as u8;
            let b = b.clamp(0, 255) as u8;
            ui.set_picker_r(r as i32);
            ui.set_picker_g(g as i32);
            ui.set_picker_b(b as i32);
            ui.set_picker_preview(rgb([r, g, b]));
            ui.set_picker_hex(format!("#{r:02X}{g:02X}{b:02X}").into());
            let mut st = state.lock().unwrap();
            let v = (st.view as usize).saturating_sub(1);
            if idx < 0 {
                if let Some(l) = st.lighting_edit.as_mut() {
                    l.color = [r, g, b];
                }
            } else if let Some(stage) = st.edits.get_mut(v).and_then(|p| p.stages.get_mut(idx as usize)) {
                stage.color = [r, g, b];
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_lighting_effect_selected(move |id| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            if let (Some(l), Some(e)) = (st.lighting_edit.as_mut(), Effect::from_id(id.clamp(0, 255) as u8)) {
                l.effect = e;
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_lighting_speed_changed(move |pos| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            if let Some(l) = st.lighting_edit.as_mut() {
                l.speed = (pos.clamp(0.0, 1.0) * 100.0).round() as u8;
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_lighting_brightness_changed(move |pos| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            if let Some(l) = st.lighting_edit.as_mut() {
                l.brightness = (pos.clamp(0.0, 1.0) * 100.0).round() as u8;
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_remove_stage(move |idx| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            let v = (st.view as usize).saturating_sub(1);
            if let Some(prof) = st.edits.get_mut(v) {
                let i = idx as usize;
                if prof.stages.len() > 1 && i < prof.stages.len() {
                    prof.stages.remove(i);
                    if prof.active >= prof.stages.len() || prof.active > i {
                        prof.active = prof.active.saturating_sub(1).min(prof.stages.len() - 1);
                    }
                }
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_preset_clicked(move |preset| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            let caps = st.caps();
            let v = (st.view as usize).saturating_sub(1);
            if let Some(prof) = st.edits.get_mut(v) {
                let a = prof.active;
                if let Some(stage) = prof.stages.get_mut(a) {
                    stage.dpi = (preset as u16).clamp(caps.dpi_min, caps.dpi_max);
                }
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_polling_changed(move |hz| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            let v = (st.view as usize).saturating_sub(1);
            if let Some(prof) = st.edits.get_mut(v) {
                prof.polling = Some(hz as u16);
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_lod_changed(move |lod| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            let v = (st.view as usize).saturating_sub(1);
            if let Some(prof) = st.edits.get_mut(v) {
                prof.lod = lod.clamp(0, 1) as u8;
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_motion_sync_toggled(move |on| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            let v = (st.view as usize).saturating_sub(1);
            if let Some(prof) = st.edits.get_mut(v) {
                prof.motion_sync = on;
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_debounce_slider_changed(move |pos| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            let caps = st.caps();
            let v = (st.view as usize).saturating_sub(1);
            if let Some((lo, hi, step)) = caps.debounce {
                let raw = (lo as f32 + pos.clamp(0.0, 1.0) * (hi - lo) as f32).round() as u8;
                let step = step.max(1);
                let snapped = (lo + (raw - lo) / step * step).clamp(lo, hi);
                if let Some(prof) = st.edits.get_mut(v) {
                    prof.debounce[0] = snapped;
                }
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_sleep_slider_changed(move |pos| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            let mins = (1.0 + pos.clamp(0.0, 1.0) * 59.0).round() as u16;
            st.sleep_edit = Some(mins.clamp(1, 60) * 60);
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_sleep_never_toggled(move |never| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            if never {
                st.sleep_edit = None;
            } else {
                let mins = st.sleep_edit.map(|s| (s / 60).clamp(1, 60)).unwrap_or(10);
                st.sleep_edit = Some(mins * 60);
            }
            st.sync_ui(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = Arc::clone(&state);
        ui.on_autostart_toggled(move |_on| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.lock().unwrap();
            st.toggle_autostart();
            st.sync_ui(&ui);
        });
    }

    if visible {
        ui.show()?;
    }

    slint::run_event_loop_until_quit()?;
    Ok(())
}
