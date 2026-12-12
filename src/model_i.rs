//! Model I (wired) and Model I 2 Wired. Both write a profile's performance settings in one
//! packet, so [`Mouse::edit_profile`] is read, change, write. See docs/PROTOCOL.md.

use super::*;

// ---- Model I: numbered feature reports 0xA1 (commands) and 0xA0 (profiles) ----

const CMD_ID: u8 = 0xA1;
const CMD_LEN: usize = 64;
const BULK_ID: u8 = 0xA0;
const BULK_LEN: usize = 1041;
const I_OK: u8 = 1;

// offsets in the stored profile (answer to A1 0B 07)
const P_PROFILE: usize = 16;
const P_POLL: usize = 17;
const P_DEBOUNCE: usize = 18;
const P_LOD: usize = 20;
const P_COUNT: usize = 21;
const P_ACTIVE: usize = 22;
const P_DPI: usize = 23;
const P_COLOR: usize = 48;
const I_STAGES: usize = 6;

fn command(op: u8, profile: u8) -> [u8; CMD_LEN] {
    let mut out = [0u8; CMD_LEN];
    out[0] = CMD_ID;
    out[1] = 0x0B;
    out[2] = op;
    out[5] = profile;
    out
}

/// Send a report and read the answer. A busy answer is read again, never resent.
fn exchange(dev: &HidDevice, out: &[u8], reply_id: u8, debug: bool) -> Result<Vec<u8>> {
    if debug {
        eprintln!(">> {}", hex(&out[..64]));
    }
    dev.send_feature_report(out).map_err(hid_err)?;
    let mut buf = vec![0u8; if reply_id == BULK_ID { BULK_LEN } else { CMD_LEN }];
    let mut status = 0;
    for _ in 0..5 {
        sleep(Duration::from_millis(80));
        buf[0] = reply_id;
        let n = dev.get_feature_report(&mut buf).map_err(hid_err)?;
        if debug {
            eprintln!("<< {}", hex(&buf[..n.min(81)]));
        }
        status = buf[1];
        if status != 3 && status != 4 {
            break;
        }
    }
    match status {
        I_OK => Ok(buf),
        3 | 4 => Err(Error::Timeout(status)),
        s => Err(Error::Rejected(s)),
    }
}

/// The active profile's stored block. The mouse only reports the one it's running.
fn read_stored(dev: &HidDevice, debug: bool) -> Result<Vec<u8>> {
    let number = exchange(dev, &command(0x03, 0), CMD_ID, debug)?[P_PROFILE];
    exchange(dev, &command(0x07, number), BULK_ID, debug)
}

/// Rejects anything outside the layout seen on hardware, so it's never edited by guesswork.
fn decode(raw: &[u8]) -> Result<Profile> {
    let count = raw[P_COUNT] as usize;
    let active = raw[P_ACTIVE] as usize;
    let known = (1..=3).contains(&raw[P_PROFILE])
        && matches!(raw[P_POLL], 1 | 2 | 4 | 8)
        && raw[P_DEBOUNCE] <= 16
        && raw[P_LOD] <= 1
        && (1..=I_STAGES).contains(&count)
        && active <= count;
    if !known {
        return Err(Error::Invalid("the mouse's stored profile has an unknown layout".into()));
    }
    let stages = (0..count)
        .map(|i| {
            let (d, c) = (P_DPI + i * 4, P_COLOR + i * 3);
            Stage { dpi: u16::from_le_bytes([raw[d], raw[d + 1]]), color: [raw[c], raw[c + 1], raw[c + 2]] }
        })
        .collect();
    Ok(Profile {
        stages,
        active: active.max(1) - 1,
        lod: raw[P_LOD],
        motion_sync: false,
        polling: hid_to_poll(raw[P_POLL]),
        debounce: [raw[P_DEBOUNCE], 0, 0, 0, 0, 0],
    })
}

