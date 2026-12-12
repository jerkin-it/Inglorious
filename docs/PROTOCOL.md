# Model D2 Pro Wireless: HID protocol

Notes for anyone who wants to build their own tool, or add support for another
mouse. The protocol was taken from Glorious CORE's `resources/app.asar` (an Electron app;
the logic is in plain JavaScript in the class `MouseV2ProDeviceHandler`). Each
command below was then confirmed on real hardware (mouse and dongle firmware 1.0.8.0).

Glorious CORE uses the same handler for the Model O 2 Pro, Model D/O Pro, the Model D/O Minus
Wireless, Series One/Two Pro and a few others, so most of this probably applies to
them too. That isn't verified.

## Device

| | VID | PID | Config interface |
|---|---|---|---|
| Wireless dongle | `0x258A` | `0x2034` | usage page `0xFFFF`, usage `0x00` (interface MI_02) |
| USB cable | `0x258A` | `0x201A` | same |

## Packet format

Every command is a 65-byte **feature report** with report ID `0`. Send it with
`HidD_SetFeature`, then read the reply with `HidD_GetFeature` on the same report.

```
request : 00 | 00     | 00 | dest | len | cat | cmd | data...
reply   : 00 | status | 00 | dest | len | cat | cmd | data...
```

- `dest`: `02` = the mouse (through the dongle or the cable), `00` = the dongle itself
- `status`:
  - `A1` OK
  - `A0` busy (poll again)
  - `A2` failed (resend)
  - `A3` unsupported
  - `A4` the dongle can't reach the mouse (asleep or switched off)
- A reply belongs to your request only if `cat` and `cmd` are echoed back. Otherwise it's
  left over from an earlier command, so poll again.

Below, `P` is the profile number (1–3). Multi-byte values are big-endian.

## Writes

| What | cat | cmd | len | data |
|---|---|---|---|---|
| DPI stages | 01 | 01 | n·4+2 | `P n (Xhi Xlo Yhi Ylo)×n`, n ≤ 6 |
| Active stage | 01 | 02 | 2 | `P stage` (1-based) |
| Motion sync | 01 | 09 | 2 | `P 0/1` |
| Polling rate | 01 | 0A | 3 | `P wired wireless`, rate codes: 125=`08` 250=`04` 500=`02` 1000=`01` (Glorious CORE also defines 2000=`20` 4000=`40` 8000=`80` for 4K/8K models) |
| Lift-off distance | 01 | 0B | 2 | `P 0/1` (low/high) |
| Stage colours | 02 | 01 | 19 | `P (R G B)×6` |
| Switch profile | 00 | 05 | 1 | `P` |
| Sleep timeout | 00 | 07 | 2 | seconds (u16), `FFFF` = never |
| Debounce | 00 | 08 | 7 | `P ms 0 0 0 0 0` (advanced mode: `P bp br ap ar lo 0`) |
| LED effect\* | 02 | 00 | k | `P FF effect 0 speed RGB…` |
| LED brightness\* | 02 | 02 | 2 | `1/0 (wired/wireless) value` |

\* The lighting commands are in the shared handler, but the D2 Pro has no RGB.

## Reads

Glorious CORE never reads settings back; it only remembers what it last sent.
These reads were found by probing.

| What | dest | cat | cmd | data → reply |
|---|---|---|---|---|
| Firmware | 02 / 00 | 00 | 81 | → `maj min patch rev PIDhi PIDlo` |
| Battery | 02 | 00 | 83 | → `charging percent` |
| Current profile | 02 | 00 | 85 | → `P` |
| Sleep timeout | 02 | 00 | 87 | → `secs_hi secs_lo` |
| Debounce | 02 | 00 | 88 | `P` → `P b0..b5` |
| Polling rate | 02 | 01 | 80 | `P` → `P rate_code` |
| DPI stages | 02 | 01 | 81 | `P` → `P n (X Y)×n` |
| Active stage | 02 | 01 | 82 | `P` → `P stage` |
| Motion sync | 02 | 01 | 89 | `P` → `P 0/1` |
| Lift-off distance | 02 | 01 | 8B | `P` → `P 0/1` |
| Stage colours | 02 | 02 | 81 | `P` → `P (RGB)×6` |

`01 8A`, the read that would mirror the polling-rate write `0A`, returns `A3` (unsupported).

## Quirks

- Glorious CORE's "1.0 mm" and "2.0 mm" lift-off options both send `1`, so it's
  not known which physical distance each firmware value maps to.
- DPI doesn't have to be a multiple of 50 (the firmware accepted 810), even though
  CORE's slider steps in 50s.
- The sleep timeout is sent in seconds. CORE converts minutes × 60.

## Trying it yourself

`gdpi raw <dest> <cat> <cmd> <len> [bytes…]` sends any packet and prints the reply
data. Set `INGLORIOUS_DEBUG=1` to print every packet in both directions:

```
> set INGLORIOUS_DEBUG=1
> gdpi raw 02 00 83 02
>> 00 00 00 02 02 00 83 00
<< 00 a1 00 02 02 00 83 00 61 00
00 61          <- not charging, 97 %
```

## Model I, wired (`22D4:1503`)

