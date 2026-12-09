//! Local (gta6 workspace, session 28; docs/vr-mod.md "Session 28"): look for the local player's skeleton, the first step
//! to driving Jason's own arms from the controllers. `VICTORY_VR_SKEL_PROBE=<seconds>` (diagnostic): that long after the
//! world is in play, and again 0.5 s later, walk the local player object and each of its ECS components, follow every
//! pointer-shaped value (two levels), and log every array of bone-like matrices found (64-byte 4x4 / Mat34V: three
//! orthonormal axis columns and a position; at least 20 in a row, positions within 3 m of each other), with how near
//! each comes to the title camera's position (world-space arrays: the head bone sits at the first-person camera) and
//! whether it changed between the two looks (animated). Memory is read with ReadProcessMemory on our own process, so a
//! stale pointer fails the read instead of faulting.

use std::time::{Duration, Instant};

fn read_bytes(at: u64, len: usize) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    if !crate::vehicle::probe_ptr_ok(at) {
        return None;
    }
    let mut buf = vec![0u8; len];
    let mut got = 0usize;
    // SAFETY: our own process (the pseudo handle -1); the buffer is ours and `len` long.
    let ok = unsafe { ReadProcessMemory(-1isize as _, at as _, buf.as_mut_ptr().cast(), len, &mut got) };
    (ok != 0 && got == len).then_some(buf)
}

fn f32_at(b: &[u8], i: usize) -> f32 {
    f32::from_le_bytes(b[i..i + 4].try_into().unwrap_or_default())
}

fn u64_at(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap_or_default())
}

/// The bone-like transforms from `at`: 64-byte Mat34V (columns), 48-byte 3x4 (rows, translation in each row's w) or
/// 32-byte quaternion + position; how many in a row and their positions. Returns (layout, positions).
fn bones(at: u64) -> Option<(u8, Vec<[f32; 3]>)> {
    let b = read_bytes(at, 64 * 300).or_else(|| read_bytes(at, 64 * 40))?;
    let dot = |x: [f32; 3], y: [f32; 3]| x[0] * y[0] + x[1] * y[1] + x[2] * y[2];
    let unit = |x: [f32; 3]| (dot(x, x) - 1.0).abs() < 0.03;
    let ortho = |a: [f32; 3], bb: [f32; 3], c: [f32; 3]| {
        unit(a) && unit(bb) && unit(c) && dot(a, bb).abs() < 0.03 && dot(a, c).abs() < 0.03 && dot(bb, c).abs() < 0.03
    };
    let mut best: Option<(u8, Vec<[f32; 3]>)> = None;
    for (layout, stride) in [(0u8, 64usize), (1, 48), (2, 32)] {
        let mut out: Vec<[f32; 3]> = Vec::new();
        for m in b.chunks_exact(stride) {
            let f = |i: usize| f32_at(m, 4 * i);
            let (ok, d) = match layout {
                0 => (ortho([f(0), f(1), f(2)], [f(4), f(5), f(6)], [f(8), f(9), f(10)]), [f(12), f(13), f(14)]),
                1 => (ortho([f(0), f(1), f(2)], [f(4), f(5), f(6)], [f(8), f(9), f(10)]), [f(3), f(7), f(11)]),
                _ => {
                    let q = [f(0), f(1), f(2), f(3)];
                    let n = q.iter().map(|v| v * v).sum::<f32>();
                    ((n - 1.0).abs() < 0.02 && q.iter().any(|v| v.abs() < 0.999), [f(4), f(5), f(6)])
                }
            };
            if !ok || !d.iter().all(|v| v.is_finite() && v.abs() < 1e5) {
                break;
            }
            if let Some(first) = out.first()
                && ((d[0] - first[0]).powi(2) + (d[1] - first[1]).powi(2) + (d[2] - first[2]).powi(2)).sqrt() > 3.0
            {
                break;
            }
            out.push(d);
        }
        if out.len() >= 20 && best.as_ref().is_none_or(|b| out.len() > b.1.len()) {
            best = Some((layout, out));
        }
    }
    best
}

