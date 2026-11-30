//! Protocol for the Glorious Model D2 Pro Wireless (Sinowealth-based "MouseV2Pro" family).
//!
//! Reverse-engineered from Glorious CORE (`resources/app.asar` -> `MouseV2ProDeviceHandler`)
//! and verified against real hardware. See README.md for the packet layout.
//!
//! Every exchange is a 65-byte HID *feature report* (report ID 0) sent to the
//! vendor collection (usage page 0xFFFF, usage 0x00), followed by a GET of the
//! same report to collect the reply:
//!
//! ```text
//! request : [00] [00] [00] [dest] [len] [cat] [cmd] [data ...]
//! reply   : [00] [status] [00] [dest] [len] [cat] [cmd] [data ...]
//! ```
//! `dest` is 2 = mouse (through dongle or cable), 0 = the dongle itself.
//! `status` 0xA1 = OK, 0xA0 = busy, 0xA2 = failed, 0xA3 = unsupported, 0xA4 = mouse not reachable.

use hidapi::{HidApi, HidDevice};
use std::fmt;
use std::thread::sleep;
use std::time::Duration;

pub const VID: u16 = 0x258A;
pub const PID_DONGLE: u16 = 0x2034;
pub const PID_WIRED: u16 = 0x201A;
pub const USAGE_PAGE: u16 = 0xFFFF;
pub const USAGE: u16 = 0x0000;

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
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum Error {
    /// No Model D2 Pro dongle or cable found.
    NotFound,
    /// Low-level HID failure (device unplugged, access denied, ...).
    Hid(String),
    /// Dongle is present but the mouse is off / asleep / out of range.
    MouseAsleep,
    /// Firmware rejected the command.
    Rejected(u8),
    /// Firmware does not support this command.
    Unsupported,
    /// No valid reply after retries.
    Timeout(u8),
    /// Bad argument from the caller.
    Invalid(String),
}

