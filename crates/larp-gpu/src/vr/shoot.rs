//! Session 33 (shoot track; docs/s33/shoot.md): what a shot feels like in VR. Plain Rust, called from `play.rs`:
//!
//! - **Shots** are seen two ways: a press of the right trigger past the fire gate, and the title's own rumble
//!   (a rising edge of its high motor while a weapon is drawn: one per round, also for automatic fire). Both within
//!   60 ms count once. [`shot`] kicks the right arm (the title's arm, through `skel.rs` via [`recoil`]) and pulses
//!   the controller ([`super::xr::pulse`]).
//! - **Recoil** (`VICTORY_VR_RECOIL`, scale, default 1; 0 = off): the hand target kicks back (+z) and up (+y) a
//!   couple of centimetres and springs back (tau 90 ms). Visual only: the aim ray is the controller's.
//! - **Aim smoothing** (`VICTORY_VR_AIM_FILTER=cutoff,beta` Hz, default off; `12,4` = the tested setting): a 1-euro filter on the
//!   aim direction (the laser, the title's aim and the drawn gun all follow it). Jitter out at rest, quick sweeps
//!   nearly unfiltered; a two-handed hold uses half the cutoff (a rifle held by both hands is steadier).
//! - **Reload haptic**: a short pulse on the left controller when the reload gesture fires.

use std::sync::Mutex;
use std::time::{Duration, Instant};

fn env_f32(name: &str, default: f32) -> f32 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

/// `VICTORY_VR_RECOIL`: the kick's scale (default 1; 0 = no kick). The pistol's kick: 2 cm back, 1 cm up per round.
pub(crate) fn recoil_scale() -> f32 {
    // s33: live (settings.rs).
    super::settings::num(super::settings::RECOIL).clamp(0.0, 3.0)
}

/// `VICTORY_VR_SHOT_HAPTIC`: the amplitude (0..1) of the controller's pulse per shot (default 0.8; 0 = off).
fn shot_haptic() -> f32 {
    // s33: live (settings.rs).
    super::settings::num(super::settings::SHOT_HAPTIC).clamp(0.0, 1.0)
}

/// `VICTORY_VR_AIM_FILTER`: the 1-euro filter's (cutoff Hz at rest, beta) for the aim direction; default off (`0`):
/// the host simulation (docs/s33/shoot.md) gives 8 ms lag at a 60 deg/s sweep for `12,4` and no visible attenuation of a
/// 10 Hz wobble, so it is kept for testing only.
fn aim_filter() -> Option<(f32, f32)> {
    static F: std::sync::OnceLock<Option<(f32, f32)>> = std::sync::OnceLock::new();
    *F.get_or_init(|| {
        let s = std::env::var("VICTORY_VR_AIM_FILTER").unwrap_or_else(|_| "0".into());
        let s = s.trim();
        if s == "0" || s == "off" {
            return None;
        }
        let v: Vec<f32> = s.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        match v[..] {
            [c] => Some((c.max(0.1), 4.0)),
            [c, b] => Some((c.max(0.1), b.max(0.0))),
            _ => Some((12.0, 4.0)),
        }
    })
}

/// The title's high motor at or above this, after below it, is a round (0..65535).
const ROUND_LEVEL: u16 = 12_000;
/// A shot seen twice (the trigger and the title's rumble) counts once.
const DEDUPE: Duration = Duration::from_millis(60);
/// Recoil spring: time constant (s) and the kick per round (metres: back = +z, up = +y in LOCAL).
const TAU: f32 = 0.09;
/// Session 33: the kick per round, scaled by `VICTORY_VR_RECOIL` (3.5 cm back, 1.5 cm up, the muzzle up 5 deg).
const KICK_BACK: f32 = 0.035;
const KICK_UP: f32 = 0.015;
const KICK_PITCH: f32 = 5.0;

struct Kick {
    /// The kick now (metres, radians) as of `at`.
    back: f32,
    up: f32,
    pitch: f32,
    at: Option<Instant>,
    last_shot: Option<Instant>,
    /// Trigger state (pulled after the gate) and the title's last high motor, for the edges.
    trigger_down: bool,
    rumble_high: bool,
    shots: u32,
}

static KICK: Mutex<Kick> = Mutex::new(Kick {
    back: 0.0,
    up: 0.0,
    pitch: 0.0,
    at: None,
    last_shot: None,
    trigger_down: false,
    rumble_high: false,
    shots: 0,
});

fn decayed(k: &Kick, now: Instant) -> (f32, f32, f32) {
    let Some(at) = k.at else { return (0.0, 0.0, 0.0) };
    let f = (-now.duration_since(at).as_secs_f32() / TAU).exp();
    (k.back * f, k.up * f, k.pitch * f)
}

