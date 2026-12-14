//! Jason's own arms follow the controllers (gta6 workspace, session 29; docs/vr-mod.md "Session 29").
//!
//! The title's animated pose (found with REA in its code: 0x144e72ff0 "set a bone's local", 0x144da4e20 "a bone's
//! object transform from its parent's", 0x144da5a50 "a bone's parent"): the player's pose holder P =
//! `*(ped component 0x6 + 0x898)` (larp-hle `vehicle::player_pose` hands it over each input poll), with
//! - `P+0x00` T, the pose buffer (moved now and then by the title's heap defragmenter: read it each time),
//! - `P+0x18` the skeleton data, `P+0x1d4` bones (856 for Jason), `P+0x1d8` k = slots animated now (k = bones at
//!   full detail, e.g. in first person; 70-200 when the camera is far),
//! - T: k local records, a root record, k object (model-space) records, then an i16 slot map [bones] and an i16
//!   parent map [bones]. A record is 0x30 bytes: quaternion (x, y, z, w), translation (x, y, z, _), scale.
//! Model space: x right, y forward, z up, origin at the ped's entity transform (the player object +0x40: rows x, y,
//! z axes then position, at pelvis height).
//!
//! Each frame at the hook point (`VICTORY_VR_ARMS_AT`: `commit` = after the gameplay camera commit, `setup` = at the
//! render frame setup, `both`), with the controllers' grips mapped into the world the same way the eyes are (the frame
//! setup's base frame + the recentred poses), each arm's upper arm and forearm are turned by two-bone IK so the wrist
//! reaches the grip (elbow bending in its current plane, kept pointing down-out), the hand takes the grip's
//! orientation (through a calibration taken from the hand's own finger bones), and every bone below them (roll and
//! helper bones, fingers, the weapon's hand prop bone) moves rigidly with its chain bone. Locals of the three chain
//! bones are rewritten to match (anything re-deriving objects from locals keeps the arm).

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

type V3 = [f32; 3];
type Q = [f32; 4]; // x, y, z, w

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: V3) -> f32 {
    dot(a, a).sqrt()
}
fn norm(a: V3) -> Option<V3> {
    let l = len(a);
    (l > 1e-6 && l.is_finite()).then(|| scale(a, 1.0 / l))
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn qmul(a: Q, b: Q) -> Q {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}
fn qconj(q: Q) -> Q {
    [-q[0], -q[1], -q[2], q[3]]
}
fn qnorm(q: Q) -> Q {
    let l = q.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-9);
    q.map(|v| v / l)
}
fn qrot(q: Q, v: V3) -> V3 {
    let u = [q[0], q[1], q[2]];
    let t = scale(cross(u, v), 2.0);
    add(add(v, scale(t, q[3])), cross(u, t))
}
/// The shortest rotation taking unit `a` onto unit `b`.
fn qbetween(a: V3, b: V3) -> Q {
    let c = cross(a, b);
    let d = dot(a, b);
    if d < -0.9999 {
        // 180 degrees: any axis perpendicular to a.
        let axis = norm(cross(a, [1.0, 0.0, 0.0])).or_else(|| norm(cross(a, [0.0, 1.0, 0.0]))).unwrap_or([0.0, 0.0, 1.0]);
        return [axis[0], axis[1], axis[2], 0.0];
    }
    qnorm([c[0], c[1], c[2], 1.0 + d])
}
/// The rotation whose x axis is `x` and y axis is `y` (orthonormalised: x kept).
fn qbasis(x: V3, y: V3) -> Option<Q> {
    let x = norm(x)?;
    let z = norm(cross(x, y))?;
    let y = cross(z, x);
    // Rotation matrix columns x, y, z -> quaternion.
    let (m00, m11, m22) = (x[0], y[1], z[2]);
    let tr = m00 + m11 + m22;
    let q = if tr > 0.0 {
        let s = (tr + 1.0).sqrt() * 2.0;
        [(y[2] - z[1]) / s, (z[0] - x[2]) / s, (x[1] - y[0]) / s, 0.25 * s]
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        [0.25 * s, (y[0] + x[1]) / s, (z[0] + x[2]) / s, (y[2] - z[1]) / s]
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        [(y[0] + x[1]) / s, 0.25 * s, (z[1] + y[2]) / s, (z[0] - x[2]) / s]
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        [(z[0] + x[2]) / s, (z[1] + y[2]) / s, 0.25 * s, (x[1] - y[0]) / s]
    };
    Some(qnorm(q))
}
fn qslerp(a: Q, mut b: Q, t: f32) -> Q {
    if (0..4).map(|i| a[i] * b[i]).sum::<f32>() < 0.0 {
        b = b.map(|v| -v);
    }
    qnorm(std::array::from_fn(|i| a[i] + t * (b[i] - a[i])))
}

// ---- switches ----

/// Session 33 (final round): a hand-frame offset added to the grip point (the wrist target = controller minus the
/// rotated grip), for the barrel's lateral offset from the hand bone. Default zero; `VICTORY_VR_GRIP_LAT=x,y,z`.
fn grip_lat() -> V3 {
    static LAT: OnceLock<V3> = OnceLock::new();
    *LAT.get_or_init(|| {
        let v: Vec<f32> = env_str("VICTORY_VR_GRIP_LAT").unwrap_or_default().split(',').filter_map(|x| x.trim().parse().ok()).collect();
        if v.len() == 3 { [v[0], v[1], v[2]] } else { [0.0; 3] }
    })
}

/// The barrel measurement log (`DRAWN` lines, `VR body arms: drawn barrel against the aim ray`): off unless
/// `VICTORY_VR_BARREL_LOG=1`. The measurement itself (the laser's origin) runs regardless.
fn barrel_log() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| env_str("VICTORY_VR_BARREL_LOG").is_some_and(|v| v == "1"))
}

fn env_f32(name: &str, default: f32) -> f32 {
    env_str(name).and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn env_str(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Session 33: the controller's grip (model space, per hand) and the drawn right muzzle (model space) with when.
static GRIP_M: Mutex<[Option<(V3, Instant)>; 2]> = Mutex::new([None, None]);
static DRAWN: Mutex<Option<(Instant, V3)>> = Mutex::new(None);
/// Session 33: the right hand's target written last frame (model), to compare with the hand read back.
static LAST_WRITE: Mutex<Option<Q>> = Mutex::new(None);
/// Session 33: the smoothed gap between what we write and what reads back (local rotation), `barrel_gap_on`.
static BARREL_GAP: Mutex<Option<Q>> = Mutex::new(None);

/// `VICTORY_VR_BARREL_GAP` (default 0): correct the steady rotation gap of the right hand (see the write loop). Tried in
/// `shoot-bsweep4`: it diverged (the read-back does not follow what we write, see docs/s33/shoot.md "Barrel"): off.
fn barrel_gap_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| env_str("VICTORY_VR_BARREL_GAP").is_some_and(|v| v == "1"))
}

/// Session 33: the drawn pistol's muzzle in LOCAL space (recentred, as the aim ray), when the arms were written in the
/// last 100 ms: the laser starts there (`play.rs` `laser_origin`). `VICTORY_VR_LASER_MUZZLE=0`: off.
pub(crate) fn drawn_muzzle_local() -> Option<[f32; 3]> {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| env_str("VICTORY_VR_LASER_MUZZLE").is_none_or(|v| v != "0")) {
        return None;
    }
    let (t, m) = (*DRAWN.lock().unwrap_or_else(|e| e.into_inner()))?;
    if t.elapsed() > Duration::from_millis(100) {
        return None;
    }
    let (ent, _) = (*ENT.lock().unwrap_or_else(|e| e.into_inner()))?;
    let [ex, ey, ez, et] = ent;
    let world = add(et, add(add(scale(ex, m[0]), scale(ey, m[1])), scale(ez, m[2])));
    Some(super::comfort::to_recentred([0.0, 0.0, 0.0, 1.0], world).1)
}

/// `VICTORY_VR_BODY_ARMS` (default 1): Jason's own arms follow the controllers. `0` off.
pub(crate) fn on() -> bool {
    // s33 `ui`: live (settings.rs; the menu's Body page).
    super::settings::flag(super::settings::BODY_ARMS)
}

/// Where the pose is written (`VICTORY_VR_ARMS_AT`): 1 commit, 2 setup, 3 both (default: both).
fn stage_mask() -> u8 {
    static M: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *M.get_or_init(|| match env_str("VICTORY_VR_ARMS_AT").as_deref() {
        Some("commit") => 1,
        Some("setup") => 2,
        Some("after") => 4,
        Some("none") => 0,
        _ => 8,
    })
}

/// `VICTORY_VR_ARMS_TEST=<dx>,<dy>,<dz>` (metres, model space: x right, y forward, z up): instead of the controllers,
/// the right hand is held that far from where the title put it (checks without controllers).
fn arm_test() -> Option<V3> {
    static T: std::sync::OnceLock<Option<V3>> = std::sync::OnceLock::new();
    *T.get_or_init(|| {
        let v: Vec<f32> = env_str("VICTORY_VR_ARMS_TEST")?.split(',').filter_map(|s| s.trim().parse().ok()).collect();
        (v.len() == 3).then(|| [v[0], v[1], v[2]])
    })
}

/// `VICTORY_VR_ARMS_OFFSET=<x>,<y>,<z>` (metres, grip space: +x the palm normal, +y back toward the wrist, -z toward the
/// thumb): moves the controller's grip point before Jason's palm centre is put on it. Default 0 (session 30: the wrist is
/// placed from Jason's own hand, the palm centre at the grip; session 29 guessed a wrist 7 cm along the grip's +z, which
/// is down the handle, not toward the forearm).
fn wrist_offset() -> V3 {
    static O: std::sync::OnceLock<V3> = std::sync::OnceLock::new();
    *O.get_or_init(|| {
        let v: Vec<f32> = env_str("VICTORY_VR_ARMS_OFFSET")
            .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
            .unwrap_or_default();
        if v.len() == 3 { [v[0], v[1], v[2]] } else { [0.0; 3] }
    })
}

// ---- inputs from the rest of VR ----

/// The player (larp-hle each input poll): pose holder P and the entity transform's address; when.
static PLAYER: Mutex<Option<(u64, u64, Instant)>> = Mutex::new(None);

pub fn set_player(p: u64, entity_matrix: u64) {
    *PLAYER.lock().unwrap_or_else(|e| e.into_inner()) = Some((p, entity_matrix, Instant::now()));
}

/// LOCAL (recentred OpenXR space) -> world: the frame setup's base frame (rows right, forward, up; the title camera's
/// position) at the last setup.
static MAP: Mutex<Option<([f32; 16], Instant)>> = Mutex::new(None);

pub(crate) fn set_map(f: &[f32; 16]) {
    *MAP.lock().unwrap_or_else(|e| e.into_inner()) = Some((*f, Instant::now()));
}

/// A recentred LOCAL point / direction -> world.
fn to_world(f: &[f32; 16], p: V3, is_dir: bool) -> V3 {
    let (r, fw, u) = ([f[0], f[1], f[2]], [f[4], f[5], f[6]], [f[8], f[9], f[10]]);
    let v: V3 = std::array::from_fn(|i| p[0] * r[i] + p[1] * u[i] - p[2] * fw[i]);
    if is_dir { v } else { add(v, [f[12], f[13], f[14]]) }
}

// ---- memory ----

pub(crate) fn ptr_ok(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0
}

/// Reads `n` bytes at `at` if the pages are readable (our own process; a stale pointer fails, not faults).
pub(crate) fn read(at: u64, n: usize) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    if !ptr_ok(at) {
        return None;
    }
    let mut buf = vec![0u8; n];
    let mut got = 0usize;
    // SAFETY: our own process (pseudo handle -1); the buffer is ours.
    let ok = unsafe { ReadProcessMemory(-1isize as _, at as _, buf.as_mut_ptr().cast(), n, &mut got) };
    (ok != 0 && got == n).then_some(buf)
}

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().unwrap_or_default())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap_or_default())
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap_or_default())
}
fn i16_at(b: &[u8], o: usize) -> i16 {
    i16::from_le_bytes(b[o..o + 2].try_into().unwrap_or_default())
}

#[derive(Clone, Copy, Debug)]
struct Xf {
    q: Q,
    t: V3,
    tw: f32,
    s: [f32; 4],
}

fn xf_at(b: &[u8], o: usize) -> Xf {
    let f = |i: usize| f32_at(b, o + 4 * i);
    Xf { q: [f(0), f(1), f(2), f(3)], t: [f(4), f(5), f(6)], tw: f(7), s: [f(8), f(9), f(10), f(11)] }
}

/// Writes the quaternion and translation of a record (scale and the translation's w kept).
///
/// # Safety
/// `at` is a record of the live pose buffer (checked readable just before).
unsafe fn put_xf(at: u64, x: &Xf) {
    let p = at as *mut f32;
    // SAFETY: the caller's promise; unaligned-safe writes of 7 floats.
    unsafe {
        for i in 0..4 {
            p.add(i).write_unaligned(x.q[i]);
        }
        for i in 0..3 {
            p.add(4 + i).write_unaligned(x.t[i]);
        }
    }
}

// ---- the rig: which bones are the arms (from the parent map, once per skeleton) ----

#[derive(Clone, Debug)]
struct Arm {
    clavicle: usize,
    upper: usize,
    fore: usize,
    hand: usize,
    /// Every bone below the upper arm (not the chain bones), with the chain bone it moves with (0 upper, 1 fore,
    /// 2 hand), parents first.
    below: Vec<(usize, u8)>,
    /// The hand's direct children with chains (fingers): for the hand's calibration.
    fingers: Vec<usize>,
    /// Each finger as a chain from its base toward the tip (the deepest child each step).
    chains: Vec<Vec<usize>>,
    /// Every bone's descendants (for turning a finger joint with all below it), by bone.
    subtree: std::collections::HashMap<usize, Vec<usize>>,
    /// Session 30: the forearm's twist bones (below the forearm, on its axis) and how far along it each sits (0..1).
    roll: Vec<(usize, f32)>,
}

#[derive(Clone, Debug)]
struct Rig {
    p: u64,
    bones: usize,
    /// [left, right]
    arms: [Arm; 2],
    /// Session 32: the neck's first bone (the spine's child that is not a clavicle, with the most bones below: neck,
    /// head, face) and every bone below it, parents first.
    neck: Option<(usize, Vec<usize>)>,
    /// Session 32: the upper spine (the clavicles' parent) and every bone below it, parents first.
    chest: Option<(usize, Vec<usize>)>,
    /// Session 32: small helpers hung from the skeleton's root (prop / IK handles; at most 12 bones each, with all below
    /// them): one that sits at the title's hand carries what that hand holds (the magazine in the pistol's equip and
    /// reload animations, run `wf4`: bone 534, parent 0, 2 cm from the hand), so it moves with our hand.
    props: Vec<(usize, Vec<usize>)>,
}

/// Session 33 (body): per-side arm statistics over 600 frames (`VR: arm stats`).
#[derive(Clone, Copy)]
struct ArmStat {
    elbow_dir: Option<V3>,
    max_deg: f32,
    jumps: u32,
    turn_sum: f32,
    miss_sum: f32,
    n: u32,
}

impl ArmStat {
    const fn new() -> Self {
        ArmStat { elbow_dir: None, max_deg: 0.0, jumps: 0, turn_sum: 0.0, miss_sum: 0.0, n: 0 }
    }
}

static RIG: Mutex<Option<Rig>> = Mutex::new(None);

