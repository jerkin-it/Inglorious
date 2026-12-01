//! Inglorious: a small, clean GUI for the Glorious Model D2 Pro Wireless.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{
    self, pos2, vec2, Align, Color32, CornerRadius, Layout, Margin, RichText, Sense, Stroke, StrokeKind, Ui,
};
mod tray;

use inglorious::*;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use tray::TrayMsg;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

const BG: Color32 = Color32::from_rgb(12, 13, 17);
const CARD: Color32 = Color32::from_rgb(21, 23, 30);
const CARD_HI: Color32 = Color32::from_rgb(28, 31, 41);
const BORDER: Color32 = Color32::from_rgb(38, 41, 54);
const WELL: Color32 = Color32::from_rgb(14, 15, 20);
/// Fallback highlight, used while loading or when the stage colour is too dark to see.
const ACCENT: Color32 = Color32::from_rgb(139, 92, 246);
const TEXT: Color32 = Color32::from_rgb(232, 234, 240);
const MUTED: Color32 = Color32::from_rgb(132, 138, 155);
const GOOD: Color32 = Color32::from_rgb(52, 211, 153);
const WARN: Color32 = Color32::from_rgb(251, 191, 36);
const BAD: Color32 = Color32::from_rgb(248, 113, 113);

// ---------------------------------------------------------------------------
// Worker thread (all HID I/O happens here so the UI never stalls)
// ---------------------------------------------------------------------------

enum Cmd {
    Refresh,
    Apply { changes: Vec<(u8, Profile, Profile)>, sleep: Option<Option<u16>> },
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
    Battery(Battery),
    Busy(bool),
    Ok(String),
    Error(String),
    Disconnected(String),
}