#[derive(Clone)]
struct Found {
    path: String,
    at: u64,
    layout: u8,
    positions: Vec<[f32; 3]>,
}

fn scan(cam: Option<[f32; 3]>) -> Vec<Found> {
    let Some((player, _handle, comps)) = crate::vehicle::probe_player() else { return Vec::new() };
    let mut level: Vec<(String, u64, usize)> = vec![("player".into(), player, 0x1000)];
    level.extend(comps.iter().map(|&(id, p, n)| (format!("comp{id:#x}"), p, (n as usize).clamp(8, 0x1000))));
    let mut found = Vec::new();
    let mut near = 0usize;
    let mut seen = std::collections::HashSet::new();
    for depth in 0..3 {
        let mut next = Vec::new();
        for (name, at, len) in level {
            let Some(b) = read_bytes(at, len).or_else(|| read_bytes(at, 0x100)) else { continue };
            // Positions within 25 cm of the camera (the head bone in first person), anywhere in this block.
            // Session 29: entity matrices (three orthonormal 16-byte axis rows, then a position within 2.5 m of the camera).
            if let Some(c) = cam && depth < 2 {
                for off in (48..b.len().saturating_sub(11)).step_by(16) {
                    let v = |o: usize| [f32_at(&b, o), f32_at(&b, o + 4), f32_at(&b, o + 8)];
                    let (x, y, z, t) = (v(off - 48), v(off - 32), v(off - 16), v(off));
                    let dot = |a: [f32; 3], q: [f32; 3]| a[0] * q[0] + a[1] * q[1] + a[2] * q[2];
                    let ok = [x, y, z].iter().all(|a| (dot(*a, *a) - 1.0).abs() < 0.01) && dot(x, y).abs() < 0.01 && dot(x, z).abs() < 0.01 && dot(y, z).abs() < 0.01;
                    let dd = ((t[0] - c[0]).powi(2) + (t[1] - c[1]).powi(2) + (t[2] - c[2]).powi(2)).sqrt();
                    if ok && dd < 2.5 && near < 120 {
                        near += 1;
                        tracing::info!(path = %format!("{name}+{:#x}", off - 48), at = format_args!("{:#x}", at + off as u64 - 48), dist_m = dd, x = ?x, y = ?y, z = ?z, t = ?t, "VR skeleton probe: a matrix near the camera");
                    }
                }
            }
            if let Some(c) = cam {
                for off in (0..b.len().saturating_sub(11)).step_by(4) {
                    let p = [f32_at(&b, off), f32_at(&b, off + 4), f32_at(&b, off + 8)];
                    let dd = ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) + (p[2] - c[2]).powi(2)).sqrt();
                    if dd < 0.25 && near < 80 {
                        near += 1;
                        tracing::info!(path = %format!("{name}+{off:#x}"), at = format_args!("{:#x}", at + off as u64), dist_m = dd, pos = ?p, "VR skeleton probe: a position near the camera");
                    }
                }
            }
            for off in (0..b.len().saturating_sub(7)).step_by(8) {
                let p = u64_at(&b, off);
                if !crate::vehicle::probe_ptr_ok(p) || !seen.insert(p) {
                    continue;
                }
                if let Some((layout, pos)) = bones(p) {
                    found.push(Found { path: format!("{name}+{off:#x}"), at: p, layout, positions: pos });
                    continue;
                }
                if depth < 2 {
                    next.push((format!("{name}+{off:#x}->"), p, 0x200));
                }
            }
        }
        level = next;
        if level.len() > 20000 {
            level.truncate(20000);
        }
    }
    found
}


/// Session 29: every committed read-write region of the process (start, length), for the pointer scan.
fn rw_regions() -> Vec<(u64, u64)> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_READWRITE, VirtualQuery};
    let mut out = Vec::new();
    let mut at = 0x1_0000u64;
    while at < 0x7fff_0000_0000 {
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: VirtualQuery only fills `mbi`.
        let got = unsafe { VirtualQuery(at as _, &mut mbi, size_of::<MEMORY_BASIC_INFORMATION>()) };
        if got == 0 {
            break;
        }
        let start = mbi.BaseAddress as u64;
        let len = mbi.RegionSize as u64;
        if mbi.State == MEM_COMMIT && mbi.Protect & PAGE_READWRITE != 0 && mbi.Protect & PAGE_GUARD == 0 {
            out.push((start, len));
        }
        at = start + len.max(0x1000);
    }
    out
}

