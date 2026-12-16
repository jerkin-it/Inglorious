//! Protocol library for Glorious mice.
//!
//! Five protocol families are supported. Each [`Model`] in [`MODELS`] names the one it uses.
//!
//! * [`Protocol::Pro`]: Model D2 Pro Wireless (Sinowealth-based "MouseV2Pro" family).
//!   Reverse-engineered from Glorious CORE (`resources/app.asar` -> `MouseV2ProDeviceHandler`)
//!   and verified against real hardware.
//! * [`Protocol::Wireless`]: first-generation Model O Wireless. Same packet framing as `Pro`,
//!   but polling rate and lift-off distance are global commands, the DPI packet has a fixed
//!   length, and the firmware may not answer the read commands the D2 Pro supports. When it
//!   doesn't, Inglorious remembers what it last wrote (like Glorious CORE does).
//!   Commands from the `mow`/`mxw` projects (github.com/korkje/mxw).
//! * [`Protocol::Sinowealth`]: first-generation wired Model D and Model O/O-. One 520-byte
//!   configuration feature report holds every setting. Layout from `gloriousctl`
//!   (github.com/enkore/gloriousctl) and libratbag's `driver-sinowealth.c`.
//! * [`Protocol::ModelI`], [`Protocol::ModelI2`] and [`Protocol::ModelI2Wireless`]: Model I and Model I 2 (`model_i.rs`).
//!
//! `Pro` and `Wireless` exchange 65-byte HID *feature reports* (report ID 0) with the
//! vendor collection, followed by a GET of the same report to collect the reply:
//!
//! ```text
//! request : [00] [00] [00] [dest] [len] [cat] [cmd] [data ...]
//! reply   : [00] [status] [00] [dest] [len] [cat] [cmd] [data ...]
//! ```
//! `dest` is 2 = mouse (through dongle or cable), 0 = the dongle itself.
//! `status` 0xA1 = OK, 0xA0 = busy, 0xA2 = failed, 0xA3 = unsupported, 0xA4 = mouse not reachable.
//!
//! See docs/PROTOCOL.md for every command.

use hidapi::{HidApi, HidDevice};
use std::cell::{Cell, RefCell};
use std::fmt;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::Duration;

mod lighting;
mod model_i;
pub use lighting::{Effect, Lighting};

pub const VID: u16 = 0x258A;
pub const PID_DONGLE: u16 = 0x2034;
pub const PID_WIRED: u16 = 0x201A;
pub const USAGE_PAGE: u16 = 0xFFFF;
pub const USAGE: u16 = 0x0000;

// Limits of the Model D2 Pro. Other mice have their own; use `Mouse::caps()` / `Snapshot::caps`.
pub const PROFILES: u8 = 3;
pub const MAX_STAGES: usize = 6;
pub const DPI_MIN: u16 = 100;
pub const DPI_MAX: u16 = 26000;
pub const POLL_RATES: [u16; 4] = [125, 250, 500, 1000];

const REPORT_LEN: usize = 65;
const DEST_MOUSE: u8 = 2;
const DEST_DONGLE: u8 = 0;

const ST_OK: u8 = 0xA1;
const ST_FAIL: u8 = 0xA2;
const ST_UNSUPPORTED: u8 = 0xA3;
const ST_NO_MOUSE: u8 = 0xA4;

/// Default palette for newly added stages (same order Glorious CORE uses).
pub const DEFAULT_COLORS: [[u8; 3]; MAX_STAGES] = [
    [255, 255, 0],
    [0, 0, 255],
    [255, 0, 0],
    [0, 255, 0],
    [255, 0, 255],
    [0, 255, 255],
];

// ---------------------------------------------------------------------------
// Supported mice
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// Model D2 Pro Wireless and friends.
    Pro,
    /// First-generation Model O Wireless.
    Wireless,
    /// First-generation wired Model D / Model O / O-.
    Sinowealth,
    /// Original wired Model I.
    ModelI,
    /// Model I 2 Wired (write-only).
    ModelI2,
    /// Model I 2 Wireless, cable or dongle (write-only).
    ModelI2Wireless,
}

impl Protocol {
    /// Performance settings are written as one packet per profile.
    fn whole_profile(self) -> bool {
        matches!(self, Protocol::ModelI | Protocol::ModelI2 | Protocol::ModelI2Wireless)
    }
}

/// What a mouse can do. The GUI and CLI only offer what's listed here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// Number of onboard profiles (1 = no profile switching).
    pub profiles: u8,
    pub max_stages: usize,
    pub dpi_min: u16,
    pub dpi_max: u16,
    /// The sensor only accepts multiples of this.
    pub dpi_step: u16,
    pub poll_rates: &'static [u16],
    /// Polling rate and lift-off distance are one setting for the whole mouse, not per profile.
    pub global_performance: bool,
    pub lod: bool,
    /// Names for lift-off values 0 and 1.
    pub lod_labels: [&'static str; 2],
    pub motion_sync: bool,
    /// Click debounce range in ms: (min, max, step). `None` = not adjustable.
    pub debounce: Option<(u8, u8, u8)>,
    pub sleep: bool,
    pub battery: bool,
    /// The mouse reports its settings. When false the values come from what Inglorious last
    /// wrote, and anything changed elsewhere (e.g. Glorious CORE) won't show up.
    pub readback: bool,
    /// RGB lighting: effect, colour, speed and brightness.
    pub lighting: bool,
    /// Effects the mouse offers (empty when it has no lighting setting).
    pub effects: &'static [Effect],
}

#[derive(Debug)]
pub struct Model {
    pub name: &'static str,
    pub vid: u16,
    /// USB cable (or the only) product ID.
    pub pid_wired: u16,
    /// Wireless dongle product ID, if the mouse has one.
    pub pid_dongle: Option<u16>,
    pub protocol: Protocol,
    pub caps: Caps,
}

pub static MODELS: &[Model] = &[
    Model {
        name: "Model D2 Pro Wireless",
        vid: VID,
        pid_wired: PID_WIRED,
        pid_dongle: Some(PID_DONGLE),
        protocol: Protocol::Pro,
        caps: Caps {
            profiles: 3,
            max_stages: 6,
            dpi_min: 100,
            dpi_max: 26000,
            dpi_step: 1,
            poll_rates: &POLL_RATES,
            global_performance: false,
            lod: true,
            lod_labels: ["Low", "High"],
            motion_sync: true,
            debounce: Some((0, 16, 2)),
            sleep: true,
            battery: true,
            readback: true,
            lighting: false,
            effects: &[],
        },
    },
    Model {
        name: "Model O Wireless",
        vid: VID,
        pid_wired: 0x2011,
        pid_dongle: Some(0x2022),
        protocol: Protocol::Wireless,
        caps: WIRELESS_CAPS,
    },
    Model {
        name: "Model O Classic Wireless",
        vid: 0x3794,
        pid_wired: 0xA100,
        pid_dongle: Some(0xA101),
        protocol: Protocol::Wireless,
        caps: WIRELESS_CAPS,
    },
    Model {
        name: "Model D",
        vid: VID,
        pid_wired: 0x0033,
        pid_dongle: None,
        protocol: Protocol::Sinowealth,
        caps: SINO_CAPS,
    },
    Model {
        name: "Model O",
        vid: VID,
        pid_wired: 0x0036,
        pid_dongle: None,
        protocol: Protocol::Sinowealth,
        caps: SINO_CAPS,
    },
    Model {
        name: "Model I Wired",
        vid: 0x22D4,
        pid_wired: 0x1503,
        pid_dongle: None,
        protocol: Protocol::ModelI,
        caps: MODEL_I_CAPS,
    },
    Model {
        name: "Model I2 Wired",
        vid: 0x320F,
        pid_wired: 0x831A,
        pid_dongle: None,
        protocol: Protocol::ModelI2,
        caps: Caps { profiles: 3, dpi_max: 26000, readback: false, sleep: false, lighting: true, effects: &Effect::ALL, ..MODEL_I_CAPS },
    },
    Model {
        name: "Model I2 Wireless",
        vid: 0x093A,
        pid_wired: 0x821A,
        pid_dongle: Some(0x821D),
        protocol: Protocol::ModelI2Wireless,
        caps: Caps { profiles: 3, dpi_max: 26000, readback: false, sleep: false, lighting: true, effects: &Effect::ALL, ..MODEL_I_CAPS },
    },
];