fn find_rig(p: u64, bones: usize, parent: &dyn Fn(usize) -> i32, pos: &dyn Fn(usize) -> Option<V3>) -> Option<Rig> {
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); bones];
    for b in 0..bones {
        let pa = parent(b);
        if pa >= 0 && (pa as usize) < bones {
            kids[pa as usize].push(b);
        }
    }
    let depth_below = |b: usize| -> usize {
        fn go(k: &[Vec<usize>], b: usize, d: usize) -> usize {
            if d > 8 { return d; }
            k[b].iter().map(|&c| go(k, c, d + 1)).max().unwrap_or(d)
        }
        go(&kids, b, 0)
    };
    let mut hands = Vec::new();
    for h in 0..bones {
        let fingers: Vec<usize> = kids[h].iter().copied().filter(|&c| depth_below(c) >= 2).collect();
        if fingers.len() < 4 {
            continue;
        }
        let fore = parent(h);
        if fore < 0 {
            continue;
        }
        let upper = parent(fore as usize);
        if upper < 0 {
            continue;
        }
        let clav = parent(upper as usize);
        if clav < 0 {
            continue;
        }
        let (Some(ph), Some(pf), Some(pu)) = (pos(h), pos(fore as usize), pos(upper as usize)) else { continue };
        let (lf, lu) = (len(sub(ph, pf)), len(sub(pf, pu)));
        if !(0.18..0.40).contains(&lf) || !(0.20..0.42).contains(&lu) {
            continue;
        }
        hands.push((h, fore as usize, upper as usize, clav as usize, fingers, pu[0]));
    }
    if hands.len() != 2 {
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Relaxed) < 5 {
            tracing::warn!(found = hands.len(), "VR body arms: not exactly two arm chains in the skeleton");
        }
        return None;
    }
    // Left = the upper arm at lower x (model space x right).
    hands.sort_by(|a, b| a.5.total_cmp(&b.5));
    let make = |(h, f, u, c, fingers, _): (usize, usize, usize, usize, Vec<usize>, f32)| {
        let mut below = Vec::new();
        let mut stack: Vec<(usize, u8)> = kids[u].iter().filter(|&&x| x != f).map(|&x| (x, 0u8)).collect();
        stack.extend(kids[f].iter().filter(|&&x| x != h).map(|&x| (x, 1u8)));
        stack.extend(kids[h].iter().map(|&x| (x, 2u8)));
        // Breadth-first: parents before children.
        let mut i = 0;
        while i < stack.len() {
            let (b, owner) = stack[i];
            below.push((b, owner));
            for &c in &kids[b] {
                stack.push((c, owner));
            }
            i += 1;
        }
        let mut chains = Vec::new();
        let mut subtree = std::collections::HashMap::new();
        fn desc(k: &[Vec<usize>], b: usize, out: &mut Vec<usize>) {
            for &c in &k[b] {
                out.push(c);
                desc(k, c, out);
            }
        }
        for &f0 in &fingers {
            let mut chain = vec![f0];
            let mut b = f0;
            // The deepest child; ties (two leaves: a phalanx end and a helper at the joint) to the one farther away.
            let dist = |a: usize, c: usize| match (pos(a), pos(c)) {
                (Some(x), Some(y)) => len(sub(x, y)),
                _ => 0.0,
            };
            while let Some(&next) =
                kids[b].iter().max_by(|&&x, &&y| depth_below(x).cmp(&depth_below(y)).then(dist(b, x).total_cmp(&dist(b, y))))
            {
                chain.push(next);
                b = next;
                if chain.len() > 6 {
                    break;
                }
            }
            for &cb in &chain {
                let mut d = Vec::new();
                desc(&kids, cb, &mut d);
                subtree.insert(cb, d);
            }
            chains.push(chain);
        }
        // The forearm's twist bones: below the forearm (not the hand's), within 3.5 cm of the elbow -> wrist line.
        let mut roll = Vec::new();
        if let (Some(pe), Some(pw)) = (pos(f), pos(h)) {
            let l = len(sub(pw, pe));
            if let Some(ax) = norm(sub(pw, pe)) {
                for &(b, owner) in &below {
                    if owner != 1 {
                        continue;
                    }
                    let Some(pb) = pos(b) else { continue };
                    let t = dot(sub(pb, pe), ax) / l;
                    let off = len(sub(sub(pb, pe), scale(ax, t * l)));
                    if off < 0.035 && (0.08..1.15).contains(&t) {
                        roll.push((b, t.clamp(0.0, 1.0)));
                    }
                }
            }
        }
        Arm { clavicle: c, upper: u, fore: f, hand: h, below, fingers, chains, subtree, roll }
    };
    let mut it = hands.into_iter();
    let left = make(it.next()?);
    let right = make(it.next()?);
    tracing::info!(
        left = %format!("clav {} upper {} fore {} hand {} ({} below)", left.clavicle, left.upper, left.fore, left.hand, left.below.len()),
        right = %format!("clav {} upper {} fore {} hand {} ({} below)", right.clavicle, right.upper, right.fore, right.hand, right.below.len()),
        "VR body arms: arm chains found"
    );
    // Session 32: the neck (for hiding it in first person: the stump showed when looking down).
    let neck = {
        let spine = parent(left.clavicle);
        (spine >= 0 && spine == parent(right.clavicle))
            .then(|| {
                let count = |b: usize| -> usize {
                    let mut n = 0;
                    let mut st = vec![b];
                    while let Some(x) = st.pop() {
                        n += 1;
                        st.extend(kids[x].iter().copied());
                    }
                    n
                };
                let root = kids[spine as usize]
                    .iter()
                    .copied()
                    .filter(|&c| c != left.clavicle && c != right.clavicle)
                    .max_by_key(|&c| count(c))?;
                let mut all = Vec::new();
                let mut q = std::collections::VecDeque::from([root]);
                while let Some(x) = q.pop_front() {
                    all.push(x);
                    q.extend(kids[x].iter().copied());
                }
                Some((root, all))
            })
            .flatten()
    };
    if let Some((root, all)) = &neck {
        tracing::info!(root, bones = all.len(), "VR body: neck found (hidden in first person: VICTORY_VR_HIDE_NECK)");
    }
    let chest = {
        let spine = parent(left.clavicle);
        (spine >= 0 && spine == parent(right.clavicle)).then(|| {
            let mut all = Vec::new();
            let mut q = std::collections::VecDeque::from([spine as usize]);
            while let Some(x) = q.pop_front() {
                all.push(x);
                q.extend(kids[x].iter().copied());
            }
            (spine as usize, all)
        })
    };
    let props: Vec<(usize, Vec<usize>)> = (0..bones)
        .filter(|&b| parent(b) < 0)
        .flat_map(|r| kids[r].clone())
        .filter_map(|c| {
            let mut all = Vec::new();
            let mut q = std::collections::VecDeque::from([c]);
            while let Some(x) = q.pop_front() {
                all.push(x);
                q.extend(kids[x].iter().copied());
                if all.len() > 12 {
                    return None;
                }
            }
            Some((c, all))
        })
        .collect();
    tracing::info!(props = ?props.iter().map(|p| (p.0, p.1.len())).collect::<Vec<_>>(), "VR body: small helpers below the root (moved with a hand they sit at)");
    Some(Rig { p, bones, arms: [left, right], neck, chest, props })
}

// ---- per frame ----

#[derive(Default)]
struct Stats {
    applied: u64,
    skipped_lod: u64,
    skipped_other: u64,
    last_log: Option<Instant>,
    compose_checked: bool,
    /// Per arm: the hand's rotation from "grip frame" to "bone frame" (calibrated once from the fingers).
    calib: [Option<Q>; 2],
    /// The right hand's (barrel, up) in its bone space, learned from the title's own aim pose (sums, count).
    learn: (V3, V3, u32),
    /// The title camera's direction at the last frame (learning only while it is steady).
    last_dir: Option<(f32, f32)>,
    /// How much of our arms is shown (0..1: blends in over 0.25 s), and when last set.
    weight: f32,
    weight_at: Option<Instant>,
    /// The rig dump was logged (per side).
    rig_logged: [bool; 2],
}

static STATS: Mutex<Stats> =
    Mutex::new(Stats {
        applied: 0,
        skipped_lod: 0,
        skipped_other: 0,
        last_log: None,
        compose_checked: false,
        calib: [None; 2],
        learn: ([0.0; 3], [0.0; 3], 0),
        last_dir: None,
        weight: 0.0,
        weight_at: None,
        rig_logged: [false; 2],
    });
static LAST_STAGE: AtomicU64 = AtomicU64::new(0);

/// Session 30: where a hand should go.
#[derive(Clone, Copy, Debug)]
enum Goal {
    /// The wrist joint there (the car's wheel; the arms test), the hand turned as the IK leaves it.
    Wrist(V3),
    /// A controller's grip pose (model space): position and its axes (OpenXR grip: +x the palm's normal, into the
    /// right palm / away from the left palm; -z through the curled fingers, little finger to thumb; y = z x x). The
    /// knuckles point along -y. `aim`: with a weapon, the barrel along this direction (the right hand).
    Grip { at: V3, x: V3, y: V3, z: V3, aim: Option<V3> },
    /// A tracked hand (XR_EXT_hand_tracking, model space): the wrist joint, the palm's -z (toward the fingers) and +y
    /// (the back of the hand); fingers' curls (thumb, index, middle, ring, little).
    Tracked { wrist: V3, fwd: V3, back: V3, curl: [f32; 5] },
}

/// Once per side (session 30): the arm's rig as the title poses it now: the chain bones, the twist bones found, each
/// finger chain (bone, segment lengths, bends signed toward the palm), and the hand frame. For checking which bones the
/// override turns (the hands looked "deformed" on the Index in session 29).
fn log_rig(side: usize, a: &Arm, obj: &dyn Fn(usize) -> Option<Xf>, parent: &dyn Fn(usize) -> i32, hf: Option<HandFrame>) {
    let Some(h) = obj(a.hand) else { return };
    let inv = qconj(h.q);
    let local = |b: usize| obj(b).map(|x| qrot(inv, sub(x.t, h.t)));
    let mut fingers = String::new();
    let palm = hf.map(|f| scale(f.back, -1.0));
    for (ci, c) in a.chains.iter().enumerate() {
        let pts: Vec<V3> = std::iter::once(Some([0.0; 3])).chain(c.iter().map(|&b| local(b))).flatten().collect();
        let segs: Vec<String> = pts.windows(2).map(|w| format!("{:.3}", len(sub(w[1], w[0])))).collect();
        let bends: Vec<String> = pts
            .windows(3)
            .map(|w| {
                let (Some(n0), Some(n1)) = (norm(sub(w[1], w[0])), norm(sub(w[2], w[1]))) else { return "-".into() };
                let ang = dot(n0, n1).clamp(-1.0, 1.0).acos().to_degrees();
                let sign = palm.map_or(1.0, |p| if dot(sub(n1, n0), p) >= 0.0 { 1.0 } else { -1.0 });
                format!("{:.0}", ang * sign)
            })
            .collect();
        let tag = hf.map_or("", |f| if ci == f.thumb { "thumb" } else if ci == f.index { "index" } else if ci == f.little { "little" } else { "" });
        fingers.push_str(&format!("[{tag} bones {c:?} base {:?} segs {} bends {}] ", local(c[0]).map(|v| v.map(|x| (x * 1000.0).round() / 1000.0)), segs.join("/"), bends.join("/")));
    }
    let kids_fore: Vec<String> = a
        .below
        .iter()
        .filter(|(b, o)| *o == 1 && parent(*b) == a.fore as i32)
        .map(|(b, _)| format!("{b}@{:?}", obj(*b).map(|x| qrot(qconj(obj(a.fore).map_or([0.0, 0.0, 0.0, 1.0], |f| f.q)), sub(x.t, obj(a.fore).map_or([0.0; 3], |f| f.t))).map(|v| (v * 1000.0).round() / 1000.0))))
        .collect();
    tracing::info!(
        side,
        hand = a.hand,
        fore = a.fore,
        roll = ?a.roll,
        forearm_children = %kids_fore.join(" "),
        frame = ?hf,
        back_model = ?hf.map(|f| qrot(h.q, f.back)),
        "VR body arms: rig"
    );
    tracing::info!(side, fingers = %fingers, "VR body arms: rig fingers (hand space: segment lengths m, bends deg + toward the palm)");
    let mut tree = String::new();
    for &(b, o) in &a.below {
        if o == 2 {
            tree.push_str(&format!("{b}<{} {:?} ", parent(b), local(b).map(|v| v.map(|x| (x * 1000.0).round() / 1000.0))));
        }
    }
    tracing::info!(side, tree = %tree, "VR body arms: rig hand tree (bone<parent, hand-space position)");
}

/// Jason's hand in its own bone space: toward the knuckles (wrist -> the non-thumb fingers' bases), the back of the
/// hand, and the grip point (the palm's centre, where a controller's grip pose sits). Side 0 left, 1 right.
#[derive(Clone, Copy, Debug)]
struct HandFrame {
    fwd: V3,
    back: V3,
    grip: V3,
    /// Index into the arm's finger chains: thumb, index, little (the rest between).
    thumb: usize,
    index: usize,
    little: usize,
}

/// `bases`: each finger chain's first point past the palm: the knuckle (the chain's second bone: the first is the
/// metacarpal's base, 2-3 cm from the wrist).
fn hand_frame(side: usize, hand: Xf, bases: &[Option<V3>]) -> Option<HandFrame> {
    let pts: Vec<(usize, V3)> = bases.iter().enumerate().filter_map(|(i, b)| b.map(|b| (i, b))).collect();
    if pts.len() < 4 {
        return None;
    }
    let mean_without = |skip: usize| -> V3 {
        let o: Vec<V3> = pts.iter().filter(|(i, _)| *i != skip).map(|x| x.1).collect();
        scale(o.iter().fold([0.0; 3], |a, b| add(a, *b)), 1.0 / o.len() as f32)
    };
    let thumb = pts.iter().max_by(|a, b| len(sub(a.1, mean_without(a.0))).total_cmp(&len(sub(b.1, mean_without(b.0)))))?.0;
    let tp = bases[thumb]?;
    let others: Vec<(usize, V3)> = pts.iter().copied().filter(|(i, _)| *i != thumb).collect();
    let index = others.iter().min_by(|a, b| len(sub(a.1, tp)).total_cmp(&len(sub(b.1, tp))))?.0;
    let little = others.iter().max_by(|a, b| len(sub(a.1, tp)).total_cmp(&len(sub(b.1, tp))))?.0;
    let knuckles = mean_without(thumb);
    let fwd_m = norm(sub(knuckles, hand.t))?;
    let across = sub(bases[little]?, bases[index]?);
    let across = norm(sub(across, scale(fwd_m, dot(across, fwd_m))))?;
    // Right hand: (across = index -> little, fwd, back) is right-handed; left hand: mirrored.
    let back_m = if side == 1 { cross(across, fwd_m) } else { cross(fwd_m, across) };
    let inv = qconj(hand.q);
    let fwd = qrot(inv, fwd_m);
    let back = qrot(inv, back_m);
    // The grip point: half way to the knuckles, 2 cm toward the palm.
    let kn = qrot(inv, sub(knuckles, hand.t));
    let grip = add(scale(kn, 0.5), scale(back, -0.02));
    Some(HandFrame { fwd, back, grip, thumb, index, little })
}

/// The rotation taking bone-space (fwd, back) onto model-space (fwd, back).
fn hand_rotation(f: &HandFrame, fwd: V3, back: V3) -> Option<Q> {
    Some(qnorm(qmul(qbasis(fwd, back)?, qconj(qbasis(f.fwd, f.back)?))))
}