/// Session 29: every 8-byte-aligned place in read-write memory holding one of `targets` (at most `max`).
fn find_pointers(targets: &[u64], max: usize) -> Vec<(u64, u64)> {
    let mut hits = Vec::new();
    let regions = rw_regions();
    let total: u64 = regions.iter().map(|r| r.1).sum();
    let started = Instant::now();
    let mut buf = vec![0u8; 1 << 20];
    'outer: for (start, len) in regions {
        let mut off = 0u64;
        while off < len {
            let n = (len - off).min(buf.len() as u64) as usize;
            use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
            let mut got = 0usize;
            // SAFETY: our own process; a page gone meanwhile fails the read.
            let ok = unsafe { ReadProcessMemory(-1isize as _, (start + off) as _, buf.as_mut_ptr().cast(), n, &mut got) };
            if ok != 0 {
                for (i, w) in buf[..got].chunks_exact(8).enumerate() {
                    let v = u64::from_le_bytes(w.try_into().unwrap_or_default());
                    if targets.contains(&v) {
                        hits.push((start + off + 8 * i as u64, v));
                        if hits.len() >= max {
                            break 'outer;
                        }
                    }
                }
            }
            off += n as u64;
        }
    }
    tracing::info!(mb = total >> 20, hits = hits.len(), secs = started.elapsed().as_secs_f32(), "VR skeleton scan: pointer search done");
    hits
}

/// Session 29 (`VICTORY_VR_SKEL_SCAN=1`, with the probe): the skeleton-data blocks under comp 0x6 +0x898 are static
/// (bind pose); whatever holds a pointer to them is a candidate animated skeleton (RAGE crSkeleton: data, parent,
/// locals, objects, count). Lists each holder with the qwords around it and any bone array its neighbours point to.
fn holder_scan(comps: &[(usize, u64, u64)]) -> Vec<(String, u64, Vec<[f32; 3]>)> {
    let Some(&(_, c6, _)) = comps.iter().find(|c| c.0 == 6) else { return Vec::new() };
    let Some(t) = read_bytes(c6 + 0x898, 8).map(|b| u64_at(&b, 0)) else { return Vec::new() };
    let Some(tb) = read_bytes(t, 0x80) else { return Vec::new() };
    let datas: Vec<u64> = (0x18..0x60).step_by(8).map(|o| u64_at(&tb, o)).filter(|&p| crate::vehicle::probe_ptr_ok(p)).collect();
    tracing::info!(table = format_args!("{t:#x}"), datas = ?datas.iter().map(|p| format!("{p:#x}")).collect::<Vec<_>>(), "VR skeleton scan: skeleton data blocks");
    for (k, &d) in datas.iter().enumerate().take(2) {
        if let Some(h) = read_bytes(d, 0x100) {
            let q: Vec<String> = h.chunks_exact(8).map(|w| format!("{:x}", u64::from_le_bytes(w.try_into().unwrap_or_default()))).collect();
            tracing::info!(k, at = format_args!("{d:#x}"), head = ?q, "VR skeleton scan: data block header");
        }
    }
    let mut cands = Vec::new();
    for (at, target) in find_pointers(&datas, 400) {
        let k = datas.iter().position(|&d| d == target).unwrap_or(99);
        let Some(around) = read_bytes(at - 0x40, 0xc0) else { continue };
        let q: Vec<String> = around.chunks_exact(8).map(|w| format!("{:x}", u64::from_le_bytes(w.try_into().unwrap_or_default()))).collect();
        tracing::info!(k, at = format_args!("{at:#x}"), around = ?q, "VR skeleton scan: holder (qwords from at-0x40)");
        for o in (0..0xc0).step_by(8) {
            let p = u64_at(&around, o);
            if !crate::vehicle::probe_ptr_ok(p) || datas.contains(&p) {
                continue;
            }
            if let Some((layout, pos)) = bones(p) {
                let path = format!("holder{k}@{at:#x}{:+#x}", o as i64 - 0x40);
                tracing::info!(path = %path, at = format_args!("{p:#x}"), layout, bones = pos.len(), first = ?pos.first(), "VR skeleton scan: bone array beside a holder");
                cands.push((path, p, pos));
            }
        }
    }
    cands
}