fn worker(rx: Receiver<Cmd>, tx: Sender<Msg>, ctx: egui::Context) {
    let send = |m: Msg| {
        let _ = tx.send(m);
        ctx.request_repaint();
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
                Some(Cmd::Apply { changes, sleep }) => {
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

struct App {
    tx: Sender<Cmd>,
    rx: Receiver<Msg>,
    snap: Option<Snapshot>,
    edits: Vec<Profile>,
    sleep_edit: Option<u16>,
    view: u8,
    busy: bool,
    disconnected: Option<String>,
    /// Connected but the first read failed (mouse asleep); the worker keeps retrying.
    waiting: Option<String>,
    status: Option<(String, Color32, Instant)>,
    /// Current (animated) highlight colour = active stage colour of the viewed profile.
    accent: Color32,
    styled_accent: Color32,
    /// Last seen scroll position and when it last changed (to flash the scroll bar).
    scroll_offset: f32,
    last_scroll: Option<Instant>,
    // tray / window lifecycle
    tray: Option<tray::Tray>,
    tray_rx: Receiver<TrayMsg>,
    visible: bool,
    quitting: bool,
    autostart: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, start_hidden: bool, show_event: isize) -> Self {
        setup_style(&cc.egui_ctx);
        let (tx, worker_rx) = mpsc::channel();
        let (worker_tx, rx) = mpsc::channel();
        let ctx = cc.egui_ctx.clone();
        std::thread::spawn(move || worker(worker_rx, worker_tx, ctx));

        tray::refresh_autostart_path();
        let autostart = tray::autostart_enabled();
        let (tray_tx, tray_rx) = mpsc::channel();
        tray::watch_show_requests(show_event, tray_tx.clone(), cc.egui_ctx.clone());
        let tray = tray::Tray::new(tray_tx, cc.egui_ctx.clone(), autostart);
        // Without a tray icon there'd be no way back to a hidden window.
        let visible = !start_hidden || tray.is_none();
        if !visible {
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else if start_hidden {
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }

        App {
            tray,
            tray_rx,
            visible,
            quitting: false,
            autostart,
            tx,
            rx,
            snap: None,
            edits: Vec::new(),
            sleep_edit: None,
            view: 1,
            busy: true,
            disconnected: None,
            waiting: None,
            status: None,
            accent: ACCENT,
            styled_accent: ACCENT,
            scroll_offset: 0.0,
            last_scroll: None,
        }
    }

    /// Scroll bar opacity while the pointer is merely over the window: 10% for a moment
    /// after scrolling, then a short fade-out to hidden.
    fn scroll_bar_opacity(&self) -> f32 {
        const PEAK: f32 = 0.10;
        const HOLD: f32 = 0.8;
        const FADE: f32 = 0.4;
        let Some(t) = self.last_scroll.map(|at| at.elapsed().as_secs_f32()) else { return 0.0 };
        if t < HOLD {
            PEAK
        } else {
            PEAK * (1.0 - (t - HOLD) / FADE).max(0.0)
        }
    }

    /// Target highlight: the active stage's colour, unless it's too dark to read.
    fn target_accent(&self) -> Color32 {
        let Some(p) = self.edits.get(self.view as usize - 1) else { return ACCENT };
        let Some(s) = p.stages.get(p.active) else { return ACCENT };
        let c = Color32::from_rgb(s.color[0], s.color[1], s.color[2]);
        if luminance(c) < 0.06 { ACCENT } else { c }
    }

    /// Fade the highlight toward the target and push it into the egui style (slider fills etc.).
    fn update_accent(&mut self, ctx: &egui::Context) {
        let t = self.target_accent();
        let ch = |name: &str, v: u8| ctx.animate_value_with_time(egui::Id::unique(("accent", name)), v as f32, 0.25) as u8;
        self.accent = Color32::from_rgb(ch("r", t.r()), ch("g", t.g()), ch("b", t.b()));
        if self.accent != self.styled_accent {
            let a = self.accent;
            ctx.all_styles_mut(|s| s.visuals.selection.bg_fill = a);
            self.styled_accent = a;
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Snapshot(s) => {
                let first = self.snap.is_none();
                self.edits = s.profiles.clone();
                self.sleep_edit = s.sleep_secs;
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
            Msg::Battery(b) => {
                if let Some(s) = &mut self.snap {
                    s.battery = Some(b);
                }
            }
            Msg::Busy(b) => self.busy = b,
            Msg::Ok(t) => self.status = Some((t, GOOD, Instant::now())),
            Msg::Error(t) => self.status = Some((t, BAD, Instant::now())),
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

    fn is_dirty(&self) -> bool {
        !self.dirty_profiles().is_empty() || self.sleep_dirty()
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
        let _ = self.tx.send(Cmd::Apply { changes, sleep });
    }

    fn revert(&mut self) {
        if let Some(s) = &self.snap {
            self.edits = s.profiles.clone();
            self.sleep_edit = s.sleep_secs;
        }
    }
}

impl App {
    fn show_window(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.visible = true;
        // pick up anything that changed while hidden
        if !self.busy {
            let _ = self.tx.send(Cmd::Refresh);
        }
    }

    fn hide_window(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.visible = false;
    }

    fn toggle_autostart(&mut self) {
        let want = !self.autostart;
        match tray::set_autostart(want) {
            Ok(()) => {
                self.autostart = want;
                let msg = if want { "Will start with Windows (in the tray)" } else { "Won't start with Windows" };
                self.status = Some((msg.into(), GOOD, Instant::now()));
            }
            Err(e) => self.status = Some((format!("Couldn't change startup setting: {e}"), BAD, Instant::now())),
        }
        if let Some(t) = &self.tray {
            t.set_autostart(self.autostart);
        }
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
}

impl eframe::App for App {
    /// Runs before every frame *and* while the window is hidden in the tray.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(m) = self.rx.try_recv() {
            self.handle(m);
        }
        while let Ok(m) = self.tray_rx.try_recv() {
            match m {
                TrayMsg::Toggle if self.visible => self.hide_window(ctx),
                TrayMsg::Toggle | TrayMsg::Show => self.show_window(ctx),
                TrayMsg::Profile(p) => {
                    let _ = self.tx.send(Cmd::SwitchProfile(p));
                }
                TrayMsg::Autostart => self.toggle_autostart(),
                TrayMsg::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        // The window's X hides to the tray; Quit from the tray menu really exits.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_window(ctx);
        }
        self.sync_tray();
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.update_accent(&ui.ctx().clone());
        if self.is_dirty() && !self.busy && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S)) {
            self.apply();
        }

        self.header(ui);
        self.footer(ui);
        // No side margin on the panel itself, so the scroll bar sits at the window's right
        // edge; the margin goes inside the scrolled content instead.
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(Margin { left: 0, right: 0, top: 16, bottom: 0 }))
            .show(ui, |ui| {
                if self.snap.is_none() {
                    egui::Frame::new().inner_margin(Margin::symmetric(20, 0)).show(ui, |ui| self.empty_state(ui));
                    return;
                }
                // Show the bar faintly for a moment after scrolling (wheel, drag or keys).
                let opacity = self.scroll_bar_opacity();
                if opacity > 0.0 {
                    let sc = &mut ui.spacing_mut().scroll;
                    sc.active_handle_opacity = opacity;
                    sc.active_background_opacity = opacity;
                    ui.ctx().request_repaint(); // keep animating the fade-out
                }
                let out = egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    egui::Frame::new().inner_margin(Margin { left: 20, right: 20, top: 0, bottom: 16 }).show(ui, |ui| {
                        self.profile_bar(ui);
                        ui.add_space(14.0);
                        self.stages_card(ui);
                        ui.add_space(14.0);
                        self.performance_card(ui);
                        ui.add_space(14.0);
                        self.device_card(ui);
                    });
                });
                if (out.state.clamped_offset().y - self.scroll_offset).abs() > 0.5 {
                    self.scroll_offset = out.state.clamped_offset().y;
                    self.last_scroll = Some(Instant::now());
                }
            });
    }
}

// ---------------------------------------------------------------------------
// Sections
// ---------------------------------------------------------------------------

impl App {
    fn header(&mut self, ui: &mut Ui) {
        egui::Panel::top("header")
            .frame(egui::Frame::new().fill(BG).inner_margin(Margin { left: 22, right: 22, top: 18, bottom: 6 }))
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let title = self.snap.as_ref().map(|s| s.model).unwrap_or("Inglorious").to_uppercase();
                        ui.label(RichText::new(title).size(20.0).strong().color(TEXT));
                        let sub = match &self.snap {
                            Some(s) => format!("{}  ·  firmware {}", s.link, s.fw_mouse),
                            None => "Inglorious".into(),
                        };
                        ui.label(RichText::new(sub).size(12.0).color(MUTED));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(b) = self.snap.as_ref().and_then(|s| s.battery) {
                            let col = if b.charging {
                                GOOD
                            } else if b.percent <= 15 {
                                BAD
                            } else if b.percent <= 30 {
                                WARN
                            } else {
                                TEXT
                            };
                            let label = if b.charging { format!("{}%  charging", b.percent) } else { format!("{}%", b.percent) };
                            let r1 = ui.label(RichText::new(label).size(14.0).strong().color(col));
                            let r2 = battery_icon(ui, b.percent, col);
                            let t = ("Battery", "Charge level reported by the mouse. Updates every 30 seconds.");
                            tip(r1, t);
                            tip(r2, t);
                        }
                    });
                });
            });
    }

    fn footer(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        egui::Panel::bottom("footer")
            .frame(
                egui::Frame::new()
                    .fill(CARD)
                    .stroke(Stroke::new(1.0, BORDER))
                    .inner_margin(Margin::symmetric(20, 12)),
            )
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let dirty = self.is_dirty();
                    if self.busy {
                        ui.add(egui::Spinner::new().size(16.0).color(self.accent));
                        ui.label(RichText::new("Talking to mouse…").color(MUTED));
                    } else if let Some((t, c, at)) = &self.status {
                        let shown_for = Duration::from_secs(5);
                        if at.elapsed() < shown_for {
                            ui.label(RichText::new(t).color(*c));
                            // one repaint when the message should disappear
                            ctx.request_repaint_after(shown_for.saturating_sub(at.elapsed()));
                        } else if dirty {
                            ui.label(RichText::new("Unsaved changes").color(WARN));
                        }
                    } else if dirty {
                        ui.label(RichText::new("Unsaved changes").color(WARN));
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let can = dirty && !self.busy && self.snap.is_some();
                        let apply = egui::Button::new(RichText::new("Apply").strong().color(if can { on_color(self.accent) } else { MUTED }))
                            .fill(if can { self.accent } else { CARD_HI })
                            .corner_radius(8)
                            .min_size(vec2(96.0, 32.0));
                        if ui.add_enabled(can, apply).on_hover_text("Write changes to the mouse (Ctrl+S)").clicked() {
                            self.apply();
                        }
                        let revert = egui::Button::new("Revert").corner_radius(8).min_size(vec2(80.0, 32.0));
                        if ui.add_enabled(dirty && !self.busy, revert).clicked() {
                            self.revert();
                        }
                        let reload = egui::Button::new("Reload").corner_radius(8).min_size(vec2(80.0, 32.0));
                        let reload_tip = if self.snap.as_ref().is_some_and(|s| !s.caps.readback) {
                            "Show the settings again. This mouse can't report its settings, so these are what Inglorious last wrote."
                        } else {
                            "Read settings back from the mouse"
                        };
                        if ui.add_enabled(!self.busy && self.snap.is_some(), reload).on_hover_text(reload_tip).clicked() {
                            let _ = self.tx.send(Cmd::Refresh);
                        }
                    });
                });
            });
    }

    fn empty_state(&mut self, ui: &mut Ui) {
        ui.add_space(80.0);
        ui.vertical_centered(|ui| {
            if let Some(err) = &self.disconnected {
                ui.label(RichText::new("Mouse not found").size(22.0).strong().color(TEXT));
                ui.add_space(6.0);
                ui.label(RichText::new(err).color(MUTED));
                ui.add_space(14.0);
                ui.add(egui::Spinner::new().size(18.0).color(MUTED));
                ui.label(RichText::new("Searching…").size(12.0).color(MUTED));
            } else if let Some(err) = &self.waiting {
                ui.label(RichText::new("Waiting for the mouse").size(22.0).strong().color(TEXT));
                ui.add_space(6.0);
                ui.label(RichText::new(err).color(MUTED));
                ui.add_space(14.0);
                let b = egui::Button::new("Retry now").corner_radius(8).min_size(vec2(110.0, 32.0));
                if ui.add(b).clicked() {
                    let _ = self.tx.send(Cmd::Refresh);
                }
                ui.add_space(6.0);
                ui.label(RichText::new("Retrying automatically every few seconds…").size(12.0).color(MUTED));
            } else {
                ui.add(egui::Spinner::new().size(28.0).color(ACCENT));
                ui.add_space(10.0);
                ui.label(RichText::new("Reading mouse settings…").color(MUTED));
            }
        });
    }

    fn profile_bar(&mut self, ui: &mut Ui) {
        let current = self.snap.as_ref().map(|s| s.current_profile).unwrap_or(1);
        let dirty = self.dirty_profiles();
        ui.horizontal(|ui| {
            tip(ui.label(RichText::new("PROFILE").size(12.0).strong().color(MUTED)), TIP_PROFILE);
            ui.add_space(6.0);
            let nprof = self.snap.as_ref().map(|s| s.caps.profiles).unwrap_or(PROFILES);
            let opts: Vec<(u8, String)> = (1..=nprof)
                .map(|p| {
                    let mut l = p.to_string();
                    if p == current {
                        l.push_str("  •");
                    }
                    if dirty.contains(&p) {
                        l.push_str(" *");
                    }
                    (p, l)
                })
                .collect();
            segmented(ui, &mut self.view, &opts, 60.0, self.accent, TIP_PROFILE);

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.view != current {
                    let b = egui::Button::new(RichText::new(format!("Use profile {}", self.view)).color(TEXT))
                        .corner_radius(8)
                        .min_size(vec2(0.0, 30.0));
                    if tip(ui.add_enabled(!self.busy, b), ("Switch profile", "Make this profile the one the mouse uses right now.")).clicked() {
                        let _ = self.tx.send(Cmd::SwitchProfile(self.view));
                    }
                } else {
                    ui.label(RichText::new("active on mouse").size(12.0).color(GOOD));
                    let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, GOOD);
                }
            });
        });
    }

    fn stages_card(&mut self, ui: &mut Ui) {
        let v = self.view as usize - 1;
        let profile_no = self.view;
        let live_active = self.snap.as_ref().map(|s| s.profiles[v].active);
        let busy = self.busy;
        let accent = self.accent;
        let caps = self.snap.as_ref().map(|s| s.caps).unwrap_or(MODELS[0].caps);
        let prof = &mut self.edits[v];
        let mut quick: Option<usize> = None;

        card(ui, |ui| {
            // Hero: current DPI
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    tip(ui.label(RichText::new("DPI").size(12.0).strong().color(MUTED)), TIP_DPI);
                    ui.horizontal(|ui| {
                        tip(ui.label(RichText::new(prof.active_dpi().to_string()).size(52.0).strong().color(TEXT)), TIP_DPI);
                        let c = prof.stages[prof.active].color;
                        let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 6.0, Color32::from_rgb(c[0], c[1], c[2]));
                    });
                    ui.label(
                        RichText::new(format!("Stage {} of {}", prof.active + 1, prof.stages.len()))
                            .size(12.0)
                            .color(MUTED),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    let b = egui::Button::new("+ Add stage").corner_radius(8).min_size(vec2(0.0, 30.0));
                    let r = ui.add_enabled(prof.stages.len() < caps.max_stages, b);
                    let t = format!("Add another DPI step (up to {}). The DPI button on the mouse cycles through them in order.", caps.max_stages);
                    if tip(r, ("Add stage", t.as_str())).clicked() {
                        let last = prof.stages.last().map(|s| s.dpi).unwrap_or(800);
                        let n = prof.stages.len();
                        prof.stages.push(Stage { dpi: (last.saturating_mul(2)).min(caps.dpi_max), color: DEFAULT_COLORS[n] });
                    }
                });
            });
            ui.add_space(12.0);

            // Stage rows
            let mut remove = None;
            let count = prof.stages.len();
            for i in 0..count {
                let active = i == prof.active;
                let st = &mut prof.stages[i];
                let col = Color32::from_rgb(st.color[0], st.color[1], st.color[2]);
                egui::Frame::new()
                    .fill(if active { CARD_HI } else { WELL })
                    .stroke(Stroke::new(1.0, if active { accent.gamma_multiply(0.7) } else { BORDER }))
                    .corner_radius(10)
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            // active selector
                            let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
                            let p = ui.painter();
                            p.circle_stroke(r.center(), 8.0, Stroke::new(2.0, col));
                            if active {
                                p.circle_filled(r.center(), 4.5, col);
                            }
                            let t = ("Active stage", "Click to switch the mouse to this stage right away. The filled ring is the stage in use.");
                            if tip(resp, t).clicked() && !active {
                                quick = Some(i);
                            }
                            ui.label(RichText::new(format!("{}", i + 1)).monospace().color(MUTED));

                            let right_w = 190.0;
                            ui.spacing_mut().slider_width = (ui.available_width() - right_w).max(60.0);
                            // Snap to 50 only when the user drags, so odd values like 810 are never altered by just viewing them.
                            let mut tmp = st.dpi;
                            let slider = egui::Slider::new(&mut tmp, caps.dpi_min..=caps.dpi_max)
                                .logarithmic(true)
                                .show_value(false)
                                .trailing_fill(true);
                            let step = caps.dpi_step.max(50);
                            let t = format!("Drag to set this stage's sensitivity (snaps to {step}). For an exact number, type it in the box.");
                            if tip(ui.add(slider), ("Stage DPI", t.as_str())).changed() {
                                st.dpi = ((tmp + step / 2) / step * step).clamp(caps.dpi_min, caps.dpi_max);
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let x = egui::Button::new(RichText::new("×").size(16.0).color(MUTED)).frame(false);
                                if tip(ui.add_enabled(count > 1, x), ("Remove stage", "Delete this DPI step.")).clicked() {
                                    remove = Some(i);
                                }
                                tip(
                                    egui::color_picker::color_edit_button_srgb(ui, &mut st.color),
                                    ("Stage colour", "Colour tag for this stage. The app's highlight takes on the active stage's colour."),
                                );
                                let t = if caps.dpi_step > 1 {
                                    format!(
                                        "Drag left/right or double-click to type a value from {} to {}. This mouse uses steps of {}, so other values are rounded when saved.",
                                        caps.dpi_min, caps.dpi_max, caps.dpi_step
                                    )
                                } else {
                                    format!("Drag left/right or double-click to type any value from {} to {}.", caps.dpi_min, caps.dpi_max)
                                };
                                tip(
                                    ui.add(
                                        egui::DragValue::new(&mut st.dpi)
                                            .range(caps.dpi_min..=caps.dpi_max)
                                            .speed(10.0)
                                            .suffix(" dpi"),
                                    ),
                                    ("Exact DPI", t.as_str()),
                                );
                            });
                        });
                    });
                ui.add_space(4.0);
            }
            if let Some(i) = remove {
                prof.stages.remove(i);
                if prof.active >= prof.stages.len() || prof.active > i {
                    prof.active = prof.active.saturating_sub(1).min(prof.stages.len() - 1);
                }
            }

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                let t = ("Presets", "One click sets the active stage to a common DPI. Press Apply to save it.");
                tip(ui.label(RichText::new("Presets").size(12.0).color(MUTED)), t);
                for preset in [400u16, 800, 1200, 1600, 3200, 6400] {
                    let b = egui::Button::new(RichText::new(preset.to_string()).size(12.0)).corner_radius(6);
                    if tip(ui.add(b), t).clicked() {
                        let a = prof.active;
                        prof.stages[a].dpi = preset.clamp(caps.dpi_min, caps.dpi_max);
                    }
                }
            });
        });

        // Clicking a stage dot on an otherwise clean profile applies instantly.
        if let Some(i) = quick {
            let stages_clean = self.snap.as_ref().is_some_and(|s| s.profiles[v].stages == self.edits[v].stages);
            self.edits[v].active = i;
            if stages_clean && !busy && live_active.is_some() {
                let _ = self.tx.send(Cmd::QuickStage { profile: profile_no, index: i });
            }
        }
    }

    fn performance_card(&mut self, ui: &mut Ui) {
        let v = self.view as usize - 1;
        let accent = self.accent;
        let caps = self.snap.as_ref().map(|s| s.caps).unwrap_or(MODELS[0].caps);
        let prof = &mut self.edits[v];
        card(ui, |ui| {
            ui.label(RichText::new("PERFORMANCE").size(12.0).strong().color(MUTED));
            ui.add_space(8.0);
            // On some mice polling rate and lift-off are one setting for the whole mouse.
            let global_note = if caps.global_performance { " On this mouse it applies to all profiles." } else { "" };
            let poll_tip = format!("{}{global_note}", TIP_POLL.1);
            let lod_tip = format!("{}{global_note}", TIP_LOD.1);
            egui::Grid::new("perf").num_columns(2).spacing(vec2(24.0, 14.0)).show(ui, |ui| {
                let t = (TIP_POLL.0, poll_tip.as_str());
                tip(ui.label("Polling rate"), t);
                let mut hz = prof.polling.unwrap_or(1000);
                let opts: Vec<(u16, String)> = caps.poll_rates.iter().map(|&h| (h, format!("{h} Hz"))).collect();
                if segmented(ui, &mut hz, &opts, 76.0, accent, t) {
                    prof.polling = Some(hz);
                }
                ui.end_row();

                if caps.lod {
                    let t = (TIP_LOD.0, lod_tip.as_str());
                    tip(ui.label("Lift-off distance"), t);
                    let opts = [(0, caps.lod_labels[0].to_string()), (1, caps.lod_labels[1].to_string())];
                    segmented(ui, &mut prof.lod, &opts, 76.0, accent, t);
                    ui.end_row();
                }

                if caps.motion_sync {
                    tip(ui.label("Motion sync"), TIP_MSYNC);
                    tip(toggle(ui, &mut prof.motion_sync, accent), TIP_MSYNC);
                    ui.end_row();
                }

                if let Some((lo, hi, step)) = caps.debounce {
                    tip(ui.label("Click debounce"), TIP_DEBOUNCE);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().slider_width = 220.0;
                        let mut tmp = prof.debounce[0].clamp(lo, hi);
                        let r = ui.add(egui::Slider::new(&mut tmp, lo..=hi).suffix(" ms").trailing_fill(true));
                        if tip(r, TIP_DEBOUNCE).changed() {
                            let step = step.max(1);
                            prof.debounce[0] = (lo + (tmp - lo) / step * step).clamp(lo, hi);
                        }
                    });
                    ui.end_row();
                }
            });
        });
    }

    fn device_card(&mut self, ui: &mut Ui) {
        let snap = self.snap.as_ref().unwrap();
        let fw = match &snap.fw_dongle {
            Some(d) => format!("Mouse {}  ·  Dongle {}", snap.fw_mouse, d),
            None => format!("Mouse {}", snap.fw_mouse),
        };
        let caps = snap.caps;
        card(ui, |ui| {
            ui.label(RichText::new("DEVICE").size(12.0).strong().color(MUTED));
            ui.add_space(8.0);
            egui::Grid::new("dev").num_columns(2).spacing(vec2(24.0, 14.0)).show(ui, |ui| {
                if caps.sleep {
                    tip(ui.label("Sleep after"), TIP_SLEEP);
                    ui.horizontal(|ui| {
                        let mut never = self.sleep_edit.is_none();
                        let mut mins = self.sleep_edit.map(|s| (s / 60).clamp(1, 60)).unwrap_or(10);
                        let mut changed = false;
                        ui.add_enabled_ui(!never, |ui| {
                            ui.spacing_mut().slider_width = 180.0;
                            let r = ui.add(egui::Slider::new(&mut mins, 1..=60).suffix(" min").trailing_fill(true));
                            changed |= tip(r, TIP_SLEEP).changed();
                        });
                        let r = ui.checkbox(&mut never, "Never");
                        changed |= tip(r, ("Never sleep", "Keeps the mouse awake at all times. Instant response, but the battery drains noticeably faster.")).changed();
                        if changed {
                            self.sleep_edit = if never { None } else { Some(mins * 60) };
                        }
                    });
                    ui.end_row();
                }

                let t = (
                    "Start with Windows",
                    "Launch Inglorious quietly in the system tray when you sign in. Closing the window always keeps it running in the tray; use Quit in the tray menu to exit.",
                );
                tip(ui.label("Start with Windows"), t);
                let mut on = self.autostart;
                if tip(toggle(ui, &mut on, self.accent), t).clicked() {
                    self.toggle_autostart();
                }
                ui.end_row();

                let t = ("Firmware", "Software versions running on the mouse and the wireless dongle. Read-only.");
                tip(ui.label("Firmware"), t);
                tip(ui.label(RichText::new(fw).color(MUTED)), t);
                ui.end_row();
            });
            if !caps.readback {
                ui.add_space(10.0);
                ui.label(
                    RichText::new(
                        "This mouse can't report its settings, so the values shown are what Inglorious last wrote. \
                         Changes made in other software won't appear here.",
                    )
                    .size(12.0)
                    .color(WARN),
                );
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Widgets
// ---------------------------------------------------------------------------

fn card<R>(ui: &mut Ui, body: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(14)
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            body(ui)
        })
        .inner
}

// ---- Feature descriptions (shown on hover) ----
const TIP_PROFILE: (&str, &str) = (
    "Profiles",
    "Three setups stored on the mouse itself, each with its own DPI and performance settings. The dot marks the one in use; * means unsaved edits.",
);
const TIP_DPI: (&str, &str) = (
    "DPI",
    "Sensor sensitivity. Higher DPI moves the cursor farther for the same hand movement. This is the stage currently in use.",
);
const TIP_POLL: (&str, &str) = (
    "Polling rate",
    "How often the mouse reports to your PC. 1000 Hz = every 1 ms (smoothest). Lower rates save a little battery.",
);
const TIP_LOD: (&str, &str) = (
    "Lift-off distance",
    "How high you can lift the mouse before the sensor stops tracking. Low suits players who lift and reposition often, since the cursor won't drift.",
);
const TIP_MSYNC: (&str, &str) = (
    "Motion sync",
    "Lines up sensor reads with each USB report for more consistent tracking. Costs a fraction of a millisecond of delay.",
);
const TIP_DEBOUNCE: (&str, &str) = (
    "Click debounce",
    "Minimum gap between registered clicks. 0 ms is fastest; raise it if the mouse gives accidental double-clicks.",
);
const TIP_SLEEP: (&str, &str) = (
    "Sleep after",
    "Idle time before the mouse sleeps to save battery. A click or movement wakes it. Applies to all profiles.",
);

/// Attach a titled description tooltip to a widget.
fn tip(resp: egui::Response, (title, body): (&str, &str)) -> egui::Response {
    resp.on_hover_ui(|ui| {
        ui.set_max_width(270.0);
        ui.label(RichText::new(title).strong().color(TEXT));
        ui.label(RichText::new(body).size(12.5).color(MUTED));
    })
}

fn luminance(c: Color32) -> f32 {
    (0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32) / 255.0
}

/// Readable text colour on top of `bg` (dark text on bright fills like yellow).
fn on_color(bg: Color32) -> Color32 {
    if luminance(bg) > 0.6 {
        Color32::from_rgb(16, 17, 22)
    } else {
        Color32::WHITE
    }
}

fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    value: &mut T,
    options: &[(T, String)],
    min_w: f32,
    accent: Color32,
    hint: (&str, &str),
) -> bool {
    let mut changed = false;
    egui::Frame::new()
        .fill(WELL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(10)
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (v, label) in options {
                    let sel = *value == *v;
                    let b = egui::Button::new(RichText::new(label).size(13.0).color(if sel { on_color(accent) } else { MUTED }))
                        .fill(if sel { accent } else { Color32::TRANSPARENT })
                        .stroke(Stroke::NONE)
                        .corner_radius(8)
                        .min_size(vec2(min_w, 28.0));
                    if tip(ui.add(b), hint).clicked() && !sel {
                        *value = *v;
                        changed = true;
                    }
                }
            });
        });
    changed
}

