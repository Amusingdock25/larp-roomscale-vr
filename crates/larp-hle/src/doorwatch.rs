//! Session 34 DOORS (RE, diagnostics): record the nearest car's memory while the title opens and closes its doors, to
//! find the door state (the open ratio the swing would drive).
//!
//! `VICTORY_VR_DOOR_WATCH=<windows path prefix>` (e.g. `Z:\...\data\larp\logs\dw-NAME`): once in play with a vehicle
//! within 6 m, the nearest one is locked and its memory is sampled `VICTORY_VR_DOOR_WATCH_HZ` (default 5) times a second
//! for `VICTORY_VR_DOOR_WATCH_SECS` (default 45) on a thread of its own:
//! - the pool element (256 B),
//! - every component of the entity (the registry as `doorprobe::skel_probe` / `vehicle::veh_seat_comp`; up to 16 KiB each),
//! - one pointer level: the heap pointers found in those at lock time (0x200 B each, up to `MAX_PTRS`).
//! `<prefix>.txt` lists the regions (index, tag, address, length) and `<prefix>.bin` holds fixed-size samples: f64 unix
//! time, u8 seat (0 none, 1 driver, 2 pilot, 3 passenger), then per region a u8 "read ok" and its bytes.
//! `tools/check/s34-doorwatch.py` finds the floats that move with the doors. Every read goes through `ReadProcessMemory`.

use std::io::Write;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::doorprobe::read;

const MAX_PTRS: usize = 6000;
const PTR_BYTES: usize = 0x200;
const COMP_MAX: u64 = 0x4000;

fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap_or_default())
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap_or_default())
}

fn env_f(name: &str, d: f32) -> f32 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(d)
}

/// The components of a vehicle entity: (component index, address, size).
pub(crate) fn components(base: usize, handle: u32) -> Vec<(u64, u64, u64)> {
    let ent = u64::from(handle & 0x1_ffff);
    let ty = u64::from((handle >> 17) & 0x1f);
    let reg = base as u64 + 0x0abb_f3b0 + ty * 0x238;
    let Some(r) = read(reg, 0x40) else { return Vec::new() };
    let stride = u64::from(u32_at(&r, 0x14));
    let (map, pools) = (u64_at(&r, 0x20), u64_at(&r, 0x30));
    let mut out = Vec::new();
    if !(1..=512).contains(&stride) {
        return out;
    }
    for comp in 0..stride {
        let Some(sl) = read(map + (ent * stride + comp) * 2, 2) else { continue };
        let slot = u16::from_le_bytes([sl[0], sl[1]]);
        if slot == 0xffff {
            continue;
        }
        let Some(pe) = read(pools + comp * 16, 16) else { continue };
        let (pool_base, esz) = (u64_at(&pe, 0), u64_at(&pe, 8));
        if !(1..=0x4_0000).contains(&esz) || pool_base < 0x1_0000 {
            continue;
        }
        out.push((comp, pool_base + u64::from(slot) * esz, esz));
    }
    out
}

fn seat_code() -> u8 {
    match crate::vehicle::seat() {
        crate::vehicle::Seat::None => 0,
        crate::vehicle::Seat::Driver => 1,
        crate::vehicle::Seat::AircraftPilot => 2,
        crate::vehicle::Seat::Passenger => 3,
        crate::vehicle::Seat::BoatDriver => 4,
    }
}