Interface 1, usage page `0xFF01`, usage 2. Feature reports `0xA1` (64 bytes, commands) and
`0xA0` (1041 bytes, profiles); lengths include the report ID. After each write, GET the answer:
byte 1 is the status (1 = done, 3/4 = busy). Layout from the OpenMouse project's hardware captures.

| Command | Bytes |
|---|---|
| Active profile | `A1 0B 03`; answer byte 16 = 1..3 |
| Read profile | `A1 0B 07`, profile at byte 5; 1041-byte answer |
| Write performance | `A0 0D 1F`, profile at 5; bytes 16-45 = stored bytes 17-46, then six `R G B 01 stage` records from byte 50 |

Stored profile: 17 polling (8/4/2/1 = 125..1000 Hz), 18 debounce ms, 19 angle snap, 20 lift-off
(mm - 1), 21 stage count, 22 active stage (1-based), 23.. six little-endian X/Y DPI pairs,
48.. six RGB colours.

## Model I 2 Wired (`320F:831A`)

Usage page `0xFF01`, usage 1. One 264-byte feature report, ID 7. Write-only. From Glorious CORE.

| Command | Bytes |
|---|---|
| Select profile | `07 01 profile` |
| Write performance | `07 04 profile`, then from byte 3: active stage (1-based), stage count, lift-off mm, debounce ms, polling (1..4 = 125..1000 Hz), motion sync; from data offset 13, 8 bytes per stage: DPI / 50 (big-endian), R, G, B |

## Model I 2 Wireless (`093A:821A` cable, `093A:821D` dongle)

Usage page `0xFF00`, usage 1. 64-byte feature reports, ID 3, write-only. From Glorious CORE's
`MouseV2DeviceHandler` (Bluetooth, `821B`, uses 21-byte ID 5 reports and isn't supported).
`P` is the profile (1-3). Frames are sent 150 ms apart.

| Command | Cable | Dongle |
|---|---|---|
| Select profile | `03 01 FA P` | `03 01 FB P` |
| Write performance | `03 04 FA P`, then 60 data bytes | four frames `03 04 FB i P`, `i` = 0..3, then data bytes 0-10, 11-20, 21-30, 31-40 |

Data bytes: 0 active stage (0-based, as CORE sends it), 1 stage count, 2 lift-off mm, 3 debounce ms,
4 polling (1..4 = 125..1000 Hz), 5 motion sync. Stages: cable from byte 12, dongle from byte 6; 8 bytes
(cable) or 5 bytes (dongle) each: DPI / 50 (little-endian), R, G, B.

## Lighting

From Glorious CORE; not confirmed on hardware. Effect numbers are shared: 0 off, 1 Glorious, 2 wave,
3 breathing, 4 solid, 5 matrix, 6 rainbow, 7 heartbeat, 8 digital. Speed and brightness are 0-100 in
the app; none of these mice report lighting, so Inglorious remembers what it wrote.

- **Model O Wireless / Classic** (`02 00`, per profile): `P FF effect 00 speed [R G B]`, len = data length.
  Speed = `(105 - s) / 5` (heartbeat and digital: `(105 - s) * 2`), s clamped to 5-100. Wave sends `FF 00 00`.
  Brightness `02 02`: `01 v` (cable) and `00 v` (wireless), v = brightness x 255 / 100.
- **Model I 2 Wired**: report 7: `07 02 P effect rate bright`, rate = s / 5 (min 1), bright = b / 5 (0 stays 0,
  1-4 become 1). Colour at byte 16 + 3 x slot: breathing 0, solid 6, matrix 7.
- **Model I 2 Wireless**: report 3: cable `03 02 FA P effect` then 26 data bytes, dongle `03 02 FB i P effect` then
  data in chunks of 8, 9, 9 bytes (`i` = 0..2). Data: rate, bright, colour count, rate, bright, colour at byte 5 (dongle) or 11 (cable).

No inactivity timer is known for the Model I and Model I 2 (Glorious CORE doesn't set one).
- **Model D / O wired** (config block, byte offsets with the report ID at 0): effect at `0x35` (0 off, 1 Glorious, 2 static,
  5 random breathing, 9 wave, `0x0A` single-colour breathing). Brightness (high nibble, 1-4) and speed (low nibble, 1-3) at `0x36`
  Glorious, `0x38` static, `0x54` random breathing, `0x7C` wave, `0x7D` breathing. Colour as R, B, G at `0x39` (static) and
  `0x7E` (breathing). `0xFF` in the effect byte means no LEDs. Layout from the OpenMouse project, libratbag and OpenRGB; read back and
  rewritten with the rest of the block. Confirmed on a Model D (`258A:0033`, firmware V102): the settings read back after writing.
- **Model I wired**: command `A1 0C` (profile at 5): effect at 16, 13 RGB slots at 17-55, brightness 56 (0-100), speed 58 (0-100),
  LED sleep minutes at 59 (255 never), colour count 60. Stored copy at 147 of the profile. Effect numbers: 0 off, 1 single, 2 wave,
  4 breathing single, 6 breathing RGB, 16 Glorious, 17 tail, 19 rave, 21 seamless breathing. From OpenMouse's hardware notes.
