//! gdpi: command-line control for Glorious Mice.

use inglorious::*;
use std::process::ExitCode;

const USAGE: &str = "\
gdpi: command-line tool for Glorious Mice

USAGE:
    gdpi [--profile N] <command> [args]

COMMANDS:
    status                    Show everything (default)
    battery                   Battery level
    dpi <value>               Set DPI of the active stage (100-26000)
    stages <dpi>... [--active N]
                              Replace DPI stages, e.g. `gdpi stages 400 800 1600`
    stage <n>                 Switch to DPI stage n (1-based)
    profile <n>               Switch the mouse to profile n (1-3)
    poll <hz>                 Polling rate: 125 | 250 | 500 | 1000
    lod <low|high>            Lift-off distance
    motionsync <on|off>       Motion sync
    debounce <ms>             Click debounce, 0-16 ms
    sleep <minutes|never>     Wireless sleep timeout (global)
    lighting [effect] [--color RRGGBB] [--speed 0-100] [--brightness 0-100]
                              RGB lighting for all profiles. Effects: off glorious wave
                              breathing solid matrix rainbow heartbeat digital.
                              Only the options you give are changed
    raw <dest> <cat> <cmd> <len> [bytes...]
                              Advanced: send a raw packet (hex values)

OPTIONS:
    -p, --profile N           Edit profile N instead of the active one
    INGLORIOUS_DEBUG=1             Print raw HID packets
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn arg<T: std::str::FromStr>(args: &[String], i: usize, what: &str) -> Result<T> {
    args.get(i)
        .ok_or_else(|| Error::Invalid(format!("missing {what}\n\n{USAGE}")))?
        .parse()
        .map_err(|_| Error::Invalid(format!("invalid {what}: {}", args[i])))
}

fn parse_hex(s: &str) -> Result<u8> {
    let t = s.trim_start_matches("0x");
    u8::from_str_radix(t, 16).map_err(|_| Error::Invalid(format!("bad hex byte: {s}")))
}

fn take_opt(args: &mut Vec<String>, names: &[&str]) -> Result<Option<String>> {
    if let Some(i) = args.iter().position(|a| names.contains(&a.as_str())) {
        if i + 1 >= args.len() {
            return Err(Error::Invalid(format!("{} needs a value", args[i])));
        }
        let v = args.remove(i + 1);
        args.remove(i);
        return Ok(Some(v));
    }
    Ok(None)
}