/// Build the combined performance write (A0 0D 1F) from the stored block and the new settings.
fn performance_frame(stored: &[u8], p: &Profile) -> Vec<u8> {
    let mut s = stored.to_vec();
    if let Some(v) = p.polling.and_then(poll_to_hid) {
        s[P_POLL] = v;
    }
    s[P_DEBOUNCE] = p.debounce[0];
    s[P_LOD] = p.lod.min(1);
    s[P_COUNT] = p.stages.len() as u8;
    s[P_ACTIVE] = p.active as u8 + 1;
    for (i, st) in p.stages.iter().take(I_STAGES).enumerate() {
        let d = P_DPI + i * 4;
        // an unchanged stage keeps its separate X/Y values
        if u16::from_le_bytes([s[d], s[d + 1]]) != st.dpi {
            let v = st.dpi.to_le_bytes();
            s[d..d + 4].copy_from_slice(&[v[0], v[1], v[0], v[1]]);
        }
        s[P_COLOR + i * 3..P_COLOR + i * 3 + 3].copy_from_slice(&st.color);
    }
    let mut out = vec![0u8; BULK_LEN];
    out[0] = BULK_ID;
    out[1] = 0x0D;
    out[2] = 0x1F;
    out[5] = s[P_PROFILE];
    // polling, debounce, angle, lift-off, count, active and six X/Y pairs
    out[16..46].copy_from_slice(&s[P_POLL..P_DPI + I_STAGES * 4]);
    for i in 0..I_STAGES {
        let o = 50 + i * 5;
        out[o..o + 3].copy_from_slice(&s[P_COLOR + i * 3..P_COLOR + i * 3 + 3]);
        out[o + 3..o + 5].copy_from_slice(&[1, i as u8 + 1]);
    }
    out
}

// ---- Model I lighting: A1 0C, and the 45-byte block stored at 147 of the profile ----------

const L_OFF: usize = 147;
const L_LEN: usize = 45;

/// Wire effect numbers (OpenMouse's reading of the vendor DLL), keyed like the other mice.
const L_EFFECTS: [(Effect, u8); 9] = [
    (Effect::Off, 0),
    (Effect::Glorious, 16),
    (Effect::Wave, 21),
    (Effect::Breathing, 6),
    (Effect::Solid, 1),
    (Effect::Matrix, 4),
    (Effect::Rainbow, 17),
    (Effect::Heartbeat, 19),
    (Effect::Digital, 2),
];

/// Lighting and LED sleep minutes (255 = never) from a stored profile.
fn light_decode(raw: &[u8]) -> Option<(Lighting, u8)> {
    let b = raw.get(L_OFF..L_OFF + L_LEN)?;
    let effect = L_EFFECTS.iter().find(|(_, w)| *w == b[0])?.0;
    // a non-zero reserved byte is a layout nobody has seen
    (b[41] == 0).then_some((
        Lighting { effect, color: [b[1], b[2], b[3]], brightness: b[40].min(100), speed: b[42].min(100) },
        b[43],
    ))
}

fn light_frame(raw: &[u8], profile: u8, l: &Lighting, sleep: u8) -> [u8; CMD_LEN] {
    let mut out = [0u8; CMD_LEN];
    out[0] = CMD_ID;
    out[1] = 0x0C;
    out[5] = profile;
    // keep the stored colour slots, change the first
    out[17..56].copy_from_slice(&raw[L_OFF + 1..L_OFF + 40]);
    out[16] = L_EFFECTS.iter().find(|(e, _)| *e == l.effect).map_or(0, |(_, w)| *w);
    if l.effect.uses_color() {
        out[17..20].copy_from_slice(&l.color);
    }
    out[56] = l.brightness.min(100);
    out[58] = l.speed.min(100);
    out[59] = sleep;
    out[60] = raw[L_OFF + 44].clamp(1, 13);
    out
}

// ---- Model I 2 Wired: one 264-byte feature report (ID 7), write-only ----------

const I2_LEN: usize = 264;

fn i2_report(cmd: u8, profile: u8) -> [u8; I2_LEN] {
    let mut out = [0u8; I2_LEN];
    out[..3].copy_from_slice(&[7, cmd, profile]);
    out
}

