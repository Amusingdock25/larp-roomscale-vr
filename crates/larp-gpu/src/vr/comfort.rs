//! VR comfort and quality of life (session 26; docs/vr-mod.md "Session 26"). Plain Rust on the
//! title's camera frame and the controllers' pad, no D3D12: the same file serves VIctory
//! (`victory-gpu`) and the larp port (`larp-gpu/src/vr/`).
//!
//! - **Head bob off** (`VICTORY_VR_NO_BOB`, default on; F8 toggles): the title's first-person camera
//!   follows the head bone (steps, breathing, landing). The camera position is low-passed: height
//!   strongly (Holt smoothing: level + trend, so a steady climb or fall has no lag), the horizontal
//!   lightly, never more than `VICTORY_VR_BOB_MAX` (m) from the title's; the roll is levelled (the
//!   horizon stays the real one: the headset gives the roll). A cut (a jump of > 1 m, a pause) starts
//!   anew. `VICTORY_VR_BOB_LOG=1` logs the title's own camera each frame (`bob:` lines; analysis:
//!   tools/check/bob.py).
//! - **Snap turn** (`VICTORY_VR_SNAP=<degrees>`, default 0 = the title's smooth turn): a flick of the
//!   right stick turns by that angle at once. The title turns its own camera (we hold the stick over
//!   until its camera has turned that far, or 0.6 s) while the view stays where it was; then the
//!   view jumps. Below the flick, the stick's x does nothing.
//! - **Recentre** (F9, or hold both stick clicks 1 s): the headset's present yaw and place become
//!   the game camera's forward and origin. Automatic at the first headset pose. Session 30: the place then settles
//!   onto where the head rests (`VICTORY_VR_SETTLE`, 10 s horizontal / 4 s vertical), so the eyes end at Jason's.
//! - **Walk where you look** (`VICTORY_VR_MOVE=head`, default `game`): the left stick turned by the
//!   head's yaw. Off by default: in a vehicle the stick's x steers.
//! - **Stick pitch off** (`VICTORY_VR_STICK_PITCH=0`, default on = the title's): the controllers' right stick does not
//!   tilt the view up/down (the head does); **horizon lock** (`VICTORY_VR_LEVEL=1`, default off): the title camera's own
//!   pitch is taken out of the view (yaw only; the head gives pitch and roll), e.g. vehicle cameras that tilt on slopes.
//!   The title still aims along its own camera (with LEVEL the reticle and the view's centre can differ).
//! - **Comfort vignette** (`VICTORY_VR_VIGNETTE=<0..1>`, default 0): the eyes' edges darken while the
//!   title's camera turns fast (smooth turning, vehicles).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

fn env_f32(name: &str, default: f32) -> f32 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

fn flag(name: &str, default: bool) -> bool {
    std::env::var(name).map_or(default, |v| !matches!(v.trim(), "0" | "off" | "false"))
}

// ------------------------------------------------------------------------------------------------
// Switches that change while running (keys).

/// Whether the head-bob filter is on now (`VICTORY_VR_NO_BOB`, default on; a live setting, s33 `ui`).
pub fn no_bob() -> bool {
    super::settings::flag(super::settings::BOB_FILTER)
}

/// F8: the head-bob filter on/off (the same setting as the menu's Comfort page).
pub fn toggle_bob() {
    super::settings::step(super::settings::BOB_FILTER, 1.0);
    super::settings::save();
    tracing::info!(on = no_bob(), "VR: head-bob filter (F8)");
}

/// Asked: recentre at the next pose (F9, both stick clicks held, the first pose).
static RECENTRE_ASKED: AtomicBool = AtomicBool::new(true);

pub fn recentre() {
    RECENTRE_ASKED.store(true, Relaxed);
}

// ------------------------------------------------------------------------------------------------
// Poses (OpenXR LOCAL: x right, y up, -z forward; quaternion x, y, z, w).

fn qmul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