fn run(prefix: String) {
    let hz = env_f("VICTORY_VR_DOOR_WATCH_HZ", 5.0).clamp(0.5, 30.0);
    let secs = env_f("VICTORY_VR_DOOR_WATCH_SECS", 45.0);
    // Wait for play and a car within 6 m.
    let (base, car) = loop {
        std::thread::sleep(Duration::from_millis(250));
        let Some(base) = crate::vehicle::play_base() else { continue };
        let near = crate::doorprobe::nearby();
        let Some(v) = near.first().copied() else { continue };
        let Some(pp) = crate::vehicle::player_pose().and_then(|(_, t)| read(t + 0x30, 12)) else { continue };
        let p = [0, 4, 8].map(|o| f32::from_le_bytes(pp[o..o + 4].try_into().unwrap_or_default()));
        let d = (0..3).map(|i| (v.rows[3][i] - p[i]).powi(2)).sum::<f32>().sqrt();
        if d < 6.0 {
            break (base, v);
        }
    };
    // Session 34 `dw3`: a parked car carries fewer components than one the title has activated (10 against 29 in
    // `dw1`): the components are listed again every second while recording and new ones (+ their pointer tree) join.
    let depth = env_f("VICTORY_VR_DOOR_WATCH_DEPTH", 3.0) as usize;
    let node = (env_f("VICTORY_VR_DOOR_WATCH_BYTES", PTR_BYTES as f32) as usize).clamp(0x40, 0x4000) & !7;
    let max = env_f("VICTORY_VR_DOOR_WATCH_MAX", MAX_PTRS as f32) as usize;
    // (tag, address, length, sample it joined at)
    let mut regions: Vec<(String, u64, usize, u32)> = Vec::new();
    let mut seen: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let mut comps_known: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
    // Adds `roots` and the pointer tree below them; returns nothing (the new regions are the tail of `regions`).
    let mut add = |roots: Vec<(String, u64, usize)>, n: u32, regions: &mut Vec<(String, u64, usize, u32)>, crawl: bool| {
        let mut level = Vec::new();
        for (tag, at, len) in roots {
            if seen.insert(at) {
                level.push(regions.len());
                regions.push((tag, at, len, n));
            }
        }
        if !crawl {
            return;
        }
        for _ in 0..depth {
            let mut next = Vec::new();
            for i in level {
                let (tag, at, len, _) = regions[i].clone();
                let Some(d) = read(at, len) else { continue };
                for off in (0..len.saturating_sub(7)).step_by(8) {
                    let p = u64_at(&d, off);
                    if !(0x1_0000..(1u64 << 47)).contains(&p) || p & 7 != 0 || seen.contains(&p) || regions.len() >= max {
                        continue;
                    }
                    // In the image (code, globals): not a per-car allocation.
                    if p >= base as u64 && p < base as u64 + 0x1000_0000 {
                        continue;
                    }
                    if read(p, node).is_none() {
                        continue;
                    }
                    seen.insert(p);
                    next.push(regions.len());
                    regions.push((format!("{tag}>{off:x}"), p, node, n));
                }
            }
            level = next;
        }
    };
    let comp_roots = |known: &mut std::collections::HashMap<u64, u64>| -> Vec<(String, u64, usize)> {
        let mut v = Vec::new();
        for (comp, at, esz) in components(base, car.handle) {
            if known.get(&comp) != Some(&at) {
                let tag = if known.contains_key(&comp) { format!("comp{comp}@") } else { format!("comp{comp}") };
                known.insert(comp, at);
                v.push((tag, at, esz.min(COMP_MAX) as usize));
            }
        }
        v
    };
    // The model info is shared and static: read, not crawled (it took 2000 nodes in `dw3`). Components first.
    add(vec![("model".into(), car.model, 0x400)], 0, &mut regions, false);
    let roots = comp_roots(&mut comps_known);
    add(roots, 0, &mut regions, true);
    add(vec![("elem".into(), car.elem, 0x100)], 0, &mut regions, true);
    let Ok(f) = std::fs::File::create(format!("{prefix}.bin")) else { return };
    let mut f = std::io::BufWriter::with_capacity(1 << 20, f);
    // Per sample: f64 time, u8 seat, u32 new regions, each (u32 length, bytes: its first read), u32 changed words,
    // each (u32 region, u32 offset, u32 value). The header (`<prefix>.txt`, written at the end) lists the regions in
    // order with the sample each joined at.
    tracing::info!(car = format_args!("{:#x}", car.handle), regions = regions.len(), hz, secs, "VR: door watch: recording (dynamic)");
    let t0 = Instant::now();
    let period = Duration::from_secs_f32(1.0 / hz);
    let mut next = t0;
    let mut n = 0u32;
    let mut prev: Vec<Vec<u8>> = Vec::new();
    let mut worst = Duration::ZERO;
    let mut last_rescan = Instant::now();
    while t0.elapsed().as_secs_f32() < secs {
        let started = Instant::now();
        if last_rescan.elapsed() > Duration::from_secs(1) {
            last_rescan = Instant::now();
            let roots = comp_roots(&mut comps_known);
            if !roots.is_empty() {
                let before = regions.len();
                add(roots, n, &mut regions, true);
                tracing::info!(sample = n, new = regions.len() - before, total = regions.len(), "VR: door watch: new components");
            }
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        let _ = f.write_all(&now.to_le_bytes());
        let _ = f.write_all(&[seat_code()]);
        let new = regions.len() - prev.len();
        let _ = f.write_all(&(new as u32).to_le_bytes());
        for (_, at, len, _) in &regions[prev.len()..] {
            let d = read(*at, *len).unwrap_or_else(|| vec![0u8; *len]);
            let _ = f.write_all(&(*len as u32).to_le_bytes());
            let _ = f.write_all(&d);
            prev.push(d);
        }
        let mut ch: Vec<(u32, u32, u32)> = Vec::new();
        for (r, (_, at, len, joined)) in regions.iter().enumerate() {
            if *joined == n {
                continue;
            }
            let Some(d) = read(*at, *len) else { continue };
            for o in (0..len - len % 4).step_by(4) {
                if d[o..o + 4] != prev[r][o..o + 4] {
                    ch.push((r as u32, o as u32, u32_at(&d, o)));
                }
            }
            prev[r] = d;
        }
        let _ = f.write_all(&(ch.len() as u32).to_le_bytes());
        for (r, o, v) in ch {
            let _ = f.write_all(&r.to_le_bytes());
            let _ = f.write_all(&o.to_le_bytes());
            let _ = f.write_all(&v.to_le_bytes());
        }
        worst = worst.max(started.elapsed());
        n += 1;
        next += period;
        if let Some(w) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(w);
        }
    }
    let _ = f.flush();
    if let Ok(mut hdr) = std::fs::File::create(format!("{prefix}.txt")) {
        let _ = writeln!(hdr, "fmt dyn car {:#x} elem {:#x} model {:#x} base {:#x} hz {hz} secs {secs}", car.handle, car.elem, car.model, base);
        let _ = writeln!(hdr, "rows {:?}", car.rows);
        for (i, (tag, at, len, joined)) in regions.iter().enumerate() {
            let _ = writeln!(hdr, "{i} {tag} {at:#x} {len:#x} {joined}");
        }
    }
    tracing::info!(worst_sample_ms = worst.as_secs_f32() * 1000.0, samples = n, regions = regions.len(), "VR: door watch: done");
}