fn i2_performance(profile: u8, p: &Profile) -> [u8; I2_LEN] {
    let mut out = i2_report(0x04, profile);
    let data = &mut out[3..];
    data[0] = p.active as u8 + 1;
    data[1] = p.stages.len() as u8;
    data[2] = p.lod.min(1) + 1; // mm
    data[3] = p.debounce[0];
    data[4] = p.polling.and_then(sino_poll_to_raw).unwrap_or(4);
    for (i, s) in p.stages.iter().take(I_STAGES).enumerate() {
        let o = 13 + i * 8;
        data[o..o + 2].copy_from_slice(&(s.dpi / 50).to_be_bytes());
        data[o + 2..o + 5].copy_from_slice(&s.color);
    }
    out
}

// ---- Model I 2 Wireless: 64-byte feature reports (ID 3), write-only ------------

const I2W_LEN: usize = 64;

/// Switch profile. The cable and the dongle use different command bytes.
fn i2w_select(link: Link, profile: u8) -> [u8; I2W_LEN] {
    let mut out = [0u8; I2W_LEN];
    out[..4].copy_from_slice(&[3, 1, if link == Link::Wireless { 251 } else { 250 }, profile]);
    out
}

/// Performance settings: one frame on the cable, four short frames through the dongle.
fn i2w_performance(link: Link, profile: u8, p: &Profile) -> Vec<[u8; I2W_LEN]> {
    let wired = link == Link::Wired;
    let mut data = [0u8; 60];
    data[0] = p.active as u8; // 0-based, as Glorious CORE sends it
    data[1] = p.stages.len() as u8;
    data[2] = p.lod.min(1) + 1; // mm
    data[3] = p.debounce[0];
    data[4] = p.polling.and_then(sino_poll_to_raw).unwrap_or(4);
    let (first, step) = if wired { (12, 8) } else { (6, 5) };
    for (i, s) in p.stages.iter().take(I_STAGES).enumerate() {
        let o = first + i * step;
        data[o..o + 2].copy_from_slice(&(s.dpi / 50).to_le_bytes());
        data[o + 2..o + 5].copy_from_slice(&s.color);
    }
    if wired {
        let mut out = [0u8; I2W_LEN];
        out[..4].copy_from_slice(&[3, 4, 250, profile]);
        out[4..].copy_from_slice(&data);
        return vec![out];
    }
    // 11 data bytes in the first frame, then 10 in each of the next three
    let ranges = [(0, 11), (11, 21), (21, 31), (31, 41)];
    ranges
        .iter()
        .enumerate()
        .map(|(i, &(a, b))| {
            let mut out = [0u8; I2W_LEN];
            out[..5].copy_from_slice(&[3, 4, 251, i as u8, profile]);
            out[5..5 + b - a].copy_from_slice(&data[a..b]);
            out
        })
        .collect()
}

// ---- Mouse -------------------------------------------------------------------

impl Mouse {
    /// Open a Model I or Model I 2 Wired.
    pub(crate) fn open_whole_profile(api: &HidApi, model: &'static Model, link: Link, group: &[&Candidate], debug: bool) -> Result<Mouse> {
        let mut last = Error::NotFound;
        for c in group {
            match api.open_path(&c.path) {
                Ok(dev) => {
                    let m = Mouse::new(Io::Packet(dev), model, link, debug);
                    m.release.set(c.release);
                    if matches!(model.protocol, Protocol::ModelI2 | Protocol::ModelI2Wireless) {
                        *m.remembered.borrow_mut() = Some(Remembered::load(model));
                    }
                    return Ok(m);
                }
                Err(e) => last = hid_err(e),
            }
        }
        Err(last)
    }

    pub(crate) fn read_whole_profile(&self, p: u8) -> Result<Profile> {
        if matches!(self.model.protocol, Protocol::ModelI2 | Protocol::ModelI2Wireless) {
            return Ok(self.remembered().profiles[p as usize - 1].clone());
        }
        decode(&read_stored(self.packet()?, self.debug)?)
    }

