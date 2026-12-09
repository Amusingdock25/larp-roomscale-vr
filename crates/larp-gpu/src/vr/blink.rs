//! Session 32 (gta6 workspace, docs/vr-mod.md "Session 32"): comfort blink. The title's first-person camera follows
//! Jason's head through its own animations (getting in and out of vehicles, vaulting and climbing, falls, ragdoll):
//! motion you did not ask for, which in a headset is the main cause of nausea. Every VR port of a big third-person game
//! does the same here (GTA5 / RDR2 VR mods: fade on ragdoll and on scripted moves). Plain Rust, no D3D12.
//!
//! Each frame setup hands in the title's own camera frame (`observe`, before the head pose goes on); the controllers'
//! sticks as the title gets them come from the XR thread (`set_sticks`). On foot, outside the theatre and while the aim
//! loop does not hold the view:
//! - the camera turning faster than `VICTORY_VR_BLINK_YAW` deg/s (default 110) with the right stick at rest (no turn
//!   asked for), or pitching faster than `VICTORY_VR_BLINK_PITCH` (90; only while the horizon is not levelled),
//! - the camera moving sideways faster than `VICTORY_VR_BLINK_SPEED` m/s (3.2) with the left stick at rest, or than 9 m/s
//!   at all (sprint is ~7), or up/down faster than 7 m/s (a fall of ~2.5 m; a jump stays under it),
//! and in or out of a vehicle (the seat changes; a Y press arms lower thresholds for 6 s, see `observe`): the view
//! closes to black through a tunnel (`fade`, ~0.12 s), stays closed until the motion has been calm for 0.4 s (and
//! `VICTORY_VR_BLINK_SEAT_S` = 0.9 s after a seat change; at most 4 s, 7 s while a Y press or seat change is covered), then opens (~0.35 s). `VICTORY_VR_BLINK=0` turns it off; `VICTORY_VR_BLINK_LOG=1`
//! logs the measured rates every frame (`blink:` lines) for tuning.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Instant;

fn env_f32(name: &str, default: f32) -> f32 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

pub(crate) fn on() -> bool {
    // s33 `ui`: a live setting (settings.rs; the menu's Comfort page).
    super::settings::flag(super::settings::BLINK)
}

struct Params {
    yaw: f32,
    pitch: f32,
    speed: f32,
    seat_hold: f32,
}

fn params() -> &'static Params {
    static P: std::sync::OnceLock<Params> = std::sync::OnceLock::new();
    P.get_or_init(|| Params {
        yaw: env_f32("VICTORY_VR_BLINK_YAW", 110.0),
        pitch: env_f32("VICTORY_VR_BLINK_PITCH", 90.0),
        speed: env_f32("VICTORY_VR_BLINK_SPEED", 3.2),
        seat_hold: env_f32("VICTORY_VR_BLINK_SEAT_S", 0.9),
    })
}

/// The sticks as the title gets them (left x, left y, right x), f32 bits; the buttons.
static STICKS: [AtomicU32; 4] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];

pub(crate) fn set_sticks(lx: f32, ly: f32, rx: f32, buttons: u32) {
    for (a, v) in STICKS.iter().zip([lx.to_bits(), ly.to_bits(), rx.to_bits(), buttons]) {
        a.store(v, Relaxed);
    }
}

fn stick(i: usize) -> f32 {
    f32::from_bits(STICKS[i].load(Relaxed))
}

struct State {
    last: Option<(Instant, [f32; 3], f32, f32)>,
    /// Smoothed rates: yaw deg/s, pitch deg/s, horizontal speed m/s, vertical speed m/s.
    rates: [f32; 4],
    vehicle: Option<bool>,
    /// Y (interact: get in/out) pressed: a vehicle transition is expected until then.
    expect_until: Option<Instant>,
    y_was: bool,
    /// Closed at least until this instant (a seat change).
    hold_until: Option<Instant>,
    closed_since: Option<Instant>,
    /// The last frame whose motion was not calm.
    active_at: Option<Instant>,
    /// Closed too long (a moving platform?): no new blink until the motion is calm again.
    suppressed: bool,
    fade: f32,
    at: Option<Instant>,
    count: u32,
    /// No new blink until then (the camera cuts back from a cinematic camera / the theatre).
    quiet_until: Option<Instant>,
}