/// Starts the recorder thread once when `VICTORY_VR_DOOR_WATCH` is set (from the input poll).
pub(crate) fn poll() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    let Ok(prefix) = std::env::var("VICTORY_VR_DOOR_WATCH") else { return };
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("door-watch".into()).spawn(move || run(prefix));
    });
}

/// Session 34 (doors RE): `VICTORY_VR_DOOR_POKE=<comp>>off>off..:<field off>` (hex, e.g. `42>18>708>300:110`): once in
/// play with a car within 6 m, the nearest car's chain is followed (component `comp`, then a pointer at each `off`) and
/// the f32 at the field is written 30 times a second along a ramp: 0 for 3 s, up to `VICTORY_VR_DOOR_POKE_MAX` (default
/// 1) over 3 s, held 4 s, down over 3 s, 0 after (13 s; logged once a second with what the field read before the write).
/// Writes go through `WriteProcessMemory` on our own process (a dead page fails the call, it does not fault).
pub(crate) fn poke_poll() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    let Ok(spec) = std::env::var("VICTORY_VR_DOOR_POKE") else { return };
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("door-poke".into()).spawn(move || poke(spec));
    });
}

fn parse_hex(s: &str) -> Option<u64> {
    u64::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()
}

/// The field's address on `handle`'s chain.
pub(crate) fn chain_addr(base: usize, handle: u32, comp: u64, offs: &[u64], field: u64) -> Option<u64> {
    let (_, mut p, _) = components(base, handle).into_iter().find(|c| c.0 == comp)?;
    for o in offs {
        let d = read(p + o, 8)?;
        p = u64_at(&d, 0);
        if !(0x1_0000..(1u64 << 47)).contains(&p) {
            return None;
        }
    }
    Some(p + field)
}

pub(crate) fn write_f32(at: u64, v: f32) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    let b = v.to_le_bytes();
    let mut done = 0usize;
    // SAFETY: our own process (pseudo handle -1); the source is ours; a bad target fails the call.
    let ok = unsafe { WriteProcessMemory(-1isize as _, at as _, b.as_ptr().cast(), 4, &mut done) };
    ok != 0 && done == 4
}

fn poke(spec: String) {
    let Some((chain, field)) = spec.split_once(':') else { return };
    let Some(field) = parse_hex(field) else { return };
    let mut parts = chain.split('>').filter_map(parse_hex);
    let Some(comp) = parts.next() else { return };
    let offs: Vec<u64> = parts.collect();
    let max = env_f("VICTORY_VR_DOOR_POKE_MAX", 1.0);
    let car = loop {
        std::thread::sleep(Duration::from_millis(250));
        let Some(_) = crate::vehicle::play_base() else { continue };
        let Some(v) = crate::doorprobe::nearby().first().copied() else { continue };
        break v;
    };
    // Let the title settle the car (it re-creates the components on activation: `dw4`).
    std::thread::sleep(Duration::from_secs(env_f("VICTORY_VR_DOOR_POKE_WAIT", 8.0) as u64));
    tracing::info!(car = format_args!("{:#x}", car.handle), spec, "VR: door poke: start");
    let t0 = Instant::now();
    let mut last_log = Instant::now() - Duration::from_secs(2);
    loop {
        let t = t0.elapsed().as_secs_f32();
        if t > 16.0 {
            break;
        }
        let v = if t < 3.0 {
            0.0
        } else if t < 6.0 {
            max * (t - 3.0) / 3.0
        } else if t < 10.0 {
            max
        } else if t < 13.0 {
            max * (13.0 - t) / 3.0
        } else {
            0.0
        };
        let Some(base) = crate::vehicle::play_base() else {
            std::thread::sleep(Duration::from_millis(33));
            continue;
        };
        let at = chain_addr(base, car.handle, comp, &offs, field);
        let before = at.and_then(|a| read(a, 4)).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let ok = at.is_some_and(|a| write_f32(a, v));
        if last_log.elapsed() > Duration::from_secs(1) {
            last_log = Instant::now();
            tracing::info!(t, v, before = ?before, ok, at = ?at.map(|a| format!("{a:#x}")), "VR: door poke");
        }
        std::thread::sleep(Duration::from_millis(33));
    }
    tracing::info!("VR: door poke: done");
}