/// Called at the hook points (`stage` 1 = after the camera commit, 2 = the frame setup).
pub(crate) fn apply(stage: u8) {
    if env_str("VICTORY_VR_ARMS_TIMING").is_some_and(|v| v == "1")
        && let Some((p, _, _)) = *PLAYER.lock().unwrap_or_else(|e| e.into_inner())
    {
        timing_start(p);
    }
    note(match stage { 1 => "commit", 2 => "setup", _ => "after-setup" });
    if !on() || !super::active() {
        return;
    }
    // Default (`react`): at the frame setup's return, wake the reactive writer (it waits for the title's pose write).
    if stage == 4 && stage_mask() & 8 != 0 {
        react_kick();
        return;
    }
    if stage_mask() & stage == 0 {
        return;
    }
    // `VICTORY_VR_ARMS_AT=spam` (diagnostic): a thread of ours writes the arms every millisecond.
    if env_str("VICTORY_VR_ARMS_SPAM").is_some_and(|v| v == "1") {
        static SPAM: std::sync::Once = std::sync::Once::new();
        SPAM.call_once(|| {
            std::thread::spawn(|| loop {
                apply_now(8);
                std::thread::sleep(Duration::from_micros(700));
            });
        });
    }
    // `VICTORY_VR_WATCH_CAMERA=1` (diagnostic): a write watchpoint on the title's global camera frame (a known CPU
    // writer: the commit 0xf51cb0), to check the watchpoints work in larp.
    if env_str("VICTORY_VR_WATCH_CAMERA").is_some_and(|v| v == "1")
        && let Some(base) = super::patch::title_image()
    {
        static W: std::sync::Once = std::sync::Once::new();
        W.call_once(|| super::watch::arm(&[super::watch::Watch { at: base + 0xa02cf40 + 48, rw: 1, len: 4 }]));
    }
    apply_now(stage);
}

fn apply_now(stage: u8) {
    LAST_STAGE.store(stage as u64, Relaxed);
    let Some((p, ent, at)) = *PLAYER.lock().unwrap_or_else(|e| e.into_inner()) else { return };
    if at.elapsed() > Duration::from_millis(500) {
        return;
    }
    let mut st = STATS.lock().unwrap_or_else(|e| e.into_inner());
    let r = apply_inner(p, ent, &mut st);
    match r {
        Ok(()) => st.applied += 1,
        Err(true) => st.skipped_lod += 1,
        Err(false) => st.skipped_other += 1,
    }
    if st.last_log.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
        st.last_log = Some(Instant::now());
        tracing::info!(applied = st.applied, skipped_lod = st.skipped_lod, skipped = st.skipped_other, stage, "VR body arms: frames");
    }
}