fn qrot(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let c = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let u = [q[0], q[1], q[2]];
    let t = c(u, v);
    let t = [2.0 * t[0], 2.0 * t[1], 2.0 * t[2]];
    let w = c(u, t);
    [v[0] + q[3] * t[0] + w[0], v[1] + q[3] * t[1] + w[1], v[2] + q[3] * t[2] + w[2]]
}

/// The yaw (radians, positive = to the left) of an orientation's forward (-z) about +y.
pub fn yaw_of(q: [f32; 4]) -> f32 {
    let f = qrot(q, [0.0, 0.0, -1.0]);
    (-f[0]).atan2(-f[2])
}

fn about_y(yaw: f32) -> [f32; 4] {
    let (s, c) = (yaw * 0.5).sin_cos();
    [0.0, s, 0.0, c]
}

/// The recentre reference: (yaw, position) of the head when recentred.
static REFERENCE: Mutex<Option<(f32, [f32; 3])>> = Mutex::new(None);

/// The HEAD's pose (orientation, position; the point between the eyes) as the game camera should take it: relative to
/// the recentred yaw and place. Takes a pending recentre from this pose, and moves the reference along (leash, settle).
/// Only the head may come here (once per frame setup): session 29 also passed the controllers' grips through it, so the
/// leash dragged the reference toward the hands every frame and the view sat 0.25 m above and ~0.17 m behind Jason's
/// head (the user's first Index run of session 29: "camera too high", "arms bent upwards", "far back in the car";
/// session 30). Grips, joints and rays use [`to_recentred`] / [`recentred_ray`] (no side effects).
pub fn recentred(orientation: [f32; 4], position: [f32; 3]) -> ([f32; 4], [f32; 3]) {
    let mut r = REFERENCE.lock().unwrap_or_else(|e| e.into_inner());
    if RECENTRE_ASKED.swap(false, Relaxed) || r.is_none() {
        // `VICTORY_VR_HEIGHT_TEST=<m>` (checks): the first recentre taken that far up/down from the head (a headset
        // recentred on the desk, then put on: -0.4).
        static TESTED: AtomicBool = AtomicBool::new(false);
        let mut at = position;
        if !TESTED.swap(true, Relaxed) {
            at[1] += env_f32("VICTORY_VR_HEIGHT_TEST", 0.0);
        }
        *r = Some((yaw_of(orientation), at));
        RECENTRES.fetch_add(1, Relaxed);
        tracing::info!(yaw_deg = yaw_of(orientation).to_degrees(), position = ?at, "VR: recentred");
    }
    let Some((yaw, mut at)) = *r else { return (orientation, position) };
    // Session 27, the leash: the head may move `VICTORY_VR_LEASH` (horizontal, vertical; default 0.2, 0.25 m) from
    // the body; past that the body follows (the reference place moves along), so the character's body stays under the
    // view (a headset recentred off the head, standing up after a seated start, walking about the room).
    let (lh, lv) = leash();
    let mut d = [position[0] - at[0], position[1] - at[1], position[2] - at[2]];
    let h = d[0].hypot(d[2]);
    let mut moved = 0.0;
    if lh > 0.0 && h > lh {
        let k = 1.0 - lh / h;
        at[0] += d[0] * k;
        at[2] += d[2] * k;
        moved += (h - lh).abs();
    }
    if lv > 0.0 && d[1].abs() > lv {
        let over = d[1] - lv.copysign(d[1]);
        at[1] += over;
        moved += over.abs();
    }
    // Session 30, settle: the reference place drifts slowly onto where the head rests (`VICTORY_VR_SETTLE=<h>,<v>`
    // seconds; default 10, 4; 0 = off), so a recentre taken with the headset off the head (the automatic one at the
    // first pose), sitting down / standing up, or a slow lean all end with the eyes at Jason's eyes again. A quick lean
    // or duck still moves the view (most of it: a 2 s duck leaves ~40 % for a few seconds, then it is gone).
    let (th, tv) = settle();
    let now = Instant::now();
    let dt = {
        let mut last = SETTLE_AT.lock().unwrap_or_else(|e| e.into_inner());
        let dt = last.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.1));
        *last = Some(now);
        dt
    };
    if dt > 0.0 {
        let dd = [position[0] - at[0], position[1] - at[1], position[2] - at[2]];
        let kh = if th > 0.0 { 1.0 - (-dt / th).exp() } else { 0.0 };
        let kv = if tv > 0.0 { 1.0 - (-dt / tv).exp() } else { 0.0 };
        at[0] += dd[0] * kh;
        at[2] += dd[2] * kh;
        at[1] += dd[1] * kv;
    }
    *r = Some((yaw, at));
    if moved > 0.0 {
        LEASHED.fetch_add((moved * 1000.0) as u32, Relaxed);
    }
    d = [position[0] - at[0], position[1] - at[1], position[2] - at[2]];
    static LOGGED: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut l = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
        if l.is_none_or(|t| t.elapsed().as_secs() >= 10) {
            *l = Some(Instant::now());
            tracing::info!(
                offset_m = ?[d[0], d[1], d[2]],
                leash_moved_mm = LEASHED.swap(0, Relaxed),
                "VR: head against the body (LOCAL x right, y up, z back, from the reference place; the leash moved it by this much since the last line)"
            );
        }
    }
    let back = about_y(-yaw);
    (qmul(back, orientation), qrot(back, d))
}