/// Each display slot from `play::update`: the trigger after the fire gate (`rt`, 0..1), whether a weapon is drawn on
/// foot (a shot counts), and the title's rumble (high motor) with when it was set.
pub(crate) fn detect(rt: f32, drawn_on_foot: bool, rumble_high: u16) {
    let now = Instant::now();
    let mut k = KICK.lock().unwrap_or_else(|e| e.into_inner());
    let pulled = rt > 0.35;
    let press = pulled && !k.trigger_down;
    k.trigger_down = pulled;
    let round = rumble_high >= ROUND_LEVEL && !k.rumble_high;
    k.rumble_high = rumble_high >= ROUND_LEVEL;
    if !drawn_on_foot {
        return;
    }
    // A round on the title's rumble needs the trigger held (a title's melee or vehicle rumble is not a shot).
    if press || (round && pulled) {
        drop(k);
        shot(now, if press { "trigger" } else { "rumble" });
    }
}

/// One shot: the kick, the controller's pulse, the log (rate-limited, the first 40).
fn shot(now: Instant, by: &str) {
    let mut k = KICK.lock().unwrap_or_else(|e| e.into_inner());
    if k.last_shot.is_some_and(|t| now.duration_since(t) < DEDUPE) {
        return;
    }
    k.last_shot = Some(now);
    let (b, u, p) = decayed(&k, now);
    let s = recoil_scale();
    // Capped at three rounds' kick (rapid fire does not fling the arm).
    k.back = (b + KICK_BACK * s).min(3.0 * KICK_BACK * s);
    k.up = (u + KICK_UP * s).min(3.0 * KICK_UP * s);
    k.pitch = (p + KICK_PITCH.to_radians() * s).min(3.0 * KICK_PITCH.to_radians() * s);
    k.at = Some(now);
    k.shots += 1;
    let n = k.shots;
    drop(k);
    let amp = shot_haptic();
    if amp > 0.0 {
        super::xr::pulse(1, amp, 30);
    }
    if n <= 40 {
        tracing::info!(shot = n, by, recoil_scale = recoil_scale(), "VR: shot (recoil kick, haptic pulse)");
    }
}

/// The right hand's kick now, LOCAL (x right, y up, -z forward): `[0, up, back]`, added to the hand's target
/// (`skel.rs`). Zero when no shot was seen for a while.
pub(crate) fn recoil() -> [f32; 3] {
    let k = KICK.lock().unwrap_or_else(|e| e.into_inner());
    let (b, u, _) = decayed(&k, Instant::now());
    [0.0, u, b]
}

/// The muzzle's rise now (session 33): a rotation about the model's x axis (right; forward is +y, so the barrel lifts),
/// as a quaternion (x, y, z, w) to put in front of the hand's orientation (`skel.rs`, right hand). Identity when no kick.
pub(crate) fn recoil_rot() -> [f32; 4] {
    let k = KICK.lock().unwrap_or_else(|e| e.into_inner());
    let (_, _, p) = decayed(&k, Instant::now());
    [(p * 0.5).sin(), 0.0, 0.0, (p * 0.5).cos()]
}

/// The left controller's pulse when the reload gesture fires (`play.rs`).
pub(crate) fn reload_haptic() {
    super::xr::pulse(0, 0.6, 60);
}

/// The 1-euro state for the aim direction.
struct Euro {
    x: [f32; 3],
    /// The filtered angular speed (rad/s).
    dx: f32,
    at: Option<Instant>,
}

static EURO: Mutex<Euro> = Mutex::new(Euro { x: [0.0; 3], dx: 0.0, at: None });

/// The aim direction (unit, LOCAL) after the 1-euro filter; `two_hand` halves the cutoff. Off: `raw` unchanged.
pub(crate) fn smooth_dir(raw: [f32; 3], two_hand: bool, now: Instant) -> [f32; 3] {
    let Some((min_cutoff, beta)) = aim_filter() else { return raw };
    let mut e = EURO.lock().unwrap_or_else(|e| e.into_inner());
    let Some(at) = e.at.replace(now) else {
        e.x = raw;
        return raw;
    };
    let dt = now.duration_since(at).as_secs_f32().clamp(1e-3, 0.1);
    let dot = (e.x[0] * raw[0] + e.x[1] * raw[1] + e.x[2] * raw[2]).clamp(-1.0, 1.0);
    let speed = dot.acos() / dt;
    let alpha = |cutoff: f32| {
        let tau = 1.0 / (std::f32::consts::TAU * cutoff);
        1.0 / (1.0 + tau / dt)
    };
    e.dx += alpha(1.0) * (speed - e.dx);
    let cutoff = min_cutoff * if two_hand { 0.5 } else { 1.0 } + beta * e.dx;
    let a = alpha(cutoff);
    let x = [0, 1, 2].map(|i| e.x[i] + a * (raw[i] - e.x[i]));
    let n = (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt();
    if n > 1e-6 {
        e.x = [x[0] / n, x[1] / n, x[2] / n];
    }
    e.x
}