/// `Err(true)` = not at full detail now; `Err(false)` = nothing to do / not readable.
fn apply_inner(p: u64, ent: u64, st: &mut Stats) -> Result<(), bool> {
    let h = read(p, 0x1e0).ok_or(false)?;
    let tb = u64_at(&h, 0);
    let bones = u32_at(&h, 0x1d4) as usize;
    let k = u32_at(&h, 0x1d8) as usize;
    if !(100..4000).contains(&bones) || !ptr_ok(tb) {
        return Err(false);
    }
    if k != bones {
        return Err(true);
    }
    let mapo = (2 * k + 1) * 0x30;
    let buf = read(tb, mapo + 4 * bones).ok_or(false)?;
    let slot = |b: usize| -> Option<usize> {
        let s = i16_at(&buf, mapo + 2 * b);
        (s >= 0 && (s as usize) < k).then_some(s as usize)
    };
    let parent = |b: usize| -> i32 { i32::from(i16_at(&buf, mapo + 2 * bones + 2 * b)) };
    let obj_off = |b: usize| slot(b).map(|s| (k + 1 + s) * 0x30);
    let loc_off = |b: usize| slot(b).map(|s| s * 0x30);
    let obj = |b: usize| obj_off(b).map(|o| xf_at(&buf, o));
    let pos = |b: usize| obj(b).map(|x| x.t);
    let rig = {
        let mut g = RIG.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_none_or(|r| r.p != p || r.bones != bones) {
            *g = find_rig(p, bones, &parent, &pos);
            st.calib = [None; 2];
        }
        g.clone().ok_or(false)?
    };
    // Sides by the upper arms' x now (model x = right): the shoulders cannot cross.
    let mut rig = rig;
    if let (Some(a), Some(b)) = (pos(rig.arms[0].upper), pos(rig.arms[1].upper))
        && a[0] > b[0]
    {
        rig.arms.swap(0, 1);
    }
    // Once: does parent object * local reproduce the stored object (our quaternion convention = the title's)?
    if !st.compose_checked {
        st.compose_checked = true;
        let a = &rig.arms[1];
        if let (Some(po), Some(lo), Some(oo)) = (obj(a.upper), loc_off(a.fore).map(|o| xf_at(&buf, o)), obj(a.fore)) {
            let q = qmul(po.q, lo.q);
            let t = add(po.t, qrot(po.q, [lo.t[0] * po.s[0], lo.t[1] * po.s[1], lo.t[2] * po.s[2]]));
            let qerr = (0..4).map(|i| (q[i] - oo.q[i]).abs().min((q[i] + oo.q[i]).abs())).fold(0f32, f32::max);
            tracing::info!(q_err = qerr, t_err = len(sub(t, oo.t)), "VR body arms: compose check (parent object * local = object; 0 = our convention)");
        }
    }
    // Entity transform: rows x, y, z axes, then position (world).
    let e = read(ent, 0x40).ok_or(false)?;
    let ex: V3 = [f32_at(&e, 0), f32_at(&e, 4), f32_at(&e, 8)];
    let ey: V3 = [f32_at(&e, 16), f32_at(&e, 20), f32_at(&e, 24)];
    let ez: V3 = [f32_at(&e, 32), f32_at(&e, 36), f32_at(&e, 40)];
    let et: V3 = [f32_at(&e, 48), f32_at(&e, 52), f32_at(&e, 56)];
    let to_model = |w: V3| -> V3 {
        let d = sub(w, et);
        [dot(d, ex), dot(d, ey), dot(d, ez)]
    };
    let dir_to_model = |w: V3| -> V3 { [dot(w, ex), dot(w, ey), dot(w, ez)] };
    // Session 33 doors (`VICTORY_VR_DOOR_DEBUG`): the title's hands in the world, 5 times a second (the entry's hand on the
    // handle is the ground truth for the handles; `doorplay` logs the car it is next to).
    // Session 33 doors trace: the title's hands in the world, every frame, for `doorplay`'s trace (cheap: two reads).
    if crate::vr::doorplay::debug_on() || crate::vr::doorplay::trace_on() {
        let w: [Option<V3>; 2] = std::array::from_fn(|side| {
            pos(rig.arms[side].hand).map(|m| add(et, add(scale(ex, m[0]), add(scale(ey, m[1]), scale(ez, m[2])))))
        });
        *TITLE_HANDS.lock().unwrap_or_else(|e| e.into_inner()) = Some((w, Instant::now()));
    }
    if crate::vr::doorplay::debug_on() {
        static LAST: Mutex<Option<Instant>> = Mutex::new(None);
        let mut l = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if l.is_none_or(|t| t.elapsed() >= Duration::from_millis(200)) {
            *l = Some(Instant::now());
            for (side, name) in [(0usize, "L"), (1, "R")] {
                if let Some(m) = pos(rig.arms[side].hand) {
                    let w = add(et, add(scale(ex, m[0]), add(scale(ey, m[1]), scale(ez, m[2]))));
                    tracing::info!(side = name, hand_world = ?w.map(|v| (v * 1000.0).round() / 1000.0), ent = ?et.map(|v| (v * 1000.0).round() / 1000.0), "VR: door hand: the title's hand (world)");
                }
            }
            // The head (the neck's first bone: the head's pivot is close to the eyes) in the world, against the title's
            // camera (the eyes: `play::title_pos`): where the hands are drawn from is the head, not the camera.
            if let Some((nb, _)) = rig.neck.as_ref().map(|(b, v)| (*b, v.clone()))
                && let Some(m) = pos(nb)
            {
                let w = add(et, add(scale(ex, m[0]), add(scale(ey, m[1]), scale(ez, m[2]))));
                tracing::info!(head_world = ?w.map(|v| (v * 1000.0).round() / 1000.0), camera = ?eye_world().map(|c| c.map(|v| (v * 1000.0).round() / 1000.0)), "VR: door head: neck bone (world) and the title camera");
            }
        }
    }
    // Diagnostic (every ~10 s): the bone nearest the title camera, in model space, against the camera in model space.
    {
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Relaxed) % 300 == 0
            && let Some((f, _)) = *MAP.lock().unwrap_or_else(|e| e.into_inner())
        {
            let cam = to_model([f[12], f[13], f[14]]);
            let best = (0..bones).filter_map(|b| pos(b).map(|p| (b, len(sub(p, cam)), p))).min_by(|a, b| a.1.total_cmp(&b.1));
            tracing::info!(camera_model = ?cam, nearest_bone = ?best, entity_pos = ?et, entity_x = ?ex, "VR body arms: camera against the skeleton");
        }
    }
    // Targets per arm (model space), session 30: the grip frame by the OpenXR convention, or the tracked hand.
    let mut targets: [Option<Goal>; 2] = [None, None];
    if let Some(off) = arm_test() {
        let a = &rig.arms[1];
        let w = pos(a.hand).ok_or(false)?;
        targets[1] = Some(Goal::Wrist(add(w, off)));
    } else {
        let (grips, _head) = super::play::grips_and_head();
        let tracked = super::xr::tracked_hands();
        let map = MAP.lock().unwrap_or_else(|e| e.into_inner()).filter(|m| m.1.elapsed() < Duration::from_millis(300));
        let Some((f, _)) = map else { return Err(false) };
        let pt = |p: V3| to_model(to_world(&f, p, false));
        let dir = |q: Q, v: V3| dir_to_model(to_world(&f, super::xr::rotate(q, v), true));
        let armed = super::play::armed() == Some(true);
        for side in 0..2 {
            if let Some(t) = tracked[side]
                && !(side == 1 && armed)
            {
                let (qp, _) = super::comfort::to_recentred(t.palm.orientation, t.palm.position);
                let (_, wp) = super::comfort::to_recentred(t.wrist.orientation, t.wrist.position);
                targets[side] = Some(Goal::Tracked { wrist: pt(wp), fwd: dir(qp, [0.0, 0.0, -1.0]), back: dir(qp, [0.0, 1.0, 0.0]), curl: t.curl });
                continue;
            }
            let Some(g) = grips[side] else { continue };
            let (q, pp) = super::comfort::to_recentred(g.orientation, g.position);
            // Session 33 (barrel): the controller's grip in model space, for the barrel-vs-ray measurement below.
            GRIP_M.lock().unwrap_or_else(|e| e.into_inner())[side] = Some((pt(pp), Instant::now()));
            // Session 33: the recoil kick of a shot (`shoot.rs`; the right hand only; zero when no shot was seen).
            let kick = if side == 1 { super::shoot::recoil() } else { [0.0; 3] };
            let at = pt(add(add(pp, super::xr::rotate(q, wrist_offset())), kick));
            // The right hand with a weapon: the barrel along the aim ray (the laser; two-handed: along both hands).
            let aim = (side == 1 && armed)
                .then(|| super::play::aim())
                .flatten()
                .and_then(|a| super::comfort::recentred_ray(a.origin, a.dir))
                .map(|(_, d)| dir_to_model(to_world(&f, d, true)));
            targets[side] = Some(Goal::Grip { at, x: dir(q, [1.0, 0.0, 0.0]), y: dir(q, [0.0, 1.0, 0.0]), z: dir(q, [0.0, 0.0, 1.0]), aim });
        }
    }
    *ENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(([ex, ey, ez, et], Instant::now()));
    // First person only: the title's camera at Jason's head (within 0.6 m of his shoulders), no cinematic camera.
    let fp = (*MAP.lock().unwrap_or_else(|e| e.into_inner())).is_some_and(|(f, _)| {
        let cam = to_model([f[12], f[13], f[14]]);
        match (pos(rig.arms[0].clavicle), pos(rig.arms[1].clavicle)) {
            (Some(a), Some(b)) => len(sub(cam, scale(add(a, b), 0.5))) < 0.6,
            _ => false,
        }
    });
    // Session 33 (body): the HEAD's forward in model space (the tracked head, recentred, through the map), not the title's
    // camera: `VICTORY_VR_HEAD_PATH` and the real headset move the head, which the title's camera does not follow.
    let head_fwd: Option<V3> = {
        let (_, h) = super::play::grips_and_head();
        let map = *MAP.lock().unwrap_or_else(|e| e.into_inner());
        match (h, map) {
            (Some(h), Some((f, _))) => {
                let (q, _) = super::comfort::to_recentred(h.orientation, h.position);
                let w = to_world(&f, super::xr::rotate(q, [0.0, 0.0, -1.0]), true);
                Some(dir_to_model(w))
            }
            _ => None,
        }
    };
    // Session 33 (body): body yaw against head yaw, per frame (the torso question). The head's forward in model space
    // (x right, y forward) gives its yaw relative to the body; the body's own yaw is the entity's world forward (`ey`).
    // Every 60 frames: the relative head yaw now, the body's yaw change over the window (max per frame, deg) and the
    // largest relative head yaw seen (`VR: body yaw`).
    {
        static BODY: Mutex<(Option<f32>, f32, f32, u32)> = Mutex::new((None, 0.0, 0.0, 0));
        let mut g = BODY.lock().unwrap_or_else(|e| e.into_inner());
        let body_yaw = ey[1].atan2(-ey[0]).to_degrees();
        if let Some(prev) = g.0 {
            let mut d = body_yaw - prev;
            while d > 180.0 { d -= 360.0; }
            while d < -180.0 { d += 360.0; }
            g.1 = g.1.max(d.abs());
        }
        g.0 = Some(body_yaw);
        if let Some(c) = head_fwd {
            let rel = c[0].atan2(c[1]).to_degrees();
            g.2 = g.2.max(rel.abs());
        }
        g.3 += 1;
        if g.3 % 60 == 0 {
            tracing::info!(body_turn_max_deg = g.1, head_rel_max_deg = g.2, "VR: body yaw (per 60 frames: body's per-frame yaw change, head yaw relative to the body)");
            g.1 = 0.0;
            g.2 = 0.0;
        }
    }
    // Session 32: the eyes' height above the shoulders (model z), for the jump check (`VICTORY_VR_ARMS_EYE_LOG=1`).
    let eye_above = (*MAP.lock().unwrap_or_else(|e| e.into_inner())).and_then(|(f, _)| {
        let cam = to_model([f[12], f[13], f[14]]);
        match (pos(rig.arms[0].clavicle), pos(rig.arms[1].clavicle)) {
            (Some(a), Some(b)) => Some(cam[2] - 0.5 * (a[2] + b[2])),
            _ => None,
        }
    });
    // Session 38: the shoulders' height in the model, Jason's stance for the crouch (`crouch.rs`).
    if let (Some(a), Some(b)) = (pos(rig.arms[0].clavicle), pos(rig.arms[1].clavicle)) {
        super::crouch::note_shoulders(0.5 * (a[2] + b[2]));
    }
    // Session 38: the eyes against the mid-shoulders (model forward, up) with the crouch's own correction taken out (the
    // correction follows them: `crouch.rs`; its forward part is along the view, about the body's forward on foot).
    if fp
        && let (Some((f, _)), Some(a), Some(b)) =
            (*MAP.lock().unwrap_or_else(|e| e.into_inner()), pos(rig.arms[0].clavicle), pos(rig.arms[1].clavicle))
    {
        let cam = to_model([f[12], f[13], f[14]]);
        let (up, fwd) = super::crouch::eye_correction();
        super::crouch::note_eye_rel(cam[1] - 0.5 * (a[1] + b[1]) - fwd, cam[2] - 0.5 * (a[2] + b[2]) - up);
    }
    if env_str("VICTORY_VR_ARMS_EYE_LOG").is_some_and(|v| v == "1") {
        tracing::info!(?eye_above, t = super::since_start(), "VR body: eyes above the shoulders");
    }
    let now = Instant::now();
    let dt = st.weight_at.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.1));
    st.weight_at = Some(now);
    if !fp || super::play::cinematic() || arm_test().is_none() && targets.iter().all(Option::is_none) {
        st.weight = 0.0;
        return Err(false);
    }
    // Session 32 (`r-jump`, `jeye`): in a jump the title's skeleton rises against its first-person camera: the eyes,
    // normally 0.23-0.25 m above the shoulders (model z), come within 0.003-0.02 m for ~0.3 s, and our arms then ran
    // from the shoulders across the eyes (a large arm filling a side of the view). Below the usual height
    // (`VICTORY_VR_ARMS_EYE_DROP`, 0.09 m under the usual value: learnt slowly from the frames that are not dips, so an
    // eye offset or another body does not move the line) the arms go to the title's pose fast (0.06 s), held 0.3 s past
    // the last such frame.
    static SHOULDERS_UP: Mutex<(Option<Instant>, Option<f32>)> = Mutex::new((None, None));
    let drop = env_str("VICTORY_VR_ARMS_EYE_DROP").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.09);
    let shoulders_up = {
        let mut g = SHOULDERS_UP.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = eye_above.filter(|_| !super::play::in_vehicle()) {
            let base = *g.1.get_or_insert(e);
            if e < base - drop {
                g.0 = Some(now);
            } else if e > base - 0.5 * drop {
                // ~2 s to follow a lasting change (crouching, another eye offset).
                g.1 = Some(base + (1.0 - (-dt / 2.0).exp()) * (e - base));
            }
        }
        g.0.is_some_and(|t| now.duration_since(t).as_secs_f32() < 0.3)
    };
    if shoulders_up {
        st.weight = (st.weight - dt / 0.06).max(0.0);
        if st.weight <= 0.0 {
            return Err(false);
        }
    } else
    // Session 31: the title's reload animation shows (the arms blend out over 0.15 s, back in over 0.25 s).
    if super::play::title_arms_anim() {
        st.weight = (st.weight - dt / 0.15).max(0.0);
        if st.weight <= 0.0 {
            return Err(false);
        }
    } else {
        st.weight = (st.weight + dt / 0.25).min(1.0);
    }
    let wgt = st.weight;
    // The car's own steering wheel, from where the title puts Jason's wrists on it (before our override).
    let mut wheel_hold: [Option<(V3, f32)>; 2] = [None, None];
    if super::play::in_vehicle() && DRIVER.load(Relaxed) {
        let (Some(lh), Some(rh)) = (obj(rig.arms[0].hand), obj(rig.arms[1].hand)) else { return Err(false) };
        learn_wheel(lh.t, rh.t, pos(rig.arms[0].clavicle), st);
        steer_calib(lh.t, rh.t, [ex, ey, ez, et]);
        // Hands holding the wheel (play::steer): their wrists onto the wrist circle at the controller's angle.
        if let (Some(w), Some(g)) = (*WHEEL_M.lock().unwrap_or_else(|e| e.into_inner()), super::play::wheel_geom()) {
            for side in 0..2 {
                if !g.held[side] {
                    // Session 32: a hand resting on the rim without squeezing sits on it (a magnet, `VICTORY_VR_WHEEL_SNAP`
                    // m, default 0.10 from the wrist circle; 0 = off): the user's recording 15-45-15 @ 2:31 had a hand floating next to the
                    // wheel. It does not steer (only a grab does).
                    let snap = env_str("VICTORY_VR_WHEEL_SNAP").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.10);
                    let t = targets[side].map(|g| match g {
                        Goal::Wrist(w) => w,
                        Goal::Grip { at, .. } => at,
                        Goal::Tracked { wrist, .. } => wrist,
                    });
                    if snap > 0.0
                        && let Some(t) = t
                    {
                        let d = sub(t, w.c);
                        let (a, b) = (dot(d, w.u), dot(d, w.v));
                        let off = ((a.hypot(b) - w.r).powi(2) + dot(d, w.n).powi(2)).sqrt();
                        if off < snap {
                            let theta = a.atan2(b);
                            let title = [lh.t, rh.t][side];
                            let td = sub(title, w.c);
                            let title_theta = dot(td, w.u).atan2(dot(td, w.v));
                            let at = add(w.c, add(scale(w.u, w.r * theta.sin()), scale(w.v, w.r * theta.cos())));
                            wheel_hold[side] = Some((at, theta - title_theta));
                            targets[side] = Some(Goal::Wrist(at));
                        }
                    }
                    continue;
                }
                // Session 31: the hand stays where it took the rim, turned with the wheel (`steer.rs`), not at the
                // controller's own angle (hand drift slid Jason's hands along the rim).
                let theta = if let Some(t) = g.hand_theta[side] {
                    t
                } else if let Some(t) = targets[side].map(|g| match g {
                    Goal::Wrist(w) => w,
                    Goal::Grip { at, .. } => at,
                    Goal::Tracked { wrist, .. } => wrist,
                }) {
                    let d = sub(t, w.c);
                    dot(d, w.u).atan2(dot(d, w.v))
                } else {
                    continue;
                };
                let title = [lh.t, rh.t][side];
                let td = sub(title, w.c);
                let title_theta = dot(td, w.u).atan2(dot(td, w.v));
                let at = add(w.c, add(scale(w.u, w.r * theta.sin()), scale(w.v, w.r * theta.cos())));
                wheel_hold[side] = Some((at, theta - title_theta));
                targets[side] = Some(Goal::Wrist(at));
            }
        }
    }
    // Session 32: while the aim loop holds the view, the title turns Jason's chest to its camera (on the laser): aiming
    // 40 deg left put his right shoulder under the chin and the arm came from the middle of the view (the user's
    // recordings 20-33-12 @ 2:34, 20-47-41 @ 5:00; log: shoulder x = -0.03). The upper body (the clavicles' parent and
    // all below) is turned back about the up axis toward the held view, `VICTORY_VR_AIM_TORSO` (0.85) of the way, before
    // the arms reach for the controllers. 0 = off.
    let mut torso: std::collections::HashMap<usize, Xf> = std::collections::HashMap::new();
    let mut torso_turned = 0.0f32;
    let k_torso = env_str("VICTORY_VR_AIM_TORSO").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.85).clamp(0.0, 1.0);
    if k_torso > 0.0
        && let Some((hold_yaw, _)) = super::play::view_hold()
        && let Some((spine, all)) = &rig.chest
        && let (Some(sp), Some(lc), Some(rc)) = (obj(*spine), pos(rig.arms[0].clavicle), pos(rig.arms[1].clavicle))
    {
        let (_, vf, _) = super::play::basis(hold_yaw, 0.0);
        let vm = dir_to_model(vf);
        let r = sub(rc, lc);
        let cf = [-r[1], r[0]];
        let ang = (cf[0] * vm[1] - cf[1] * vm[0]).atan2(cf[0] * vm[0] + cf[1] * vm[1]);
        let turn = ang * k_torso * wgt;
        if turn.abs() > 0.5f32.to_radians() && turn.abs() < 100f32.to_radians() {
            torso_turned = turn;
            let (sn, cs) = (turn * 0.5).sin_cos();
            let rq = [0.0, 0.0, sn, cs];
            for &b in all {
                if let Some(x) = obj(b) {
                    torso.insert(b, Xf { q: qnorm(qmul(rq, x.q)), t: add(sp.t, qrot(rq, sub(x.t, sp.t))), ..x });
                }
            }
        }
    }
    // Session 33 (body): the torso follows the head's yaw (VRIK-like). State `C` = the chest's yaw relative to the body
    // (right positive, like the head's yaw `rel`). Hysteresis: the chest starts to turn once the head is past
    // `VICTORY_VR_TORSO_DEADZONE` (40 deg) and keeps following until the head is back near the body's centre (it aims
    // to hold `dz/2` of visible head yaw, then unwinds to 0), so the head hovering at the edge does not make the chest
    // snap back and forth (s33 body round 3). Locomotion carry: when the title turns the body by `a` (the entity
    // basis rotation since the last frame), `C` moves by `-a` so the chest holds its world yaw; the title's walk turn
    // is not doubled and the chest does not fight the hips. Off while aiming (the aim turn owns the chest), in vehicles.
    // `VICTORY_VR_TORSO_YAW` (default 1). `VICTORY_VR_TORSO_LOG=1` logs head, body, chest and target every frame.
    let torso_turn: f32 = {
        static TY: Mutex<TorsoYaw> = Mutex::new(TorsoYaw { c: 0.0, engaged: false, last: None, basis: None });
        let mut g = TY.lock().unwrap_or_else(|e| e.into_inner());
        // The body's rotation since last frame, in the head-yaw sense: a fixed world direction's yaw changes by -a.
        let a = g.basis.map_or(0.0, |(x0, y0)| dot(ey, x0).atan2(dot(ey, y0)));
        g.basis = Some((ex, ey));
        g.c -= a;
        let dt = g.last.map_or(0.0, |t| t.elapsed().as_secs_f32().min(0.1));
        g.last = Some(Instant::now());
        let allowed = torso_yaw_on() && wgt > 0.0 && !super::play::in_vehicle() && super::play::view_hold().is_none();
        let rel = head_fwd.map(|c| c[0].atan2(c[1]));
        let dz = torso_deadzone();
        let mut target = 0.0f32;
        match rel {
            Some(r) if allowed => {
                if r.abs() > dz {
                    g.engaged = true;
                }
                if g.engaged && r.abs() > dz * 0.5 {
                    target = r - r.signum() * dz * 0.5;
                }
            }
            _ => g.engaged = false,
        }
        if target == 0.0 && g.c.abs() < 0.5f32.to_radians() {
            g.engaged = false;
        }
        let k = 1.0 - (-dt / torso_tau()).exp();
        g.c += (target - g.c) * k;
        if torso_log_on() {
            tracing::info!(
                head_rel_deg = rel.unwrap_or(0.0).to_degrees(), body_step_deg = a.to_degrees(), chest_deg = g.c.to_degrees(),
                target_deg = target.to_degrees(), engaged = g.engaged, "VR body: torso frame"
            );
        }
        -g.c
    };
    if torso_yaw_on() && wgt > 0.0 && torso_turn.abs() > 0.3f32.to_radians()
        && let Some((spine, all)) = &rig.chest
        && let Some(sp) = obj(*spine)
    {
        let turn = torso_turn;
        let (sn, cs) = (turn * 0.5).sin_cos();
        let rq = [0.0, 0.0, sn, cs];
        let moved: Vec<(usize, Xf)> = all
            .iter()
            .filter_map(|&b| torso.get(&b).copied().or_else(|| obj(b)).map(|x| (b, Xf { q: qnorm(qmul(rq, x.q)), t: add(sp.t, qrot(rq, sub(x.t, sp.t))), ..x })))
            .collect();
        torso.extend(moved);
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Relaxed) % 300 == 0 {
            tracing::info!(turn_deg = turn.to_degrees(), "VR: torso follows the head's yaw (hysteresis, locomotion carry)");
        }
    }
    // Session 33 (body): the shoulders follow the hands. The clavicle turns about its parent (the upper chest) by a
    // fraction (`VICTORY_VR_SHOULDER`, default 0.25; 0 = off, at most `VICTORY_VR_SHOULDER_MAX` degrees, default 20)
    // of the angle from the shoulder toward the wrist's target: shrug when reaching up, protract when reaching across
    // or forward. Its whole arm turns with it (the torso map carries the records, written with the torso below).
    let mut clavicles: Vec<(usize, usize)> = Vec::new();
    let k_sh = shoulder_k();
    if k_sh > 0.0 && wgt > 0.0 {
        for side in 0..2 {
            let a = &rig.arms[side];
            let Some(goal) = targets[side] else { continue };
            let target = match goal {
                Goal::Wrist(w) => w,
                Goal::Grip { at, .. } => at,
                Goal::Tracked { wrist, .. } => wrist,
            };
            let cur = |b: usize| torso.get(&b).copied().or_else(|| obj(b));
            let pa = parent(a.clavicle);
            let (Some(cp), Some(s0)) = (
                (pa >= 0).then(|| cur(pa as usize)).flatten().map(|x| x.t),
                cur(a.upper).map(|x| x.t),
            ) else {
                continue;
            };
            let u = sub(s0, cp);
            let dv = sub(target, s0);
            if len(dv) < 0.05 || len(u) < 0.05 {
                continue;
            }
            let v = add(u, scale(dv, k_sh * wgt));
            let ang = (dot(u, v) / (len(u) * len(v)).max(1e-6)).clamp(-1.0, 1.0).acos().min(shoulder_max());
            let axis = match norm(cross(u, v)) {
                Some(ax) => ax,
                None => continue,
            };
            let (sn, cs) = (ang * 0.5).sin_cos();
            let rq = [axis[0] * sn, axis[1] * sn, axis[2] * sn, cs];
            let subtree: Vec<usize> = [a.clavicle, a.upper, a.fore, a.hand].into_iter().chain(a.below.iter().map(|x| x.0)).collect();
            let moved: Vec<(usize, Xf)> = subtree
                .into_iter()
                .filter_map(|b| cur(b).map(|x| (b, Xf { q: qnorm(qmul(rq, x.q)), t: add(cp, qrot(rq, sub(x.t, cp))), ..x })))
                .collect();
            torso.extend(moved);
            clavicles.push((a.clavicle, pa as usize));
            static N: AtomicU32 = AtomicU32::new(0);
            if N.fetch_add(1, Relaxed) % 600 == 0 {
                tracing::info!(side, turned_deg = ang.to_degrees(), "VR: shoulder follows the hand (clavicle turned toward the target)");
            }
        }
    }
    let obj0 = obj;
    let obj = |b: usize| torso.get(&b).copied().or_else(|| obj0(b));
    let pos = |b: usize| obj(b).map(|x| x.t);
    if !torso.is_empty()
        && let Some((spine, _)) = &rig.chest
        && read(p, 8).map(|b| u64_at(&b, 0)) == Some(tb)
    {
        // SAFETY: P was just read; volatile read of its first field.
        let still = || unsafe { (p as *const u64).read_volatile() } == tb;
        for (&b, x) in &torso {
            if let Some(o) = obj_off(b) {
                if !still() {
                    return Err(false);
                }
                // SAFETY: a record inside the pose buffer, which has not moved (checked just now).
                unsafe { put_xf(tb + o as u64, x) };
            }
        }
        // Session 33: the clavicles' local records (their parent, the upper chest, is not turned by the shoulder).
        for &(c, pc) in &clavicles {
            let (Some(lo), Some(x)) = (loc_off(c), torso.get(&c).copied()) else { continue };
            let pw = torso.get(&pc).copied().or_else(|| obj0(pc));
            if let Some(pw) = pw
                && still()
            {
                let l = xf_at(&buf, lo);
                let inv = qconj(pw.q);
                let lt = qrot(inv, sub(x.t, pw.t));
                let lt = [lt[0] / pw.s[0].max(1e-4), lt[1] / pw.s[1].max(1e-4), lt[2] / pw.s[2].max(1e-4)];
                // SAFETY: as above.
                unsafe { put_xf(tb + lo as u64, &Xf { q: qnorm(qmul(inv, x.q)), t: lt, ..l }) };
            }
        }
        // The spine's local record (its parent is not turned).
        let pa = parent(*spine);
        if let (Some(lo), Some(pw), Some(x)) = (loc_off(*spine), (pa >= 0).then(|| obj0(pa as usize)).flatten(), torso.get(spine))
            && still()
        {
            let l = xf_at(&buf, lo);
            let inv = qconj(pw.q);
            let lt = qrot(inv, sub(x.t, pw.t));
            let lt = [lt[0] / pw.s[0].max(1e-4), lt[1] / pw.s[1].max(1e-4), lt[2] / pw.s[2].max(1e-4)];
            // SAFETY: as above.
            unsafe { put_xf(tb + lo as u64, &Xf { q: qnorm(qmul(inv, x.q)), t: lt, ..l }) };
        }
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Relaxed) % 300 == 0 {
            tracing::info!(turned_deg = torso_turned.to_degrees(), bones = torso.len(), "VR body: chest turned back toward the view while aiming");
        }
    }
    // Session 32 diagnostic: bones at the title's hands that are not below them (prop / IK helpers hung elsewhere: what
    // a weapon part could be attached to), logged a few times while armed.
    if super::play::armed() == Some(true) {
        static N: AtomicU32 = AtomicU32::new(0);
        if N.load(Relaxed) < 6 && st.applied % 200 == 7 {
            N.fetch_add(1, Relaxed);
            for side in 0..2 {
                let a = &rig.arms[side];
                let Some(hp) = pos(a.hand) else { continue };
                let mine: std::collections::HashSet<usize> =
                    a.below.iter().map(|x| x.0).chain([a.upper, a.fore, a.hand, a.clavicle]).collect();
                let mut near: Vec<(usize, i32, f32)> = (0..bones)
                    .filter(|b| !mine.contains(b))
                    .filter_map(|b| pos(b).map(|q| (b, parent(b), len(sub(q, hp)))))
                    .filter(|x| x.2 < 0.12)
                    .collect();
                near.sort_by(|x, y| x.2.total_cmp(&y.2));
                near.truncate(12);
                tracing::info!(side, hand = a.hand, ?near, "VR body: bones near the title's hand, not below it (bone, parent, m)");
            }
        }
    }
    let mut any = false;
    // Session 30: the right arm first: the left hand can then hold the weapon where the right hand put it.
    let armed = super::play::armed() == Some(true);
    let mut right_new: Option<Xf> = None;
    // The title's own left hand against its right hand (a two-handed hold, before our override), in the right hand's
    // frame: (position, rotation), when the title's hands are within 30 cm (it supports the weapon).
    // Session 32: learnt only from the title's own two-handed aim (aiming, its hands within 15 cm), smoothed and kept:
    // sessions 30-31 took it from any pose with the hands within 30 cm (low ready, reload, running), and the user's
    // recording showed Jason's left hand as a dark fist floating beside the gun (20-47-41 @ 3:20, @ 5:02).
    let support_rel = {
        static LEARNT: Mutex<Option<(V3, Q)>> = Mutex::new(None);
        let mut g = LEARNT.lock().unwrap_or_else(|e| e.into_inner());
        let aiming = super::play::aim().is_some_and(|a| a.aiming) && !super::play::title_arms_anim();
        if let (true, true, Some(r), Some(l)) = (armed, aiming, obj(rig.arms[1].hand), obj(rig.arms[0].hand))
            && len(sub(l.t, r.t)) < 0.15
        {
            let now = (qrot(qconj(r.q), sub(l.t, r.t)), qmul(qconj(r.q), l.q));
            *g = Some(match *g {
                Some((t, q)) => (add(t, scale(sub(now.0, t), 0.05)), qslerp(q, now.1, 0.05)),
                None => now,
            });
        }
        if armed { *g } else { None }
    };
    for side in [1usize, 0] {
        let Some(goal) = targets[side] else { continue };
        let a = &rig.arms[side];
        let (Some(ou), Some(of), Some(oh)) = (obj(a.upper), obj(a.fore), obj(a.hand)) else { continue };
        let (s, e0, w0) = (ou.t, of.t, oh.t);
        let bases: Vec<Option<V3>> = a.chains.iter().map(|c| pos(*c.get(1).unwrap_or(&c[0]))).collect();
        let hf = hand_frame(side, oh, &bases);
        if !st.rig_logged[side] {
            st.rig_logged[side] = true;
            log_rig(side, a, &obj, &parent, hf);
        }
        // Session 30: the hand's orientation (model space) and the wrist's place.
        let (target, want_q, curls) = match goal {
            Goal::Wrist(w) => (w, None, None),
            Goal::Tracked { wrist, fwd, back, curl } => (wrist, hf.and_then(|h| hand_rotation(&h, fwd, back)), Some(curl)),
            Goal::Grip { at, x, y, z, aim } => {
                let mut q = if let Some(ad) = aim {
                    // Learn the right hand's barrel/up in bone space from the title's own aim pose (armed, aiming: the
                    // title points the gun along its camera, which the aim loop has put on the laser).
                    if super::play::aim().is_some_and(|a| a.aiming)
                        && let Some((yaw, pitch)) = super::play::title_dir()
                        && st.last_dir.replace((yaw, pitch)).is_some_and(|(y0, p0)| (yaw - y0).abs() + (pitch - p0).abs() < 0.3f32.to_radians())
                    {
                        let (_, cfw, cup) = super::play::basis(yaw, pitch);
                        let inv = qconj(oh.q);
                        let (bf, bu) = (qrot(inv, dir_to_model(cfw)), qrot(inv, dir_to_model(cup)));
                        st.learn.0 = add(st.learn.0, bf);
                        st.learn.1 = add(st.learn.1, bu);
                        st.learn.2 += 1;
                        if st.learn.2 % 60 == 1 {
                            tracing::info!(n = st.learn.2, barrel_in_bone = ?norm(st.learn.0), up_in_bone = ?norm(st.learn.1), "VR body arms: right hand learnt from the title's aim pose");
                        }
                    }
                    // The gun's top: toward the thumb along the handle (-z), square to the barrel; a level handle
                    // (-z along the barrel): the grip's y.
                    let up = [scale(z, -1.0), y]
                        .into_iter()
                        .find_map(|u| norm(sub(u, scale(ad, dot(u, ad)))).filter(|_| len(sub(u, scale(ad, dot(u, ad)))) > 0.3))
                        .unwrap_or([0.0, 0.0, 1.0]);
                    hand_cal(side, st).and_then(|(bf, bu)| Some(qnorm(qmul(qbasis(ad, up)?, qconj(qbasis(bf, bu)?)))))
                } else {
                    // Knuckles along the grip's -y; the back of the hand: the right hand's +x, the left's -x.
                    hf.and_then(|h| hand_rotation(&h, scale(y, -1.0), if side == 1 { x } else { scale(x, -1.0) }))
                };
                // Session 33 (barrel gap): the hand reads back rotated from what we wrote by a steady gap G (the title's
                // pass, the IK's limit: measured in `shoot-bsweep3`, 16-60 deg). G = conj(last written) * read (local),
                // smoothed; the target is then nominal * conj(G), so the hand reads back the nominal. `VICTORY_VR_BARREL_GAP=0`
                // turns it off.
                if side == 1 && aim.is_some() && barrel_gap_on()
                    && let Some(qn) = q
                {
                    let mut gap = BARREL_GAP.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(qp) = *LAST_WRITE.lock().unwrap_or_else(|e| e.into_inner()) {
                        let gi = qnorm(qmul(qconj(qp), oh.q));
                        let g0 = gap.unwrap_or([0.0, 0.0, 0.0, 1.0]);
                        *gap = Some(qnorm(qslerp(g0, gi, 0.2)));
                    }
                    if let Some(g) = *gap {
                        q = Some(qnorm(qmul(qn, qconj(g))));
                    }
                }
                // Session 33 (barrel, measured): the drawn barrel's axis (the hand bone's barrel direction, as the pose
                // holds it now: the title's pass of the last frame) against the controller's aim ray, as skew lines: the
                // angle and the distance between them (m); and the drawn muzzle (for the laser's origin).
                if side == 1
                    && let (Some(ad), Some((bf, _))) = (aim, hand_cal(side, st))
                    && let Some(g) = GRIP_M.lock().unwrap_or_else(|e| e.into_inner())[side].filter(|g| g.1.elapsed() < Duration::from_millis(200)).map(|g| g.0)
                    && let Some(b) = norm(qrot(oh.q, bf))
                {
                    let cosang = dot(b, ad).clamp(-1.0, 1.0);
                    let ang = cosang.acos().to_degrees();
                    let n = cross(b, ad);
                    let nl = len(n);
                    // The barrel's line as we write it: through the wrist target (`target`, the hand's joint we place) along
                    // the barrel. The gap to the controller's ray line is what the laser's origin must absorb.
                    let wj = match (q, hf) {
                        (Some(qq), Some(h)) => sub(at, qrot(qq, add(h.grip, grip_lat()))),
                        _ => at,
                    };
                    let w = sub(wj, g);
                    let dist = if nl > 0.05 { dot(w, scale(n, 1.0 / nl)).abs() } else { len(cross(w, ad)) };
                    let muzzle_len = env_f32("VICTORY_VR_MUZZLE_LEN", 0.20);
                    let muzzle = add(wj, scale(ad, muzzle_len));
                    *DRAWN.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), muzzle));
                    // The same barrel from the target we write now (`q`): the gap to `ang` is what the pose does not
                    // achieve (IK limit, the title's override) rather than the calibration.
                    let ang_intent = q.and_then(|qt| norm(qrot(qt, bf))).map(|bi| dot(bi, ad).clamp(-1.0, 1.0).acos().to_degrees());
                    // How far the hand read back is from what we wrote last frame (the title's pass or the IK changed it).
                    let rot_err = {
                        let last = LAST_WRITE.lock().unwrap_or_else(|e| e.into_inner());
                        let e = last.map(|lq| (qmul(qconj(lq), oh.q)[3].abs().clamp(0.0, 1.0)).acos().to_degrees() * 2.0);
                        e
                    };
                    static N: AtomicU32 = AtomicU32::new(0);
                    if barrel_log() && N.fetch_add(1, Relaxed) % 3 == 0 {
                        tracing::info!(angle_deg = ang, angle_intent_deg = ang_intent.unwrap_or(f32::NAN), rot_err_deg = rot_err.unwrap_or(f32::NAN), line_dist_cm = dist * 100.0, barrel = ?b, aim = ?ad, "VR body arms: drawn barrel against the aim ray");
                    }
                }
                // Session 33: the recoil's muzzle rise (`shoot.rs`, right hand; identity when no shot was seen).
                let q = if side == 1 { q.map(|q| qmul(super::shoot::recoil_rot(), q)) } else { q };
                if side == 1 {
                    *LAST_WRITE.lock().unwrap_or_else(|e| e.into_inner()) = q;
                }
                // The wrist so that Jason's palm centre sits at the grip.
                let w = match (q, hf) {
                    (Some(q), Some(h)) => sub(at, qrot(q, add(h.grip, grip_lat()))),
                    _ => at,
                };
                (w, q, None)
            }
        };
        // Session 30, two hands on the weapon: the left hand near where the title would hold the weapon with it (relative
        // to our right hand) snaps there (fully within 8 cm, from 16 cm), its fingers kept as the title poses them.
        let mut supporting = false;
        let (target, want_q) = match (side, support_rel, right_new, wheel_hold[side]) {
            (0, Some((rt, rq)), Some(rh), None) => {
                let at = add(rh.t, qrot(rh.q, rt));
                let q = qnorm(qmul(rh.q, rq));
                let d = len(sub(target, at));
                // Session 32: snap with hysteresis (on within 10 cm, off past 16 cm) and a 0.12 s blend in time; sessions
                // 30-31 blended by distance (8-16 cm), which parked Jason's left hand half way, a fist floating beside
                // the gun (the user's recording 20-47-41 @ 3:20, @ 5:02).
                let k = {
                    static W: Mutex<(f32, bool, Option<Instant>)> = Mutex::new((0.0, false, None));
                    let mut w = W.lock().unwrap_or_else(|e| e.into_inner());
                    w.1 = if w.1 { d < 0.16 } else { d < 0.10 };
                    let dt = w.2.map_or(0.0, |t| t.elapsed().as_secs_f32().min(0.1));
                    w.2 = Some(Instant::now());
                    w.0 = if w.1 { (w.0 + dt / 0.12).min(1.0) } else { (w.0 - dt / 0.12).max(0.0) };
                    w.0
                };
                supporting = k > 0.5;
                if k > 0.0 {
                    SUPPORT_ON.store(true, Relaxed);
                }
                (add(target, scale(sub(at, target), k)), Some(want_q.map_or(q, |w| qslerp(w, q, k))))
            }
            _ => (target, want_q),
        };
        let target = add(w0, scale(sub(target, w0), wgt));
        let (l1, l2) = (len(sub(e0, s)), len(sub(w0, e0)));
        // Reach: clamp the target onto what the arm can reach (a little short of straight).
        let mut to = sub(target, s);
        let raw = len(to).max(0.05);
        // Session 33 (body): the hard clamp at 0.999 of the full length put the elbow at y = 0 (straight) exactly at the
        // limit, where the bend plane is undefined: beyond it the hand stopped dead and the elbow swung. Soft limit
        // (`VICTORY_VR_SOFT_REACH`, default 0.9 of the length: linear below it, then approaching the full length
        // exponentially, never reaching it), so the elbow keeps a bend and the hand eases to a stop.
        let d = soft_reach(raw, l1 + l2);
        to = scale(norm(to).unwrap_or([0.0, 1.0, 0.0]), d);
        let tdir = scale(to, 1.0 / d);
        // Bend plane: session 33 (body): from the TARGET, not the title's elbow (`VICTORY_VR_ELBOW=title` = the old way).
        // The title's elbow swings with its own animation (walking, the car), and a plane taken from it flipped the arm.
        // Elbows hang: down, a little out and back, projected off the reach direction, smoothed over time.
        let side_sign = if side == 1 { 1.0 } else { -1.0 };
        let pole = if elbow_title() {
            let cur_pole = sub(e0, add(s, scale(tdir, dot(sub(e0, s), tdir))));
            let pref = [0.4 * side_sign, -0.2, -1.0];
            let pole = norm(add(scale(norm(cur_pole).unwrap_or(pref), 0.3), pref)).unwrap_or(pref);
            norm(sub(pole, scale(tdir, dot(pole, tdir)))).unwrap_or([0.0, 0.0, -1.0])
        } else {
            elbow_pole(side, tdir, side_sign)
        };
        // Law of cosines: the elbow's distance along the target line and off it.
        let x = (l1 * l1 - l2 * l2 + d * d) / (2.0 * d);
        let y = (l1 * l1 - x * x).max(0.0).sqrt();
        let e1 = add(s, add(scale(tdir, x), scale(pole, y)));
        let w1 = add(s, to);
        // Chain rotations (model space): upper arm takes (e0 - s) onto (e1 - s); forearm takes its (moved) direction
        // onto (w1 - e1).
        let r1 = qbetween(norm(sub(e0, s)).ok_or(false)?, norm(sub(e1, s)).ok_or(false)?);
        let fdir = qrot(r1, norm(sub(w0, e0)).ok_or(false)?);
        let r2 = qmul(qbetween(fdir, norm(sub(w1, e1)).ok_or(false)?), r1);
        // Session 33 (body): per-frame arm statistics (logged every 600 frames): how far the elbow's direction turned from
        // the last frame (a flip shows as > 20 deg), and the wrist's miss against its target (reach, soft limit).
        {
            static ST: Mutex<[ArmStat; 2]> = Mutex::new([ArmStat::new(), ArmStat::new()]);
            let mut g = ST.lock().unwrap_or_else(|e| e.into_inner());
            let st_side = &mut g[side];
            let dir = norm(sub(e1, s));
            if let (Some(prev), Some(now)) = (st_side.elbow_dir, dir) {
                let deg = dot(prev, now).clamp(-1.0, 1.0).acos().to_degrees();
                st_side.max_deg = st_side.max_deg.max(deg);
                if deg > 20.0 {
                    st_side.jumps += 1;
                }
                st_side.turn_sum += deg;
            }
            st_side.elbow_dir = dir;
            st_side.miss_sum += len(sub(w1, target));
            st_side.n += 1;
            if st_side.n % 600 == 0 {
                tracing::info!(
                    side,
                    elbow_turn_mean_deg = st_side.turn_sum / 600.0,
                    elbow_turn_max_deg = st_side.max_deg,
                    elbow_jumps_20deg = st_side.jumps,
                    wrist_miss_mean_cm = st_side.miss_sum / 6.0,
                    "VR: arm stats (per 600 frames: elbow direction change, wrist miss from its target)"
                );
                *st_side = ArmStat { n: st_side.n, ..ArmStat::new() };
            }
        }
        let nu = Xf { q: qnorm(qmul(r1, ou.q)), t: s, ..ou };
        let nf = Xf { q: qnorm(qmul(r2, of.q)), t: e1, ..of };
        // Hand: follows the forearm, then turned to the goal's orientation if there is one.
        let mut nh = Xf { q: qnorm(qmul(r2, oh.q)), t: w1, ..oh };
        if let Some(q) = want_q {
            nh.q = q;
        }
        if wgt < 1.0 {
            nh.q = qslerp(qnorm(qmul(r2, oh.q)), nh.q, wgt);
        }
        // On the wheel: the title's own grip (its hand orientation), turned about the wheel's axis to our place.
        if let Some((_, dtheta)) = wheel_hold[side]
            && let Some(w) = *WHEEL_M.lock().unwrap_or_else(|e| e.into_inner())
        {
            let (sn, cs) = (-dtheta * 0.5).sin_cos();
            let turn = [w.n[0] * sn, w.n[1] * sn, w.n[2] * sn, cs];
            nh.q = qnorm(qmul(turn, oh.q));
        }
        // Rigid moves of everything below, by owner.
        let deltas = [(ou, nu), (of, nf), (oh, nh)];
        let move_rigid = |old: Xf, (o0, o1): (Xf, Xf)| -> Xf {
            let dq = qmul(o1.q, qconj(o0.q));
            Xf { q: qnorm(qmul(dq, old.q)), t: add(o1.t, qrot(dq, sub(old.t, o0.t))), ..old }
        };
        let mut writes: Vec<(usize, Xf)> = vec![(a.upper, nu), (a.fore, nf), (a.hand, nh)];
        for &(b, owner) in &a.below {
            if let Some(ob) = obj(b) {
                writes.push((b, move_rigid(ob, deltas[owner as usize])));
            }
        }
        // Session 32: a root helper at the title's hand (within 5 cm) moves with it (`Rig::props`).
        // (Against the title's own hand: the helpers are not below the chest, which may have been turned above.)
        if props_on()
            && let Some(oh0) = obj0(a.hand)
        {
            for (root, all) in &rig.props {
                if obj0(*root).is_some_and(|x| len(sub(x.t, oh0.t)) < 0.05) {
                    for &b in all {
                        if let Some(ob) = obj0(b) {
                            writes.push((b, move_rigid(ob, (oh0, nh))));
                        }
                    }
                }
            }
        }
        // Session 30: the wrist's twist spread along the forearm's twist bones (else the skin at the wrist wrings).
        if twist_on() {
            spread_twist(a, &parent, (of, oh, e0, w0), (nf, nh, e1, w1), &mut writes);
        }
        // Jason's fingers from the controller (open / closed), when his hand holds nothing of the title's.
        if side == 1 {
            right_new = Some(nh);
        }
        if fingers_on()
            && wheel_hold[side].is_none()
            && !(side == 1 && super::play::armed() == Some(true))
            && !supporting
            && let Some(h) = hf
        {
            curl_fingers(a, side, &h, curls, &mut writes);
        }
        // Locals of the chain bones: local = conj(parent object) * object (translation unscaled by parent scale).
        let parent_new = |b: usize| -> Option<Xf> {
            let pa = parent(b);
            if pa < 0 { return None; }
            let pa = pa as usize;
            writes.iter().find(|w| w.0 == pa).map(|w| w.1).or_else(|| obj(pa))
        };
        let mut local_writes: Vec<(usize, Xf)> = Vec::new();
        for &(b, x) in &writes[..3] {
            let (Some(pw), Some(lo)) = (parent_new(b), loc_off(b).map(|o| xf_at(&buf, o))) else { continue };
            let inv = qconj(pw.q);
            let lt = qrot(inv, sub(x.t, pw.t));
            let lt = [lt[0] / pw.s[0].max(1e-4), lt[1] / pw.s[1].max(1e-4), lt[2] / pw.s[2].max(1e-4)];
            local_writes.push((b, Xf { q: qnorm(qmul(inv, x.q)), t: lt, ..lo }));
        }
        // Session 33 diagnostic (`VICTORY_VR_LEARN_ONLY=1`): compute and learn, but write nothing: the title's own pose
        // stays on screen (the learnt barrel is then the title's, not our last write read back).
        if env_str("VICTORY_VR_LEARN_ONLY").is_some_and(|v| v == "1") {
            return Ok(());
        }
        // Write: the title's heap defragmenter moves the pose buffer now and then (0x144f87700 fixes the pointers
        // after a move): the buffer pointer is read again before each record and the writes stop if it moved.
        if read(p, 8).map(|b| u64_at(&b, 0)) != Some(tb) {
            return Err(false);
        }
        // SAFETY: P was read just above (readable); volatile 8-byte read of its first field.
        let still = || unsafe { (p as *const u64).read_volatile() } == tb;
        for (b, x) in &writes {
            if let Some(o) = obj_off(*b) {
                if !still() {
                    return Err(false);
                }
                // SAFETY: a record inside the pose buffer, which has not moved (checked just now).
                unsafe { put_xf(tb + o as u64, x) };
            }
        }
        for (b, x) in &local_writes {
            if let Some(o) = loc_off(*b) {
                if !still() {
                    return Err(false);
                }
                // SAFETY: as above.
                unsafe { put_xf(tb + o as u64, x) };
            }
        }
        any = true;
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Relaxed) % 600 == 0 {
            let twist = TWIST_DEG.load(Relaxed) as i32 as f32 / 10.0;
            if SUPPORT_ON.swap(false, Relaxed) {
                tracing::info!(?support_rel, "VR body arms: the left hand held the weapon (two hands)");
            }
            let cam_fwd = (*MAP.lock().unwrap_or_else(|e| e.into_inner())).map(|(f, _)| dir_to_model([f[4], f[5], f[6]]));
            tracing::info!(
                side,
                hand_fwd = ?hf.map(|h| qrot(nh.q, h.fwd)),
                hand_back = ?hf.map(|h| qrot(nh.q, h.back)),
                ?cam_fwd,
                "VR body arms: hand as set (model space: x right, y forward, z up)"
            );
            tracing::info!(side, target = ?target, wrist_before = ?w0, elbow_before = ?e0, elbow = ?e1, shoulder = ?s, reach = d, arm = l1 + l2, twist_deg = twist, goal = ?goal, "VR body arms: arm set");
        }
    }
    // Session 32: the neck stump hidden. The title hides the head in first person, but the neck stayed (seen when looking
    // down, user's recording 20-25-26 @ 0:57): the neck and everything below it moved down onto the neck's base (the head
    // above it collapses there too), `VICTORY_VR_NECK_BACK` (m, 0.06) back (behind the eyes) and `VICTORY_VR_NECK_DROP` (m, 0) down; `VICTORY_VR_NECK_SCALE`
    // (unset) also sets those bones' scale. s32 `n1` (drop 0.05 into the chest): the collar opened onto the shirt's inside.
    if hide_neck()
        && let Some((root, all)) = &rig.neck
        && let (Some(r), Some(top)) = (obj(*root), all.iter().filter_map(|&b| pos(b)).max_by(|a, b| a[2].total_cmp(&b[2])))
    {
        let drop = env_str("VICTORY_VR_NECK_DROP").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        let back = env_str("VICTORY_VR_NECK_BACK").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.06);
        // From the highest bone (the top of the head) down to the neck's base, then back and down (model z up, y forward).
        let d = add(sub(r.t, top), [0.0, -back, -drop]);
        let sc = env_str("VICTORY_VR_NECK_SCALE").and_then(|v| v.parse::<f32>().ok());
        if read(p, 8).map(|b| u64_at(&b, 0)) == Some(tb) {
            // SAFETY: P was just read; volatile read of its first field.
            let still = || unsafe { (p as *const u64).read_volatile() } == tb;
            for &b in all {
                let (Some(o), Some(x)) = (obj_off(b), obj(b)) else { continue };
                if !still() {
                    break;
                }
                let moved = Xf { t: add(x.t, d), ..x };
                // SAFETY: a record inside the pose buffer, which has not moved (checked just now).
                unsafe {
                    put_xf(tb + o as u64, &moved);
                    if let Some(k) = sc {
                        let at = (tb + o as u64) as *mut f32;
                        for i in 0..3 {
                            at.add(8 + i).write_unaligned(k);
                        }
                    }
                }
            }
            // The neck's local record (its parent, the spine, is not moved).
            if let (Some(lo), Some(sp)) = (loc_off(*root), obj(parent(*root).max(0) as usize))
                && still()
            {
                let l = xf_at(&buf, lo);
                let lt = qrot(qconj(sp.q), sub(add(r.t, d), sp.t));
                let lt = [lt[0] / sp.s[0].max(1e-4), lt[1] / sp.s[1].max(1e-4), lt[2] / sp.s[2].max(1e-4)];
                // SAFETY: as above.
                unsafe { put_xf(tb + lo as u64, &Xf { t: lt, ..l }) };
            }
            any = true;
        }
    }
    if any { Ok(()) } else { Err(false) }
}

