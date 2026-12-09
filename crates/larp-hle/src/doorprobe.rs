//! Session 33 DOORS: the title's vehicles near the player, for the VR car doors (`larp_gpu::vr::doors`).
//!
//! The vehicle entity pool is at `image + 0xabbe7d0` (session 33 run `doors-p4`: pool header storage (+0), element
//! size (u32 +8, 256 here), flags pointer (+0x28), occupancy mask (u32 +0x30) = 0x1ffff; the element's type byte at
//! +0x30 is 2 for vehicles). Per element: the entity transform at +0x40 (rows x = right, y = forward, z = up, then the
//! position at +0x70), the model info pointer at +0x20, the vehicle handle at +0x9c.
//!
//! Every read of title memory goes through `ReadProcessMemory` on our own process: a page that is not committed fails
//! the read (the first probe dereferenced directly and the title crashed, `doors-p3`). The pool is read in chunks of 64
//! KiB (one call per chunk, not per vehicle), and the scan runs at most every `SCAN_EVERY` (300 ms).
//!
//! `VICTORY_VR_DOOR_PROBE=<start s>[,<secs>]` also logs the scan (diagnostics, default off).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;

const VEH_POOL: usize = 0x0abb_e7d0;
const ENTITY_TYPE_VEHICLE: u8 = 2;
const MAX_SLOTS: usize = 4096;
const CHUNK_BYTES: usize = 0x1_0000;
const SCAN_EVERY: Duration = Duration::from_millis(300);
/// Vehicles farther than this from the player are not reported.
const RADIUS_M: f32 = 9.0;
const MAX_NEAR: usize = 6;

/// A vehicle near the player: its handle, its transform rows (x right, y forward, z up, then the position) and its
/// element address (for logs).
#[derive(Clone, Copy, Debug)]
pub(crate) struct NearVeh {
    pub handle: u32,
    pub rows: [[f32; 3]; 4],
    pub elem: u64,
    /// The model info pointer (element +0x20).
    pub model: u64,
}

struct Cache {
    at: Option<Instant>,
    near: Vec<NearVeh>,
    /// Session 33 `doors-d2` diagnostics: (vehicles in the pool, the nearest one's distance, whether the player's
    /// pose was readable, whether the title was in play) of the last scan.
    stats: (usize, f32, bool, bool),
}

static CACHE: Mutex<Cache> =
    Mutex::new(Cache { at: None, near: Vec::new(), stats: (0, f32::NAN, false, false) });

fn setting() -> Option<(f32, f32)> {
    static V: std::sync::OnceLock<Option<(f32, f32)>> = std::sync::OnceLock::new();
    *V.get_or_init(|| {
        let v: Vec<f32> =
            std::env::var("VICTORY_VR_DOOR_PROBE").ok()?.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        Some((*v.first()?, v.get(1).copied().unwrap_or(20.0)))
    })
}

/// `n` bytes at `at` in our own process, or `None` when any of them is not readable.
pub(crate) fn read(at: u64, n: usize) -> Option<Vec<u8>> {
    if at < 0x1_0000 || (at >> 47) != 0 || n == 0 {
        return None;
    }
    let mut buf = vec![0u8; n];
    let mut got = 0usize;
    // SAFETY: our own process (pseudo handle -1); the buffer is ours.
    let ok = unsafe { ReadProcessMemory(-1isize as _, at as _, buf.as_mut_ptr().cast(), n, &mut got) };
    (ok != 0 && got == n).then_some(buf)
}

fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap_or_default())
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap_or_default())
}
fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().unwrap_or_default())
}

/// The player's (position, forward) in the world.
type PlayerPose = ([f32; 3], [f32; 3]);