/// The Model I only reports the profile it's running, so only that one is offered.
const MODEL_I_CAPS: Caps = Caps {
    profiles: 1,
    max_stages: 6,
    dpi_min: 100,
    dpi_max: 19000,
    dpi_step: 50,
    poll_rates: &POLL_RATES,
    global_performance: false,
    lod: true,
    lod_labels: ["1 mm", "2 mm"],
    motion_sync: false,
    debounce: Some((0, 16, 2)),
    sleep: true, // the LED sleep timer
    battery: false,
    readback: true,
    lighting: true,
    effects: &Effect::ALL,
};

const WIRELESS_CAPS: Caps = Caps {
    profiles: 3,
    max_stages: 4,
    dpi_min: 100,
    dpi_max: 19000,
    dpi_step: 50,
    poll_rates: &POLL_RATES,
    global_performance: true,
    lod: true,
    lod_labels: ["1 mm", "2 mm"],
    motion_sync: false,
    debounce: Some((0, 16, 2)),
    sleep: true,
    battery: true,
    readback: true, // probed when opened
    lighting: true,
    effects: &Effect::ALL,
};

const SINO_CAPS: Caps = Caps {
    profiles: 1,
    max_stages: 6,
    dpi_min: 100,
    dpi_max: 12000, // PMW3360; adjusted to the sensor the mouse reports
    dpi_step: 100,
    poll_rates: &POLL_RATES,
    global_performance: true,
    lod: true, // disabled if the config doesn't hold a lift-off value
    lod_labels: ["2 mm", "3 mm"],
    motion_sync: false,
    debounce: Some((4, 16, 2)), // disabled if the firmware doesn't answer
    sleep: false,
    battery: false,
    readback: true,
    lighting: true,
    effects: &lighting::SINO_EFFECTS,
};

/// Where settings are kept: `%APPDATA%\Inglorious`, or `~/.config/Inglorious` on Linux.
pub fn config_dir() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("Inglorious"))
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum Error {
    /// No supported mouse found.
    NotFound,
    /// Low-level HID failure (device unplugged, access denied, ...).
    Hid(String),
    /// Dongle is present but the mouse is off / asleep / out of range.
    MouseAsleep,
    /// Firmware rejected the command.
    Rejected(u8),
    /// Firmware (or this mouse) does not support this command.
    Unsupported,
    /// No valid reply after retries.
    Timeout(u8),
    /// Bad argument from the caller.
    Invalid(String),
    /// Could not persist fallback settings locally.
    Storage(String),
}

impl Error {
    /// True when the HID handle is unusable and the device must be reopened.
    pub fn is_disconnect(&self) -> bool {
        matches!(self, Error::NotFound | Error::Hid(_))
    }

    /// The mouse can't be talked to right now (asleep or unplugged). Reads that hit this
    /// must fail rather than fall back to made-up values.
    pub fn is_unreachable(&self) -> bool {
        self.is_disconnect() || matches!(self, Error::MouseAsleep)
    }
}

/// For reads that some firmware doesn't support: `Ok(None)` when the command isn't
/// available, but still an error when the mouse is asleep or gone.
fn optional<T>(r: Result<T>) -> Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.is_unreachable() => Err(e),
        Err(_) => Ok(None),
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound => write!(f, "No supported Glorious mouse found (is the dongle or cable plugged in?)"),
            Error::Hid(e) => write!(f, "HID error: {e}"),
            Error::MouseAsleep => write!(f, "Dongle found but the mouse isn't responding. Move or click it to wake it up"),
            Error::Rejected(s) => write!(f, "mouse rejected the command (status 0x{s:02X})"),
            Error::Unsupported => write!(f, "not supported by this mouse"),
            Error::Timeout(s) => write!(f, "no reply from mouse (last status 0x{s:02X})"),
            Error::Invalid(s) => write!(f, "{s}"),
            Error::Storage(s) => write!(f, "couldn't save settings locally: {s}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

fn hid_err(e: hidapi::HidError) -> Error {
    let msg = e.to_string();
    // hidraw nodes are root-only until the udev rule is in place.
    if cfg!(target_os = "linux") && msg.contains("Permission denied") {
        return Error::Hid(format!("{msg} (install packaging/70-inglorious.rules, then replug the mouse)"));
    }
    Error::Hid(msg)
}

// ---------------------------------------------------------------------------
// Data model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Wireless,
    Wired,
}

impl fmt::Display for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Link::Wireless => "Wireless",
            Link::Wired => "Wired",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage {
    pub dpi: u16,
    pub color: [u8; 3],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub stages: Vec<Stage>,
    /// 0-based index into `stages`.
    pub active: usize,
    /// Lift-off distance: 0 = low, 1 = high.
    pub lod: u8,
    pub motion_sync: bool,
    /// Polling rate in Hz, if the firmware reported it.
    pub polling: Option<u16>,
    /// Raw debounce block (6 bytes). Byte 0 is the click debounce in ms.
    pub debounce: [u8; 6],
}

impl Profile {
    pub fn active_dpi(&self) -> u16 {
        self.stages.get(self.active).map(|s| s.dpi).unwrap_or(0)
    }