fn run() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let profile_opt: Option<u8> = take_opt(&mut args, &["-p", "--profile"])?
        .map(|v| v.parse().map_err(|_| Error::Invalid("bad --profile".into())))
        .transpose()?;
    let cmd = args.first().cloned().unwrap_or_else(|| "status".into());

    if matches!(cmd.as_str(), "help" | "-h" | "--help" | "/?") {
        print!("{USAGE}");
        return Ok(());
    }

    let m = Mouse::open()?;
    let cur = m.current_profile()?;
    let p = profile_opt.unwrap_or(cur);
    let caps = m.caps();
    let check_dpi = |v: u16| -> Result<()> {
        if (caps.dpi_min..=caps.dpi_max).contains(&v) {
            Ok(())
        } else {
            Err(Error::Invalid(format!("DPI must be {}-{} on the {}", caps.dpi_min, caps.dpi_max, m.model.name)))
        }
    };

    match cmd.as_str() {
        "status" => status(&m)?,
        "battery" => {
            let b = m.battery()?;
            println!("{}%{}", b.percent, if b.charging { " (charging)" } else { "" });
        }
        "dpi" => {
            let v: u16 = arg(&args, 1, "DPI value")?;
            check_dpi(v)?;
            let mut prof = m.read_profile(p)?;
            let i = prof.active;
            prof.stages[i].dpi = v;
            m.set_dpi_stages(p, &prof.stages)?;
            m.set_active_stage(p, i)?;
            // Show what the mouse actually stored (it may round to its DPI step).
            let now = m.read_profile(p).map(|x| x.active_dpi()).unwrap_or(v);
            println!("Profile {p}, stage {}: {now} DPI", i + 1);
        }
        "stages" => {
            let mut rest = args[1..].to_vec();
            let active: Option<usize> = take_opt(&mut rest, &["--active", "-a"])?
                .map(|v| v.parse().map_err(|_| Error::Invalid("bad --active".into())))
                .transpose()?;
            let dpis: Vec<u16> = rest
                .iter()
                .map(|s| s.parse::<u16>().map_err(|_| Error::Invalid(format!("bad DPI: {s}"))))
                .collect::<Result<_>>()?;
            if dpis.is_empty() || dpis.len() > caps.max_stages {
                return Err(Error::Invalid(format!("give 1-{} DPI values", caps.max_stages)));
            }
            for &d in &dpis {
                check_dpi(d)?;
            }
            let old = m.read_profile(p)?;
            let stages: Vec<Stage> = dpis
                .iter()
                .enumerate()
                .map(|(i, &dpi)| Stage {
                    dpi,
                    color: old.stages.get(i).map(|s| s.color).unwrap_or(DEFAULT_COLORS[i]),
                })
                .collect();
            let idx = match active {
                Some(n) if n >= 1 && n <= stages.len() => n - 1,
                Some(_) => return Err(Error::Invalid("--active out of range".into())),
                None => old.active.min(stages.len() - 1),
            };
            m.set_dpi_stages(p, &stages)?;
            m.set_stage_colors(p, &stages)?;
            m.set_active_stage(p, idx)?;
            let now = m.read_profile(p).map(|x| x.stages).unwrap_or(stages);
            println!("Profile {p}: {}", fmt_stages(&now, idx));
        }
        "stage" => {
            let n: usize = arg(&args, 1, "stage number")?;
            let prof = m.read_profile(p)?;
            if n < 1 || n > prof.stages.len() {
                return Err(Error::Invalid(format!("profile {p} has {} stages", prof.stages.len())));
            }
            m.set_active_stage(p, n - 1)?;
            println!("Profile {p}: stage {n} ({} DPI)", prof.stages[n - 1].dpi);
        }
        "profile" => {
            let n: u8 = arg(&args, 1, "profile number")?;
            m.set_profile(n)?;
            let prof = m.read_profile(n)?;
            println!("Active profile: {n} ({} DPI)", prof.active_dpi());
        }
        "poll" => {
            let hz: u16 = arg(&args, 1, "polling rate")?;
            m.set_polling(p, hz)?;
            println!("Profile {p}: polling {hz} Hz");
        }
        "lod" => {
            let v = match args.get(1).map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("low" | "0" | "1mm") => 0,
                Some("high" | "1" | "2mm") => 1,
                _ => return Err(Error::Invalid("lod must be low or high".into())),
            };
            m.set_lod(p, v)?;
            println!("Profile {p}: lift-off {}", caps.lod_labels[v as usize]);
        }
        "motionsync" | "ms" => {
            let on = match args.get(1).map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("on" | "1" | "true") => true,
                Some("off" | "0" | "false") => false,
                _ => return Err(Error::Invalid("motionsync must be on or off".into())),
            };
            m.set_motion_sync(p, on)?;
            println!("Profile {p}: motion sync {}", if on { "on" } else { "off" });
        }
        "debounce" => {
            let ms: u8 = arg(&args, 1, "debounce ms")?;
            m.set_debounce(p, ms)?;
            println!("Profile {p}: debounce {ms} ms");
        }
        "sleep" => {
            let v = args.get(1).ok_or_else(|| Error::Invalid("sleep needs minutes or 'never'".into()))?;
            let secs = if v.eq_ignore_ascii_case("never") {
                None
            } else {
                let min: u16 = v.parse().map_err(|_| Error::Invalid("bad minutes".into()))?;
                if !(1..=60).contains(&min) {
                    return Err(Error::Invalid("sleep must be 1-60 minutes or 'never'".into()));
                }
                Some(min * 60)
            };
            m.set_sleep(secs)?;
            println!("Sleep: {}", fmt_sleep(secs));
        }
        "lighting" => {
            let mut rest: Vec<String> = args[1..].to_vec();
            let color = take_opt(&mut rest, &["--color"])?;
            let speed = take_opt(&mut rest, &["--speed"])?;
            let brightness = take_opt(&mut rest, &["--brightness"])?;
            let mut l = m.lighting().ok_or(Error::Unsupported)?;
            if let Some(e) = rest.first() {
                l.effect = Effect::parse(e).ok_or_else(|| Error::Invalid(format!("unknown effect '{e}'")))?;
            }
            if let Some(c) = color {
                let v = u32::from_str_radix(c.trim_start_matches('#'), 16)
                    .ok()
                    .filter(|v| *v <= 0xFFFFFF && c.trim_start_matches('#').len() == 6)
                    .ok_or_else(|| Error::Invalid("colour must be 6 hex digits, e.g. ff8800".into()))?;
                l.color = [(v >> 16) as u8, (v >> 8) as u8, v as u8];
            }
            for (v, slot, what) in [(speed, &mut l.speed, "speed"), (brightness, &mut l.brightness, "brightness")] {
                if let Some(v) = v {
                    *slot = v.parse::<u8>().ok().filter(|v| *v <= 100).ok_or_else(|| Error::Invalid(format!("{what} must be 0-100")))?;
                }
            }
            m.set_lighting(&l)?;
            println!("Lighting: {}", fmt_lighting(&l));
        }
        "raw" => {
            let dest = parse_hex(args.get(1).map(String::as_str).unwrap_or(""))?;
            let cat = parse_hex(args.get(2).map(String::as_str).unwrap_or(""))?;
            let c = parse_hex(args.get(3).map(String::as_str).unwrap_or(""))?;
            let len = parse_hex(args.get(4).map(String::as_str).unwrap_or(""))?;
            let data: Vec<u8> = args.iter().skip(5).map(|s| parse_hex(s)).collect::<Result<_>>()?;
            let r = m.transact(dest, cat, c, len, &data)?;
            println!("{}", hex(&r));
        }
        other => return Err(Error::Invalid(format!("unknown command '{other}'\n\n{USAGE}"))),
    }
    Ok(())
}