/// Session 29 (`VICTORY_VR_SKEL_WATCH=<field>:<byte>,..`, hex, default `20:100,28:100,40:100,48:100`): read/write
/// watchpoints on the 300+-bone skeleton data block's arrays (the pointer at +field, that many bytes in), to log
/// the title code that reads the skeleton definition each frame (its registers lead to the animated pose).
fn arm_watch(comps: &[(usize, u64, u64)]) {
    let Ok(spec) = std::env::var("VICTORY_VR_SKEL_WATCH") else { return };
    let spec = if spec.trim() == "1" { "20:100,28:100,40:100,48:100".to_string() } else { spec };
    let Some(&(_, c6, _)) = comps.iter().find(|c| c.0 == 6) else { return };
    let Some(t) = read_bytes(c6 + 0x898, 8).map(|b| u64_at(&b, 0)) else { return };
    let Some(d) = read_bytes(t + 0x18, 8).map(|b| u64_at(&b, 0)) else { return };
    let Some(h) = read_bytes(d, 0x60) else { return };
    for f in (0x20..0x50).step_by(8) {
        let p = u64_at(&h, f);
        if let Some(b) = read_bytes(p, 0x80) {
            let q: Vec<String> = b.chunks_exact(4).map(|w| {
                let v = u32::from_le_bytes(w.try_into().unwrap_or_default());
                let x = f32::from_bits(v);
                if x.is_finite() && x.abs() > 1e-4 && x.abs() < 1e4 { format!("{x:.4}") } else { format!("{v:#x}") }
            }).collect();
            tracing::info!(field = format_args!("{f:#x}"), at = format_args!("{p:#x}"), words = ?q, "VR skeleton watch: data array head");
        }
    }
    let list: Vec<larp_gpu::vr::watch::Watch> = spec
        .split(',')
        .filter_map(|e| {
            let (f, o) = e.trim().split_once(':')?;
            let f = usize::from_str_radix(f, 16).ok()?;
            let o = u64::from_str_radix(o, 16).ok()?;
            let base = if f == 0 { d } else { u64_at(&h, f) };
            Some(larp_gpu::vr::watch::Watch { at: ((base + o) & !3) as usize, rw: 3, len: 4 })
        })
        .take(4)
        .collect();
    larp_gpu::vr::watch::arm(&list);
}