/// A pose of LOCAL space (a controller's grip, a tracked joint) in the recentred space (as [`recentred`] gives the
/// head's), with no side effect on the reference. Before the first recentre: as it is.
pub fn to_recentred(orientation: [f32; 4], position: [f32; 3]) -> ([f32; 4], [f32; 3]) {
    let Some((yaw, at)) = *REFERENCE.lock().unwrap_or_else(|e| e.into_inner()) else { return (orientation, position) };
    let back = about_y(-yaw);
    (qmul(back, orientation), qrot(back, [position[0] - at[0], position[1] - at[1], position[2] - at[2]]))
}

/// Session 33 doors: the inverse of [`to_recentred`]'s position: a recentred point back to LOCAL space (identity before
/// the first recentre, as `to_recentred`).
pub fn from_recentred(p: [f32; 3]) -> [f32; 3] {
    let Some((yaw, at)) = *REFERENCE.lock().unwrap_or_else(|e| e.into_inner()) else { return p };
    let q = qrot(about_y(yaw), p);
    [q[0] + at[0], q[1] + at[1], q[2] + at[2]]
}

static SETTLE_AT: Mutex<Option<Instant>> = Mutex::new(None);

/// `VICTORY_VR_SETTLE=<h>,<v>` (seconds; default 10,4; `0` = off): time constants of the reference place's drift onto
/// the head (horizontal, vertical).
/// Session 38: recentres so far (the crouch learns the standing height anew after one).
static RECENTRES: AtomicU32 = AtomicU32::new(0);

pub fn recentres() -> u32 {
    RECENTRES.load(Relaxed)
}

/// Session 38: until when the vertical settle is quick (0.4 s): Jason just crouched or stood up because the player did,
/// so the view's drop is the title's camera now and the head's own drop is taken out at once instead of over 4 s.
static QUICK_SETTLE: Mutex<Option<Instant>> = Mutex::new(None);

pub(crate) fn settle_quick(for_s: f32) {
    *QUICK_SETTLE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + std::time::Duration::from_secs_f32(for_s));
}

fn settle() -> (f32, f32) {
    let (h, v) = settle_base();
    let quick = (*QUICK_SETTLE.lock().unwrap_or_else(|e| e.into_inner())).is_some_and(|t| Instant::now() < t);
    if quick && v > 0.0 { (h, v.min(0.4)) } else { (h, v) }
}