    fn default_for(caps: &Caps) -> Profile {
        let dpis = [400u16, 800, 1600, 3200, 6400, 12800];
        let n = caps.max_stages.min(4);
        Profile {
            stages: (0..n).map(|i| Stage { dpi: dpis[i].min(caps.dpi_max), color: DEFAULT_COLORS[i] }).collect(),
            active: 1.min(n - 1),
            lod: 1,
            motion_sync: false,
            polling: Some(1000),
            debounce: [caps.debounce.map(|d| d.0).unwrap_or(0), 0, 0, 0, 0, 0],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    /// e.g. "Model D2 Pro".
    pub model: &'static str,
    pub caps: Caps,
    pub link: Link,
    /// USB (vendor, product) ID the mouse was found at.
    pub usb_id: (u16, u16),
    pub fw_mouse: String,
    pub fw_dongle: Option<String>,
    /// 1-based profile number currently active on the mouse.
    pub current_profile: u8,
    pub profiles: Vec<Profile>,
    /// Sleep timeout in seconds; `None` = never sleep (or no sleep setting).
    pub sleep_secs: Option<u16>,
    /// Lighting last written by Inglorious; `None` = no lighting setting.
    pub lighting: Option<Lighting>,
    pub battery: Option<Battery>,
}

fn poll_to_hid(hz: u16) -> Option<u8> {
    Some(match hz {
        125 => 8,
        250 => 4,
        500 => 2,
        1000 => 1,
        2000 => 32,
        4000 => 64,
        8000 => 128,
        _ => return None,
    })
}

fn hid_to_poll(v: u8) -> Option<u16> {
    Some(match v {
        8 => 125,
        4 => 250,
        2 => 500,
        1 => 1000,
        32 => 2000,
        64 => 4000,
        128 => 8000,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Sinowealth (wired Model D / O) config report layout
// ---------------------------------------------------------------------------

const SINO_ID_CONFIG: u8 = 0x04;
const SINO_ID_CMD: u8 = 0x05;
const SINO_CMD_FIRMWARE: u8 = 0x01;
const SINO_CMD_CONFIG: u8 = 0x11;
const SINO_CMD_DEBOUNCE: u8 = 0x1A;
const SINO_REPORT_LEN: usize = 520;
const SINO_CMD_LEN: usize = 6;
/// Bytes of the config that are actually used, when the OS doesn't tell us (Windows pads
/// the reply to the full report size). 131 on the Model O/D.
const SINO_CONFIG_USED: usize = 131;
const SINO_CONFIG_MIN: usize = 123;
const SINO_CONFIG_MAX: usize = 167;

// byte offsets inside the config report (byte 0 = report ID)
const SO_WRITE: usize = 3;
const SO_SENSOR: usize = 9;
/// low nibble: polling rate, high nibble: flags (0x80 = separate X/Y DPI)
const SO_RATE: usize = 10;
/// low nibble: number of enabled stages, high nibble: active stage (1-based)
const SO_STAGES: usize = 11;
/// bit set = slot disabled
const SO_DISABLED: usize = 12;
const SO_DPI: usize = 13;
const SO_COLOR: usize = 29;
const SO_LOD: usize = 129;
const SINO_SLOTS: usize = 8;
const SINO_XY: u8 = 0x80;

const SENSOR_PMW3360: u8 = 0x06;
const SENSOR_PMW3212: u8 = 0x08;
const SENSOR_PMW3327: u8 = 0x0E;
const SENSOR_PMW3389: u8 = 0x0F;

fn sino_known_sensor(s: u8) -> u8 {
    match s {
        SENSOR_PMW3360 | SENSOR_PMW3212 | SENSOR_PMW3327 | SENSOR_PMW3389 => s,
        _ => SENSOR_PMW3360, // what the Model O/D ship with
    }
}

fn sino_max_dpi(sensor: u8) -> u16 {
    match sino_known_sensor(sensor) {
        SENSOR_PMW3327 => 10200,
        SENSOR_PMW3212 => 7200,
        SENSOR_PMW3389 => 16000,
        _ => 12000,
    }
}

/// The PMW3360/3327 store (DPI / 100) - 1, the others DPI / 100.
fn sino_offset(sensor: u8) -> u16 {
    match sino_known_sensor(sensor) {
        SENSOR_PMW3360 | SENSOR_PMW3327 => 1,
        _ => 0,
    }
}

fn sino_raw_to_dpi(sensor: u8, raw: u8) -> u16 {
    (raw as u16 + sino_offset(sensor)) * 100
}

fn sino_dpi_to_raw(sensor: u8, dpi: u16) -> u8 {
    let dpi = dpi.clamp(100, sino_max_dpi(sensor));
    ((dpi + 50) / 100 - sino_offset(sensor)) as u8
}

fn sino_raw_to_poll(v: u8) -> Option<u16> {
    Some(match v {
        1 => 125,
        2 => 250,
        3 => 500,
        4 => 1000,
        _ => return None,
    })
}

fn sino_poll_to_raw(hz: u16) -> Option<u8> {
    Some(match hz {
        125 => 1,
        250 => 2,
        500 => 3,
        1000 => 4,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Remembered settings for mice that can't report them
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Remembered {
    profiles: Vec<Profile>,
    current: u8,
    sleep: Option<u16>,
    lighting: Lighting,
}

impl Remembered {
    fn new(caps: &Caps) -> Self {
        Remembered {
            profiles: (0..caps.profiles).map(|_| Profile::default_for(caps)).collect(),
            current: 1,
            sleep: Some(600),
            lighting: Lighting::default(),
        }
    }

    fn file(model: &Model) -> Option<PathBuf> {
        // Renamed after v0.5.0; keep reading the old file name.
        let name = if model.name == "Model I2 Wired" { "Model I 2" } else { model.name };
        let slug: String = name.to_ascii_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        Some(config_dir()?.join(format!("{slug}.txt")))
    }

    /// Simple line format; anything unreadable falls back to defaults.
    fn load(model: &Model) -> Self {
        let mut r = Remembered::new(&model.caps);
        let Some(text) = Remembered::file(model).and_then(|f| std::fs::read_to_string(f).ok()) else { return r };
        for line in text.lines() {
            let w: Vec<&str> = line.split_whitespace().collect();
            match w.as_slice() {
                ["current", v] => r.current = v.parse().unwrap_or(1).clamp(1, model.caps.profiles),
                ["lighting", e, c, speed, bright] => {
                    let c = u32::from_str_radix(c, 16).ok().filter(|c| *c <= 0xFFFFFF);
                    if let (Some(e), Some(c), Ok(speed), Ok(bright)) =
                        (e.parse::<u8>().ok().and_then(Effect::from_id), c, speed.parse::<u8>(), bright.parse::<u8>())
                    {
                        r.lighting = Lighting { effect: e, color: [(c >> 16) as u8, (c >> 8) as u8, c as u8], speed: speed.min(100), brightness: bright.min(100) };
                    }
                }
                ["sleep", "never"] => r.sleep = None,
                ["sleep", v] => r.sleep = v.parse::<u16>().ok().map(|v| v.clamp(60, 0xFFFE)),
                ["profile", n, active, lod, poll, debounce, stages @ ..] => {
                    let Some(p) = n.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|i| r.profiles.get_mut(i)) else {
                        continue;
                    };
                    let st: Vec<Stage> = stages
                        .iter()
                        .take(model.caps.max_stages)
                        .filter_map(|s| {
                            let (d, c) = s.split_once(':')?;
                            let c = u32::from_str_radix(c, 16).ok().filter(|c| *c <= 0xFFFFFF)?;
                            let dpi = d.parse::<u16>().ok()?
                                .clamp(model.caps.dpi_min, model.caps.dpi_max);
                            Some(Stage { dpi, color: [(c >> 16) as u8, (c >> 8) as u8, c as u8] })
                        })
                        .collect();
                    if st.is_empty() {
                        continue;
                    }
                    p.active = active.parse::<usize>().unwrap_or(0).min(st.len() - 1);
                    p.stages = st;
                    p.lod = lod.parse::<u8>().unwrap_or(1).min(1);
                    p.polling = poll.parse::<u16>().ok().filter(|v| model.caps.poll_rates.contains(v));
                    if let Some((lo, hi, _)) = model.caps.debounce {
                        p.debounce[0] = debounce.parse::<u8>().unwrap_or(lo).clamp(lo, hi);
                    }
                }
                _ => {}
            }
        }
        r
    }

    fn save(&self, model: &Model) -> Result<()> {
        let path = Remembered::file(model).ok_or_else(|| Error::Storage("cannot determine settings directory".into()))?;
        let mut s = format!("# Settings Inglorious last wrote to the {}\n", model.name);
        s += &format!("current {}\n", self.current);
        s += &match self.sleep {
            Some(v) => format!("sleep {v}\n"),
            None => "sleep never\n".into(),
        };
        let l = &self.lighting;
        s += &format!("lighting {} {:02x}{:02x}{:02x} {} {}\n", l.effect.id(), l.color[0], l.color[1], l.color[2], l.speed, l.brightness);
        for (i, p) in self.profiles.iter().enumerate() {
            let stages: Vec<String> = p
                .stages
                .iter()
                .map(|st| format!("{}:{:02x}{:02x}{:02x}", st.dpi, st.color[0], st.color[1], st.color[2]))
                .collect();
            s += &format!(
                "profile {} {} {} {} {} {}\n",
                i + 1,
                p.active,
                p.lod,
                p.polling.unwrap_or(1000),
                p.debounce[0],
                stages.join(" ")
            );
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| Error::Storage(e.to_string()))?;
        }
        // Write a temp file and swap it in, so a crash mid-write can't leave a half file.
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, s).map_err(|e| Error::Storage(e.to_string()))?;
        if let Err(e) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(Error::Storage(e.to_string()));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Device
// ---------------------------------------------------------------------------

enum Io {
    /// 65-byte report-0 protocol (`Pro` and `Wireless`).
    Packet(HidDevice),
    /// Sinowealth: the command and config reports may sit on different HID collections
    /// on Windows, so keep a handle to each (they can be the same index).
    Sino { devs: Vec<HidDevice>, cmd: usize, cfg: usize, size: usize },
}

pub struct Mouse {
    io: Io,
    pub link: Link,
    pub model: &'static Model,
    caps: Cell<Caps>,
    /// Print raw packets to stderr (set INGLORIOUS_DEBUG=1).
    debug: bool,
    /// `Wireless` only: settings remembered when the mouse can't report them.
    remembered: RefCell<Option<Remembered>>,
    /// `Wireless` only: whether reads work (None = not probed yet).
    readback: Cell<Option<bool>>,
    /// Model I family: USB release number of the opened device.
    release: Cell<u16>,
    /// USB (vendor, product) ID of the opened device.
    usb_id: Cell<(u16, u16)>,
}

/// One device path that matched a supported model.
struct Candidate {
    model: &'static Model,
    link: Link,
    path: std::ffi::CString,
    /// USB device release number (BCD), which is the firmware version on the Model I family.
    release: u16,
    usb_id: (u16, u16),
    /// Lower = try first.
    rank: u8,
}

impl Mouse {
    /// Find and open a supported mouse. Prefers a cable when both cable and dongle are present.
    pub fn open() -> Result<Self> {
        let api = HidApi::new().map_err(hid_err)?;
        let debug = std::env::var("INGLORIOUS_DEBUG").is_ok_and(|v| !matches!(v.trim(), "" | "0" | "false" | "off"));

        let mut cands: Vec<Candidate> = Vec::new();
        for d in api.device_list() {
            for model in MODELS {
                if d.vendor_id() != model.vid {
                    continue;
                }
                let link = if d.product_id() == model.pid_wired {
                    Link::Wired
                } else if Some(d.product_id()) == model.pid_dongle {
                    Link::Wireless
                } else {
                    continue;
                };
                let vendor_page = d.usage_page() >= 0xFF00;
                let rank = match model.protocol {
                    Protocol::Pro if d.usage_page() == USAGE_PAGE && d.usage() == USAGE => 0,
                    Protocol::Wireless if d.interface_number() == 2 => if vendor_page { 0 } else { 1 },
                    Protocol::Wireless if d.interface_number() == 1 && vendor_page => 2,
                    Protocol::Sinowealth if d.interface_number() == 1 => if vendor_page { 0 } else { 1 },
                    Protocol::ModelI if d.usage_page() == 0xFF01 && d.usage() == 2 => 0,
                    Protocol::ModelI2 if d.usage_page() == 0xFF01 && d.usage() == 1 => 0,
                    Protocol::ModelI2Wireless if d.usage_page() == 0xFF00 && d.usage() == 1 => 0,
                    _ => continue,
                };
                cands.push(Candidate { model, link, path: d.path().to_owned(), release: d.release_number(), usb_id: (d.vendor_id(), d.product_id()), rank });
            }
        }
        if cands.is_empty() {
            return Err(Error::NotFound);
        }

        // Group by (model, link): cable first, then the order of MODELS.
        let model_index = |m: &Model| MODELS.iter().position(|x| std::ptr::eq(x, m)).unwrap_or(usize::MAX);
        cands.sort_by_key(|c| (c.link != Link::Wired, model_index(c.model), c.rank));

        let mut last_err = Error::NotFound;
        let mut i = 0;
        while i < cands.len() {
            let (model, link) = (cands[i].model, cands[i].link);
            let group: Vec<&Candidate> = cands[i..]
                .iter()
                .take_while(|c| std::ptr::eq(c.model, model) && c.link == link)
                .collect();
            i += group.len();
            match Mouse::open_group(&api, model, link, &group, debug) {
                Ok(m) => {
                    m.usb_id.set(group[0].usb_id);
                    return Ok(m);
                }
                Err(e) => last_err = e,
            }
        }
        Err(last_err)
    }

    fn new(io: Io, model: &'static Model, link: Link, debug: bool) -> Mouse {
        Mouse {
            io,
            link,
            model,
            caps: Cell::new(model.caps),
            debug,
            remembered: RefCell::new(None),
            readback: Cell::new(None),
            release: Cell::new(0),
            usb_id: Cell::new((0, 0)),
        }
    }

    fn open_group(api: &HidApi, model: &'static Model, link: Link, group: &[&Candidate], debug: bool) -> Result<Mouse> {
        match model.protocol {
            Protocol::Pro => {
                let mut last = Error::NotFound;
                for c in group {
                    match api.open_path(&c.path) {
                        Ok(dev) => return Ok(Mouse::new(Io::Packet(dev), model, link, debug)),
                        Err(e) => last = hid_err(e),
                    }
                }
                Err(last)
            }
            Protocol::Wireless => {
                // The dongle answers firmware queries even while the mouse sleeps.
                let dest = if link == Link::Wireless { DEST_DONGLE } else { DEST_MOUSE };
                let mut last = Error::NotFound;
                let mut fallback: Option<Mouse> = None;
                for c in group {
                    let dev = match api.open_path(&c.path) {
                        Ok(d) => d,
                        Err(e) => {
                            last = hid_err(e);
                            continue;
                        }
                    };
                    let m = Mouse::new(Io::Packet(dev), model, link, debug);
                    match m.transact(dest, 0, 0x81, 3, &[]) {
                        Ok(_) | Err(Error::MouseAsleep) => {
                            *m.remembered.borrow_mut() = Some(Remembered::load(model));
                            return Ok(m);
                        }
                        Err(e @ (Error::Unsupported | Error::Timeout(_))) => {
                            if fallback.is_none() {
                                fallback = Some(m);
                            }
                            last = e;
                        }
                        Err(e) => last = e,
                    }
                }
                if let Some(m) = fallback {
                    *m.remembered.borrow_mut() = Some(Remembered::load(model));
                    return Ok(m);
                }
                Err(last)
            }
            Protocol::Sinowealth => Mouse::open_sino(api, model, link, group, debug),
            Protocol::ModelI | Protocol::ModelI2 | Protocol::ModelI2Wireless => Mouse::open_whole_profile(api, model, link, group, debug),
        }
    }

    fn open_sino(api: &HidApi, model: &'static Model, link: Link, group: &[&Candidate], debug: bool) -> Result<Mouse> {
        let devs: Vec<HidDevice> = group.iter().filter_map(|c| api.open_path(&c.path).ok()).collect();
        if devs.is_empty() {
            return Err(Error::Hid("couldn't open the mouse's configuration interface".into()));
        }
        // Which collection takes commands (report 5)?
        let mut why = Vec::new();
        let cmd = (0..devs.len())
            .find(|&i| match sino_query(&devs[i], SINO_CMD_FIRMWARE, 0, debug) {
                Ok(_) => true,
                Err(e) => {
                    why.push(format!("{}: {e}", group[i].path.to_string_lossy()));
                    false
                }
            })
            .ok_or_else(|| Error::Hid(format!("mouse didn't answer the firmware query ({} interfaces tried: {})", devs.len(), why.join("; "))))?;
        // ...and which one returns the config (report 4)?
        let mut found = None;
        for i in std::iter::once(cmd).chain((0..devs.len()).filter(|&i| i != cmd)) {
            if sino_send(&devs[cmd], SINO_CMD_CONFIG, 0, debug).is_err() {
                break;
            }
            if let Ok(n) = sino_get_config(&devs[i], debug).map(|(_, n)| n) {
                found = Some((i, n));
                break;
            }
        }
        let (cfg, n) = found.ok_or_else(|| Error::Hid("couldn't read the mouse's configuration".into()))?;
        // Linux reports the real size; Windows pads to the full report.
        let size = if (SINO_CONFIG_MIN..=SINO_CONFIG_MAX).contains(&n) { n } else { SINO_CONFIG_USED };
        let m = Mouse::new(Io::Sino { devs, cmd, cfg, size }, model, link, debug);

        // Fine-tune what this particular mouse supports.
        let raw = m.sino_read_config()?;
        let mut caps = m.caps.get();
        caps.dpi_max = sino_max_dpi(raw[SO_SENSOR]);
        caps.lod = matches!(raw[SO_LOD], 1 | 2);
        caps.lighting = lighting::sino_has_lighting(&raw, size);
        if m.sino_debounce().is_err() {
            caps.debounce = None;
        }
        m.caps.set(caps);
        Ok(m)
    }

    /// What this mouse supports.
    pub fn caps(&self) -> Caps {
        self.caps.get()
    }

    fn packet(&self) -> Result<&HidDevice> {
        match &self.io {
            Io::Packet(d) => Ok(d),
            Io::Sino { .. } => Err(Error::Unsupported),
        }
    }

    /// Send one 65-byte command and wait for its reply. Returns the reply payload.
    /// Not available on the wired Model D/O, which use a different protocol.
    pub fn transact(&self, dest: u8, cat: u8, cmd: u8, len: u8, data: &[u8]) -> Result<Vec<u8>> {
        let dev = self.packet()?;
        if data.len() > REPORT_LEN - 7 {
            return Err(Error::Invalid("payload too long".into()));
        }
        let mut out = [0u8; REPORT_LEN];
        out[3] = dest;
        out[4] = len;
        out[5] = cat;
        out[6] = cmd;
        out[7..7 + data.len()].copy_from_slice(data);
        if self.debug {
            eprintln!(">> {}", hex(&out[..7 + data.len().max(1)]));
        }

        let mut last = 0u8;
        for _attempt in 0..4 {
            dev.send_feature_report(&out).map_err(hid_err)?;
            sleep(Duration::from_millis(12));
            for _poll in 0..20 {
                let mut inb = [0u8; REPORT_LEN];
                let n = dev.get_feature_report(&mut inb).map_err(hid_err)?;
                if n < 8 {
                    sleep(Duration::from_millis(10));
                    continue;
                }
                last = inb[1];
                let echo = inb[3] == dest && inb[5] == cat && inb[6] == cmd;
                if self.debug {
                    eprintln!("<< {}", hex(&inb[..(8 + inb[4] as usize).min(REPORT_LEN)]));
                }
                match last {
                    ST_OK if echo => {
                        let l = (inb[4] as usize).min(REPORT_LEN - 7);
                        return Ok(inb[7..7 + l].to_vec());
                    }
                    ST_UNSUPPORTED if echo => return Err(Error::Unsupported),
                    ST_FAIL => break, // resend
                    ST_NO_MOUSE => sleep(Duration::from_millis(25)),
                    // busy, or a stale reply to a previous command
                    _ => sleep(Duration::from_millis(10)),
                }
            }
            // every command is idempotent, so resending is safe
            sleep(Duration::from_millis(40));
        }
        Err(match last {
            ST_NO_MOUSE => Error::MouseAsleep,
            ST_FAIL => Error::Rejected(last),
            s => Error::Timeout(s),
        })
    }

    fn mouse(&self, cat: u8, cmd: u8, len: u8, data: &[u8]) -> Result<Vec<u8>> {
        self.transact(DEST_MOUSE, cat, cmd, len, data)
    }

    /// A write on the first-gen Model O Wireless. Its tools never wait for an
    /// acknowledgement, so a missing echo isn't treated as a failure.
    fn wl_write(&self, cat: u8, cmd: u8, len: u8, data: &[u8]) -> Result<()> {
        match self.mouse(cat, cmd, len, data) {
            Ok(_) => Ok(()),
            Err(Error::Timeout(status)) => {
                if self.debug {
                    eprintln!("Wireless write {cat:#04x}/{cmd:#04x} has no acknowledgement (last status {status:#04x}); treating as sent");
                }
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Update the remembered settings of a `Wireless` mouse and save them.
    fn remember(&self, f: impl FnOnce(&mut Remembered)) -> Result<()> {
        let mut r = self.remembered.borrow_mut();
        if let Some(r) = r.as_mut() {
            f(r);
            r.save(self.model)?;
        }
        Ok(())
    }

    fn remembered(&self) -> Remembered {
        self.remembered.borrow().clone().unwrap_or_else(|| Remembered::new(&self.model.caps))
    }

    fn need(v: &[u8], n: usize) -> Result<()> {
        if v.len() < n {
            Err(Error::Timeout(ST_OK))
        } else {
            Ok(())
        }
    }

    fn check_profile(&self, p: u8) -> Result<()> {
        let n = self.caps().profiles;
        if (1..=n).contains(&p) {
            Ok(())
        } else if n == 1 {
            Err(Error::Invalid(format!("the {} has a single profile", self.model.name)))
        } else {
            Err(Error::Invalid(format!("profile must be 1..={n}")))
        }
    }

    fn check_stages(&self, stages: &[Stage]) -> Result<()> {
        let max = self.caps().max_stages;
        if stages.is_empty() || stages.len() > max {
            return Err(Error::Invalid(format!("need 1..={max} DPI stages")));
        }
        Ok(())
    }

    // ---- Sinowealth helpers ------------------------------------------------

    fn sino(&self) -> Result<(&HidDevice, &HidDevice, usize)> {
        match &self.io {
            Io::Sino { devs, cmd, cfg, size } => Ok((&devs[*cmd], &devs[*cfg], *size)),
            Io::Packet(_) => Err(Error::Unsupported),
        }
    }

    fn sino_read_config(&self) -> Result<Vec<u8>> {
        let (cmd, cfg, _) = self.sino()?;
        sino_send(cmd, SINO_CMD_CONFIG, 0, self.debug)?;
        sino_get_config(cfg, self.debug).map(|(b, _)| b)
    }

    fn sino_write_config(&self, mut raw: Vec<u8>) -> Result<()> {
        let (_, cfg, size) = self.sino()?;
        raw.resize(SINO_REPORT_LEN, 0);
        raw[0] = SINO_ID_CONFIG;
        raw[1] = SINO_CMD_CONFIG;
        raw[SO_WRITE] = (size - 8) as u8;
        if self.debug {
            eprintln!(">> {}", hex(&raw[..size]));
        }
        cfg.send_feature_report(&raw).map_err(hid_err)?;
        sleep(Duration::from_millis(30));
        Ok(())
    }

    /// Read-modify-write the config report.
    fn sino_edit(&self, f: impl FnOnce(&mut Vec<u8>) -> Result<()>) -> Result<()> {
        let mut raw = self.sino_read_config()?;
        f(&mut raw)?;
        self.sino_write_config(raw)
    }

    fn sino_debounce(&self) -> Result<u8> {
        let (cmd, _, _) = self.sino()?;
        let r = sino_query(cmd, SINO_CMD_DEBOUNCE, 0, self.debug)?;
        Ok(r[2].saturating_mul(2))
    }

    /// DPI stages from a raw config (no extra HID traffic).
    fn sino_stages(&self, raw: &[u8]) -> Vec<Stage> {
        let sensor = raw[SO_SENSOR];
        let xy = raw[SO_RATE] & SINO_XY != 0;
        let disabled = raw[SO_DISABLED];
        let mut stages = Vec::new();
        for slot in 0..SINO_SLOTS {
            if disabled & (1 << slot) != 0 || stages.len() >= self.caps().max_stages {
                continue;
            }
            let v = if xy { raw[SO_DPI + slot * 2] } else { raw[SO_DPI + slot] };
            let c = SO_COLOR + slot * 3;
            stages.push(Stage { dpi: sino_raw_to_dpi(sensor, v), color: [raw[c], raw[c + 1], raw[c + 2]] });
        }
        if stages.is_empty() {
            stages.push(Stage { dpi: 800, color: DEFAULT_COLORS[0] });
        }
        stages
    }

    fn sino_profile(&self, raw: &[u8]) -> Profile {
        let stages = self.sino_stages(raw);
        let active = ((raw[SO_STAGES] >> 4) as usize).max(1) - 1;
        Profile {
            active: active.min(stages.len() - 1),
            stages,
            lod: if raw[SO_LOD] == 2 { 1 } else { 0 },
            motion_sync: false,
            polling: sino_raw_to_poll(raw[SO_RATE] & 0x0F),
            debounce: [self.sino_debounce().unwrap_or(0), 0, 0, 0, 0, 0],
        }
    }

    /// Write stages, colours and active stage into a raw config.
    fn sino_put_stages(raw: &mut [u8], stages: &[Stage], active: usize) {
        let sensor = raw[SO_SENSOR];
        let n = stages.len().min(SINO_SLOTS);
        raw[SO_RATE] &= !SINO_XY; // same DPI on both axes
        for (i, s) in stages.iter().take(n).enumerate() {
            raw[SO_DPI + i] = sino_dpi_to_raw(sensor, s.dpi);
            raw[SO_COLOR + i * 3..SO_COLOR + i * 3 + 3].copy_from_slice(&s.color);
        }
        raw[SO_DISABLED] = !((1u16 << n) - 1) as u8;
        raw[SO_STAGES] = n as u8 | ((active.min(n - 1) as u8 + 1) << 4);
    }

    // ---- reads -----------------------------------------------------------

    fn fw_version(&self, dest: u8) -> Result<String> {
        let r = self.transact(dest, 0, 0x81, 3, &[])?;
        if r.len() >= 4 && r[..4].iter().any(|&b| b != 0) {
            return Ok(format!("{}.{}.{}.{}", r[0], r[1], r[2], r[3]));
        }
        if r.len() == 3 && r.iter().any(|&b| b != 0) {
            return Ok(format!("{}.{}.{}", r[0], r[1], r[2]));
        }
        if r.len() >= 3 && self.model.protocol == Protocol::Wireless {
            return Ok("?".into());
        }
        Self::need(&r, 4)?;
        Ok(format!("{}.{}.{}.{}", r[0], r[1], r[2], r[3]))
    }

    pub fn firmware_mouse(&self) -> Result<String> {
        match self.model.protocol {
            Protocol::Sinowealth => {
                let (cmd, _, _) = self.sino()?;
                let r = sino_query(cmd, SINO_CMD_FIRMWARE, 0, self.debug)?;
                Ok(r[2..6].iter().filter(|b| b.is_ascii_graphic()).map(|&b| b as char).collect())
            }
            // Glorious CORE reads these from the USB release number. On the dongle that number
            // belongs to the dongle, not the mouse.
            Protocol::ModelI | Protocol::ModelI2 | Protocol::ModelI2Wireless if self.link == Link::Wireless => Ok("not reported".into()),
            Protocol::ModelI | Protocol::ModelI2 | Protocol::ModelI2Wireless => Ok(self.release_text()),
            _ => self.fw_version(DEST_MOUSE),
        }
    }

    /// `0x0108` -> "1.08".
    fn release_text(&self) -> String {
        let v = self.release.get();
        if v == 0 {
            return "not reported".into();
        }
        format!("{:X}.{:02X}", v >> 8, v & 0xFF)
    }

    pub fn firmware_dongle(&self) -> Result<Option<String>> {
        if self.link == Link::Wireless && self.model.protocol.whole_profile() {
            Ok(Some(self.release_text()))
        } else if self.link == Link::Wireless {
            self.fw_version(DEST_DONGLE).map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn battery(&self) -> Result<Battery> {
        if !self.caps().battery {
            return Err(Error::Unsupported);
        }
        let r = self.mouse(0, 0x83, 2, &[])?;
        Self::need(&r, 2)?;
        Ok(Battery {
            percent: r[1].clamp(1, 100),
            charging: r[0] == 1,
        })
    }

    /// 1-based number of the profile currently active on the mouse.
    pub fn current_profile(&self) -> Result<u8> {
        let n = self.caps().profiles;
        match self.model.protocol {
            Protocol::Sinowealth | Protocol::ModelI => Ok(1),
            Protocol::ModelI2 | Protocol::ModelI2Wireless => Ok(self.remembered().current),
            Protocol::Pro => {
                let r = self.mouse(0, 0x85, 1, &[])?;
                Self::need(&r, 1)?;
                Ok(r[0].clamp(1, n))
            }
            Protocol::Wireless => match self.mouse(0, 0x85, 1, &[]) {
                Ok(r) if !r.is_empty() && (1..=n).contains(&r[0]) => Ok(r[0]),
                Err(Error::MouseAsleep) => Err(Error::MouseAsleep),
                _ => Ok(self.remembered().current),
            },
        }
    }

    pub fn sleep_secs(&self) -> Result<Option<u16>> {
        let read = || -> Result<Option<u16>> {
            let r = self.mouse(0, 0x87, 2, &[])?;
            Self::need(&r, 2)?;
            let v = u16::from_be_bytes([r[0], r[1]]);
            Ok(if v == 0xFFFF { None } else { Some(v) })
        };
        match self.model.protocol {
            Protocol::ModelI => self.model_i_sleep(),
            Protocol::Sinowealth | Protocol::ModelI2 | Protocol::ModelI2Wireless => Ok(None),
            Protocol::Pro => read(),
            Protocol::Wireless => match read() {
                Err(Error::MouseAsleep) => Err(Error::MouseAsleep),
                Err(_) => Ok(self.remembered().sleep),
                ok => ok,
            },
        }
    }

    pub fn read_profile(&self, p: u8) -> Result<Profile> {
        self.check_profile(p)?;
        match self.model.protocol {
            Protocol::Pro => self.read_profile_pro(p),
            Protocol::Sinowealth => Ok(self.sino_profile(&self.sino_read_config()?)),
            Protocol::Wireless => self.read_profile_wireless(p),
            Protocol::ModelI | Protocol::ModelI2 | Protocol::ModelI2Wireless => self.read_whole_profile(p),
        }
    }

    fn read_profile_wireless(&self, p: u8) -> Result<Profile> {
        let mem = self.remembered();
        let saved = mem.profiles[p as usize - 1].clone();
        if self.readback.get() == Some(false) {
            return Ok(saved);
        }
        match self.read_profile_pro(p) {
            Ok(mut prof) => {
                self.readback.set(Some(true));
                // Polling rate and lift-off are global on this mouse and have no read command.
                prof.polling = saved.polling;
                prof.lod = saved.lod;
                prof.stages.truncate(self.caps().max_stages);
                Ok(prof)
            }
            Err(Error::MouseAsleep) => Err(Error::MouseAsleep),
            Err(e) if e.is_disconnect() => Err(e),
            Err(_) => {
                self.readback.set(Some(false));
                let mut caps = self.caps();
                caps.readback = false;
                self.caps.set(caps);
                Ok(saved)
            }
        }
    }

    fn read_profile_pro(&self, p: u8) -> Result<Profile> {
        let max = self.caps().max_stages;
        // DPI stages: [p, count, (x_hi, x_lo, y_hi, y_lo) * count]
        let r = self.mouse(1, 0x81, 2 + 4 * max as u8, &[p])?;
        Self::need(&r, 2)?;
        let count = (r[1] as usize).clamp(1, max);
        let mut stages: Vec<Stage> = DEFAULT_COLORS
            .iter()
            .take(count)
            .enumerate()
            .map(|(i, &color)| {
                let o = 2 + i * 4;
                let dpi = if r.len() >= o + 2 { u16::from_be_bytes([r[o], r[o + 1]]) } else { 800 };
                Stage { dpi, color }
            })
            .collect();

        // Stage colours: [p, (r,g,b) * 6]
        if let Some(c) = optional(self.mouse(2, 0x81, 1 + 3 * MAX_STAGES as u8, &[p]))? {
            for (i, s) in stages.iter_mut().enumerate() {
                let o = 1 + i * 3;
                if c.len() >= o + 3 {
                    s.color = [c[o], c[o + 1], c[o + 2]];
                }
            }
        }

        let a = self.mouse(1, 0x82, 2, &[p])?;
        Self::need(&a, 2)?;
        let active = (a[1].max(1) as usize - 1).min(count - 1);

        // Optional reads: missing on some firmware, but a sleeping mouse is still an error.
        let byte1 = |v: Option<Vec<u8>>| v.and_then(|v| v.get(1).copied());
        let lod = byte1(optional(self.mouse(1, 0x8B, 2, &[p]))?).unwrap_or(1);
        let motion_sync = byte1(optional(self.mouse(1, 0x89, 2, &[p]))?) == Some(1);
        let polling = byte1(optional(self.mouse(1, 0x80, 1, &[p]))?).and_then(hid_to_poll);
        let mut debounce = [0u8; 6];
        if let Some(d) = optional(self.mouse(0, 0x88, 7, &[p]))? {
            for (i, b) in debounce.iter_mut().enumerate() {
                *b = d.get(1 + i).copied().unwrap_or(0);
            }
        }

        Ok(Profile { stages, active, lod, motion_sync, polling, debounce })
    }

    pub fn snapshot(&self) -> Result<Snapshot> {
        let fw_mouse = match self.firmware_mouse() {
            // A sleeping or non-echoing first-gen wireless mouse can still be shown from memory.
            Err(Error::MouseAsleep | Error::Unsupported | Error::Timeout(_)) if self.model.protocol == Protocol::Wireless => "?".into(),
            r => r?,
        };
        let fw_dongle = self.firmware_dongle().ok().flatten();
        let current_profile = self.current_profile()?;
        let mut profiles = Vec::new();
        for p in 1..=self.caps().profiles {
            profiles.push(self.read_profile(p)?);
        }
        let mut caps = self.caps();
        // If the sleep timeout can't be read, hide the setting rather than invent a value.
        let sleep_secs = if caps.sleep {
            match optional(self.sleep_secs())? {
                Some(v) => v,
                None => {
                    caps.sleep = false;
                    None
                }
            }
        } else {
            None
        };
        Ok(Snapshot {
            model: self.model.name,
            caps,
            link: self.link,
            usb_id: self.usb_id.get(),
            fw_mouse,
            fw_dongle,
            current_profile,
            profiles,
            sleep_secs,
            lighting: self.lighting(),
            battery: self.battery().ok(),
        })
    }

    // ---- writes ----------------------------------------------------------

    pub fn set_dpi_stages(&self, p: u8, stages: &[Stage]) -> Result<()> {
        self.check_profile(p)?;
        self.check_stages(stages)?;
        let caps = self.caps();
        // Round to the sensor's step (e.g. 50 on the Model O Wireless) so what we send and
        // remember is what the mouse will actually use.
        let step = caps.dpi_step.max(1) as u32;
        let dpis: Vec<u16> = stages
            .iter()
            .map(|s| (((s.dpi as u32 + step / 2) / step * step) as u16).clamp(caps.dpi_min, caps.dpi_max))
            .collect();
        match self.model.protocol {
            Protocol::ModelI | Protocol::ModelI2 | Protocol::ModelI2Wireless => self.edit_profile(p, |x| {
                x.stages = stages.iter().zip(&dpis).map(|(s, d)| Stage { dpi: *d, color: s.color }).collect();
                x.active = x.active.min(stages.len() - 1);
            }),
            Protocol::Sinowealth => self.sino_edit(|raw| {
                let active = ((raw[SO_STAGES] >> 4) as usize).max(1) - 1;
                let mut st = self.sino_stages(raw);
                st.resize(stages.len(), Stage { dpi: 800, color: [255, 255, 255] });
                for (s, d) in st.iter_mut().zip(&dpis) {
                    s.dpi = *d;
                }
                Mouse::sino_put_stages(raw, &st, active);
                Ok(())
            }),
            Protocol::Pro | Protocol::Wireless => {
                let mut data = vec![p, stages.len() as u8];
                for v in &dpis {
                    let v = v.to_be_bytes();
                    data.extend_from_slice(&[v[0], v[1], v[0], v[1]]); // X then Y
                }
                if self.model.protocol == Protocol::Pro {
                    return self.mouse(1, 0x01, (stages.len() * 4 + 2) as u8, &data).map(drop);
                }
                // The Model O Wireless always uses the 4-stage length.
                self.wl_write(1, 0x01, 0x12, &data)?;
                self.remember(|r| {
                    let prof = &mut r.profiles[p as usize - 1];
                    prof.stages = stages.iter().zip(&dpis).map(|(s, d)| Stage { dpi: *d, color: s.color }).collect();
                    prof.active = prof.active.min(stages.len() - 1);
                })?;
                Ok(())
            }
        }
    }

    pub fn set_stage_colors(&self, p: u8, stages: &[Stage]) -> Result<()> {
        self.check_profile(p)?;
        if self.model.protocol == Protocol::Sinowealth {
            return self.sino_edit(|raw| {
                for (i, s) in stages.iter().take(SINO_SLOTS).enumerate() {
                    raw[SO_COLOR + i * 3..SO_COLOR + i * 3 + 3].copy_from_slice(&s.color);
                }
                Ok(())
            });
        }
        if self.model.protocol.whole_profile() {
            return self.edit_profile(p, |x| x.stages.iter_mut().zip(stages).for_each(|(s, n)| s.color = n.color));
        }
        let mut data = vec![0u8; 1 + 3 * MAX_STAGES];
        data[0] = p;
        for (i, s) in stages.iter().take(MAX_STAGES).enumerate() {
            data[1 + i * 3..4 + i * 3].copy_from_slice(&s.color);
        }
        if self.model.protocol == Protocol::Pro {
            return self.mouse(2, 0x01, data.len() as u8, &data).map(drop);
        }
        self.wl_write(2, 0x01, data.len() as u8, &data)?;
        self.remember(|r| {
            for (s, n) in r.profiles[p as usize - 1].stages.iter_mut().zip(stages) {
                s.color = n.color;
            }
        })?;
        Ok(())
    }

    /// `index` is 0-based.
    pub fn set_active_stage(&self, p: u8, index: usize) -> Result<()> {
        self.check_profile(p)?;
        if index >= self.caps().max_stages {
            return Err(Error::Invalid("stage out of range".into()));
        }
        match self.model.protocol {
            Protocol::ModelI | Protocol::ModelI2 | Protocol::ModelI2Wireless => self.edit_profile(p, |x| x.active = index),
            Protocol::Sinowealth => self.sino_edit(|raw| {
                let n = (raw[SO_STAGES] & 0x0F).max(1) as usize;
                if index >= n {
                    return Err(Error::Invalid("stage out of range".into()));
                }
                raw[SO_STAGES] = (raw[SO_STAGES] & 0x0F) | ((index as u8 + 1) << 4);
                Ok(())
            }),
            Protocol::Pro => self.mouse(1, 0x02, 2, &[p, index as u8 + 1]).map(drop),
            Protocol::Wireless => {
                self.wl_write(1, 0x02, 2, &[p, index as u8 + 1])?;
                self.remember(|r| {
                    let prof = &mut r.profiles[p as usize - 1];
                    prof.active = index.min(prof.stages.len().max(1) - 1);
                })?;
                Ok(())
            }
        }
    }

    /// On mice with `global_performance` the rate applies to every profile and `p` is ignored.
    pub fn set_polling(&self, p: u8, hz: u16) -> Result<()> {
        self.check_profile(p)?;
        let caps = self.caps();
        if !caps.poll_rates.contains(&hz) {
            return Err(Error::Invalid(format!("polling rate must be one of {:?}", caps.poll_rates)));
        }
        match self.model.protocol {
            Protocol::ModelI | Protocol::ModelI2 | Protocol::ModelI2Wireless => self.edit_profile(p, |x| x.polling = Some(hz)),
            Protocol::Sinowealth => self.sino_edit(|raw| {
                let v = sino_poll_to_raw(hz).ok_or(Error::Unsupported)?;
                raw[SO_RATE] = (raw[SO_RATE] & 0xF0) | v;
                Ok(())
            }),
            Protocol::Pro => {
                let v = poll_to_hid(hz).ok_or(Error::Unsupported)?;
                // [profile, wired rate, wireless rate]
                self.mouse(1, 0x0A, 3, &[p, v, v]).map(drop)
            }
            Protocol::Wireless => {
                let v = poll_to_hid(hz).ok_or(Error::Unsupported)?;
                self.wl_write(1, 0x00, 1, &[v])?;
                self.remember(|r| r.profiles.iter_mut().for_each(|x| x.polling = Some(hz)))?;
                Ok(())
            }
        }
    }

    /// `lod`: 0 = low, 1 = high. Global on mice with `global_performance`.
    pub fn set_lod(&self, p: u8, lod: u8) -> Result<()> {
        self.check_profile(p)?;
        if !self.caps().lod {
            return Err(Error::Unsupported);
        }
        let lod = lod.min(1);
        match self.model.protocol {
            Protocol::ModelI | Protocol::ModelI2 | Protocol::ModelI2Wireless => self.edit_profile(p, |x| x.lod = lod),
            Protocol::Sinowealth => self.sino_edit(|raw| {
                raw[SO_LOD] = lod + 1; // 1 = 2 mm, 2 = 3 mm
                Ok(())
            }),
            Protocol::Pro => self.mouse(1, 0x0B, 2, &[p, lod]).map(drop),
            Protocol::Wireless => {
                self.wl_write(1, 0x07, 1, &[lod])?; // 0 = 1 mm, 1 = 2 mm
                self.remember(|r| r.profiles.iter_mut().for_each(|x| x.lod = lod))?;
                Ok(())
            }
        }
    }

    pub fn set_motion_sync(&self, p: u8, on: bool) -> Result<()> {
        self.check_profile(p)?;
        if !self.caps().motion_sync {
            return Err(Error::Unsupported);
        }
        self.mouse(1, 0x09, 2, &[p, on as u8]).map(drop)
    }

    /// Click debounce in ms, written the same way the mouse's own software does.
    pub fn set_debounce(&self, p: u8, ms: u8) -> Result<()> {
        self.check_profile(p)?;
        let (lo, hi, _) = self.caps().debounce.ok_or(Error::Unsupported)?;
        if !(lo..=hi).contains(&ms) {
            return Err(Error::Invalid(format!("debounce must be {lo}..={hi} ms")));
        }
        match self.model.protocol {
            Protocol::ModelI | Protocol::ModelI2 | Protocol::ModelI2Wireless => self.edit_profile(p, |x| x.debounce[0] = ms),
            Protocol::Sinowealth => {
                let (cmd, _, _) = self.sino()?;
                sino_send(cmd, SINO_CMD_DEBOUNCE, ms / 2, self.debug)
            }
            Protocol::Pro => self.mouse(0, 0x08, 7, &[p, ms, 0, 0, 0, 0, 0]).map(drop),
            Protocol::Wireless => {
                self.wl_write(0, 0x08, 1, &[p, ms])?;
                self.remember(|r| r.profiles[p as usize - 1].debounce[0] = ms)?;
                Ok(())
            }
        }
    }

    /// Switch the mouse to profile `p` (1-based).
    pub fn set_profile(&self, p: u8) -> Result<()> {
        self.check_profile(p)?;
        match self.model.protocol {
            Protocol::Sinowealth | Protocol::ModelI => Ok(()),
            Protocol::ModelI2 | Protocol::ModelI2Wireless => self.i2_set_profile(p),
            Protocol::Pro => self.mouse(0, 0x05, 1, &[p]).map(drop),
            Protocol::Wireless => {
                self.wl_write(0, 0x05, 1, &[p])?;
                self.remember(|r| r.current = p)?;
                Ok(())
            }
        }
    }

    /// Sleep timeout in seconds, `None` = never.
    pub fn set_sleep(&self, secs: Option<u16>) -> Result<()> {
        if !self.caps().sleep {
            return Err(Error::Unsupported);
        }
        if self.model.protocol == Protocol::ModelI {
            return self.model_i_set_sleep(secs);
        }
        let v = secs.map(|s| s.clamp(60, 0xFFFE)).unwrap_or(0xFFFF).to_be_bytes();
        if self.model.protocol == Protocol::Pro {
            return self.mouse(0, 0x07, 2, &v).map(drop);
        }
        self.wl_write(0, 0x07, 2, &v)?;
        self.remember(|r| r.sleep = secs.map(|s| s.clamp(60, 0xFFFE)))?;
        Ok(())
    }

    /// Write only what differs between `old` and `new` for profile `p`.
    pub fn apply_profile(&self, p: u8, old: &Profile, new: &Profile) -> Result<()> {
        self.check_profile(p)?;
        self.check_stages(&new.stages)?;
        let caps = self.caps();

        if self.model.protocol.whole_profile() {
            return if new == old { Ok(()) } else { self.edit_profile(p, |x| *x = new.clone()) };
        }

        if self.model.protocol == Protocol::Sinowealth {
            // Everything except debounce lives in one report: write it once.
            if new.stages != old.stages || new.active != old.active || new.polling != old.polling || new.lod != old.lod {
                self.sino_edit(|raw| {
                    Mouse::sino_put_stages(raw, &new.stages, new.active);
                    if let Some(v) = new.polling.and_then(sino_poll_to_raw) {
                        raw[SO_RATE] = (raw[SO_RATE] & 0xF0) | v;
                    }
                    if caps.lod {
                        raw[SO_LOD] = new.lod.min(1) + 1;
                    }
                    Ok(())
                })?;
            }
            if caps.debounce.is_some() && old.debounce[0] != new.debounce[0] {
                self.set_debounce(p, new.debounce[0])?;
            }
            return Ok(());
        }

        let dpis_changed = old.stages.len() != new.stages.len()
            || old.stages.iter().zip(&new.stages).any(|(a, b)| a.dpi != b.dpi);
        let colors_changed = old.stages.len() != new.stages.len()
            || old.stages.iter().zip(&new.stages).any(|(a, b)| a.color != b.color);

        if dpis_changed {
            self.set_dpi_stages(p, &new.stages)?;
        }
        if colors_changed {
            self.set_stage_colors(p, &new.stages)?;
        }
        if dpis_changed || old.active != new.active {
            self.set_active_stage(p, new.active.min(new.stages.len() - 1))?;
        }
        if old.polling != new.polling {
            if let Some(hz) = new.polling {
                self.set_polling(p, hz)?;
            }
        }
        if caps.lod && old.lod != new.lod {
            self.set_lod(p, new.lod)?;
        }
        if caps.motion_sync && old.motion_sync != new.motion_sync {
            self.set_motion_sync(p, new.motion_sync)?;
        }
        if caps.debounce.is_some() && old.debounce[0] != new.debounce[0] {
            self.set_debounce(p, new.debounce[0])?;
        }
        Ok(())
    }
}

// ---- Sinowealth report I/O (free functions so they work before a Mouse exists) ----

fn sino_send(dev: &HidDevice, cmd: u8, arg: u8, debug: bool) -> Result<()> {
    let out = [SINO_ID_CMD, cmd, arg, 0, 0, 0];
    if debug {
        eprintln!(">> {}", hex(&out));
    }
    dev.send_feature_report(&out).map_err(hid_err)?;
    Ok(())
}

/// Send a command and read its 6-byte reply (report 5).
fn sino_query(dev: &HidDevice, cmd: u8, arg: u8, debug: bool) -> Result<[u8; SINO_CMD_LEN]> {
    sino_send(dev, cmd, arg, debug)?;
    // The buffer must match the collection's feature report: the exact 6 bytes when the command
    // report has its own collection (Model D), or the larger one when it shares the config's.
    let mut buf = vec![0u8; SINO_REPORT_LEN];
    let mut n = 0;
    let tries = [(SINO_CMD_LEN, 5u64), (SINO_REPORT_LEN, 5), (SINO_CMD_LEN, 60)];
    for (i, (len, wait)) in tries.into_iter().enumerate() {
        sleep(Duration::from_millis(wait));
        buf.fill(0);
        buf[0] = SINO_ID_CMD;
        match dev.get_feature_report(&mut buf[..len]) {
            Ok(got) => {
                n = got;
                break;
            }
            Err(e) if i == tries.len() - 1 => return Err(hid_err(e)),
            Err(_) => {}
        }
    }
    if debug {
        eprintln!("<< {}", hex(&buf[..n.clamp(SINO_CMD_LEN, SINO_REPORT_LEN)]));
    }
    if n < 3 || buf[0] != SINO_ID_CMD || buf[1] != cmd {
        return Err(Error::Timeout(buf[1]));
    }
    let mut r = [0u8; SINO_CMD_LEN];
    r.copy_from_slice(&buf[..SINO_CMD_LEN]);
    Ok(r)
}

/// Read the config report (after a `SINO_CMD_CONFIG` command). Returns the buffer and the
/// number of bytes the OS reported.
fn sino_get_config(dev: &HidDevice, debug: bool) -> Result<(Vec<u8>, usize)> {
    sleep(Duration::from_millis(5));
    let mut buf = vec![0u8; SINO_REPORT_LEN];
    buf[0] = SINO_ID_CONFIG;
    let n = dev.get_feature_report(&mut buf).map_err(hid_err)?;
    if debug {
        eprintln!("<< {}", hex(&buf[..n.clamp(16, SINO_CONFIG_MAX)]));
    }
    if n < SINO_CONFIG_MIN || buf[0] != SINO_ID_CONFIG || buf[1] != SINO_CMD_CONFIG {
        return Err(Error::Timeout(buf[1]));
    }
    Ok((buf, n))
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sino_dpi_round_trip() {
        for dpi in (100..=12000).step_by(100) {
            assert_eq!(sino_raw_to_dpi(SENSOR_PMW3360, sino_dpi_to_raw(SENSOR_PMW3360, dpi)), dpi);
        }
        assert_eq!(sino_dpi_to_raw(SENSOR_PMW3360, 800), 7);
        assert_eq!(sino_dpi_to_raw(SENSOR_PMW3389, 800), 8);
        assert_eq!(sino_dpi_to_raw(SENSOR_PMW3360, u16::MAX), 119);
    }

    #[test]
    fn sino_stage_packing() {
        let mut raw = vec![0u8; SINO_REPORT_LEN];
        raw[SO_SENSOR] = SENSOR_PMW3360;
        raw[SO_RATE] = 0x84; // XY independent, 1000 Hz
        let st = vec![
            Stage { dpi: 400, color: [1, 2, 3] },
            Stage { dpi: 800, color: [4, 5, 6] },
            Stage { dpi: 1600, color: [7, 8, 9] },
        ];
        Mouse::sino_put_stages(&mut raw, &st, 1);
        assert_eq!(raw[SO_RATE], 0x04);
        assert_eq!(raw[SO_STAGES], 0x23);
        assert_eq!(raw[SO_DISABLED], 0b1111_1000);
        assert_eq!(&raw[SO_DPI..SO_DPI + 3], &[3, 7, 15]);
        assert_eq!(&raw[SO_COLOR + 3..SO_COLOR + 6], &[4, 5, 6]);
    }

    #[test]
    fn remembered_round_trip() {
        let dir = std::env::temp_dir().join(format!("inglorious-test-{}", std::process::id()));
        std::env::set_var("APPDATA", &dir);
        let model = &MODELS[1];
        let mut r = Remembered::new(&model.caps);
        r.current = 2;
        r.sleep = None;
        r.lighting = Lighting { effect: Effect::Solid, color: [9, 8, 7], speed: 30, brightness: 60 };
        r.profiles[1].stages = vec![Stage { dpi: 1234, color: [0xAB, 0xCD, 0xEF] }, Stage { dpi: 5000, color: [0, 0, 0] }];
        r.profiles[1].active = 1;
        r.profiles[1].polling = Some(500);
        r.save(model).expect("remembered settings should be saved");
        let l = Remembered::load(model);
        assert_eq!(l.current, 2);
        assert_eq!(l.sleep, None);
        assert_eq!(l.lighting, r.lighting);
        assert_eq!(l.profiles[1], r.profiles[1]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