/// One scan of the vehicle pool around `player_t` (the player's transform base = player + 0x40). The rows are at base
/// +0x00 / +0x10 / +0x20 and the position at base +0x30 (= element +0x70 for a pool element, whose base is +0x40):
/// `doors-d4` found the player's position at +0x30 of the base (the first try read +0x70 and got NaN).
fn scan(base: usize, player_t: u64) -> (Vec<NearVeh>, (usize, f32), Option<PlayerPose>) {
    let mut stats = (0usize, f32::NAN);
    let Some(pt) = read(player_t + 0x30, 12) else { return (Vec::new(), stats, None) };
    let ppos = [f32_at(&pt, 0), f32_at(&pt, 4), f32_at(&pt, 8)];
    // Row 1 of the same transform (its forward) sits 0x10 further on.
    let pf = read(player_t + 0x10, 12).map(|f| [f32_at(&f, 0), f32_at(&f, 4), f32_at(&f, 8)]).unwrap_or([0.0, 1.0, 0.0]);
    let player = Some((ppos, pf));
    let mut out: Vec<(f32, NearVeh)> = Vec::new();
    let Some(slot) = read(base as u64 + VEH_POOL as u64, 8) else { return (Vec::new(), stats, player) };
    let pool = u64_at(&slot, 0);
    let Some(h) = read(pool, 0x40) else { return (Vec::new(), stats, player) };
    let (storage, esz, flags, occ) = (u64_at(&h, 0), u32_at(&h, 8) as usize, u64_at(&h, 0x28), u32_at(&h, 0x30));
    if !(0xa0..=0x4_0000).contains(&esz) || occ == 0 {
        return (Vec::new(), stats, player);
    }
    let Some(fl) = read(flags, MAX_SLOTS * 4) else { return (Vec::new(), stats, player) };
    let per_chunk = (CHUNK_BYTES / esz).max(1);
    let mut idx = 0usize;
    while idx < MAX_SLOTS {
        let n = per_chunk.min(MAX_SLOTS - idx);
        // Only chunks that hold a vehicle's occupancy are read (most of a pool is empty).
        let any = (idx..idx + n).any(|i| u32_at(&fl, i * 4) & occ == occ);
        if any && let Some(chunk) = read(storage + (idx * esz) as u64, n * esz) {
            for k in 0..n {
                if u32_at(&fl, (idx + k) * 4) & occ != occ {
                    continue;
                }
                let e = &chunk[k * esz..(k + 1) * esz];
                if e[0x30] != ENTITY_TYPE_VEHICLE {
                    continue;
                }
                let mut rows = [[0f32; 3]; 4];
                for (r, row) in rows.iter_mut().enumerate() {
                    for (c, v) in row.iter_mut().enumerate() {
                        *v = f32_at(e, 0x40 + r * 0x10 + c * 4);
                    }
                }
                let d = ((rows[3][0] - ppos[0]).powi(2) + (rows[3][1] - ppos[1]).powi(2) + (rows[3][2] - ppos[2]).powi(2)).sqrt();
                stats.0 += 1;
                if d.is_finite() && (stats.1.is_nan() || d < stats.1) {
                    stats.1 = d;
                }
                if d.is_finite() && d < RADIUS_M {
                    let elem = storage + ((idx + k) * esz) as u64;
                    out.push((d, NearVeh { handle: u32_at(e, 0x9c), rows, elem, model: u64_at(e, 0x20) }));
                }
            }
        }
        idx += n;
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    (out.into_iter().take(MAX_NEAR).map(|(_, v)| v).collect(), stats, player)
}

/// `VICTORY_VR_DOOR_TRACE=1` (session 33 doors, diagnostics): the nearest vehicle's model info once per handle, as
/// floats (the bounding box and the door geometry are in there; `tools/check/s33-model.py` looks for them).
pub(crate) fn trace_on() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| std::env::var("VICTORY_VR_DOOR_TRACE").is_ok_and(|v| v.trim() != "0"))
}

fn dump_model_once(near: &[NearVeh]) {
    static DONE: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    let Some(v) = near.first() else { return };
    let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
    if done.contains(&v.handle) || done.len() >= 12 || v.model < 0x1_0000 {
        return;
    }
    done.push(v.handle);
    let Some(m) = read(v.model, 0x200) else { return };
    let words: Vec<String> = (0..0x200 / 4).map(|i| format!("{:08x}", u32_at(&m, i * 4))).collect();
    tracing::info!(handle = format_args!("{:#x}", v.handle), model = format_args!("{:#x}", v.model), words = %words.join(" "), "VR: door model: info words (0x200 bytes)");
}

/// The vehicles near the player, scanned at most every 300 ms (empty out of play, on a foot-less pool, or when the
/// title's pool cannot be read). Called from the input poll (`gameinput::vr_input`).
pub(crate) fn nearby() -> Vec<NearVeh> {
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if c.at.is_some_and(|t| t.elapsed() < SCAN_EVERY) {
        return c.near.clone();
    }
    c.at = Some(Instant::now());
    let (base, pose) = (crate::vehicle::play_base(), crate::vehicle::player_pose());
    let (near, stats, _player) = match (base, pose) {
        (Some(base), Some((_, player_t))) => scan(base, player_t),
        _ => (Vec::new(), (0, f32::NAN), None),
    };
    if trace_on() {
        dump_model_once(&near);
    }
    c.near = near;
    c.stats = (stats.0, stats.1, pose.is_some(), base.is_some());
    c.near.clone()
}

/// `VICTORY_VR_DOOR_SKEL=1`: the skeleton probe, once, when a vehicle is near and the title is in play.
fn skel_probe_once() {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if DONE.load(std::sync::atomic::Ordering::Relaxed) || std::env::var("VICTORY_VR_DOOR_SKEL").is_err() {
        return;
    }
    let Some(base) = crate::vehicle::play_base() else { return };
    let Some(v) = nearby().first().copied() else { return };
    DONE.store(true, std::sync::atomic::Ordering::Relaxed);
    skel_probe(base, v);
}