/// Session 33 (body): the torso's yaw state (see the torso block in `skel.rs`'s pose writer).
struct TorsoYaw {
    c: f32,
    engaged: bool,
    last: Option<Instant>,
    basis: Option<(V3, V3)>,
}

/// Session 33 (body): `VICTORY_VR_TORSO_LOG=1` logs the torso's head/body/chest state every frame (test only).
fn torso_log_on() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| env_str("VICTORY_VR_TORSO_LOG").is_some_and(|v| v == "1"))
}

/// Session 33: `VICTORY_VR_TORSO_YAW` (default 1; 0 = off). Measured (`VR: body yaw`, `body-turn1`/`body-turn4`): the
/// title does not turn Jason's body when the head turns (head up to 117 deg from the body, the body's own yaw change 0).
fn torso_yaw_on() -> bool {
    // s33: live (settings.rs).
    super::settings::flag(super::settings::TORSO_YAW)
}

/// Session 33: `VICTORY_VR_TORSO_DEADZONE` (degrees, default 40).
fn torso_deadzone() -> f32 {
    static O: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *O.get_or_init(|| env_str("VICTORY_VR_TORSO_DEADZONE").and_then(|v| v.parse::<f32>().ok()).unwrap_or(40.0).clamp(0.0, 90.0).to_radians())
}