fn settle_base() -> (f32, f32) {
    static S: std::sync::OnceLock<(f32, f32)> = std::sync::OnceLock::new();
    *S.get_or_init(|| {
        let v: Vec<f32> = std::env::var("VICTORY_VR_SETTLE")
            .ok()
            .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
            .unwrap_or_default();
        match v[..] {
            [] => (10.0, 4.0),
            [x] => (x, x),
            [h, v, ..] => (h, v),
        }
    })
}

static LEASHED: AtomicU32 = AtomicU32::new(0);

/// `VICTORY_VR_LEASH=<h>,<v>` (metres; default 0.2,0.25; `0` = no leash, the head moves freely).
fn leash() -> (f32, f32) {
    static L: std::sync::OnceLock<(f32, f32)> = std::sync::OnceLock::new();
    *L.get_or_init(|| {
        let v: Vec<f32> = std::env::var("VICTORY_VR_LEASH")
            .ok()
            .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
            .unwrap_or_default();
        match v[..] {
            [] => (0.2, 0.25),
            [x] => (x, x),
            [h, v, ..] => (h, v),
        }
    })
}

/// Session 28: the body reference (yaw, radians + left; place: the head when recentred, moved along by the leash), in
/// LOCAL space: where the virtual steering wheel and the shoulders are placed.
pub fn reference() -> Option<(f32, [f32; 3])> {
    *REFERENCE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A point and a direction of LOCAL space (a controller's ray) in the recentred space the game camera
/// takes (as [`recentred`], without taking a pending recentre). `None` before the first recentre.
pub fn recentred_ray(position: [f32; 3], dir: [f32; 3]) -> Option<([f32; 3], [f32; 3])> {
    let (yaw, at) = (*REFERENCE.lock().unwrap_or_else(|e| e.into_inner()))?;
    let back = about_y(-yaw);
    let d = [position[0] - at[0], position[1] - at[1], position[2] - at[2]];
    Some((qrot(back, d), qrot(back, dir)))
}

/// The head's yaw against the game camera (radians, + left), from the last recentred pose seen.
static HEAD_YAW: AtomicU32 = AtomicU32::new(0);

pub fn set_head_yaw(yaw: f32) {
    HEAD_YAW.store(yaw.to_bits(), Relaxed);
}

/// Session 38: the left hand's pointing yaw against the game camera (radians, + left) and when it was seen.
static HAND_YAW: Mutex<Option<(f32, Instant)>> = Mutex::new(None);

/// From `play::update` with the left grip (LOCAL): its handle's direction (grip -z: little finger to thumb, forward in a
/// natural hold) flattened; a hand held upright (the handle within ~17 deg of vertical) keeps the last yaw.
pub(crate) fn note_left_grip(orientation: [f32; 4], position: [f32; 3]) {
    let (q, _) = to_recentred(orientation, position);
    let f = qrot(q, [0.0, 0.0, -1.0]);
    if f[0].hypot(f[2]) > 0.3 {
        *HAND_YAW.lock().unwrap_or_else(|e| e.into_inner()) = Some(((-f[0]).atan2(-f[2]), Instant::now()));
    }
}

fn hand_yaw() -> Option<f32> {
    (*HAND_YAW.lock().unwrap_or_else(|e| e.into_inner()))
        .filter(|(_, t)| t.elapsed() < std::time::Duration::from_millis(500))
        .map(|(y, _)| y)
}

// ------------------------------------------------------------------------------------------------
// The title's camera frame (RAGE: rows right, forward, up at floats 0, 4, 8; position at 12; z up).

struct Bob {
    at: Option<Instant>,
    level: [f32; 3],
    trend: [f32; 3],
}

static BOB: Mutex<Bob> = Mutex::new(Bob { at: None, level: [0.0; 3], trend: [0.0; 3] });
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// Angular speed of the title's camera (deg/s, f32 bits), smoothed: the vignette.
static TURN_RATE: AtomicU32 = AtomicU32::new(0);
static LAST_FORWARD: Mutex<Option<(Instant, [f32; 3])>> = Mutex::new(None);

fn norm(v: [f32; 3]) -> Option<[f32; 3]> {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (l > 1e-4).then(|| [v[0] / l, v[1] / l, v[2] / l])
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// At each frame setup, on the title's frame `f` before the headset pose goes on: logs it (if
/// asked), measures its turning (vignette, snap turn), and takes the head bob out (if on).
/// Returns the extra yaw (radians, + left, about world up) the view takes: the snap turn's hold.
pub fn title_frame(f: &mut [f32; 16]) -> f32 {
    let now = Instant::now();
    let n = FRAMES.fetch_add(1, Relaxed);
    let fw = [f[4], f[5], f[6]];
    static LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *LOG.get_or_init(|| flag("VICTORY_VR_BOB_LOG", false)) {
        static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let t = now.duration_since(*T0.get_or_init(|| now)).as_secs_f64();
        tracing::info!(
            "bob: t={t:.4} p={:.4},{:.4},{:.4} f={:.4},{:.4},{:.4} r={:.4},{:.4},{:.4}",
            f[12], f[13], f[14], f[4], f[5], f[6], f[0], f[1], f[2]
        );
    }
    // Turn rate (vignette).
    {
        let mut last = LAST_FORWARD.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((t, prev)) = *last {
            let dt = now.duration_since(t).as_secs_f32().max(1e-3);
            let dot = (prev[0] * fw[0] + prev[1] * fw[1] + prev[2] * fw[2]).clamp(-1.0, 1.0);
            let rate = dot.acos().to_degrees() / dt;
            let rate = if rate > 720.0 { 0.0 } else { rate }; // a cut
            let old = f32::from_bits(TURN_RATE.load(Relaxed));
            let a = 1.0 - (-dt / 0.1).exp();
            TURN_RATE.store((old + a * (rate - old)).to_bits(), Relaxed);
        }
        *last = Some((now, fw));
    }
    let extra = snap_frame(fw);
    if levelled()
        && let Some(h) = norm([fw[0], fw[1], 0.0])
        && let Some(r) = norm(cross(h, [0.0, 0.0, 1.0]))
    {
        f[4..7].copy_from_slice(&h);
        f[0..3].copy_from_slice(&r);
        f[8..11].copy_from_slice(&[0.0, 0.0, 1.0]);
    }
    if !no_bob() {
        BOB.lock().unwrap_or_else(|e| e.into_inner()).at = None;
        return extra;
    }
    // Roll: right = forward x up(world), up = right x forward (the forward as it is now: levelled or not).
    let fw = [f[4], f[5], f[6]];
    if fw[2].abs() < 0.98
        && let (Some(fwn), Some(r)) = (norm(fw), norm(cross(fw, [0.0, 0.0, 1.0])))
    {
        let u = cross(r, fwn);
        f[0..3].copy_from_slice(&r);
        f[8..11].copy_from_slice(&u);
    }
    // Position.
    let p = [f[12], f[13], f[14]];
    let mut b = BOB.lock().unwrap_or_else(|e| e.into_inner());
    let dt = b.at.map(|t| now.duration_since(t).as_secs_f32());
    b.at = Some(now);
    let far = (0..3).map(|i| (p[i] - b.level[i]).powi(2)).sum::<f32>().sqrt() > 1.0;
    let Some(dt) = dt.filter(|&dt| dt > 0.0 && dt < 0.25 && !far) else {
        (b.level, b.trend) = (p, [0.0; 3]);
        return extra;
    };
    static TAUS: std::sync::OnceLock<([f32; 3], f32, f32)> = std::sync::OnceLock::new();
    let (tau, tau_trend, max) = *TAUS.get_or_init(|| {
        let xy = env_f32("VICTORY_VR_BOB_TAU_XY", 0.06);
        ([xy, xy, env_f32("VICTORY_VR_BOB_TAU_Z", 0.18)], env_f32("VICTORY_VR_BOB_TAU_TREND", 0.35), env_f32("VICTORY_VR_BOB_MAX", 0.15))
    });
    let mut out = p;
    for i in 0..3 {
        let pred = b.level[i] + b.trend[i] * dt;
        let a = 1.0 - (-dt / tau[i].max(1e-3)).exp();
        let level = pred + a * (p[i] - pred);
        let at = 1.0 - (-dt / tau_trend.max(1e-3)).exp();
        b.trend[i] += at * ((level - b.level[i]) / dt - b.trend[i]);
        b.level[i] = level.clamp(p[i] - max, p[i] + max);
        out[i] = b.level[i];
    }
    if n % 600 == 0 {
        tracing::debug!(dz = out[2] - p[2], "VR: head-bob filter");
    }
    f[12..15].copy_from_slice(&out);
    extra
}

/// Session 32: whether the title camera's own pitch is taken out of the view now. `VICTORY_VR_LEVEL`: unset/`foot`
/// (default) = on foot only (the title's first-person camera pitches with Jason's head in its animations: vaults,
/// climbs, falls; in a vehicle the view keeps the car's pitch on slopes), `1` always, `0` never (sessions 26-31).
pub fn levelled() -> bool {
    // s33 `ui`: the setting's choice (0 on foot, 1 always, 2 off; the menu's Comfort page).
    match super::settings::choice(super::settings::LEVEL) {
        0 => !super::play::in_vehicle() && !super::play::theatre(),
        1 => true,
        _ => false,
    }
}

/// Session 32: a snap turn is being held (the title turns, the view waits).
pub fn snapping_now() -> bool {
    snapping()
}

/// The vignette's amount now (0..1): `VICTORY_VR_VIGNETTE` times how fast the title's camera turns
/// (none below 30 deg/s, full at 150), and none during a snap turn's hold.
pub fn vignette() -> f32 {
    let s = super::settings::num(super::settings::VIGNETTE);
    if s == 0.0 || snapping() {
        return 0.0;
    }
    let rate = f32::from_bits(TURN_RATE.load(Relaxed));
    s * ((rate - 30.0) / 120.0).clamp(0.0, 1.0)
}

// ------------------------------------------------------------------------------------------------
// Snap turn.

struct Snap {
    /// +1 right, -1 left, 0 idle.
    dir: f32,
    since: Option<Instant>,
    start: Option<[f32; 3]>,
    /// The stick went back to the middle since the last flick.
    armed: bool,
    /// The view's held yaw against the title's (radians, + left).
    hold: f32,
}

static SNAP: Mutex<Snap> = Mutex::new(Snap { dir: 0.0, since: None, start: None, armed: true, hold: 0.0 });

fn snap_degrees() -> f32 {
    // s33 `ui`: live (0 = smooth turning).
    super::settings::num(super::settings::SNAP)
}

fn snapping() -> bool {
    SNAP.lock().unwrap_or_else(|e| e.into_inner()).dir != 0.0
}

/// At the frame setup: the title's forward now; returns the yaw the view holds back by.
fn snap_frame(fw: [f32; 3]) -> f32 {
    let mut s = SNAP.lock().unwrap_or_else(|e| e.into_inner());
    if s.dir == 0.0 {
        return 0.0;
    }
    let yaw = fw[1].atan2(fw[0]);
    let start = *s.start.get_or_insert(fw);
    let yaw0 = start[1].atan2(start[0]);
    let wrap = |a: f32| (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
    // Turned to the right (yaw about +z decreases), in the asked direction.
    let turned = -wrap(yaw - yaw0) * s.dir;
    let target = snap_degrees().to_radians();
    let late = s.since.is_some_and(|t| t.elapsed().as_secs_f32() > 0.6);
    if turned >= target - 2f32.to_radians() || late {
        tracing::info!(turned_deg = turned.to_degrees(), late, "VR: snap turn done");
        s.dir = 0.0;
        s.start = None;
        s.hold = 0.0;
        return 0.0;
    }
    // Hold the view at the start: undo what the title turned (about world up, + left).
    s.hold = -wrap(yaw - yaw0);
    s.hold
}

fn snap_test() -> Option<f32> {
    static T: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("VICTORY_VR_SNAP_TEST").ok().and_then(|v| v.parse().ok()))
}

/// A test drives the pad without controllers (`VICTORY_VR_SNAP_TEST`): publish it anyway.
pub fn testing() -> bool {
    snap_test().is_some()
}

/// The controllers' pad before the title sees it: snap turn (flick -> the stick held over until
/// the title turned), walk where you look, recentre on both stick clicks held.
pub fn pad(left: &mut [f32; 2], right: &mut [f32; 2], sticks_clicked: bool) {
    // Recentre: both stick clicks held 1 s.
    {
        static HELD: Mutex<Option<Instant>> = Mutex::new(None);
        let mut h = HELD.lock().unwrap_or_else(|e| e.into_inner());
        match (*h, sticks_clicked) {
            (None, true) => *h = Some(Instant::now()),
            (Some(t), true) if t.elapsed().as_secs_f32() > 1.0 => {
                recentre();
                *h = Some(Instant::now() + std::time::Duration::from_secs(3600));
            }
            (_, false) => *h = None,
            _ => {}
        }
    }
    static STICK_PITCH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // Session 28: off by default (the head pitches the view; the stick's up/down are buttons, `play::stick_buttons`).
    if !*STICK_PITCH.get_or_init(|| flag("VICTORY_VR_STICK_PITCH", false)) && !super::play::wheel_held() && !super::play::pick_hold() {
        right[1] = 0.0;
    }
    // Session 38: the walking direction is a live setting (menu Comfort): 0 the game's camera, 1 where you look, 2 where
    // the left hand points (Alyx's "hand-oriented"); on foot only (in a vehicle the stick's x steers).
    let yaw = match super::settings::choice(super::settings::MOVE) {
        1 => Some(f32::from_bits(HEAD_YAW.load(Relaxed))),
        2 => hand_yaw().or_else(|| Some(f32::from_bits(HEAD_YAW.load(Relaxed)))),
        _ => None,
    };
    if let Some(yaw) = yaw.filter(|_| !super::play::in_vehicle()) {
        let (s, c) = yaw.sin_cos();
        let [x, y] = *left;
        *left = [x * c - y * s, x * s + y * c];
        if x.hypot(y) > 0.2 {
            static LOGGED: Mutex<Option<Instant>> = Mutex::new(None);
            let mut l = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
            if l.is_none_or(|t| t.elapsed().as_secs_f32() >= 2.0) {
                *l = Some(Instant::now());
                tracing::info!(mode = super::settings::choice(super::settings::MOVE), yaw_deg = yaw.to_degrees(), stick = ?[x, y], turned = ?*left, "VR: walking direction (+ yaw = left)");
            }
        }
    }
    if snap_degrees() > 0.0 {
        let mut s = SNAP.lock().unwrap_or_else(|e| e.into_inner());
        let mut x = right[0];
        // `VICTORY_VR_SNAP_TEST=<s>` (checks without controllers): a flick to the right every <s> seconds.
        if let Some(every) = snap_test() {
            static LAST: Mutex<Option<Instant>> = Mutex::new(None);
            let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
            if last.is_none_or(|t| t.elapsed().as_secs_f32() >= every) {
                *last = Some(Instant::now());
                x = 1.0;
            }
        }
        if x.abs() < 0.3 {
            s.armed = true;
        }
        if s.dir == 0.0 && s.armed && x.abs() > 0.7 {
            s.dir = x.signum();
            s.since = Some(Instant::now());
            s.start = None;
            s.armed = false;
        }
        right[0] = s.dir;
    }
}