/// Session 29 (`VICTORY_VR_SKEL_POSE=1`): the animated skeletons (the title's pose block, found from its code at
/// 0x144da4e20 / 0x144e72ff0): P+0x0 = T (QTS records of 0x30: quaternion, translation, scale), P+0x18 = skeleton
/// data, P+0x1d4 = bones, P+0x1d8 = k (slots); T = locals[k], root record, objects[k], s16 slot map[bones],
/// s16 parent map[bones]. Every P that points at the ped skeleton data is listed with its root record and the
/// object translations' extent, nearest first to the title camera.
fn pose_scan(comps: &[(usize, u64, u64)]) {
    let Some(&(_, c6, _)) = comps.iter().find(|c| c.0 == 6) else { return };
    let Some(t) = read_bytes(c6 + 0x898, 8).map(|b| u64_at(&b, 0)) else { return };
    let Some(d) = read_bytes(t + 0x18, 8).map(|b| u64_at(&b, 0)) else { return };
    let cam = larp_gpu::vr::title_camera_position().unwrap_or([0.0; 3]);
    let mut rows = Vec::new();
    for (at, _) in find_pointers(&[d], 20000) {
        let p = at - 0x18;
        let Some(h) = read_bytes(p, 0x1e0) else { continue };
        let tb = u64_at(&h, 0);
        let bones = u32::from_le_bytes(h[0x1d4..0x1d8].try_into().unwrap_or_default()) as u64;
        let k = u32::from_le_bytes(h[0x1d8..0x1dc].try_into().unwrap_or_default()) as u64;
        if !crate::vehicle::probe_ptr_ok(tb) || !(50..5000).contains(&bones) || k == 0 || k > bones {
            continue;
        }
        let Some(tbuf) = read_bytes(tb, ((2 * k + 1) * 0x30) as usize) else { continue };
        let rec = |i: u64| -> [f32; 12] { std::array::from_fn(|j| f32_at(&tbuf, (i * 0x30) as usize + 4 * j)) };
        let root = rec(k);
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        for i in 0..k {
            let r = rec(k + 1 + i);
            for a in 0..3 {
                lo[a] = lo[a].min(r[4 + a]);
                hi[a] = hi[a].max(r[4 + a]);
            }
        }
        let rp = [root[4], root[5], root[6]];
        let dist = ((rp[0] - cam[0]).powi(2) + (rp[1] - cam[1]).powi(2) + (rp[2] - cam[2]).powi(2)).sqrt();
        rows.push((dist, p, tb, bones, k, root, lo, hi));
    }
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    if let Some(best) = rows.iter().max_by_key(|r| r.4)
        && let Some((player, _, _)) = crate::vehicle::probe_player()
    {
        pose_dump(player, best.1);
    }
    tracing::info!(n = rows.len(), camera = ?cam, "VR skeleton pose: candidates");
    for (dist, p, tb, bones, k, root, lo, hi) in rows.iter().take(12) {
        tracing::info!(dist, p = format_args!("{p:#x}"), t = format_args!("{tb:#x}"), bones, k, root = ?root, obj_lo = ?lo, obj_hi = ?hi, "VR skeleton pose: candidate");
    }
}