fn toggle(ui: &mut Ui, on: &mut bool, accent: Color32) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(42.0, 24.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let off = Color32::from_rgb(52, 56, 70);
    let bg = Color32::from_rgb(
        egui::lerp(off.r() as f32..=accent.r() as f32, t) as u8,
        egui::lerp(off.g() as f32..=accent.g() as f32, t) as u8,
        egui::lerp(off.b() as f32..=accent.b() as f32, t) as u8,
    );
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(12), bg);
    let x = egui::lerp(rect.left() + 12.0..=rect.right() - 12.0, t);
    let knob = if *on && luminance(accent) > 0.75 { Color32::from_rgb(16, 17, 22) } else { Color32::WHITE };
    p.circle_filled(pos2(x, rect.center().y), 9.0, knob);
    resp
}

fn battery_icon(ui: &mut Ui, pct: u8, col: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 14.0), Sense::hover());
    let body = egui::Rect::from_min_size(rect.min, vec2(26.0, 14.0));
    let nub = egui::Rect::from_min_size(pos2(body.right() + 1.0, body.center().y - 3.5), vec2(2.5, 7.0));
    let p = ui.painter();
    p.rect_stroke(body, CornerRadius::same(3), Stroke::new(1.5, MUTED), StrokeKind::Inside);
    p.rect_filled(nub, CornerRadius::same(1), MUTED);
    let inner = body.shrink(3.0);
    let w = inner.width() * (pct as f32 / 100.0);
    p.rect_filled(egui::Rect::from_min_size(inner.min, vec2(w.max(1.5), inner.height())), CornerRadius::same(1), col);
    resp
}