    fn write_whole_profile(&self, p: u8, new: &Profile) -> Result<()> {
        self.check_stages(&new.stages)?;
        if new.active >= new.stages.len() {
            return Err(Error::Invalid("stage out of range".into()));
        }
        let dev = self.packet()?;
        match self.model.protocol {
            Protocol::ModelI2 => {
                dev.send_feature_report(&i2_performance(p, new)).map_err(hid_err)?;
                sleep(Duration::from_millis(150));
                return self.remember(|r| r.profiles[p as usize - 1] = new.clone());
            }
            Protocol::ModelI2Wireless => {
                for frame in i2w_performance(self.link, p, new) {
                    dev.send_feature_report(&frame).map_err(hid_err)?;
                    sleep(Duration::from_millis(150));
                }
                return self.remember(|r| r.profiles[p as usize - 1] = new.clone());
            }
            _ => {}
        }
        let frame = performance_frame(&read_stored(dev, self.debug)?, new);
        // About one write in thirty is acknowledged but leaves the profile reading blank;
        // sending it again fixes that. Every value is absolute, so resending is safe.
        let mut last = Error::Timeout(0);
        for _ in 0..3 {
            let sent = exchange(dev, &frame, BULK_ID, self.debug);
            sleep(Duration::from_millis(100));
            let stored = read_stored(dev, self.debug)?;
            if stored[P_POLL..P_ACTIVE + 1] == frame[16..22] && stored[P_DPI..P_DPI + I_STAGES * 4] == frame[22..46] {
                return Ok(());
            }
            last = sent.err().unwrap_or_else(|| Error::Invalid("the mouse didn't store the change".into()));
            sleep(Duration::from_millis(500));
        }
        Err(last)
    }

    /// Read profile `p`, change it and write it back in one packet.
    pub(crate) fn edit_profile(&self, p: u8, f: impl FnOnce(&mut Profile)) -> Result<()> {
        let mut prof = self.read_whole_profile(p)?;
        f(&mut prof);
        self.write_whole_profile(p, &prof)
    }

    /// The active profile's lighting and LED sleep minutes.
    pub(crate) fn model_i_light(&self) -> Result<(Lighting, u8)> {
        let raw = read_stored(self.packet()?, self.debug)?;
        light_decode(&raw).ok_or_else(|| Error::Invalid("unrecognised lighting layout".into()))
    }

    pub(crate) fn model_i_write_light(&self, l: &Lighting, minutes: u8) -> Result<()> {
        let dev = self.packet()?;
        let raw = read_stored(dev, self.debug)?;
        let frame = light_frame(&raw, raw[P_PROFILE], l, minutes);
        // A lighting write sent soon after another can be answered "not stored" (7): send it again.
        let mut last = Error::Timeout(0);
        for _ in 0..3 {
            match exchange(dev, &frame, CMD_ID, self.debug) {
                Ok(_) => return Ok(()),
                Err(e @ (Error::Rejected(7) | Error::Timeout(_))) => {
                    last = e;
                    sleep(Duration::from_millis(600));
                }
                Err(e) => return Err(e),
            }
        }
        Err(last)
    }

    pub(crate) fn model_i_sleep(&self) -> Result<Option<u16>> {
        let (_, minutes) = self.model_i_light()?;
        Ok(if minutes == 255 { None } else { Some(minutes as u16 * 60) })
    }

    pub(crate) fn model_i_set_sleep(&self, secs: Option<u16>) -> Result<()> {
        let (l, _) = self.model_i_light()?;
        let minutes = secs.map_or(255, |s| (s / 60).clamp(1, 254) as u8);
        self.model_i_write_light(&l, minutes)
    }