/// Session 33: `VICTORY_VR_TORSO_TAU` (seconds, default 0.35): the torso's catch-up time constant.
fn torso_tau() -> f32 {
    static O: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *O.get_or_init(|| env_str("VICTORY_VR_TORSO_TAU").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.35).clamp(0.02, 3.0))
}

/// Session 33: `VICTORY_VR_SHOULDER` (fraction of the angle toward the hand, default 0.25; 0 = off).
fn shoulder_k() -> f32 {
    static O: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *O.get_or_init(|| env_str("VICTORY_VR_SHOULDER").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.25).clamp(0.0, 1.0))
}

/// Session 33: `VICTORY_VR_SHOULDER_MAX` (degrees, default 20): the most a clavicle turns for the hands.
fn shoulder_max() -> f32 {
    static O: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *O.get_or_init(|| env_str("VICTORY_VR_SHOULDER_MAX").and_then(|v| v.parse::<f32>().ok()).unwrap_or(20.0).clamp(0.0, 60.0).to_radians())
}

/// Session 33: `VICTORY_VR_ELBOW=title` takes the bend plane from the title's elbow (session 32 and before); default
/// `target` (the elbow hangs from the reach direction, `elbow_pole`).
fn elbow_title() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| env_str("VICTORY_VR_ELBOW").is_some_and(|v| v == "title"))
}

/// Session 33: the soft reach limit (`VICTORY_VR_SOFT_REACH`, fraction of the full length, default 0.9; 1 = the old hard
/// clamp at 0.999): linear below the knee, then `knee + span * (1 - exp(-excess / span))`: the hand eases to a stop at
/// the arm's reach and never gets there, so the elbow keeps a bend (the bend plane stays defined).
fn soft_reach(raw: f32, full: f32) -> f32 {
    static O: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    let knee = *O.get_or_init(|| env_str("VICTORY_VR_SOFT_REACH").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.9).clamp(0.5, 1.0));
    if knee >= 1.0 {
        return raw.min(full * 0.999).max(0.05);
    }
    let k = full * knee;
    let span = full - k;
    let d = if raw <= k { raw } else { k + span * (1.0 - (-(raw - k) / span).exp()) };
    d.clamp(0.05, full)
}

/// Session 33: the elbow's bend direction for an arm reaching along `tdir` (model space), from the body: down, a little
/// out (away from the body) and a little back, projected off the reach direction. Smoothed per side (25 % a frame toward
/// the new direction) so a target crossing the reference direction turns the elbow instead of flipping it.
fn elbow_pole(side: usize, tdir: V3, side_sign: f32) -> V3 {
    static LAST: Mutex<[Option<V3>; 2]> = Mutex::new([None, None]);
    let pref = [0.6 * side_sign, -0.25, -1.0];
    let proj = |v: V3| norm(sub(v, scale(tdir, dot(v, tdir))));
    let target = proj(pref).unwrap_or([0.0, 0.0, -1.0]);
    let mut g = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let last = g[side].unwrap_or(target);
    let mixed = add(scale(last, 0.75), scale(target, 0.25));
    let out = proj(mixed).unwrap_or(target);
    g[side] = Some(out);
    out
}

/// Session 33: `VICTORY_VR_ARMS_VERIFY` (default 1): after the reactive writer's write, check it held (the title's
/// later write would show its pose that frame) and write again if not. 0 = off (diagnostics: counts stay 0).
fn verify_on() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| env_str("VICTORY_VR_ARMS_VERIFY").is_none_or(|v| v != "0"))
}

/// Session 32: `VICTORY_VR_HAND_PROPS` (default 1): root helpers at a hand move with it.
fn props_on() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| env_str("VICTORY_VR_HAND_PROPS").is_none_or(|v| v != "0" && v != "off"))
}

/// Session 32: `VICTORY_VR_RELAXED` (default 1): relaxed open hands, knuckles first as they close.
fn relaxed_hands() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| env_str("VICTORY_VR_RELAXED").is_none_or(|v| v != "0" && v != "off"))
}

/// Session 32: `VICTORY_VR_HIDE_NECK` (default 1).
fn hide_neck() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| env_str("VICTORY_VR_HIDE_NECK").is_none_or(|v| v != "0" && v != "off"))
}

// ---- timing diagnostic (`VICTORY_VR_ARMS_TIMING=1`) ----