static STATE: Mutex<State> = Mutex::new(State {
    last: None,
    rates: [0.0; 4],
    vehicle: None,
    expect_until: None,
    y_was: false,
    hold_until: None,
    closed_since: None,
    active_at: None,
    suppressed: false,
    fade: 0.0,
    at: None,
    count: 0,
    quiet_until: None,
});

static FADE: AtomicU32 = AtomicU32::new(0);

/// The fade now (0 open .. 1 closed), for the eye shader.
pub(crate) fn fade() -> f32 {
    // Session 32 (run `car32`: a blink that closed 0.03 s before the idle cinematic camera took over stayed black for
    // the whole cinematic): the fade counts only while `observe` keeps running; 0.3 s without it = open.
    let fresh = OBSERVED.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|t| t.elapsed().as_secs_f32() < 0.3);
    if fresh { f32::from_bits(FADE.load(Relaxed)) } else { 0.0 }
}

/// The title camera's smoothed horizontal speed (m/s; 0 with the blink off): the hotwire gesture wants a stopped car.
pub(crate) fn speed() -> f32 {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).rates[2]
}

/// When `observe` last ran.
static OBSERVED: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

fn wrap(a: f32) -> f32 {
    (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

/// At each frame setup: the title's own camera frame (rows right, forward, up, position; z up).
///
/// Measured (s32 run `e1`, the motorway save's car): getting in (Y, then 4.2 s to the seat change) the camera turns in
/// bursts of 55-140 deg/s and pitches 30-60 deg/s at 1-2 m/s; getting out the motion starts 1.2 s before the seat
/// change (yaw ~95 deg/s, 2.7 m/s) and goes on ~1 s after it. So: a Y press arms a 6 s window in which lower thresholds
/// apply (in a vehicle too), and once closed the view stays closed until the motion has been calm for 0.4 s and at
/// least `VICTORY_VR_BLINK_SEAT_S` after a seat change (no flicker between bursts).
pub(crate) fn observe(f: &[f32; 16]) {
    if !on() {
        return;
    }
    let now = Instant::now();
    let p = params();
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let pos = [f[12], f[13], f[14]];
    let yaw = f[5].atan2(f[4]);
    let pitch = f[6].clamp(-1.0, 1.0).asin();
    let vehicle = super::play::in_vehicle();
    let theatre = super::play::theatre() || super::play::cinematic();
    let y_down = STICKS[3].load(Relaxed) & super::xr::BUTTON_Y != 0;
    if y_down && !s.y_was {
        s.expect_until = Some(now + std::time::Duration::from_secs(6));
    }
    s.y_was = y_down;
    let expecting = s.expect_until.is_some_and(|t| now < t);
    let mut why: Option<&'static str> = None;
    if let Some(was) = s.vehicle.replace(vehicle)
        && was != vehicle
    {
        why = Some(if vehicle { "got in a vehicle" } else { "got out of a vehicle" });
        s.hold_until = Some(now + std::time::Duration::from_secs_f32(p.seat_hold));
        s.expect_until = None;
    }
    if let Some((t, p0, y0, pi0)) = s.last {
        let dt = now.duration_since(t).as_secs_f32();
        let jump = (0..3).map(|i| (pos[i] - p0[i]).powi(2)).sum::<f32>().sqrt();
        if dt > 1e-4 && dt < 0.25 && jump < 2.0 {
            let h = (pos[0] - p0[0]).hypot(pos[1] - p0[1]);
            let raw = [wrap(yaw - y0).abs().to_degrees() / dt, (pitch - pi0).abs().to_degrees() / dt, h / dt, (pos[2] - p0[2]).abs() / dt];
            let a = 1.0 - (-dt / 0.06).exp();
            for i in 0..4 {
                s.rates[i] += a * (raw[i] - s.rates[i]);
            }
        } else {
            s.rates = [0.0; 4];
        }
    }
    s.last = Some((now, pos, yaw, pitch));
    let held = super::play::view_hold().is_some();
    let level = super::comfort::levelled();
    let snapping = super::comfort::snapping_now();
    let [yr, pr, sp, vz] = s.rates;
    let right_rest = stick(2).abs() < 0.15 && !snapping;
    let left_rest = stick(0).hypot(stick(1)) < 0.15;
    // Thresholds: (yaw, pitch, speed with the stick at rest); a Y press makes them low (and applies in a vehicle).
    let (ty, tp, ts) = if expecting { (40.0, 40.0, 0.5) } else { (p.yaw, p.pitch, p.speed) };
    // Not while the world loads (streaming moves the camera in jumps; the game state is not known yet), nor for 0.5 s
    // after a cinematic camera (s32 `j1`: the cut back to first person measured as 4 m/s).
    if theatre {
        s.quiet_until = Some(now + std::time::Duration::from_millis(500));
        // The theatre's screen in its dark room is calm itself: a blink closed just before it opens now (`car32`).
        if s.closed_since.take().is_some() {
            tracing::info!("VR: comfort blink open (theatre: cinematic camera, menu or loading)");
        }
        s.hold_until = None;
    }
    // s32 `r-aimwalk`: letting go of the aim, the title's camera swings back from where the aim loop steered it (280
    // deg/s) while the eyes showed the held view: no blink for 0.6 s after the view hold either.
    if held {
        s.quiet_until = Some(now + std::time::Duration::from_millis(600));
    }
    // Nor in the first 1.5 s of play (every run: the cut to the save's idle cinematic camera ~1 s after the game state
    // is known measured as 4 m/s, a 0.05 s blink the theatre then opened: a flicker at the world's first frames).
    if super::play::armed().is_none() {
        s.quiet_until = Some(now + std::time::Duration::from_millis(1500));
    }
    let quiet = s.quiet_until.is_some_and(|t| now < t);
    let watch = !theatre && !held && !quiet && (!vehicle || expecting) && super::play::armed().is_some();
    let over = |k: f32| -> bool {
        (right_rest && yr > ty * k)
            || (!level && pr > tp * k)
            || (!vehicle && ((left_rest && sp > ts * k) || sp > 9.0 * k || vz > 7.0 * k))
    };
    if watch && over(1.0) && !s.suppressed {
        why = why.or(Some(if yr > ty * 1.0 { "the camera turned by itself" } else if sp > ts { "the camera moved by itself" } else { "the camera pitched by itself" }));
    }
    let closed_before = s.closed_since.is_some();
    if watch && over(0.5) {
        s.active_at = Some(now);
    } else if !watch || !over(0.5) {
        s.suppressed = s.suppressed && s.active_at.is_some_and(|t| now.duration_since(t).as_secs_f32() < 0.4);
    }
    if why.is_some() && !closed_before {
        s.closed_since = Some(now);
        s.active_at = Some(now);
        s.count += 1;
        if s.count <= 60 || s.count.is_power_of_two() {
            tracing::info!(why, n = s.count, rates = ?s.rates, expecting, "VR: comfort blink");
        }
    }
    if let Some(since) = s.closed_since {
        let calm = s.active_at.is_none_or(|t| now.duration_since(t).as_secs_f32() > 0.4);
        let held_open = s.hold_until.is_some_and(|t| now < t);
        let limit = if expecting || s.hold_until.is_some() { 7.0 } else { 4.0 };
        let too_long = now.duration_since(since).as_secs_f32() > limit && !held_open;
        if too_long {
            // Something keeps moving the camera (a moving platform, a long fall): open, no blink until calm.
            s.suppressed = true;
            tracing::info!(rates = ?s.rates, "VR: comfort blink open after 4-7 s (suppressed until the motion is calm)");
        }
        if (calm && !held_open) || too_long {
            s.closed_since = None;
            s.hold_until = None;
        }
    }
    let closed = s.closed_since.is_some();
    static LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *LOG.get_or_init(|| std::env::var("VICTORY_VR_BLINK_LOG").is_ok_and(|v| v == "1")) {
        tracing::info!(
            "blink: yaw_rate={:.0} pitch_rate={:.0} speed={:.2} vz={:.2} lstick={:.2} rx={:.2} vehicle={vehicle} held={held} expecting={expecting} closed={closed} fade={:.2}",
            yr, pr, sp, vz, stick(0).hypot(stick(1)), stick(2), s.fade
        );
    }
    // The fade itself (advanced here, once a frame; the generated pictures between frames reuse it).
    *OBSERVED.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
    let dt = s.at.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.1));
    s.at = Some(now);
    s.fade = if closed { (s.fade + dt / 0.12).min(1.0) } else { (s.fade - dt / 0.35).max(0.0) };
    FADE.store(s.fade.to_bits(), Relaxed);
}
