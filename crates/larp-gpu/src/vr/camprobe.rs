//! Session 31 diagnostic (`VICTORY_VR_CAM_PROBE=<start s>[,<secs>]`): where does the title keep the gameplay camera's
//! heading and pitch? From `start` seconds after process start (as larp's input script counts), for `secs` (default 8), every 2nd commit
//! records the title camera's direction (yaw, pitch from the commit's frame), the player's heading (the ped's entity
//! transform, `skel`), and the bytes of the gameplay director (`*(image + 0x99fece8)`, 0x600 bytes), of every object it
//! points to (0x600 bytes each) and of the objects those point to (first 0x600 bytes, only when the pointee starts with
//! a pointer into the title image: a vtable). Written at the end to `<LARP_CAPTURE>/camprobe.bin`; analysed by
//! `tools/check/camprobe.py` (floats that follow the yaw/pitch).
//!
//! File: "CAMPROBE1", u32 regions, per region (u64 address, u32 size, u32 parent index or u32::MAX, u32 offset in parent);
//! u32 samples, per sample (f32 t, f32 yaw, f32 pitch, f32 ped yaw, then every region's bytes, zero-filled if unreadable).

use std::sync::Mutex;
use std::time::Instant;

const GAMEPLAY_DIRECTOR: usize = 0x99f_ece8;
const SIZE: usize = 0x600;
/// The director and its level-1 objects are read this far (session 31 run cp1: the director is larger than 0x600).
const SIZE_DIR: usize = 0x2000;
const SIZE_L1: usize = 0x1800;

struct Probe {
    t0: Instant,
    regions: Vec<(u64, u32, u32, u32)>,
    samples: Vec<u8>,
    n: u32,
    done: bool,
    tick: u64,
}

static P: Mutex<Option<Probe>> = Mutex::new(None);

fn setting() -> Option<(f32, f32)> {
    static S: std::sync::OnceLock<Option<(f32, f32)>> = std::sync::OnceLock::new();
    *S.get_or_init(|| {
        let v: Vec<f32> =
            std::env::var("VICTORY_VR_CAM_PROBE").ok()?.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        Some((*v.first()?, v.get(1).copied().unwrap_or(8.0)))
    })
}

fn image_range() -> Option<(u64, u64)> {
    let b = super::patch::title_image()? as u64;
    Some((b, b + 0x1000_0000))
}

/// Each camera commit (the title's frame `f`: rows right, forward, up, position).
pub(crate) fn commit(f: &[f32; 16]) {
    let Some((start, secs)) = setting() else { return };
    let mut g = P.lock().unwrap_or_else(|e| e.into_inner());
    let p = g.get_or_insert_with(|| Probe { t0: Instant::now(), regions: Vec::new(), samples: Vec::new(), n: 0, done: false, tick: 0 });
    if p.done {
        return;
    }
    let t = super::since_start();
    if t < start {
        return;
    }
    p.tick += 1;
    if p.tick % 2 != 0 {
        return;
    }
    let Some((lo, hi)) = image_range() else { return };
    if p.regions.is_empty() {
        // SAFETY: image data (a pointer-sized global).
        let dir = unsafe { ((lo as usize + GAMEPLAY_DIRECTOR) as *const u64).read_unaligned() };
        let Some(db) = super::skel::read(dir, SIZE_DIR) else { return };
        p.regions.push((dir, SIZE_DIR as u32, u32::MAX, 0));
        let ptrs = |b: &[u8]| -> Vec<(u32, u64)> {
            (0..b.len() / 8)
                .map(|i| (i as u32 * 8, u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap_or_default())))
                .filter(|&(_, v)| super::skel::ptr_ok(v) && !(lo..hi).contains(&v))
                .collect()
        };
        let mut seen = std::collections::HashSet::new();
        seen.insert(dir);
        for (off, v) in ptrs(&db) {
            if !seen.insert(v) {
                continue;
            }
            // Pointers back into the director itself are covered by its region.
            if (dir..dir + SIZE_DIR as u64).contains(&v) {
                continue;
            }
            let Some(b1) = super::skel::read(v, SIZE_L1).or_else(|| super::skel::read(v, SIZE)) else { continue };
            let i1 = p.regions.len() as u32;
            p.regions.push((v, b1.len() as u32, 0, off));
            for (off2, v2) in ptrs(&b1) {
                if p.regions.len() >= 500 || !seen.insert(v2) {
                    continue;
                }
                if super::skel::read(v2, SIZE).is_some() {
                    p.regions.push((v2, SIZE as u32, i1, off2));
                }
            }
        }
        tracing::info!(regions = p.regions.len(), director = format_args!("{dir:#x}"), "VR cam probe: regions");
    }
    let fw = [f[4], f[5], f[6]];
    let yaw = fw[1].atan2(fw[0]);
    let pitch = fw[2].clamp(-1.0, 1.0).asin();
    let ped = super::skel::entity_yaw().unwrap_or(f32::NAN);
    for v in [t, yaw, pitch, ped] {
        p.samples.extend_from_slice(&v.to_le_bytes());
    }
    for &(at, size, _, _) in &p.regions {
        match super::skel::read(at, size as usize) {
            Some(b) => p.samples.extend_from_slice(&b),
            None => p.samples.extend(std::iter::repeat_n(0u8, size as usize)),
        }
    }
    p.n += 1;
    if t > start + secs {
        p.done = true;
        let Some(dir) = std::env::var_os("LARP_CAPTURE") else { return };
        let mut out = b"CAMPROBE1".to_vec();
        out.extend_from_slice(&(p.regions.len() as u32).to_le_bytes());
        for &(a, s, par, off) in &p.regions {
            out.extend_from_slice(&a.to_le_bytes());
            out.extend_from_slice(&s.to_le_bytes());
            out.extend_from_slice(&par.to_le_bytes());
            out.extend_from_slice(&off.to_le_bytes());
        }
        out.extend_from_slice(&p.n.to_le_bytes());
        out.extend_from_slice(&p.samples);
        let path = std::path::PathBuf::from(dir).join("camprobe.bin");
        let r = std::fs::write(&path, &out);
        tracing::info!(samples = p.n, bytes = out.len(), ?path, ok = r.is_ok(), "VR cam probe: written");
        p.samples = Vec::new();
    }
}
