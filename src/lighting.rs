//! RGB lighting for the mice that have it: effect, colour, speed and brightness.
//!
//! None of these mice report their lighting back, so the values shown come from what
//! Inglorious last wrote (`Remembered`). The same settings are written to every profile.

use super::*;

/// Hardware effect numbers are shared by every supported mouse (Glorious CORE `LEDEffectBufferData`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Off,
    Glorious,
    Wave,
    Breathing,
    Solid,
    Matrix,
    Rainbow,
    Heartbeat,
    Digital,
}

impl Effect {
    pub const ALL: [Effect; 9] = [
        Effect::Off,
        Effect::Glorious,
        Effect::Wave,
        Effect::Breathing,
        Effect::Solid,
        Effect::Matrix,
        Effect::Rainbow,
        Effect::Heartbeat,
        Effect::Digital,
    ];

    pub fn id(self) -> u8 {
        Effect::ALL.iter().position(|e| *e == self).unwrap_or(0) as u8
    }

    pub fn from_id(id: u8) -> Option<Effect> {
        Effect::ALL.get(id as usize).copied()
    }

    pub fn label(self) -> &'static str {
        match self {
            Effect::Off => "Off",
            Effect::Glorious => "Glorious",
            Effect::Wave => "Wave",
            Effect::Breathing => "Breathing",
            Effect::Solid => "Solid",
            Effect::Matrix => "Matrix",
            Effect::Rainbow => "Rainbow",
            Effect::Heartbeat => "Heartbeat",
            Effect::Digital => "Digital",
        }
    }

    pub fn parse(s: &str) -> Option<Effect> {
        Effect::ALL.into_iter().find(|e| e.label().eq_ignore_ascii_case(s))
    }

    /// The effect takes one colour of your choice.
    pub fn uses_color(self) -> bool {
        matches!(self, Effect::Breathing | Effect::Solid | Effect::Matrix)
    }

    /// The effect has a speed.
    pub fn uses_speed(self) -> bool {
        !matches!(self, Effect::Off | Effect::Solid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lighting {
    pub effect: Effect,
    pub color: [u8; 3],
    /// 0-100.
    pub speed: u8,
    /// 0-100.
    pub brightness: u8,
}

impl Default for Lighting {
    fn default() -> Self {
        Lighting { effect: Effect::Glorious, color: [0xFF, 0x00, 0x00], speed: 50, brightness: 100 }
    }
}

impl Lighting {
    fn clamped(self) -> Lighting {
        Lighting { speed: self.speed.min(100), brightness: self.brightness.min(100), ..self }
    }
}

// ---- Model D / O wired (Sinowealth): lighting lives in the config block -----------

/// Effects the wired Model D / O can show.
pub(crate) static SINO_EFFECTS: [Effect; 5] = [Effect::Off, Effect::Glorious, Effect::Wave, Effect::Breathing, Effect::Solid];

const S_EFFECT: usize = 0x35;
const S_GLORIOUS: usize = 0x36;
const S_SOLID: usize = 0x38;
const S_SOLID_COLOR: usize = 0x39;
const S_BREATHING_RANDOM: usize = 0x54;
const S_WAVE: usize = 0x7C;
const S_BREATHING: usize = 0x7D;
const S_BREATHING_COLOR: usize = 0x7E;

/// 0xFF in the effect byte means the mouse has no LEDs; the block must reach the last colour.
pub(crate) fn sino_has_lighting(raw: &[u8], size: usize) -> bool {
    size >= S_BREATHING_COLOR + 3 && raw.len() >= size && raw[S_EFFECT] != 0xFF
}

/// Brightness 1-4 and speed 1-3 share one byte (brightness high nibble).
fn sino_params_offset(effect: Effect) -> usize {
    match effect {
        Effect::Solid => S_SOLID,
        Effect::Wave => S_WAVE,
        Effect::Breathing => S_BREATHING,
        _ => S_GLORIOUS,
    }
}

/// Colours are stored red, blue, green.
fn sino_color(raw: &[u8], at: usize) -> [u8; 3] {
    [raw[at], raw[at + 2], raw[at + 1]]
}

pub(crate) fn sino_decode(raw: &[u8]) -> Lighting {
    let (effect, params_at) = match raw[S_EFFECT] {
        1 => (Effect::Glorious, S_GLORIOUS),
        2 => (Effect::Solid, S_SOLID),
        5 => (Effect::Breathing, S_BREATHING_RANDOM),
        9 => (Effect::Wave, S_WAVE),
        0x0A => (Effect::Breathing, S_BREATHING),
        _ => (Effect::Off, S_GLORIOUS),
    };
    let nib = raw[params_at];
    let color = match effect {
        Effect::Breathing => sino_color(raw, S_BREATHING_COLOR),
        _ => sino_color(raw, S_SOLID_COLOR),
    };
    Lighting {
        effect,
        color,
        speed: ((nib & 0x0F).clamp(1, 3) - 1) * 50,
        brightness: (nib >> 4).clamp(1, 4) * 25,
    }
}

pub(crate) fn sino_apply(raw: &mut [u8], l: &Lighting) -> Result<()> {
    let hw = match l.effect {
        Effect::Off => 0,
        Effect::Glorious => 1,
        Effect::Solid => 2,
        Effect::Wave => 9,
        Effect::Breathing => 0x0A,
        _ => return Err(Error::Unsupported),
    };
    raw[S_EFFECT] = hw;
    if hw == 0 {
        return Ok(());
    }
    let bright = (l.brightness.min(100) as u16).div_ceil(25);
    let speed = if l.effect == Effect::Solid { 0 } else { 1 + (l.speed.min(100) / 34).min(2) };
    raw[sino_params_offset(l.effect)] = (bright.clamp(1, 4) as u8) << 4 | speed;
    let at = match l.effect {
        Effect::Solid => Some(S_SOLID_COLOR),
        Effect::Breathing => Some(S_BREATHING_COLOR),
        _ => None,
    };
    if let Some(at) = at {
        raw[at..at + 3].copy_from_slice(&[l.color[0], l.color[2], l.color[1]]);
    }
    Ok(())
}

// ---- packets ---------------------------------------------------------------

/// Model O Wireless: effect and colour, one packet per profile (cat 2, cmd 0).
fn wl_effect(profile: u8, l: &Lighting) -> Vec<u8> {
    let s = l.speed.clamp(5, 100) as u16;
    let speed = if matches!(l.effect, Effect::Heartbeat | Effect::Digital) { (105 - s) * 2 } else { (105 - s) / 5 };
    let mut d = vec![profile, 0xFF, l.effect.id(), 0, speed as u8];
    match l.effect {
        Effect::Wave => d.extend([0xFF, 0, 0]),
        e if e.uses_color() => d.extend(l.color),
        _ => {}
    }
    d
}

/// 0-255 for the Model O Wireless.
fn wl_brightness(l: &Lighting) -> u8 {
    (l.brightness as u16 * 255 / 100) as u8
}

/// Model I 2 hardware units: rate 1-20, brightness 0-20.
fn i2_rate(l: &Lighting) -> u8 {
    if l.speed > 4 { l.speed / 5 } else { 1 }
}

fn i2_brightness(l: &Lighting) -> u8 {
    match l.brightness {
        0 => 0,
        1..=4 => 1,
        b => b / 5,
    }
}

/// Model I 2 Wired: one 264-byte report.
fn i2_effect(profile: u8, l: &Lighting) -> [u8; 264] {
    let mut out = [0u8; 264];
    out[..6].copy_from_slice(&[7, 2, profile, l.effect.id(), i2_rate(l), i2_brightness(l)]);
    let slot = match l.effect {
        Effect::Breathing => Some(0),
        Effect::Solid => Some(6),
        Effect::Matrix => Some(7),
        _ => None,
    };
    if let Some(slot) = slot {
        out[16 + slot * 3..19 + slot * 3].copy_from_slice(&l.color);
    }
    out
}

/// Model I 2 Wireless: one frame on the cable, three through the dongle.
fn i2w_effect(link: Link, profile: u8, l: &Lighting) -> Vec<[u8; 64]> {
    let (rate, bright) = (i2_rate(l), i2_brightness(l));
    let mut data = [0u8; 26];
    data[..5].copy_from_slice(&[rate, bright, 0, rate, bright]);
    let colored = l.effect != Effect::Off && l.effect.uses_color();
    let first = if link == Link::Wireless { 5 } else { 11 };
    if colored {
        data[2] = 1;
        data[first..first + 3].copy_from_slice(&l.color);
    }
    if link == Link::Wired {
        let mut out = [0u8; 64];
        out[..5].copy_from_slice(&[3, 2, 250, profile, l.effect.id()]);
        out[5..5 + 26].copy_from_slice(&data);
        return vec![out];
    }
    [(0, 8), (8, 17), (17, 26)]
        .iter()
        .enumerate()
        .map(|(i, &(a, b))| {
            let mut out = [0u8; 64];
            out[..6].copy_from_slice(&[3, 2, 251, i as u8, profile, l.effect.id()]);
            out[6..6 + b - a].copy_from_slice(&data[a..b]);
            out
        })
        .collect()
}

// ---- Mouse -------------------------------------------------------------------

impl Mouse {
    /// The lighting Inglorious last wrote, or `None` if this mouse has no lighting setting.
    pub fn lighting(&self) -> Option<Lighting> {
        if !self.caps().lighting {
            return None;
        }
        match self.model.protocol {
            Protocol::Sinowealth => return self.sino_read_config().ok().map(|raw| sino_decode(&raw)),
            Protocol::ModelI => return self.model_i_light().ok().map(|(l, _)| l),
            _ => {}
        }
        Some(self.remembered().lighting)
    }

    /// Write the lighting to every profile.
    pub fn set_lighting(&self, l: &Lighting) -> Result<()> {
        if !self.caps().lighting {
            return Err(Error::Unsupported);
        }
        let l = l.clamped();
        match self.model.protocol {
            Protocol::Sinowealth => return self.sino_edit(|raw| sino_apply(raw, &l)),
            Protocol::ModelI => {
                let (_, sleep) = self.model_i_light()?;
                return self.model_i_write_light(&l, sleep);
            }
            Protocol::Wireless => {
                for p in 1..=self.caps().profiles {
                    let d = wl_effect(p, &l);
                    self.wl_write(0x02, 0x00, d.len() as u8, &d)?;
                }
                let v = wl_brightness(&l);
                self.wl_write(0x02, 0x02, 2, &[1, v])?;
                self.wl_write(0x02, 0x02, 2, &[0, v])?;
            }
            Protocol::ModelI2 => {
                let dev = self.packet()?;
                for p in 1..=self.caps().profiles {
                    dev.send_feature_report(&i2_effect(p, &l)).map_err(hid_err)?;
                    sleep(Duration::from_millis(100));
                }
            }
            Protocol::ModelI2Wireless => {
                let dev = self.packet()?;
                let gap = if self.link == Link::Wireless { 50 } else { 100 };
                for p in 1..=self.caps().profiles {
                    for frame in i2w_effect(self.link, p, &l) {
                        dev.send_feature_report(&frame).map_err(hid_err)?;
                        sleep(Duration::from_millis(gap));
                    }
                }
            }
            _ => return Err(Error::Unsupported),
        }
        self.remember(|r| r.lighting = l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(effect: Effect) -> Lighting {
        Lighting { effect, color: [1, 2, 3], speed: 50, brightness: 100 }
    }

    #[test]
    fn effect_ids_round_trip() {
        for e in Effect::ALL {
            assert_eq!(Effect::from_id(e.id()), Some(e));
            assert_eq!(Effect::parse(e.label()), Some(e));
        }
        assert_eq!(Effect::Digital.id(), 8);
    }

    #[test]
    fn wireless_effect_packet() {
        assert_eq!(wl_effect(2, &sample(Effect::Solid)), [2, 0xFF, 4, 0, 11, 1, 2, 3]);
        assert_eq!(wl_effect(1, &sample(Effect::Rainbow)), [1, 0xFF, 6, 0, 11]);
        assert_eq!(wl_effect(1, &sample(Effect::Digital)), [1, 0xFF, 8, 0, 110]);
        assert_eq!(wl_effect(1, &sample(Effect::Wave))[5..], [0xFF, 0, 0]);
        assert_eq!(wl_brightness(&sample(Effect::Solid)), 255);
    }

    #[test]
    fn i2_effect_packets() {
        let wired = i2_effect(2, &sample(Effect::Solid));
        assert_eq!(wired[..6], [7, 2, 2, 4, 10, 20]);
        assert_eq!(wired[34..37], [1, 2, 3]);
        assert_eq!(i2_effect(1, &sample(Effect::Breathing))[16..19], [1, 2, 3]);

        let cable = i2w_effect(Link::Wired, 3, &sample(Effect::Solid));
        assert_eq!(cable.len(), 1);
        assert_eq!(cable[0][..10], [3, 2, 250, 3, 4, 10, 20, 1, 10, 20]);
        assert_eq!(cable[0][5 + 11..5 + 14], [1, 2, 3]);

        let dongle = i2w_effect(Link::Wireless, 3, &sample(Effect::Solid));
        assert_eq!(dongle.len(), 3);
        assert_eq!(dongle[0][..6], [3, 2, 251, 0, 3, 4]);
        assert_eq!(dongle[0][6..14], [10, 20, 1, 10, 20, 1, 2, 3]);
        assert_eq!(dongle[1][..5], [3, 2, 251, 1, 3]);
    }

    #[test]
    fn sino_lighting_round_trip() {
        let mut raw = vec![0u8; 131];
        raw[0x35] = 1;
        raw[0x36] = 0x42; // glorious: brightness 4, speed 2
        let l = sino_decode(&raw);
        assert_eq!((l.effect, l.brightness, l.speed), (Effect::Glorious, 100, 50));

        let new = Lighting { effect: Effect::Solid, color: [1, 2, 3], speed: 80, brightness: 50 };
        sino_apply(&mut raw, &new).unwrap();
        assert_eq!(raw[0x35], 2);
        assert_eq!(raw[0x38], 0x20);
        assert_eq!(raw[0x39..0x3C], [1, 3, 2]);
        assert_eq!(sino_decode(&raw), Lighting { speed: 0, ..new });

        let wave = Lighting { effect: Effect::Wave, speed: 100, brightness: 100, ..new };
        sino_apply(&mut raw, &wave).unwrap();
        assert_eq!((raw[0x35], raw[0x7C]), (9, 0x43));
        let breathing = Lighting { effect: Effect::Breathing, ..new };
        sino_apply(&mut raw, &breathing).unwrap();
        assert_eq!((raw[0x35], raw[0x7D], raw[0x7E..0x81].to_vec()), (0x0A, 0x23, vec![1, 3, 2]));
        assert!(sino_apply(&mut raw, &Lighting { effect: Effect::Rainbow, ..new }).is_err());
        assert!(sino_has_lighting(&raw, 131) && !sino_has_lighting(&raw, 123));
    }

    #[test]
    fn i2_units() {
        let l = |speed, brightness| Lighting { speed, brightness, ..Lighting::default() };
        assert_eq!((i2_rate(&l(0, 0)), i2_brightness(&l(0, 0))), (1, 0));
        assert_eq!((i2_rate(&l(4, 3)), i2_brightness(&l(4, 3))), (1, 1));
        assert_eq!((i2_rate(&l(100, 100)), i2_brightness(&l(100, 100))), (20, 20));
    }
}