    pub(crate) fn i2_set_profile(&self, p: u8) -> Result<()> {
        let dev = self.packet()?;
        if self.model.protocol == Protocol::ModelI2Wireless {
            dev.send_feature_report(&i2w_select(self.link, p)).map_err(hid_err)?;
            sleep(Duration::from_millis(150));
        } else {
            dev.send_feature_report(&i2_report(0x01, p)).map_err(hid_err)?;
            sleep(Duration::from_millis(50));
        }
        self.remember(|r| r.current = p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Start of profile 1 as read from a real Model I (OpenMouse capture "dpi-before").
    fn captured() -> Vec<u8> {
        let head = "a001000000000000000000000000000001010000000402900190012003200340064006800c800c000001030000788500ffff000000ffff000000ff";
        let mut v: Vec<u8> = (0..head.len()).step_by(2).map(|i| u8::from_str_radix(&head[i..i + 2], 16).unwrap()).collect();
        v.resize(BULK_LEN, 0);
        v
    }

    #[test]
    fn model_i_round_trip() {
        let raw = captured();
        let mut p = decode(&raw).unwrap();
        assert_eq!(p.stages.iter().map(|s| s.dpi).collect::<Vec<_>>(), [400, 800, 1600, 3200]);
        assert_eq!((p.active, p.polling), (1, Some(1000)));

        let same = performance_frame(&raw, &p);
        assert_eq!(same[16..46], raw[17..47]);
        assert_eq!(same[..6], [0xA0, 0x0D, 0x1F, 0, 0, 1]);

        p.stages[0].dpi = 450;
        p.polling = Some(500);
        let out = performance_frame(&raw, &p);
        assert_eq!(out[16], 2);
        assert_eq!(out[22..26], [0xC2, 0x01, 0xC2, 0x01]);
        assert_eq!(out[50..55], [raw[48], raw[49], raw[50], 1, 1]);
    }

    #[test]
    fn model_i2_packet() {
        let p = Profile {
            stages: vec![Stage { dpi: 400, color: [1, 2, 3] }, Stage { dpi: 26000, color: [4, 5, 6] }],
            active: 1,
            lod: 1,
            motion_sync: false,
            polling: Some(500),
            debounce: [4, 0, 0, 0, 0, 0],
        };
        let out = i2_performance(2, &p);
        assert_eq!(out[..8], [7, 4, 2, 2, 2, 2, 4, 3]);
        assert_eq!(out[16..21], [0, 8, 1, 2, 3]);
        assert_eq!(out[24..29], [0x02, 0x08, 4, 5, 6]);
    }

    #[test]
    fn model_i2_wireless_packets() {
        let p = Profile {
            stages: vec![Stage { dpi: 400, color: [1, 2, 3] }, Stage { dpi: 26000, color: [4, 5, 6] }],
            active: 1,
            lod: 1,
            motion_sync: false,
            polling: Some(500),
            debounce: [4, 0, 0, 0, 0, 0],
        };
        let cable = i2w_performance(Link::Wired, 2, &p);
        assert_eq!(cable.len(), 1);
        assert_eq!(cable[0][..9], [3, 4, 250, 2, 1, 2, 2, 4, 3]);
        assert_eq!(cable[0][16..21], [8, 0, 1, 2, 3]);
        assert_eq!(cable[0][24..29], [0x08, 0x02, 4, 5, 6]);

        let dongle = i2w_performance(Link::Wireless, 2, &p);
        assert_eq!(dongle.len(), 4);
        assert_eq!(dongle[0][..5], [3, 4, 251, 0, 2]);
        assert_eq!(dongle[0][5..10], [1, 2, 2, 4, 3]);
        assert_eq!(dongle[1][..5], [3, 4, 251, 1, 2]);
        assert_eq!(dongle[0][11..16], [8, 0, 1, 2, 3]);
        assert_eq!(dongle[1][5..10], [0x08, 0x02, 4, 5, 6]);
        assert_eq!(i2w_select(Link::Wired, 3)[..4], [3, 1, 250, 3]);
        assert_eq!(i2w_select(Link::Wireless, 3)[..4], [3, 1, 251, 3]);
    }

    #[test]
    fn model_i_lighting_block() {
        let mut raw = vec![0u8; BULK_LEN];
        raw[P_PROFILE] = 1;
        raw[L_OFF] = 1; // single colour
        raw[L_OFF + 1..L_OFF + 4].copy_from_slice(&[9, 8, 7]);
        raw[L_OFF + 40] = 80;
        raw[L_OFF + 42] = 30;
        raw[L_OFF + 43] = 5;
        let (l, sleep) = light_decode(&raw).unwrap();
        assert_eq!((l.effect, l.color, l.brightness, l.speed, sleep), (Effect::Solid, [9, 8, 7], 80, 30, 5));

        let new = Lighting { effect: Effect::Matrix, color: [1, 2, 3], speed: 40, brightness: 60 };
        let f = light_frame(&raw, 1, &new, 255);
        assert_eq!(f[..6], [0xA1, 0x0C, 0, 0, 0, 1]);
        assert_eq!((f[16], f[56], f[58], f[59], f[60]), (4, 60, 40, 255, 1));
        assert_eq!(f[17..20], [1, 2, 3]);
        raw[L_OFF + 41] = 1;
        assert!(light_decode(&raw).is_none());
    }
}
