//! Your hands and arms in VR (gta6 workspace, session 28; docs/vr-mod.md "Session 28"). Plain Rust: the shapes the eye
//! shader ([`super::eyes`]) ray-traces on top of the picture, as capsules in the space of the view shown.
//!
//! - **Hands with fingers** (`VICTORY_VR_HANDS`, default on): from the headset's hand tracking (XR_EXT_hand_tracking:
//!   Monado's SteamVR Lighthouse driver gives the Index's finger tracking as joints) when it runs, else a hand posed
//!   from the controller's inputs: middle/ring/little fingers curl with the grip sensor (Index: how much the fingers
//!   touch the handle), the index finger with the trigger (touch, pull), the thumb rests on the buttons when it touches
//!   one and lifts when not.
//! - **Arms** (`VICTORY_VR_ARMS`, default on): forearm and upper arm from a shoulder estimated from the head (two-bone
//!   IK, the elbow bending down and out).
//! - **A pistol in the right hand** while a weapon is in hand on foot (`VICTORY_VR_GUN`, default on): the grip in the
//!   fist, the slide along the aim (the laser's line).
//! - **The steering wheel** in a vehicle ([`super::play::wheel_geom`]): the rim, three spokes and the hub, turned as
//!   your hands turn it.
//!
//! Skin colour `VICTORY_VR_SKIN=r,g,b` (0..1, display values).

use super::play;
use super::xr::{Posef, rotate};

/// Materials (the shader's colours).
pub(crate) const SKIN: f32 = 1.0;
pub(crate) const PALM: f32 = 2.0;
pub(crate) const METAL: f32 = 3.0;
pub(crate) const RIM: f32 = 4.0;

/// Capsules the shader takes at most.
pub(crate) const MAX: usize = 96;

/// Shapes in a view's space (x right, y up, -z forward): capsules (a, radius), (b, material) and up to 8 groups, each a
/// bounding sphere (centre, radius) over a range of the capsules (start, count).
#[derive(Default)]
pub(crate) struct Shapes {
    pub caps: Vec<[f32; 8]>,
    pub groups: [([f32; 4], [u32; 2]); 8],
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}
fn normalize(a: [f32; 3]) -> Option<[f32; 3]> {
    let l = len(a);
    (l > 1e-6).then(|| scale(a, 1.0 / l))
}

fn flag(name: &str, default: bool) -> bool {
    std::env::var(name).map_or(default, |v| !matches!(v.trim(), "0" | "off" | "false"))
}

// Session 29: with Jason's own arms driven (`VICTORY_VR_BODY_ARMS`, default on: `super::skel`) nothing of ours is drawn
// by default (the user wants one pair of arms, the real gun, the real steering wheel); each switch brings its part back.
pub(crate) fn hands_on() -> bool {
    static H: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *H.get_or_init(|| flag("VICTORY_VR_HANDS", !super::skel::on()))
}
fn arms_on() -> bool {
    static H: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *H.get_or_init(|| flag("VICTORY_VR_ARMS", !super::skel::on()))
}
fn gun_on() -> bool {
    static H: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *H.get_or_init(|| flag("VICTORY_VR_GUN", !super::skel::on()))
}
/// `VICTORY_VR_WHEEL_DRAW`: our steering wheel drawn (default off with Jason's arms: the car's own wheel is held).
pub(crate) fn wheel_draw_on() -> bool {
    static H: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *H.get_or_init(|| flag("VICTORY_VR_WHEEL_DRAW", !super::skel::on()))
}

/// The skin colour for the shader (display values).
pub(crate) fn skin() -> [f32; 3] {
    static S: std::sync::OnceLock<[f32; 3]> = std::sync::OnceLock::new();
    *S.get_or_init(|| {
        let v: Vec<f32> = std::env::var("VICTORY_VR_SKIN")
            .ok()
            .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
            .unwrap_or_default();
        match v[..] {
            [r, g, b, ..] => [r, g, b],
            _ => [0.58, 0.41, 0.30],
        }
    })
}

fn relax() -> f32 {
    static R: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *R.get_or_init(|| std::env::var("VICTORY_VR_HAND_RELAX").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0.18))
}

/// The fingers' state, from the controllers (each update, `play::update`).
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Fingers {
    /// Middle/ring/little curl (0 open .. 1 closed), index curl, thumb resting on a control.
    pub curl: [f32; 2],
    pub index: [f32; 2],
    pub thumb: [bool; 2],
}