/// Session 29: the hierarchy of one pose block (P): bones with 4+ children (hands, head, spine) with their parent
/// chains (object-space positions), and the player links (player+0x170 / +0x178 chains), for naming the arm bones.
fn pose_dump(player: u64, p: u64) {
    let Some(h) = read_bytes(p, 0x1e0) else { return };
    let tb = u64_at(&h, 0);
    {
        let k = u32::from_le_bytes(h[0x1d8..0x1dc].try_into().unwrap_or_default()) as u64;
        if std::env::var("VICTORY_VR_SKEL_POSE_WATCH").is_ok_and(|v| v == "1") {
            let o = tb + (k + 1 + 327) * 0x30 + 0x10;
            let l = tb + 327 * 0x30;
            larp_gpu::vr::watch::arm(&[
                larp_gpu::vr::watch::Watch { at: o as usize, rw: 1, len: 4 },
                larp_gpu::vr::watch::Watch { at: (o + 0x20) as usize, rw: 3, len: 4 },
                larp_gpu::vr::watch::Watch { at: l as usize, rw: 1, len: 4 },
                larp_gpu::vr::watch::Watch { at: (o - 0x10) as usize, rw: 3, len: 4 },
            ]);
        }
    }
    if let Some((_, _, comps)) = crate::vehicle::probe_player()
        && let Some(&(_, c6, n6)) = comps.iter().find(|c| c.0 == 6)
        && let Some(b) = read_bytes(c6, (n6 as usize).clamp(0x100, 0x2000))
    {
        for o in (0..b.len() - 7).step_by(8) {
            let q = u64_at(&b, o);
            if q == p {
                tracing::info!(off = format_args!("{o:#x}"), "VR skeleton pose: comp6 holds P");
            }
            if !crate::vehicle::probe_ptr_ok(q) { continue }
            for (name, via) in [("+0x178", q + 0x178), ("+0x100->+0x178", read_bytes(q + 0x100, 8).map(|x| u64_at(&x, 0) + 0x178).unwrap_or(0))] {
                if read_bytes(via, 8).map(|x| u64_at(&x, 0)) == Some(p) {
                    tracing::info!(off = format_args!("{o:#x}"), name, "VR skeleton pose: comp6 links P");
                }
            }
            if let Some(q2) = read_bytes(q, 0x200) {
                for o2 in (0..0x200).step_by(8) {
                    if u64_at(&q2, o2) == p {
                        tracing::info!(off = format_args!("{o:#x}"), off2 = format_args!("{o2:#x}"), "VR skeleton pose: comp6 ptr holds P");
                    }
                }
            }
        }
        tracing::info!(n6, "VR skeleton pose: comp6 link check done");
    }
    let bones = u32::from_le_bytes(h[0x1d4..0x1d8].try_into().unwrap_or_default()) as usize;
    let k = u32::from_le_bytes(h[0x1d8..0x1dc].try_into().unwrap_or_default()) as usize;
    let Some(tbuf) = read_bytes(tb, (2 * k + 1) * 0x30 + bones * 4) else { return };
    let mapo = (2 * k + 1) * 0x30;
    let s16 = |o: usize| i16::from_le_bytes(tbuf[o..o + 2].try_into().unwrap_or_default());
    let slot = |b: usize| s16(mapo + 2 * b);
    let parent = |b: usize| s16(mapo + 2 * bones + 2 * b);
    let pos = |b: usize| -> [f32; 3] {
        let sl = slot(b);
        if sl < 0 { return [f32::NAN; 3] }
        let o = (k + 1 + sl as usize) * 0x30 + 0x10;
        [f32_at(&tbuf, o), f32_at(&tbuf, o + 4), f32_at(&tbuf, o + 8)]
    };
    let mut kids = vec![0usize; bones];
    for b in 0..bones {
        let pa = parent(b);
        if pa >= 0 && (pa as usize) < bones { kids[pa as usize] += 1; }
    }
    for b in 0..bones {
        if kids[b] < 4 { continue; }
        let mut chain = Vec::new();
        let mut c = parent(b);
        while c >= 0 && chain.len() < 6 {
            let pp = pos(c as usize);
            chain.push(format!("{c}({:.2},{:.2},{:.2})", pp[0], pp[1], pp[2]));
            c = parent(c as usize);
        }
        let pp = pos(b);
        tracing::info!(bone = b, slot = slot(b), children = kids[b], pos = %format!("({:.3},{:.3},{:.3})", pp[0], pp[1], pp[2]), chain = ?chain, "VR skeleton pose: branch bone");
    }
    // Player links.
    for (name, at) in [("player+0x170", player + 0x170), ("player+0x178", player + 0x178), ("player+0x30..", player)] {
        if let Some(b) = read_bytes(at, 8) {
            let z = u64_at(&b, 0);
            let y = read_bytes(z + 0x100, 8).map(|b| u64_at(&b, 0)).unwrap_or(0);
            let py = read_bytes(y + 0x178, 8).map(|b| u64_at(&b, 0)).unwrap_or(0);
            tracing::info!(name, z = format_args!("{z:#x}"), y = format_args!("{y:#x}"), p_from_y = format_args!("{py:#x}"), want = format_args!("{p:#x}"), "VR skeleton pose: player link try");
        }
    }
    for (at, _) in find_pointers(&[p], 50) {
        tracing::info!(at = format_args!("{at:#x}"), player_rel = at as i64 - player as i64, "VR skeleton pose: a pointer to the player's pose holder");
    }
    // Watch an object record (slot k/3's translation) for writers and readers.
    if std::env::var("VICTORY_VR_SKEL_POSE_WATCH").is_ok_and(|v| v == "2") {
        larp_gpu::vr::watch::arm(&[
            larp_gpu::vr::watch::Watch { at: p as usize, rw: 1, len: 8 },
            larp_gpu::vr::watch::Watch { at: (p + 0x1d8) as usize, rw: 1, len: 4 },
        ]);
        let pp = p;
        std::thread::spawn(move || {
            for i in 0..20 {
                let t = read_bytes(pp, 8).map(|b| u64_at(&b, 0)).unwrap_or(0);
                let k = read_bytes(pp + 0x1d8, 4).map(|b| u32::from_le_bytes(b[..4].try_into().unwrap_or_default())).unwrap_or(0) as u64;
                let hand = read_bytes(t + (k + 1 + 327) * 0x30 + 0x10, 12).map(|b| [f32_at(&b, 0), f32_at(&b, 4), f32_at(&b, 8)]);
                tracing::info!(i, t = format_args!("{t:#x}"), k, hand = ?hand, "VR skeleton pose: sample");
                std::thread::sleep(std::time::Duration::from_millis(37));
            }
        });
    }
    if std::env::var("VICTORY_VR_SKEL_POSE_WATCH").is_ok_and(|v| v == "old") {
        let o = tb + ((k + 1 + k / 3) * 0x30 + 0x10) as u64;
        let l = tb + ((k / 3) * 0x30) as u64;
        larp_gpu::vr::watch::arm(&[
            larp_gpu::vr::watch::Watch { at: o as usize, rw: 1, len: 4 },
            larp_gpu::vr::watch::Watch { at: (o + 0x20) as usize, rw: 3, len: 4 },
            larp_gpu::vr::watch::Watch { at: l as usize, rw: 1, len: 4 },
        ]);
    }
}