fn setup_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.extreme_bg_color = WELL;
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.hyperlink_color = ACCENT;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    for (w, fill) in [
        (&mut v.widgets.inactive, Color32::from_rgb(34, 37, 49)),
        (&mut v.widgets.hovered, Color32::from_rgb(46, 50, 66)),
        (&mut v.widgets.active, Color32::from_rgb(58, 62, 80)),
        (&mut v.widgets.open, Color32::from_rgb(46, 50, 66)),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.corner_radius = CornerRadius::same(8);
        w.bg_stroke = Stroke::NONE;
    }
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    v.widgets.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    v.slider_trailing_fill = true;
    ctx.set_visuals_of(egui::Theme::Dark, v);

    ctx.all_styles_mut(|s| {
        use egui::{FontFamily, FontId, TextStyle};
        s.text_styles = [
            (TextStyle::Heading, FontId::new(20.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(14.0, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(11.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = vec2(10.0, 8.0);
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.spacing.interact_size.y = 26.0;
        // Scroll bar: hidden while the pointer is just over the window ("active"), and shown
        // faintly (10%) only when hovering or dragging the bar itself ("interact").
        let sc = &mut s.spacing.scroll;
        sc.active_handle_opacity = 0.0;
        sc.active_background_opacity = 0.0;
        sc.interact_handle_opacity = 0.10;
        sc.interact_background_opacity = 0.10;
    });
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // `inglorious --autostart on|off` changes the startup entry and exits.
    if let Some(i) = args.iter().position(|a| a == "--autostart") {
        // This is a GUI exe with no console, so report problems via the exit code.
        let on = match args.get(i + 1).map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("on") => true,
            Some("off") => false,
            _ => std::process::exit(2), // missing or misspelled value: change nothing
        };
        if tray::set_autostart(on).is_err() {
            std::process::exit(1);
        }
        return Ok(());
    }
    let start_hidden = args.iter().any(|a| a == "--tray" || a == "--minimized");

    // Already running? Bring that window forward instead of opening a second copy.
    let Some(show_event) = tray::claim_single_instance() else { return Ok(()) };

    let icon = egui::IconData { rgba: tray::icon_rgba(64), width: 64, height: 64 };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Inglorious")
            .with_icon(icon)
            .with_visible(!start_hidden)
            .with_inner_size([640.0, 820.0])
            .with_min_inner_size([560.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Inglorious",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, start_hidden, show_event)))),
    )
}