static FINGERS: std::sync::Mutex<Fingers> =
    std::sync::Mutex::new(Fingers { curl: [0.0; 2], index: [0.0; 2], thumb: [false; 2] });

/// Session 29: the fingers' state now (Jason's own fingers, `super::skel`).
pub(crate) fn fingers() -> Fingers {
    *FINGERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Each controller read: how closed each hand is, smoothed a little (the drawn fingers do not flicker).
pub(crate) fn set_fingers(curl: [f32; 2], trigger: [f32; 2], index_touch: [bool; 2], thumb: [bool; 2]) {
    let mut f = FINGERS.lock().unwrap_or_else(|e| e.into_inner());
    for h in 0..2 {
        let idx = if trigger[h] > 0.02 { 0.35 + 0.6 * trigger[h] } else if index_touch[h] { 0.3 } else { 0.08 };
        f.curl[h] += (curl[h].clamp(0.0, 1.0) - f.curl[h]) * 0.5;
        f.index[h] += (idx - f.index[h]) * 0.5;
        f.thumb[h] = thumb[h];
    }
}

/// One segment of a hand or arm, in LOCAL space, with its radius and material.
type Seg = ([f32; 3], [f32; 3], f32, f32);

/// The procedural hand in the grip pose's space (x right for both hands, y up, -z forward; OpenXR grip pose), as
/// segments in LOCAL space; returns them and the wrist point.
fn posed_hand(hand: usize, grip: Posef, f: &Fingers, holding_gun: bool) -> (Vec<Seg>, [f32; 3]) {
    // Back of the hand: -x on the left hand, +x on the right; the palm faces the other way.
    let s = if hand == 0 { -1.0f32 } else { 1.0 };
    let back = [s, 0.0, 0.0];
    let palm = [-s, 0.0, 0.0];
    let to = |p: [f32; 3]| add(grip.position, rotate(grip.orientation, p));
    // A relaxed hand is never quite straight (`VICTORY_VR_HAND_RELAX`, default 0.18 of a fist).
    let relax = relax();
    let curl = if holding_gun { 0.95 } else { f.curl[hand].max(relax) };
    let index_curl = if holding_gun { f.index[hand].max(0.35) } else { f.index[hand].max(relax * 0.7) };
    let mut out = Vec::with_capacity(20);
    let plane = 0.027 * s;
    // Fingers: (knuckle y, base y, lengths prox/mid/dist, radius, curl).
    let fingers: [(f32, f32, [f32; 3], f32, f32); 4] = [
        (0.031, 0.015, [0.042, 0.025, 0.021], 0.0090, index_curl),
        (0.009, 0.004, [0.046, 0.028, 0.023], 0.0093, curl),
        (-0.013, -0.007, [0.043, 0.027, 0.022], 0.0088, curl),
        (-0.033, -0.017, [0.034, 0.021, 0.019], 0.0078, curl),
    ];
    for (k, &(ky, by, lens, r, c)) in fingers.iter().enumerate() {
        let knuckle = [plane - s * 0.002 * k as f32, ky, -0.024 + 0.004 * k as f32];
        let base = [plane * 0.9, by, 0.055];
        out.push((to(base), to(knuckle), 0.0115 - 0.0007 * k as f32, PALM));
        // Joint angles from straight ahead toward the palm (about the grip's y).
        let angles = [75f32.to_radians() * c, 160f32.to_radians() * c, 205f32.to_radians() * c];
        let mut at = knuckle;
        for (j, (&l, &a)) in lens.iter().zip(&angles).enumerate() {
            let (sn, cs) = a.sin_cos();
            let dir = add(scale([0.0, 0.0, -1.0], cs), scale(palm, sn));
            let next = add(at, scale(dir, l));
            out.push((to(at), to(next), r * (1.0 - 0.06 * j as f32), SKIN));
            at = next;
        }
    }
    // The heel of the hand across the wrist.
    out.push((to([plane * 0.8, 0.012, 0.062]), to([plane * 0.8, -0.016, 0.06]), 0.019, PALM));
    // Thumb: on the buttons (Index: the top face) when it touches one, else lifted.
    let tb = [plane * 0.3, 0.012, 0.045];
    let tm = [-s * 0.002, 0.036, 0.008];
    let (tp, tt) = if f.thumb[hand] || holding_gun {
        ([-s * 0.006, 0.052, -0.016], [-s * 0.004, 0.056, -0.040])
    } else {
        ([-s * 0.010, 0.060, -0.004], [-s * 0.012, 0.078, -0.022])
    };
    out.push((to(tb), to(tm), 0.0115, PALM));
    out.push((to(tm), to(tp), 0.0102, SKIN));
    out.push((to(tp), to(tt), 0.0092, SKIN));
    let _ = back;
    (out, to([plane * 0.7, -0.002, 0.075]))
}

/// A hand from tracked joints (LOCAL): metacarpals, phalanges, the palm across the knuckles; returns the wrist.
fn tracked_hand(j: &super::xr::Joints) -> (Vec<Seg>, [f32; 3]) {
    let mut out = Vec::with_capacity(22);
    let p = |i: usize| j[i].0;
    let r = |i: usize, k: f32| (j[i].1 * k).clamp(0.005, 0.02);
    // Thumb 2..5 from the wrist (1).
    out.push((p(1), p(2), r(2, 1.1), PALM));
    for i in 2..5 {
        out.push((p(i), p(i + 1), r(i, 1.0), SKIN));
    }
    // Fingers: metacarpal at 6, 11, 16, 21 then proximal, intermediate, distal, tip.
    for f in [6usize, 11, 16, 21] {
        out.push((p(1), p(f + 1), r(f, 1.25), PALM));
        for i in f + 1..f + 4 {
            out.push((p(i), p(i + 1), r(i, 1.0), SKIN));
        }
    }
    // Across the knuckles (index to little) fills the palm.
    out.push((p(7), p(22), r(7, 1.1), PALM));
    out.push((p(1), p(0), r(0, 1.6).max(0.016), PALM));
    (out, p(1))
}

/// Upper arm and forearm by two-bone IK from a shoulder estimated from the head to the wrist (LOCAL).
fn arm(hand: usize, head: Posef, wrist: [f32; 3]) -> Vec<Seg> {
    let side = if hand == 0 { -1.0f32 } else { 1.0 };
    // The head's yaw frame (the body turns with the head here: the shoulders follow the view).
    let hf = rotate(head.orientation, [0.0, 0.0, -1.0]);
    let fwd = normalize([hf[0], 0.0, hf[2]]).unwrap_or([0.0, 0.0, -1.0]);
    let right = [-fwd[2], 0.0, fwd[0]];
    let body = |x: f32, y: f32, z: f32| add(add(scale(right, x), [0.0, y, 0.0]), scale(fwd, -z));
    let shoulder = add(head.position, body(side * 0.175, -0.24, 0.07));
    let (l1, l2) = (0.29f32, 0.265f32);
    let dv = sub(wrist, shoulder);
    let d = len(dv);
    let Some(dir) = normalize(dv) else { return Vec::new() };
    let dc = d.clamp(0.08, l1 + l2 - 0.002);
    let a = (l1 * l1 - l2 * l2 + dc * dc) / (2.0 * dc);
    let h = (l1 * l1 - a * a).max(0.0).sqrt();
    // The elbow bends down, out and a little back.
    let pole = body(side * 0.35, -1.0, 0.25);
    let Some(bend) = normalize(sub(pole, scale(dir, dot(pole, dir)))) else { return Vec::new() };
    let elbow = add(add(shoulder, scale(dir, a)), scale(bend, h));
    let mid = add(elbow, scale(sub(wrist, elbow), 0.55));
    vec![(shoulder, elbow, 0.046, SKIN), (elbow, mid, 0.039, SKIN), (mid, wrist, 0.031, SKIN)]
}

/// The drawn pistol's muzzle (LOCAL) for a grip pose and aim direction: the laser starts there.
pub(crate) fn muzzle(grip: Posef, aim_dir: [f32; 3]) -> [f32; 3] {
    let top = add(grip.position, rotate(grip.orientation, [0.0, 0.05, 0.004]));
    add(top, scale(aim_dir, 0.165))
}

/// The pistol in the right hand: grip along the handle (in the fist), slide along the aim.
fn pistol(grip: Posef, aim_dir: [f32; 3]) -> Vec<Seg> {
    let to = |p: [f32; 3]| add(grip.position, rotate(grip.orientation, p));
    let top = to([0.0, 0.05, 0.004]);
    let bottom = to([0.0, -0.05, 0.022]);
    let rear = add(top, scale(aim_dir, -0.035));
    let front = add(top, scale(aim_dir, 0.15));
    let up = normalize(sub(top, bottom)).unwrap_or([0.0, 1.0, 0.0]);
    let barrel_end = add(front, scale(up, -0.004));
    let guard_a = add(top, add(scale(up, -0.028), scale(aim_dir, 0.012)));
    let guard_b = add(guard_a, scale(aim_dir, 0.045));
    vec![
        (bottom, top, 0.0145, METAL),
        (rear, front, 0.0155, METAL),
        (front, add(barrel_end, scale(aim_dir, 0.012)), 0.007, METAL),
        (guard_a, guard_b, 0.0045, METAL),
        (guard_b, add(guard_b, add(scale(up, 0.018), scale(aim_dir, -0.004))), 0.0045, METAL),
    ]
}

fn wheel(w: &play::WheelGeom) -> Vec<Seg> {
    let mut out = Vec::with_capacity(22);
    let at = |phi: f32, r: f32| {
        let (s, c) = phi.sin_cos();
        add(w.centre, add(scale(w.u, s * r), scale(w.v, c * r)))
    };
    const N: usize = 18;
    for k in 0..N {
        let a0 = w.angle + std::f32::consts::TAU * k as f32 / N as f32;
        let a1 = w.angle + std::f32::consts::TAU * (k + 1) as f32 / N as f32;
        out.push((at(a0, w.radius), at(a1, w.radius), 0.015, RIM));
    }
    for phi in [90f32, -90.0, 180.0] {
        out.push((at(w.angle + phi.to_radians(), 0.03), at(w.angle + phi.to_radians(), w.radius), 0.011, METAL));
    }
    out.push((w.centre, sub(w.centre, scale(w.n, 0.04)), 0.036, METAL));
    out
}

/// Everything to draw for the view at `view` (LOCAL), in that view's space.
pub(crate) fn shapes(view: Posef) -> Shapes {
    let mut out = Shapes::default();
    // Session 33 (doors): the diagnostic markers at the door handles (`VICTORY_VR_DOOR_DEBUG`), if any.
    let marks = super::doorplay::markers();
    let hints = super::doorplay::hint_segs();
    if !hands_on() && !wheel_draw_on() && marks.is_empty() && hints.is_empty() {
        return out;
    }
    let inv = [-view.orientation[0], -view.orientation[1], -view.orientation[2], view.orientation[3]];
    let to_view = |p: [f32; 3]| rotate(inv, sub(p, view.position));
    let (grips, head) = play::grips_and_head();
    let fingers = *FINGERS.lock().unwrap_or_else(|e| e.into_inner());
    let tracked = super::xr::joints();
    let armed = play::armed() == Some(true) && !play::in_vehicle() && gun_on();
    let aim_dir = play::aim().map(|a| a.dir);
    // Groups (each its own bounding sphere, so a pixel tests few capsules): left hand, right hand, left arm, right arm,
    // pistol, steering wheel.
    let mut groups: Vec<Vec<Seg>> = vec![Vec::new(); 8];
    groups[6] = marks;
    groups[7] = hints;
    for hand in 0..2 {
        if !hands_on() {
            break;
        }
        let Some(g) = grips[hand] else { continue };
        let holding_gun = armed && hand == 1;
        let (segs, wrist) = match &tracked[hand] {
            Some(j) => tracked_hand(j),
            None => posed_hand(hand, g, &fingers, holding_gun),
        };
        groups[hand] = segs;
        if arms_on()
            && let Some(h) = head
        {
            groups[2 + hand] = arm(hand, h, wrist);
        }
        if holding_gun {
            let dir = aim_dir.unwrap_or_else(|| rotate(g.orientation, [0.0, 0.0, -1.0]));
            groups[4] = pistol(g, dir);
        }
    }
    if wheel_draw_on() {
        groups[5] = play::wheel_geom().map(|w| wheel(&w)).unwrap_or_default();
    }
    for (gi, segs) in groups.iter().enumerate().take(8) {
        if segs.is_empty() || out.caps.len() + segs.len() > MAX {
            continue;
        }
        let start = out.caps.len();
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        let mut rmax = 0f32;
        for &(a, b, r, m) in segs {
            let (a, b) = (to_view(a), to_view(b));
            for i in 0..3 {
                lo[i] = lo[i].min(a[i]).min(b[i]);
                hi[i] = hi[i].max(a[i]).max(b[i]);
            }
            rmax = rmax.max(r);
            out.caps.push([a[0], a[1], a[2], r, b[0], b[1], b[2], m]);
        }
        let c: [f32; 3] = std::array::from_fn(|i| 0.5 * (lo[i] + hi[i]));
        let rad = 0.5 * len(sub(hi, lo)) + rmax;
        out.groups[gi] = ([c[0], c[1], c[2], rad], [start as u32, segs.len() as u32]);
    }
    out
}