/// Session 33 doors (item 4, RE, `VICTORY_VR_DOOR_SKEL=1`, once): the nearest vehicle's components through the
/// component registry (the way `vehicle::veh_seat_comp` reads it: registry `base+0xabbf3b0 + type*0x238`, stride
/// +0x14, map +0x20, pools +0x30, slot per component), and per component the ped's pose-holder layout (holder =
/// comp +0x898; bones u32 +0x1d4; skeleton data +0x18). The front door bone's joaat (0x6801c9cc) is searched in
/// the skeleton data. Only `read` (ReadProcessMemory) touches title memory.
fn skel_probe(base: usize, v: NearVeh) {
    let h = v.handle;
    let ent = u64::from(h & 0x1_ffff);
    let ty = u64::from((h >> 17) & 0x1f);
    let reg = base as u64 + 0x0abb_f3b0 + ty * 0x238;
    let Some(r) = read(reg, 0x40) else { return };
    let stride = u32_at(&r, 0x14) as u64;
    let map = u64_at(&r, 0x20);
    let pools = u64_at(&r, 0x30);
    tracing::info!(handle = format_args!("{h:#x}"), ty, stride, map = format_args!("{map:#x}"), pools = format_args!("{pools:#x}"), "VR: door skel: vehicle registry");
    for comp in 0..stride.min(40) {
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
        let cp = pool_base + u64::from(slot) * esz;
        // The four door bones' joaat hashes (front/rear, driver/passenger side) in this component, and in
        // what its pointers lead to (one level: the skeleton and its bone-id table are separate allocations).
        const DOOR_HASHES: [u32; 4] = [0x6801_c9cc, 0x9830_3b0f, 0xe179_bcee, 0x4162_8d75];
        let search = |data: &[u8]| -> Vec<(usize, u32)> {
            let mut out = Vec::new();
            for i in (0..data.len().saturating_sub(4)).step_by(4) {
                let w = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
                if DOOR_HASHES.contains(&w) {
                    out.push((i, w));
                    if out.len() >= 8 {
                        break;
                    }
                }
            }
            out
        };
        let Some(own) = read(cp, esz.min(0x2000) as usize) else { continue };
        let own_hits = search(&own);
        if !own_hits.is_empty() {
            tracing::info!(comp, esz, hits = ?own_hits, "VR: door skel: door hashes in the component");
        }
        let mut reads = 0;
        for off in (0..own.len().saturating_sub(8)).step_by(8) {
            let p = u64_at(&own, off);
            if reads >= 120 || !(0x1_0000..(1u64 << 47)).contains(&p) {
                continue;
            }
            reads += 1;
            let Some(d) = read(p, 0x2000) else { continue };
            let hits = search(&d);
            if hits.len() >= 2 {
                tracing::info!(comp, ptr_off = format_args!("{off:#x}"), pointee = format_args!("{p:#x}"), hits = ?hits, "VR: door skel: door hashes behind a pointer");
            }
        }
    }
}

/// Session 33 probe (`VICTORY_VR_DOOR_PROBE`): logs the scan once a second, from `start` seconds of play for `secs`.
pub(crate) fn poll() {
    skel_probe_once();
    let Some((start, secs)) = setting() else { return };
    static STATE: Mutex<(Option<Instant>, Option<Instant>, bool)> = Mutex::new((None, None, false));
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if s.2 {
        return;
    }
    if crate::vehicle::play_base().is_none() {
        s.0 = None;
        return;
    }
    let t0 = *s.0.get_or_insert_with(Instant::now);
    let t = t0.elapsed().as_secs_f32();
    if t < start {
        return;
    }
    if t > start + secs {
        s.2 = true;
        tracing::info!("VR: door probe done");
        return;
    }
    if s.1.is_some_and(|l| l.elapsed() < Duration::from_secs(1)) {
        return;
    }
    s.1 = Some(Instant::now());
    drop(s);
    let near = nearby();
    let (nv, nd, posed, play) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).stats;
    tracing::info!(in_play = play, player_pose = posed, pool_vehicles = nv, nearest_m = nd, near = near.len(), "VR: door probe: scan");
    for v in near.iter().take(3) {
        let r = v.rows;
        tracing::info!(
            handle = format_args!("{:#x}", v.handle),
            elem = format_args!("{:#x}", v.elem),
            right = format_args!("{:.2},{:.2},{:.2}", r[0][0], r[0][1], r[0][2]),
            fwd = format_args!("{:.2},{:.2},{:.2}", r[1][0], r[1][1], r[1][2]),
            up = format_args!("{:.2},{:.2},{:.2}", r[2][0], r[2][1], r[2][2]),
            pos = format_args!("{:.2},{:.2},{:.2}", r[3][0], r[3][1], r[3][2]),
            "VR: door probe: vehicle near the player"
        );
    }
}
