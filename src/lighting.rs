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
        self.caps().lighting.then(|| self.remembered().lighting)
    }

    /// Write the lighting to every profile.
    pub fn set_lighting(&self, l: &Lighting) -> Result<()> {
        if !self.caps().lighting {
            return Err(Error::Unsupported);
        }
        let l = l.clamped();
        match self.model.protocol {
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
    fn i2_units() {
        let l = |speed, brightness| Lighting { speed, brightness, ..Lighting::default() };
        assert_eq!((i2_rate(&l(0, 0)), i2_brightness(&l(0, 0))), (1, 0));
        assert_eq!((i2_rate(&l(4, 3)), i2_brightness(&l(4, 3))), (1, 1));
        assert_eq!((i2_rate(&l(100, 100)), i2_brightness(&l(100, 100))), (20, 20));
    }
}