impl Error {
    /// True when the HID handle is unusable and the device must be reopened.
    pub fn is_disconnect(&self) -> bool {
        matches!(self, Error::NotFound | Error::Hid(_))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound => write!(f, "Model D2 Pro not found (is the dongle or cable plugged in?)"),
            Error::Hid(e) => write!(f, "HID error: {e}"),
            Error::MouseAsleep => write!(f, "Dongle found but the mouse isn't responding. Move or click it to wake it up"),
            Error::Rejected(s) => write!(f, "mouse rejected the command (status 0x{s:02X})"),
            Error::Unsupported => write!(f, "command not supported by this firmware"),
            Error::Timeout(s) => write!(f, "no reply from mouse (last status 0x{s:02X})"),
            Error::Invalid(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

fn hid_err(e: hidapi::HidError) -> Error {
    Error::Hid(e.to_string())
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub link: Link,
    pub fw_mouse: String,
    pub fw_dongle: Option<String>,
    /// 1-based profile number currently active on the mouse.
    pub current_profile: u8,
    pub profiles: Vec<Profile>,
    /// Sleep timeout in seconds; `None` = never sleep.
    pub sleep_secs: Option<u16>,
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
// Device
// ---------------------------------------------------------------------------

pub struct Mouse {
    dev: HidDevice,
    pub link: Link,
    /// Print raw packets to stderr (set INGLORIOUS_DEBUG=1).
    debug: bool,
}

impl Mouse {
    /// Find and open the configuration interface. Prefers the cable when both are present.
    pub fn open() -> Result<Self> {
        let api = HidApi::new().map_err(hid_err)?;
        let mut best: Option<(Link, std::ffi::CString)> = None;
        for d in api.device_list() {
            if d.vendor_id() != VID || d.usage_page() != USAGE_PAGE || d.usage() != USAGE {
                continue;
            }
            let link = match d.product_id() {
                PID_WIRED => Link::Wired,
                PID_DONGLE => Link::Wireless,
                _ => continue,
            };
            if best.is_none() || link == Link::Wired {
                best = Some((link, d.path().to_owned()));
            }
        }
        let (link, path) = best.ok_or(Error::NotFound)?;
        let dev = api.open_path(&path).map_err(hid_err)?;
        Ok(Mouse {
            dev,
            link,
            debug: std::env::var_os("INGLORIOUS_DEBUG").is_some(),
        })
    }

    /// Send one command and wait for its reply. Returns the reply payload.
    pub fn transact(&self, dest: u8, cat: u8, cmd: u8, len: u8, data: &[u8]) -> Result<Vec<u8>> {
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
            self.dev.send_feature_report(&out).map_err(hid_err)?;
            sleep(Duration::from_millis(12));
            for _poll in 0..20 {
                let mut inb = [0u8; REPORT_LEN];
                let n = self.dev.get_feature_report(&mut inb).map_err(hid_err)?;
                if n < 8 {
                    sleep(Duration::from_millis(10));
                    continue;
                }
                last = inb[1];
                let echo = inb[5] == cat && inb[6] == cmd;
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

    fn need(v: &[u8], n: usize) -> Result<()> {
        if v.len() < n {
            Err(Error::Timeout(ST_OK))
        } else {
            Ok(())
        }
    }

    fn check_profile(p: u8) -> Result<()> {
        if (1..=PROFILES).contains(&p) {
            Ok(())
        } else {
            Err(Error::Invalid(format!("profile must be 1..={PROFILES}")))
        }
    }

    // ---- reads -----------------------------------------------------------

    fn fw_version(&self, dest: u8) -> Result<String> {
        let r = self.transact(dest, 0, 0x81, 3, &[])?;
        Self::need(&r, 4)?;
        Ok(format!("{}.{}.{}.{}", r[0], r[1], r[2], r[3]))
    }

    pub fn firmware_mouse(&self) -> Result<String> {
        self.fw_version(DEST_MOUSE)
    }

    pub fn firmware_dongle(&self) -> Result<Option<String>> {
        if self.link == Link::Wireless {
            self.fw_version(DEST_DONGLE).map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn battery(&self) -> Result<Battery> {
        let r = self.mouse(0, 0x83, 2, &[])?;
        Self::need(&r, 2)?;
        Ok(Battery {
            percent: r[1].clamp(1, 100),
            charging: r[0] == 1,
        })
    }

    /// 1-based number of the profile currently active on the mouse.
    pub fn current_profile(&self) -> Result<u8> {
        let r = self.mouse(0, 0x85, 1, &[])?;
        Self::need(&r, 1)?;
        Ok(r[0].clamp(1, PROFILES))
    }

    pub fn sleep_secs(&self) -> Result<Option<u16>> {
        let r = self.mouse(0, 0x87, 2, &[])?;
        Self::need(&r, 2)?;
        let v = u16::from_be_bytes([r[0], r[1]]);
        Ok(if v == 0xFFFF { None } else { Some(v) })
    }

    pub fn read_profile(&self, p: u8) -> Result<Profile> {
        Self::check_profile(p)?;

        // DPI stages: [p, count, (x_hi, x_lo, y_hi, y_lo) * count]
        let r = self.mouse(1, 0x81, 2 + 4 * MAX_STAGES as u8, &[p])?;
        Self::need(&r, 2)?;
        let count = (r[1] as usize).clamp(1, MAX_STAGES);
        let mut stages = Vec::with_capacity(count);
        for i in 0..count {
            let o = 2 + i * 4;
            let dpi = if r.len() >= o + 2 { u16::from_be_bytes([r[o], r[o + 1]]) } else { 800 };
            stages.push(Stage { dpi, color: DEFAULT_COLORS[i] });
        }

        // Stage colours: [p, (r,g,b) * 6]
        if let Ok(c) = self.mouse(2, 0x81, 1 + 3 * MAX_STAGES as u8, &[p]) {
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

        let lod = self.mouse(1, 0x8B, 2, &[p]).ok().and_then(|v| v.get(1).copied()).unwrap_or(1);
        let motion_sync = self.mouse(1, 0x89, 2, &[p]).ok().and_then(|v| v.get(1).copied()).unwrap_or(0) == 1;
        let polling = self.mouse(1, 0x80, 1, &[p]).ok().and_then(|v| v.get(1).copied()).and_then(hid_to_poll);
        let mut debounce = [0u8; 6];
        if let Ok(d) = self.mouse(0, 0x88, 7, &[p]) {
            for (i, b) in debounce.iter_mut().enumerate() {
                *b = d.get(1 + i).copied().unwrap_or(0);
            }
        }

        Ok(Profile { stages, active, lod, motion_sync, polling, debounce })
    }

    pub fn snapshot(&self) -> Result<Snapshot> {
        let fw_mouse = self.firmware_mouse()?;
        let fw_dongle = self.firmware_dongle().ok().flatten();
        let current_profile = self.current_profile()?;
        let mut profiles = Vec::new();
        for p in 1..=PROFILES {
            profiles.push(self.read_profile(p)?);
        }
        Ok(Snapshot {
            link: self.link,
            fw_mouse,
            fw_dongle,
            current_profile,
            profiles,
            sleep_secs: self.sleep_secs().unwrap_or(Some(420)),
            battery: self.battery().ok(),
        })
    }

    // ---- writes ----------------------------------------------------------

    pub fn set_dpi_stages(&self, p: u8, stages: &[Stage]) -> Result<()> {
        Self::check_profile(p)?;
        if stages.is_empty() || stages.len() > MAX_STAGES {
            return Err(Error::Invalid(format!("need 1..={MAX_STAGES} DPI stages")));
        }
        let mut data = vec![p, stages.len() as u8];
        for s in stages {
            let v = s.dpi.clamp(DPI_MIN, DPI_MAX).to_be_bytes();
            data.extend_from_slice(&[v[0], v[1], v[0], v[1]]); // X then Y
        }
        self.mouse(1, 0x01, (stages.len() * 4 + 2) as u8, &data).map(drop)
    }

    pub fn set_stage_colors(&self, p: u8, stages: &[Stage]) -> Result<()> {
        Self::check_profile(p)?;
        let mut data = vec![0u8; 1 + 3 * MAX_STAGES];
        data[0] = p;
        for (i, s) in stages.iter().take(MAX_STAGES).enumerate() {
            data[1 + i * 3..4 + i * 3].copy_from_slice(&s.color);
        }
        self.mouse(2, 0x01, data.len() as u8, &data).map(drop)
    }

    /// `index` is 0-based.
    pub fn set_active_stage(&self, p: u8, index: usize) -> Result<()> {
        Self::check_profile(p)?;
        if index >= MAX_STAGES {
            return Err(Error::Invalid("stage out of range".into()));
        }
        self.mouse(1, 0x02, 2, &[p, index as u8 + 1]).map(drop)
    }

    pub fn set_polling(&self, p: u8, hz: u16) -> Result<()> {
        Self::check_profile(p)?;
        let v = poll_to_hid(hz)
            .filter(|_| POLL_RATES.contains(&hz))
            .ok_or_else(|| Error::Invalid(format!("polling rate must be one of {POLL_RATES:?}")))?;
        // [profile, wired rate, wireless rate]
        self.mouse(1, 0x0A, 3, &[p, v, v]).map(drop)
    }

    pub fn set_lod(&self, p: u8, lod: u8) -> Result<()> {
        Self::check_profile(p)?;
        self.mouse(1, 0x0B, 2, &[p, lod.min(1)]).map(drop)
    }

    pub fn set_motion_sync(&self, p: u8, on: bool) -> Result<()> {
        Self::check_profile(p)?;
        self.mouse(1, 0x09, 2, &[p, on as u8]).map(drop)
    }

    /// Simple debounce in ms (0..=16), written the same way Glorious CORE does.
    pub fn set_debounce(&self, p: u8, ms: u8) -> Result<()> {
        Self::check_profile(p)?;
        if ms > 16 {
            return Err(Error::Invalid("debounce must be 0..=16 ms".into()));
        }
        self.mouse(0, 0x08, 7, &[p, ms, 0, 0, 0, 0, 0]).map(drop)
    }

    /// Switch the mouse to profile `p` (1-based).
    pub fn set_profile(&self, p: u8) -> Result<()> {
        Self::check_profile(p)?;
        self.mouse(0, 0x05, 1, &[p]).map(drop)
    }

    /// Sleep timeout in seconds, `None` = never.
    pub fn set_sleep(&self, secs: Option<u16>) -> Result<()> {
        let v = secs.map(|s| s.clamp(60, 0xFFFE)).unwrap_or(0xFFFF).to_be_bytes();
        self.mouse(0, 0x07, 2, &v).map(drop)
    }

    /// Write only what differs between `old` and `new` for profile `p`.
    pub fn apply_profile(&self, p: u8, old: &Profile, new: &Profile) -> Result<()> {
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
        if old.lod != new.lod {
            self.set_lod(p, new.lod)?;
        }
        if old.motion_sync != new.motion_sync {
            self.set_motion_sync(p, new.motion_sync)?;
        }
        if old.debounce[0] != new.debounce[0] {
            self.set_debounce(p, new.debounce[0])?;
        }
        Ok(())
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}