fn fmt_stages(stages: &[Stage], active: usize) -> String {
    stages
        .iter()
        .enumerate()
        .map(|(i, s)| if i == active { format!("[{}]", s.dpi) } else { s.dpi.to_string() })
        .collect::<Vec<_>>()
        .join("  ")
}

fn fmt_lighting(l: &Lighting) -> String {
    let mut v = vec![l.effect.label().to_string()];
    if l.effect.uses_color() {
        v.push(format!("#{:02x}{:02x}{:02x}", l.color[0], l.color[1], l.color[2]));
    }
    if l.effect.uses_speed() {
        v.push(format!("speed {}", l.speed));
    }
    v.push(format!("brightness {}", l.brightness));
    v.join("  ·  ")
}

fn fmt_sleep(s: Option<u16>) -> String {
    match s {
        None => "never".into(),
        Some(s) if s % 60 == 0 => format!("{} min", s / 60),
        Some(s) => format!("{s} s"),
    }
}

fn status(m: &Mouse) -> Result<()> {
    let s = m.snapshot()?;
    let fw = match &s.fw_dongle {
        Some(d) => format!("mouse {} / dongle {d}", s.fw_mouse),
        None => s.fw_mouse.clone(),
    };
    let c = s.caps;
    println!("Glorious {}  ·  {}  ·  {:04X}:{:04X}  ·  firmware {fw}", s.model, s.link, s.usb_id.0, s.usb_id.1);
    if let Some(b) = s.battery {
        println!("Battery   {}%{}", b.percent, if b.charging { " (charging)" } else { "" });
    }
    if c.sleep {
        println!("Sleep     {}", fmt_sleep(s.sleep_secs));
    }
    if let Some(l) = s.lighting {
        println!("Lighting  {}", fmt_lighting(&l));
    }
    println!();
    for (i, p) in s.profiles.iter().enumerate() {
        let n = i as u8 + 1;
        let mark = if n == s.current_profile && c.profiles > 1 { "*" } else { " " };
        println!("{mark} Profile {n}   DPI {}", fmt_stages(&p.stages, p.active));
        let mut extra = vec![format!("poll {}", p.polling.map(|h| format!("{h} Hz")).unwrap_or_else(|| "?".into()))];
        if c.lod {
            extra.push(format!("lift-off {}", c.lod_labels[p.lod.min(1) as usize]));
        }
        if c.motion_sync {
            extra.push(format!("motion sync {}", if p.motion_sync { "on" } else { "off" }));
        }
        if c.debounce.is_some() {
            extra.push(format!("debounce {} ms", p.debounce[0]));
        }
        println!("              {}", extra.join("  ·  "));
    }
    println!("\n{}[ ] = active DPI stage", if c.profiles > 1 { "* = active profile, " } else { "" });
    if !c.readback {
        println!("Note: this mouse can't report its settings; these are what Inglorious last wrote.");
    }
    Ok(())
}