/// Session 29 (`VICTORY_VR_SKEL_POSE=2`): the player's pose holder P = *(comp 0x6 + 0x898); samples the buffer
/// address and the right hand's object/local records every 10 ms for 1 s (is the pose written each frame, or moved?).
fn pose_sample(comps: &[(usize, u64, u64)]) {
    let Some(&(_, c6, _)) = comps.iter().find(|c| c.0 == 6) else { return };
    let Some(p) = read_bytes(c6 + 0x898, 8).map(|b| u64_at(&b, 0)) else { return };
    // Session 29: the pose buffer's other addresses (views of the same physical pages), and watchpoints there.
    if let Some(h) = read_bytes(p, 0x1e0) {
        let t = u64_at(&h, 0);
        let k = u32::from_le_bytes(h[0x1d8..0x1dc].try_into().unwrap_or_default()) as u64;
        let rec = t + (k + 1 + 327) * 0x30 + 0x10;
        let al = crate::modules::xmem::aliases_of(rec as usize);
        tracing::info!(t = format_args!("{t:#x}"), rec = format_args!("{rec:#x}"), aliases = ?al.iter().map(|a| format!("{a:#x}")).collect::<Vec<_>>(), "VR skeleton pose: aliases of the right hand's record");
        if std::env::var("VICTORY_VR_SKEL_POSE_WATCH").is_ok_and(|v| v == "alias") {
            let mut list: Vec<larp_gpu::vr::watch::Watch> = al
                .iter()
                .filter(|&&a| a as u64 != rec)
                .take(2)
                .flat_map(|&a| [larp_gpu::vr::watch::Watch { at: a, rw: 1, len: 4 }, larp_gpu::vr::watch::Watch { at: a + 0x20, rw: 3, len: 4 }])
                .collect();
            list.truncate(4);
            larp_gpu::vr::watch::arm(&list);
        }
    }
    std::thread::spawn(move || {
        let mut last: Option<(u64, Vec<u8>)> = None;
        for i in 0..100 {
            let Some(h) = read_bytes(p, 0x1e0) else { return };
            let t = u64_at(&h, 0);
            let k = u32::from_le_bytes(h[0x1d8..0x1dc].try_into().unwrap_or_default()) as u64;
            let hand = read_bytes(t + (k + 1 + 327) * 0x30, 0x30).unwrap_or_default();
            let loc = read_bytes(t + 327 * 0x30, 0x30).unwrap_or_default();
            let mut both = hand.clone();
            both.extend_from_slice(&loc);
            let changed = last.as_ref().map(|(lt, lb)| (*lt != t, lb != &both));
            if i % 10 == 0 || changed.is_some_and(|c| c.0 || c.1) {
                let f = |b: &[u8], o: usize| if b.len() >= o + 4 { f32_at(b, o) } else { f32::NAN };
                tracing::info!(i, t = format_args!("{t:#x}"), k, ?changed, hand_t = ?[f(&hand, 16), f(&hand, 20), f(&hand, 24)], hand_q = ?[f(&hand, 0), f(&hand, 4), f(&hand, 8), f(&hand, 12)], local_q = ?[f(&loc, 0), f(&loc, 4), f(&loc, 8), f(&loc, 12)], "VR skeleton pose: sample");
            }
            last = Some((t, both));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    });
}

/// Each input poll: runs the probe when asked and due.
pub(crate) fn poll() {
    use std::sync::Mutex;
    static T: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    let Some(after) = *T.get_or_init(|| std::env::var("VICTORY_VR_SKEL_PROBE").ok().and_then(|v| v.trim().parse().ok()))
    else {
        return;
    };
    struct S {
        play_since: Option<Instant>,
        first: Option<(Instant, Vec<Found>)>,
        done: bool,
    }
    static S: Mutex<S> = Mutex::new(S { play_since: None, first: None, done: false });
    let mut s = S.lock().unwrap_or_else(|e| e.into_inner());
    if s.done {
        return;
    }
    if crate::vehicle::probe_player().is_none() {
        s.play_since = None;
        return;
    }
    let since = *s.play_since.get_or_insert_with(Instant::now);
    if since.elapsed() < Duration::from_secs_f32(after) {
        return;
    }
    match &s.first {
        None => {
            if let Some((_, _, comps)) = crate::vehicle::probe_player() {
                arm_watch(&comps);
                if std::env::var("VICTORY_VR_SKEL_POSE").is_ok_and(|v| v == "2") {
                    pose_sample(&comps);
                }
                if std::env::var("VICTORY_VR_SKEL_POSE").is_ok_and(|v| v == "1") {
                    pose_scan(&comps);
                }
            }
            let mut f = scan(larp_gpu::vr::title_camera_position());
            if std::env::var("VICTORY_VR_SKEL_SCAN").is_ok_and(|v| v == "1")
                && let Some((_, _, comps)) = crate::vehicle::probe_player()
            {
                for (path, at, positions) in holder_scan(&comps) {
                    let layout = bones(at).map_or(0, |b| b.0);
                    f.push(Found { path, at, layout, positions });
                }
            }
            tracing::info!(found = f.len(), "VR skeleton probe: first look");
            s.first = Some((Instant::now(), f));
        }
        Some((t, _)) if t.elapsed() < Duration::from_millis(500) => {}
        Some((_, first)) => {
            let cam = larp_gpu::vr::title_camera_position();
            for f in first {
                let now = bones(f.at).map(|(_, p)| p);
                let changed = now.as_ref().map_or(usize::MAX, |n| {
                    n.iter().zip(&f.positions).filter(|(a, b)| a.iter().zip(b.iter()).any(|(x, y)| (x - y).abs() > 1e-4)).count()
                });
                // The bone nearest the camera (world-space arrays), and the array's extent.
                let near = cam.map(|c| {
                    f.positions
                        .iter()
                        .enumerate()
                        .map(|(i, p)| (i, ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) + (p[2] - c[2]).powi(2)).sqrt()))
                        .fold((0, f32::MAX), |a, b| if b.1 < a.1 { b } else { a })
                });
                let zmax = f.positions.iter().map(|p| p[2]).fold(f32::MIN, f32::max);
                let ymax = f.positions.iter().map(|p| p[1]).fold(f32::MIN, f32::max);
                tracing::info!(
                    path = %f.path,
                    at = format_args!("{:#x}", f.at),
                    bones = f.positions.len(),
                    layout = f.layout,
                    changed_in_0_5s = changed,
                    nearest_to_camera = ?near,
                    first = ?f.positions.first(),
                    y_max = ymax,
                    z_max = zmax,
                    "VR skeleton probe: bone-like matrices"
                );
            }
            tracing::info!(camera = ?cam, "VR skeleton probe: done");
            s.done = true;
        }
    }
}