static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
static EVENTS: Mutex<Vec<(u64, &'static str)>> = Mutex::new(Vec::new());
static TIMING_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn us() -> u64 {
    T0.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// Notes a hook event while the timing diagnostic records.
pub(crate) fn note(what: &'static str) {
    if TIMING_ON.load(Relaxed) {
        let t = us();
        EVENTS.lock().unwrap_or_else(|e| e.into_inner()).push((t, what));
    }
}

fn timing_start(p: u64) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            let _ = p;
            // Object records of slots: first, the hands (119, 327 as bones), last.
            let recs_now = || -> Option<[u64; 4]> {
                let p = PLAYER.lock().unwrap_or_else(|e| e.into_inner()).map(|x| x.0)?;
                let h = read(p, 0x1e0)?;
                let tb = u64_at(&h, 0);
                let bones = u32_at(&h, 0x1d4) as u64;
                let k = u32_at(&h, 0x1d8) as u64;
                if k != bones || bones < 400 {
                    return None;
                }
                let slot = |b: u64| -> Option<u64> {
                    let m = read(tb + (2 * k + 1) * 0x30 + 2 * b, 2)?;
                    let s = i16::from_le_bytes([m[0], m[1]]);
                    (s >= 0).then_some(s as u64)
                };
                Some([0, slot(119)?, slot(327)?, k - 1].map(|s| tb + (k + 1 + s) * 0x30))
            };
            for _ in 0..400 {
                if recs_now().is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            std::thread::sleep(Duration::from_secs(2));
            tracing::info!(recs = ?recs_now(), "VR body arms: timing starts");
            if let Some(r) = recs_now() {
                PROBE_ADDR.store(r[2], Relaxed);
            }
            TIMING_ON.store(true, Relaxed);
            let start = us();
            const NAMES: [&str; 4] = ["S0", "LH", "RH", "LAST"];
            let mut last: [Vec<u8>; 4] = Default::default();
            if let Some(r) = recs_now() {
                for i in 0..4 {
                    last[i] = read(r[i], 0x30).unwrap_or_default();
                }
            }
            let mut n = 0u32;
            while us() - start < 1_500_000 {
                n += 1;
                let Some(r) = recs_now() else { continue };
                for i in 0..4 {
                    if let Some(now) = read(r[i], 0x30)
                        && now != last[i]
                    {
                        let t = us();
                        EVENTS.lock().unwrap_or_else(|e| e.into_inner()).push((t, NAMES[i]));
                        last[i] = now;
                    }
                }
            }
            tracing::info!(polls = n, "VR body arms: timing polls");
            TIMING_ON.store(false, Relaxed);
            let ev = std::mem::take(&mut *EVENTS.lock().unwrap_or_else(|e| e.into_inner()));
            let mut line = String::new();
            let base = ev.first().map_or(0, |e| e.0);
            for (t, w) in ev {
                line.push_str(&format!("{}:{} ", (t - base) / 10, w));
                if line.len() > 900 {
                    tracing::info!(events = %line, "VR body arms: timing (0.01 ms units)");
                    line.clear();
                }
            }
            tracing::info!(events = %line, "VR body arms: timing (0.01 ms units)");
        });
    });
}

/// Session 29 diagnostic: the address the timing diagnostic watches (the right hand's object record), and whether
/// the layer itself (larp's copies back into title memory: `crate::watch::our_write`) writes there.
static PROBE_ADDR: AtomicU64 = AtomicU64::new(0);

pub(crate) fn layer_write_seen(at: usize, len: usize) {
    let p = PROBE_ADDR.load(Relaxed) as usize;
    if p != 0 && p >= at && p < at + len {
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Relaxed) < 5 {
            tracing::info!(at = format_args!("{at:#x}"), len, "VR body arms: the LAYER writes the pose (a copy back into title memory)");
        }
        note("LAYER-WRITE");
    }
}

// ---- the reactive writer (default) ----
//
// Measured (session 29, `VICTORY_VR_ARMS_TIMING=1`): each frame the title writes the whole pose block at once (every
// record within ~10 us), 0.7-2.5 ms after the render frame setup (0xa81940) returns, on no thread a CPU watchpoint
// sees; something reads it soon after (a writer thread of ours every 0.7 ms got the arm into ~half the frames).
// So: at the setup's return a thread of ours notes the right hand's and the last slot's records, spins until they
// change (at most 8 ms), and writes the arms at once.

static KICK: (Mutex<u64>, std::sync::Condvar) = (Mutex::new(0), std::sync::Condvar::new());

fn react_kick() {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        std::thread::Builder::new().name("vr-arms".into()).spawn(react_loop).ok();
    });
    let (m, c) = &KICK;
    *m.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    c.notify_one();
}

/// The right hand's and the last slot's object records now (addresses), if the player is at full detail.
fn watch_records() -> Option<(u64, [u64; 2])> {
    let (p, _, at) = (*PLAYER.lock().unwrap_or_else(|e| e.into_inner()))?;
    if at.elapsed() > Duration::from_millis(500) {
        return None;
    }
    let h = read(p, 0x1e0)?;
    let tb = u64_at(&h, 0);
    let bones = u32_at(&h, 0x1d4) as u64;
    let k = u32_at(&h, 0x1d8) as u64;
    if k != bones || !ptr_ok(tb) {
        return None;
    }
    let hand = RIG.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|r| r.p == p).map(|r| r.arms[1].hand as u64)?;
    let m = read(tb + (2 * k + 1) * 0x30 + 2 * hand, 2)?;
    let slot = i16::from_le_bytes([m[0], m[1]]);
    (slot >= 0).then(|| (tb, [tb + (k + 1 + slot as u64) * 0x30, tb + (2 * k) * 0x30]))
}

fn react_loop() {
    let (m, c) = &KICK;
    let mut seen = 0u64;
    let (mut hits, mut timeouts, mut waited_us) = (0u64, 0u64, 0u64);
    let (mut checked, mut overwritten) = (0u64, 0u64);
    let mut last_log = Instant::now();
    loop {
        {
            let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
            while *g == seen {
                g = c.wait(g).unwrap_or_else(|e| e.into_inner());
            }
            seen = *g;
        }
        let started = Instant::now();
        // Without a rig yet (or not at full detail): just apply (finds the rig; no race worth winning).
        let Some((tb, recs)) = watch_records() else {
            apply_now(8);
            continue;
        };
        let snap = |a: u64| -> [u64; 6] {
            // SAFETY: records inside the pose buffer just found readable; volatile reads of 48 bytes each.
            unsafe { std::array::from_fn(|i| ((a + 8 * i as u64) as *const u64).read_volatile()) }
        };
        let before = recs.map(snap);
        let mut changed = false;
        while started.elapsed() < Duration::from_millis(8) {
            if recs.iter().zip(&before).any(|(&a, b)| snap(a) != *b) {
                changed = true;
                break;
            }
            // A new kick (next frame) or the buffer moved: stop waiting.
            if *m.lock().unwrap_or_else(|e| e.into_inner()) != seen {
                break;
            }
            for _ in 0..64 {
                std::hint::spin_loop();
            }
        }
        let _ = tb;
        if changed {
            hits += 1;
            waited_us += started.elapsed().as_micros() as u64;
        } else {
            timeouts += 1;
        }
        note("react-write");
        apply_now(8);
        // Session 33 (body): the title's own pose write can land AFTER ours (it writes the block in ~10 us, but our
        // writes take ms): the arm then shows the title's pose for that frame (a flicker). Check our hand record and
        // the last slot a moment later; if the title changed them, write again (`VICTORY_VR_ARMS_VERIFY`, default 1).
        if verify_on() {
            let ours = recs.map(snap);
            let t0 = Instant::now();
            while t0.elapsed() < Duration::from_micros(1500) {
                std::hint::spin_loop();
            }
            if recs.iter().zip(&ours).any(|(&a, b)| snap(a) != *b) {
                overwritten += 1;
                apply_now(8);
            }
            checked += 1;
        }
        if last_log.elapsed() > Duration::from_secs(10) {
            last_log = Instant::now();
            tracing::info!(hits, timeouts, checked, overwritten, mean_wait_us = waited_us / hits.max(1), "VR body arms: reactive writer");
        }
    }
}

/// The hand's (forward, up) directions in its bone space, i.e. what should point along the controller's forward and up:
/// `VICTORY_VR_HAND_CAL_R` / `_L` = "fx,fy,fz,ux,uy,uz" override; for the right hand what was learnt from the title's aim
/// pose this run (after 30 frames); else the built-in default (measured in session 29); else `None` (finger frame).
fn hand_cal(side: usize, st: &Stats) -> Option<(V3, V3)> {
    static OVR: std::sync::OnceLock<[Option<(V3, V3)>; 2]> = std::sync::OnceLock::new();
    let ovr = OVR.get_or_init(|| {
        ["VICTORY_VR_HAND_CAL_L", "VICTORY_VR_HAND_CAL_R"].map(|n| {
            let v: Vec<f32> = env_str(n)?.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            (v.len() == 6).then(|| ([v[0], v[1], v[2]], [v[3], v[4], v[5]]))
        })
    });
    if let Some(c) = ovr[side] {
        return Some(c);
    }
    // Session 33: the learnt barrel is only used with `VICTORY_VR_LEARN_BARREL=1` (it was read back from our own writes:
    // ~25 deg off the title's own aim pose; see docs/s33/shoot.md "Barrel").
    if side == 1 && st.learn.2 >= 30 && env_str("VICTORY_VR_LEARN_BARREL").is_some_and(|v| v == "1") {
        return Some((norm(st.learn.0)?, norm(st.learn.1)?));
    }
    DEFAULT_CAL[side]
}

/// Measured defaults (session 29; `None` = not measured yet: the finger frame is used).
/// Session 33: the right hand's barrel and up in bone space, learnt from the title's OWN aim pose with our writes off
/// (`VICTORY_VR_LEARN_ONLY=1`, run shoot-barrel7-learn: n=121 gave (0.83,-0.53,0.19) / (0.51,0.85,0.16)). The session 29
/// value (0.92,-0.19,-0.34) was measured with our writes on: it was ~25 deg off the title's aim pose.
const DEFAULT_CAL: [Option<(V3, V3)>; 2] = [None, Some(([0.83, -0.53, 0.19], [0.51, 0.85, 0.165]))];

// ---- the car's own steering wheel ----

/// The entity transform last used (rows x, y, z, position), for model <-> LOCAL.
static ENT: Mutex<Option<([V3; 4], Instant)>> = Mutex::new(None);

/// The steering wheel in model space, as the circle of Jason's wrists on it: centre, plane axes u (right as the driver
/// sees it) and v (up), normal n (toward the driver), radius.
#[derive(Clone, Copy, Debug)]
struct WheelM {
    c: V3,
    u: V3,
    v: V3,
    n: V3,
    r: f32,
}
static WHEEL_M: Mutex<Option<WheelM>> = Mutex::new(None);
static DRIVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Each input poll: the player is in a vehicle's driver seat (larp-hle `vehicle::seat`).
pub fn set_driver(driver: bool) {
    DRIVER.store(driver, Relaxed);
}
static WHEEL_LEARN: Mutex<(Option<Instant>, u32)> = Mutex::new((None, 0));

fn wheel_test() -> Option<f32> {
    static T: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *T.get_or_init(|| env_str("VICTORY_VR_WHEEL_TEST").and_then(|v| v.parse().ok()))
}

/// Each frame in a vehicle: the title's wrists (model space) while the wheel is about straight (our wheel angle under
/// 8 deg, after 1.5 s in the seat): a slow average of the circle through them.
fn learn_wheel(lh: V3, rh: V3, shoulder: Option<V3>, _st: &mut Stats) {
    let mut l = WHEEL_LEARN.lock().unwrap_or_else(|e| e.into_inner());
    let since = *l.0.get_or_insert_with(Instant::now);
    if since.elapsed() < Duration::from_millis(1500) {
        return;
    }
    if super::play::wheel_geom().is_some_and(|g| g.angle.abs() > 8f32.to_radians()) {
        return;
    }
    let axis = sub(rh, lh);
    let r = 0.5 * len(axis);
    if !(0.1..0.35).contains(&r) {
        return;
    }
    let Some(u) = norm(axis) else { return };
    let c = scale(add(lh, rh), 0.5);
    // Toward the driver: from the centre to the shoulders' height point behind it, square to u.
    let toward = shoulder.map_or([0.0, -1.0, 0.3], |sh| sub([c[0], sh[1], sh[2]], c));
    let Some(n) = norm(sub(toward, scale(u, dot(toward, u)))) else { return };
    let v = cross(n, u);
    let v = if v[2] < 0.0 { scale(v, -1.0) } else { v };
    let new = WheelM { c, u, v, n, r };
    let mut w = WHEEL_M.lock().unwrap_or_else(|e| e.into_inner());
    let k = if l.1 < 30 { 0.3 } else { 0.03 };
    *w = Some(match *w {
        None => new,
        Some(o) => {
            let mix = |a: V3, b: V3| add(scale(a, 1.0 - k), scale(b, k));
            let (nu, nn) = (norm(mix(o.u, u)).unwrap_or(u), norm(mix(o.n, n)).unwrap_or(n));
            let nv = cross(nn, nu);
            WheelM { c: mix(o.c, c), u: nu, v: if nv[2] < 0.0 { scale(nv, -1.0) } else { nv }, n: nn, r: o.r * (1.0 - k) + r * k }
        }
    });
    l.1 += 1;
    if l.1 == 30 || l.1 % 600 == 0 {
        tracing::info!(centre = ?w.map(|w| w.c), radius = ?w.map(|w| w.r), normal = ?w.map(|w| w.n), "VR body arms: the car's steering wheel (model space, from Jason's wrists)");
    }
}

/// Session 31 (`VICTORY_VR_STEER_LOG`, default on, every 0.25 s while driving): our wheel angle and stick against the
/// title's own wheel (the angle of the line between Jason's wrists as the title animates them, in the learnt wheel's
/// plane: its driving animation holds the rim) and the car's response (heading rate, speed): the data to match the
/// wheel's feel to the car's (`grep "VR steer calib"`).
fn steer_calib(lh: V3, rh: V3, e: [V3; 4]) {
    static LAST: Mutex<Option<(Instant, f32, V3)>> = Mutex::new(None);
    if env_str("VICTORY_VR_STEER_LOG").is_some_and(|v| v == "0") {
        return;
    }
    let mut l = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let yaw = e[1][1].atan2(e[1][0]);
    let Some((at, yaw0, p0)) = *l else {
        *l = Some((now, yaw, e[3]));
        return;
    };
    let dt = now.duration_since(at).as_secs_f32();
    if dt < 0.25 {
        return;
    }
    *l = Some((now, yaw, e[3]));
    if dt > 1.0 {
        return;
    }
    let Some(w) = *WHEEL_M.lock().unwrap_or_else(|e| e.into_inner()) else { return };
    let d = sub(rh, lh);
    let title_deg = (-dot(d, w.v)).atan2(dot(d, w.u)).to_degrees();
    let rate = -((yaw - yaw0 + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI).to_degrees() / dt;
    let speed = len(sub(e[3], p0)) / dt;
    let g = super::play::wheel_geom();
    tracing::info!(
        ours_deg = g.map(|g| g.angle.to_degrees()),
        stick = super::play::last_steer_stick(),
        title_wheel_deg = title_deg,
        turn_rate_deg_s = rate,
        speed_m_s = speed,
        "VR steer calib"
    );
}

/// The player's position now (world), if its transform is fresh.
pub(crate) fn entity_pos() -> Option<[f32; 3]> {
    let (e, at) = (*ENT.lock().unwrap_or_else(|e| e.into_inner()))?;
    (at.elapsed() < Duration::from_millis(300)).then_some(e[3])
}

/// The player's heading now (world yaw of the ped's forward axis, radians), if its transform is fresh.
pub(crate) fn entity_yaw() -> Option<f32> {
    let (e, at) = (*ENT.lock().unwrap_or_else(|e| e.into_inner()))?;
    (at.elapsed() < Duration::from_millis(300)).then(|| e[1][1].atan2(e[1][0]))
}

/// Session 33 doors: a controller's grip (raw LOCAL pose) in the title's world, by the frame Jason's hands are placed in
/// (`MAP`, the title camera's frame with the eye offset, and the recentre as `targets` take it). `None` when the frame is
/// stale (out of play).
pub(crate) fn grip_to_world(orientation: [f32; 4], position: [f32; 3]) -> Option<V3> {
    let (f, at) = (*MAP.lock().unwrap_or_else(|e| e.into_inner()))?;
    if at.elapsed() >= Duration::from_millis(300) {
        return None;
    }
    let (_, pp) = super::comfort::to_recentred(orientation, position);
    Some(to_world(&f, pp, false))
}

/// The inverse of `grip_to_world`'s position: a world point to the controller's raw LOCAL position.
pub(crate) fn world_to_local(w: V3) -> Option<V3> {
    let (f, at) = (*MAP.lock().unwrap_or_else(|e| e.into_inner()))?;
    if at.elapsed() >= Duration::from_millis(300) {
        return None;
    }
    let (r, fw, u) = ([f[0], f[1], f[2]], [f[4], f[5], f[6]], [f[8], f[9], f[10]]);
    let d = sub(w, [f[12], f[13], f[14]]);
    Some(super::comfort::from_recentred([dot(d, r), dot(d, u), -dot(d, fw)]))
}

/// Session 33 doors trace: the title's hands in the world (L, R) from the last pose apply, and when.
static TITLE_HANDS: Mutex<Option<([Option<V3>; 2], Instant)>> = Mutex::new(None);

/// The title's hands in the world (fresh within 300 ms; the trace only).
pub(crate) fn title_hands() -> Option<[Option<V3>; 2]> {
    let (w, at) = (*TITLE_HANDS.lock().unwrap_or_else(|e| e.into_inner()))?;
    (at.elapsed() < Duration::from_millis(300)).then_some(w)
}

/// The eyes in the world (the title camera's position with the eye offset), if the frame is fresh.
pub(crate) fn eye_world() -> Option<V3> {
    let (f, at) = (*MAP.lock().unwrap_or_else(|e| e.into_inner()))?;
    (at.elapsed() < Duration::from_millis(300)).then_some([f[12], f[13], f[14]])
}

/// Out of a vehicle: forget the wheel (the next car has its own).
pub(crate) fn left_vehicle() {
    *WHEEL_M.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *WHEEL_LEARN.lock().unwrap_or_else(|e| e.into_inner()) = (None, 0);
}

/// The car's wheel in LOCAL space (centre, u, v, n, radius) for the grab logic (`play::steer`), once learnt.
pub(crate) fn real_wheel_local() -> Option<([f32; 3], [f32; 3], [f32; 3], [f32; 3], f32)> {
    if !on() || !DRIVER.load(Relaxed) {
        return None;
    }
    let w = (*WHEEL_M.lock().unwrap_or_else(|e| e.into_inner()))?;
    let (e, at) = (*ENT.lock().unwrap_or_else(|e| e.into_inner()))?;
    let (f, mat) = (*MAP.lock().unwrap_or_else(|e| e.into_inner()))?;
    if at.elapsed() > Duration::from_millis(500) || mat.elapsed() > Duration::from_millis(500) {
        return None;
    }
    let (yaw, refp) = super::comfort::reference()?;
    // model -> world
    let mw = |v: V3, dir: bool| -> V3 {
        let r = add(add(scale(e[0], v[0]), scale(e[1], v[1])), scale(e[2], v[2]));
        if dir { r } else { add(r, e[3]) }
    };
    // world -> recentred LOCAL (inverse of `to_world`)
    let (r, fw, u) = ([f[0], f[1], f[2]], [f[4], f[5], f[6]], [f[8], f[9], f[10]]);
    let wl = |w: V3, dir: bool| -> V3 {
        let d = if dir { w } else { sub(w, [f[12], f[13], f[14]]) };
        [dot(d, r), dot(d, u), -dot(d, fw)]
    };
    // recentred -> LOCAL (inverse of comfort::recentred: turned back by the reference yaw, from the reference place)
    let (sy, cy) = (yaw * 0.5).sin_cos();
    let q = [0.0, sy, 0.0, cy];
    let rl = |p: V3, dir: bool| -> V3 { if dir { qrot(q, p) } else { add(qrot(q, p), refp) } };
    let to_l = |v: V3, dir: bool| rl(wl(mw(v, dir), dir), dir);
    Some((to_l(w.c, false), to_l(w.u, true), to_l(w.v, true), to_l(w.n, true), w.r))
}

// ---- Jason's fingers ----

/// `VICTORY_VR_FINGERS` (default 1): Jason's fingers open and close with the controller (Index: finger sensing; others:
/// the grip and trigger). `VICTORY_VR_FINGERS_TEST=<0..1>`: every finger at that curl (checks).
fn fingers_on() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| env_str("VICTORY_VR_FINGERS").is_none_or(|v| v != "0" && v != "off"))
}

fn fingers_test() -> Option<f32> {
    static T: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *T.get_or_init(|| env_str("VICTORY_VR_FINGERS_TEST").and_then(|v| v.parse().ok()))
}

/// Turns each finger's joints (in the new pose `writes`: object records by bone) so its bends match the controller's
/// curl (or the tracked hand's, `tracked`: thumb, index, middle, ring, little): open = nearly straight, closed = a fist.
/// Session 30: every joint bends about one axis, the hand's flex axis (across the knuckles, so a turn toward the palm is
/// positive), with signed angles: a joint the title's pose bends slightly backward is closed the right way (session 29
/// turned each joint about its own current bend axis: a backward bend got closed further backward, and a straight one
/// not at all). The thumb bends about its own axis toward the palm, less.
fn curl_fingers(a: &Arm, side: usize, hf: &HandFrame, tracked: Option<[f32; 5]>, writes: &mut Vec<(usize, Xf)>) {
    let f = super::hands::fingers();
    let idx: std::collections::HashMap<usize, usize> = writes.iter().enumerate().map(|(i, w)| (w.0, i)).collect();
    let get = |w: &Vec<(usize, Xf)>, b: usize| idx.get(&b).map(|&i| w[i].1);
    let Some(hand) = get(writes, a.hand) else { return };
    let fwd = qrot(hand.q, hf.fwd);
    let palm = scale(qrot(hand.q, hf.back), -1.0);
    let Some(flex) = norm(cross(fwd, palm)) else { return };
    // Fingers by place: thumb, index, then by distance from the index's base: middle, ring, little.
    let base_of = |ci: usize| a.chains.get(ci).and_then(|c| get(writes, c[0])).map(|x| x.t);
    let ib = base_of(hf.index);
    let mut order: Vec<usize> = (0..a.chains.len()).filter(|&i| i != hf.thumb && i != hf.index).collect();
    order.sort_by(|&x, &y| {
        let d = |i: usize| match (base_of(i), ib) {
            (Some(p), Some(q)) => len(sub(p, q)),
            _ => 1.0,
        };
        d(x).total_cmp(&d(y))
    });
    let which = |ci: usize| -> usize {
        if ci == hf.thumb {
            0
        } else if ci == hf.index {
            1
        } else {
            (2 + order.iter().position(|&o| o == ci).unwrap_or(0)).min(4)
        }
    };
    for (ci, chain) in a.chains.iter().enumerate() {
        let finger = which(ci);
        let curl = if let Some(t) = fingers_test() {
            t
        } else if let Some(c) = tracked {
            c[finger]
        } else if finger == 0 {
            if f.thumb[side] { 0.55 } else { 0.15 }
        } else if finger == 1 {
            f.index[side]
        } else {
            f.curl[side].max(0.12)
        };
        // Session 30, the joints by place in the chain (Jason's rig: chain[0] is the metacarpal's base 2-3 cm from the
        // wrist, inside the palm: never bent; chain[1] the knuckle (MCP), chain[2] the middle joint (PIP), chain[3] the
        // end joint (DIP: its bone has no child to measure it by, so it follows the middle joint's change x 2/3, as real
        // fingers do). The thumb: chain[1] its knuckle (MCP), chain[2] its end joint (IP). Closed angles (radians).
        // Session 31: thumb opposition: its base joint (chain[0], the CMC) rolls the thumb across the palm as the hand
        // closes (`VICTORY_VR_THUMB_OPP`, radians at a full curl, default 0.8): before, only its knuckle and end joint
        // bent and fists looked loose.
        if finger == 0
            && chain.len() >= 2
            && let (Some(b0), Some(tip)) = (get(writes, chain[0]), get(writes, *chain.last().unwrap_or(&chain[0])))
        {
            let opp = env_str("VICTORY_VR_THUMB_OPP").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.8);
            let v = sub(tip.t, b0.t);
            let toward_palm = dot(cross(fwd, v), palm);
            let ang = opp * ((curl - 0.15) / 0.85).clamp(0.0, 1.0) * if toward_palm >= 0.0 { 1.0 } else { -1.0 };
            if ang.abs() > 0.005 {
                let (sn, cs) = (ang * 0.5).sin_cos();
                let rq = [fwd[0] * sn, fwd[1] * sn, fwd[2] * sn, cs];
                let mut moved = vec![chain[0]];
                if let Some(d) = a.subtree.get(&chain[0]) {
                    moved.extend(d.iter().copied());
                }
                for b in moved {
                    if let Some(&i) = idx.get(&b) {
                        let x = writes[i].1;
                        writes[i].1 = Xf { q: qnorm(qmul(rq, x.q)), t: add(b0.t, qrot(rq, sub(x.t, b0.t))), ..x };
                    }
                }
            }
        }
        let closed: &[f32] = if finger == 0 { &[0.5, 0.7] } else { &[1.35, 1.6, 1.07] };
        // Session 32: a relaxed open hand (the user's recording: idle hands looked like claws): the open pose is a
        // slight cascade (index least, little most), and a partial curl goes to the knuckle first (curl^0.75) and to
        // the middle joint later (curl^1.3), as a hand closing on a handle does; the old even split bent the middle
        // joints as much as the knuckles at every curl (a hook). `VICTORY_VR_RELAXED=0`: sessions 30-31's.
        let relaxed = relaxed_hands();
        let cascade = (finger.max(1) - 1) as f32;
        let open_at = |n: usize| -> f32 {
            if finger == 0 {
                0.15
            } else if !relaxed {
                0.1
            } else if n == 0 {
                0.18 + 0.07 * cascade
            } else {
                0.22 + 0.06 * cascade
            }
        };
        let shaped = |n: usize, c: f32| -> f32 {
            let c = c.clamp(0.0, 1.0);
            if !relaxed || finger == 0 {
                c
            } else if n == 0 {
                c.powf(0.75)
            } else {
                c.powf(1.3)
            }
        };
        let mut thumb_axis: Option<V3> = None;
        let mut last_delta = 0.0f32;
        for (n, &target_closed) in closed.iter().enumerate() {
            let jb = n + 1;
            if jb >= chain.len() {
                break;
            }
            let pt = |w: &Vec<(usize, Xf)>, i: usize| get(w, chain[i]).map(|x| x.t);
            let (Some(p0), Some(p1)) = (pt(writes, jb - 1), pt(writes, jb)) else { break };
            let Some(n0) = norm(sub(p1, p0)) else { break };
            let axis = if finger == 0 {
                // The thumb: toward the palm, from its metacarpal's direction (kept for its later joint).
                match thumb_axis.or_else(|| norm(cross(n0, palm))) {
                    Some(ax) => {
                        thumb_axis = Some(ax);
                        ax
                    }
                    None => break,
                }
            } else {
                flex
            };
            let delta = if jb + 1 < chain.len()
                && let Some(p2) = pt(writes, jb + 1)
                && let Some(n1) = norm(sub(p2, p1))
            {
                // The joint's bend about the axis, signed (+ toward the palm), in the plane square to it.
                let pr = |v: V3| sub(v, scale(axis, dot(v, axis)));
                let (Some(m0), Some(m1)) = (norm(pr(n0)), norm(pr(n1))) else { break };
                let cur = dot(cross(m0, m1), axis).atan2(dot(m0, m1));
                open_at(n) + (target_closed - open_at(n)) * shaped(n, curl) - cur
            } else {
                last_delta * 0.66
            };
            last_delta = delta;
            if delta.abs() < 0.005 {
                continue;
            }
            let (sn, cs) = (delta * 0.5).sin_cos();
            let rq = [axis[0] * sn, axis[1] * sn, axis[2] * sn, cs];
            let bone = chain[jb];
            let mut moved = vec![bone];
            if let Some(d) = a.subtree.get(&bone) {
                moved.extend(d.iter().copied());
            }
            for b in moved {
                if let Some(&i) = idx.get(&b) {
                    let x = writes[i].1;
                    writes[i].1 = Xf { q: qnorm(qmul(rq, x.q)), t: add(p1, qrot(rq, sub(x.t, p1))), ..x };
                }
            }
        }
    }
}

/// `VICTORY_VR_TWIST` (default 1): the wrist's twist spread along the forearm's twist bones.
fn twist_on() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| env_str("VICTORY_VR_TWIST").is_none_or(|v| v != "0" && v != "off"))
}

/// The hand's extra twist about the forearm (new pose against the title's, about the forearm's own axis) given to the
/// forearm's helper bones that lie on its axis (roll/twist bones: children of the forearm, within 3.5 cm of the line
/// elbow -> wrist), each by how far along the forearm it sits; their own children go with them. Without it the hand
/// turns and the forearm's skin does not: a wrung wrist ("candy wrapper").
fn spread_twist(a: &Arm, parent: &dyn Fn(usize) -> i32, old: (Xf, Xf, V3, V3), new: (Xf, Xf, V3, V3), writes: &mut [(usize, Xf)]) {
    let (of, oh, e0, w0) = old;
    let (nf, nh, e1, w1) = new;
    let (Some(ax0), Some(ax1)) = (norm(sub(w0, e0)), norm(sub(w1, e1))) else { return };
    let l = len(sub(w0, e0));
    let rel_old = qmul(qconj(of.q), oh.q);
    let rel_new = qmul(qconj(nf.q), nh.q);
    let delta = qnorm(qmul(rel_new, qconj(rel_old)));
    let axl = qrot(qconj(of.q), ax0);
    let tw = dot([delta[0], delta[1], delta[2]], axl);
    let mut theta = 2.0 * tw.atan2(delta[3]);
    if theta > std::f32::consts::PI {
        theta -= std::f32::consts::TAU;
    } else if theta < -std::f32::consts::PI {
        theta += std::f32::consts::TAU;
    }
    TWIST_DEG.store((theta.to_degrees() * 10.0) as i32 as u32, Relaxed);
    if theta.abs() < 0.01 {
        return;
    }
    let idx: std::collections::HashMap<usize, usize> = writes.iter().enumerate().map(|(i, w)| (w.0, i)).collect();
    let roll = |b: usize| -> Option<f32> { a.roll.iter().find(|r| r.0 == b).map(|r| r.1) };
    for &(b, owner) in &a.below {
        if owner != 1 {
            continue;
        }
        // The nearest twist bone at or above this one (below the forearm).
        let mut c = b as i32;
        let mut frac = None;
        for _ in 0..8 {
            if c < 0 || c as usize == a.fore {
                break;
            }
            if let Some(t) = roll(c as usize) {
                frac = Some(t);
                break;
            }
            c = parent(c as usize);
        }
        let (Some(t), Some(&i)) = (frac, idx.get(&b)) else { continue };
        let ang = theta * t;
        let (sn, cs) = (ang * 0.5).sin_cos();
        let rq = [ax1[0] * sn, ax1[1] * sn, ax1[2] * sn, cs];
        let x = writes[i].1;
        writes[i].1 = Xf { q: qnorm(qmul(rq, x.q)), t: add(e1, qrot(rq, sub(x.t, e1))), ..x };
    }
    let _ = l;
}

/// The left hand held the weapon at least once (logged once).
static SUPPORT_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The last twist spread (degrees x 10), for the log.
static TWIST_DEG: AtomicU32 = AtomicU32::new(0);
