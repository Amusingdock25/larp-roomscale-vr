//! Playing in VR with the controllers (gta6 workspace, session 27; docs/vr-mod.md "Session 27"). Plain Rust,
//! no D3D12: the XR thread hands in the controllers' poses each display slot ([`update`]); the camera hooks
//! ([`super::cam`]) and the eye shader ([`super::eyes`]) read what is decided here.
//!
//! - **Pointer aim** (`VICTORY_VR_POINT_AIM`, default `ray`): while aiming (LT, or RT = hip fire, on foot with a
//!   weapon) the title's gameplay camera frame is set onto the right controller's ray (origin at the hand,
//!   `VICTORY_VR_AIM_FROM=head` = from the head), so the title aims and shoots where the controller points; the
//!   eyes keep showing the head's view (`cam.rs`). `stick` = the old joystick emulation (session 26's default,
//!   which turned the view without end while LT was held and the hand did not point where the head looked).
//! - **Two-handed aim** (`VICTORY_VR_TWO_HAND`, default on): the left hand held 12-75 cm ahead of the right hand,
//!   within 30 deg of its ray, aims along the line from the right hand to the left (a rifle's support hand).
//! - **Laser sight** (`VICTORY_VR_LASER`, default `aim` = while aiming; `always` = whenever armed on foot; `0`):
//!   a thin beam from the hand along the aim, ending in a dot where it meets the scene (the eye shader).
//! - **Reload by gesture** (`VICTORY_VR_RELOAD`, default `b`; `x`, `y`, `a`, `rb`, `0` off): the left hand brought
//!   up from below to the right hand (a magazine pushed in) taps the title's reload button.
//! - **Controls panel**: look at the back of your left wrist (as at a watch) and a panel with the controls
//!   appears above the hand; F1 pins it in front of you (F1 again hides it). `VICTORY_VR_HELP=0`: no wrist panel.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::xr::{Posef, VrPad, rotate};

fn env_flag(name: &str, default: bool) -> bool {
    std::env::var(name).map_or(default, |v| !matches!(v.trim(), "0" | "off" | "false"))
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}
fn scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn normalize(a: [f32; 3]) -> Option<[f32; 3]> {
    let l = len(a);
    (l > 1e-5).then(|| scale(a, 1.0 / l))
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

// ------------------------------------------------------------------------------------------------
// The game's state, from larp-hle at each input poll (`set_game_state`).

const IN_VEHICLE: u8 = 1;
const ARMED: u8 = 2;
const UNARMED: u8 = 4;
const CINEMATIC: u8 = 8;
static GAME: AtomicU8 = AtomicU8::new(0);
/// The merged pad's triggers (all pads and the controllers): LT, RT (f32 bits).
static TRIGGERS: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

/// Each input poll (larp-hle gameinput): where the player is, whether a weapon is in hand (`None` = not
/// known: menus, out of play), whether a cinematic camera shows, and the pad's triggers as the title gets them.
pub fn set_game_state(in_vehicle: bool, unarmed: Option<bool>, cinematic: bool, lt: f32, rt: f32) {
    let bits = u8::from(in_vehicle) * IN_VEHICLE
        | match unarmed {
            Some(false) => ARMED,
            Some(true) => UNARMED,
            None => 0,
        }
        | u8::from(cinematic) * CINEMATIC;
    let was = GAME.swap(bits, Relaxed);
    if was != bits {
        tracing::info!(in_vehicle, ?unarmed, cinematic, "VR: game state");
    }
    // Session 32: a weapon drawn (fists -> armed, on foot): the title's equip animation (the left hand brings a magazine
    // to the pistol, run `wf3`) gets the arms for `VICTORY_VR_RELOAD_ANIM_S`, as a reload does (`VICTORY_VR_EQUIP_ANIM=0`:
    // off).
    if was & UNARMED != 0 && bits & ARMED != 0 && !in_vehicle && env_flag("VICTORY_VR_EQUIP_ANIM", true) {
        *RELOAD_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
    TRIGGERS[0].store(lt.to_bits(), Relaxed);
    TRIGGERS[1].store(rt.to_bits(), Relaxed);
}

/// A weapon in hand: `Some(true)`, fists `Some(false)`, not known `None`.
pub(crate) fn armed() -> Option<bool> {
    let g = GAME.load(Relaxed);
    if g & ARMED != 0 {
        Some(true)
    } else if g & UNARMED != 0 {
        Some(false)
    } else {
        None
    }
}

pub(crate) fn in_vehicle() -> bool {
    GAME.load(Relaxed) & IN_VEHICLE != 0
}

/// A cinematic camera shows (cutscene, idle camera): Jason's arms are left to the title.
pub(crate) fn cinematic() -> bool {
    GAME.load(Relaxed) & CINEMATIC != 0
}

// ------------------------------------------------------------------------------------------------
// Aim.

/// `VICTORY_VR_POINT_AIM`: 0 off, 1 `stick` (the old joystick emulation, `xr.rs`), 2 `ray` (default).
pub(crate) fn point_aim_mode() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("VICTORY_VR_POINT_AIM").as_deref().map(str::trim) {
        Ok("0" | "off") => 0,
        Ok("stick") => 1,
        Ok("ray") => 2,
        _ => 3,
    })
}

/// Session 31: `VICTORY_VR_AIM_DIRECT` (default 1): in the aim loop, set the gameplay camera's own heading/pitch to the
/// laser's point each frame (`cam.rs` `direct_aim`: instant, no stick) whenever that camera checks out; else (or `0`)
/// the session 28 stick loop.
fn aim_direct_on() -> bool {
    static D: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *D.get_or_init(|| env_flag("VICTORY_VR_AIM_DIRECT", true))
}

static DIRECT_OK: AtomicBool = AtomicBool::new(false);
/// (heading, pitch) radians, world, the camera's own convention (heading = yaw - 90 deg).
static DIRECT: Mutex<Option<(f32, f32)>> = Mutex::new(None);

/// Session 33: the camera check's answer, with hysteresis: a "not usable" only counts after it has lasted
/// `VICTORY_VR_DIRECT_OFF_MS` (300), so a brief miss in the middle of an aim keeps the direct path (the stick loop is slow).
static DIRECT_BAD_SINCE: Mutex<Option<Instant>> = Mutex::new(None);

pub(crate) fn set_direct_ok(ok: bool) {
    let ok = {
        let mut bad = DIRECT_BAD_SINCE.lock().unwrap_or_else(|e| e.into_inner());
        if ok {
            *bad = None;
            true
        } else {
            let since = *bad.get_or_insert_with(Instant::now);
            let grace = env_f32("VICTORY_VR_DIRECT_OFF_MS", 300.0) as u64;
            // Still counts as usable (the last answer) until the grace is over.
            since.elapsed() < Duration::from_millis(grace)
        }
    };
    if DIRECT_OK.swap(ok, Relaxed) != ok {
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Relaxed) < 40 {
            tracing::info!(ok, "VR: direct aim: the gameplay camera's heading/pitch {}", if ok { "found" } else { "not usable (stick loop)" });
        }
    }
}

/// The heading/pitch to write into the gameplay camera for the next frame (`cam.rs`), while aiming directly.
pub(crate) fn direct_aim() -> Option<(f32, f32)> {
    *DIRECT.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Aim {
    at: Instant,
    /// The ray in LOCAL space (x right, y up, -z forward): origin at the right hand, unit direction.
    pub origin: [f32; 3],
    pub dir: [f32; 3],
    pub two_hand: bool,
    /// The gameplay frame is turned onto it (aiming now); else only the laser may use it.
    pub aiming: bool,
}

static AIM: Mutex<Option<Aim>> = Mutex::new(None);

fn fresh(a: &Option<Aim>) -> Option<Aim> {
    a.filter(|a| a.at.elapsed() < Duration::from_millis(150))
}

/// The aim ray now (LOCAL space), if the controllers gave one in the last 150 ms.
pub(crate) fn aim() -> Option<Aim> {
    fresh(&AIM.lock().unwrap_or_else(|e| e.into_inner()))
}

/// `VICTORY_VR_AIM_TEST=yaw,pitch` (degrees, yaw to the right): while the pad's LT is held (any pad, e.g. larp's
/// input script), the gameplay frame is turned that far from the title's own (checks without controllers).
pub(crate) fn aim_test() -> Option<(f32, f32)> {
    static T: std::sync::OnceLock<Option<(f32, f32)>> = std::sync::OnceLock::new();
    let t = (*T.get_or_init(|| {
        let v: Vec<f32> =
            std::env::var("VICTORY_VR_AIM_TEST").ok()?.split(',').filter_map(|s| s.trim().parse().ok()).collect();
        (v.len() == 2).then(|| (v[0].to_radians(), v[1].to_radians()))
    }))?;
    (f32::from_bits(TRIGGERS[0].load(Relaxed)) > 0.35).then(|| aim_sweep().unwrap_or(t))
}

/// Session 33 (fast-sweep test): `VICTORY_VR_AIM_SWEEP=period_s,yaw_deg,pitch_deg`: the test aim swings sinusoidally
/// about the `VICTORY_VR_AIM_TEST` point (the hand "sweeps" as fast as the period says). Checks only.
fn aim_sweep() -> Option<(f32, f32)> {
    static S: std::sync::OnceLock<Option<(f32, f32, f32)>> = std::sync::OnceLock::new();
    let (period, yaw, pitch) = (*S.get_or_init(|| {
        let v: Vec<f32> = std::env::var("VICTORY_VR_AIM_SWEEP").ok()?.split(',').filter_map(|s| s.trim().parse().ok()).collect();
        (v.len() == 3 && v[0] > 0.0).then(|| (v[0], v[1], v[2]))
    }))?;
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let t = T0.get_or_init(Instant::now).elapsed().as_secs_f32();
    let base = std::env::var("VICTORY_VR_AIM_TEST").ok().and_then(|v| {
        let v: Vec<f32> = v.split(',').filter_map(|s| s.trim().parse().ok()).collect();
        (v.len() == 2).then(|| (v[0], v[1]))
    }).unwrap_or((0.0, 0.0));
    let w = std::f32::consts::TAU * t / period;
    Some(((base.0 + yaw * w.sin()).to_radians(), (base.1 + pitch * w.cos()).to_radians()))
}

fn aim_from_hand() -> bool {
    static H: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *H.get_or_init(|| std::env::var("VICTORY_VR_AIM_FROM").map_or(true, |v| v.trim() != "head"))
}

/// The title's camera frame `f` (rows right, forward, up at floats 0, 4, 8; position at 12; z up), turned onto
/// the controller's aim while aiming: the frame the gameplay code should see. `None` = leave the title's.
pub(crate) fn aimed_frame(f: &[f32; 16]) -> Option<[f32; 16]> {
    let (r, fw, u) = ([f[0], f[1], f[2]], [f[4], f[5], f[6]], [f[8], f[9], f[10]]);
    // OpenXR vector (recentred) -> the game camera's axes.
    let g = |v: [f32; 3]| -> [f32; 3] { std::array::from_fn(|i| v[0] * r[i] + v[1] * u[i] - v[2] * fw[i]) };
    if point_aim_mode() != 2 {
        return None;
    }
    let (dir, at) = if let Some((yaw, pitch)) = aim_test() {
        let (sy, cy) = yaw.sin_cos();
        let (sp, cp) = pitch.sin_cos();
        // Yaw to the right, then pitch up, in OpenXR terms.
        (g([sy * cp, sp, -cy * cp]), [f[12], f[13], f[14]])
    } else {
        let a = aim().filter(|a| a.aiming && point_aim_mode() == 2)?;
        let (p, d) = super::comfort::recentred_ray(a.origin, a.dir)?;
        let at = if aim_from_hand() { add([f[12], f[13], f[14]], g(p)) } else { [f[12], f[13], f[14]] };
        (g(d), at)
    };
    let fw2 = normalize(dir)?;
    if fw2[2].abs() > 0.995 {
        return None;
    }
    let r2 = normalize(cross(fw2, [0.0, 0.0, 1.0]))?;
    let u2 = cross(r2, fw2);
    let mut out = *f;
    out[0..3].copy_from_slice(&r2);
    out[4..7].copy_from_slice(&fw2);
    out[8..11].copy_from_slice(&u2);
    out[12..15].copy_from_slice(&at);
    Some(out)
}

fn hip_fire() -> bool {
    static H: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *H.get_or_init(|| env_flag("VICTORY_VR_AIM_HIP", true))
}

fn two_hand_on() -> bool {
    // s33 `ui`: live (settings.rs).
    super::settings::flag(super::settings::TWO_HAND)
}

/// `VICTORY_VR_LASER`: 0 off, 1 while aiming (default), 2 whenever armed on foot, 3 `test`: always (checks
/// without a weapon).
fn laser_mode() -> u8 {
    // s33 `ui`: live (settings.rs; the choice's index is the mode: 0 off, 1 aiming, 2 always, 3 test).
    super::settings::choice(super::settings::LASER) as u8
}

/// Session 33: `VICTORY_VR_LASER_STYLE`: `beam` (default: a thin beam from the muzzle and the dot at the hit) or `dot`
/// (the dot only).
pub(crate) fn laser_dot_only() -> bool {
    // s33: live (settings.rs; choice 1 = dot only).
    super::settings::choice(super::settings::LASER_STYLE) == 1
}

/// `VICTORY_VR_RELOAD`: the pad button the reload gesture taps (default B), `None` = off.
fn reload_button() -> Option<u32> {
    static B: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *B.get_or_init(|| match std::env::var("VICTORY_VR_RELOAD").as_deref().map(str::trim).unwrap_or("b") {
        "0" | "off" => None,
        "a" => Some(super::xr::BUTTON_A),
        "x" => Some(super::xr::BUTTON_X),
        "y" => Some(super::xr::BUTTON_Y),
        "rb" => Some(super::xr::RIGHT_SHOULDER),
        _ => Some(super::xr::BUTTON_B),
    })
}

struct Gestures {
    /// When the left hand was last well below the right hand.
    left_low: Option<Instant>,
    reload_until: Option<Instant>,
    reload_next: Option<Instant>,
    /// The wrist panel: since when the gesture holds, and when it last held.
    wrist_since: Option<Instant>,
    wrist_last: Option<Instant>,
}

static GESTURES: Mutex<Gestures> =
    Mutex::new(Gestures { left_low: None, reload_until: None, reload_next: None, wrist_since: None, wrist_last: None });

/// Each display slot on the XR thread, after the controllers were read into `pad`: the head (centre of the eyes),
/// the grip poses and the right hand's aim pose, all in LOCAL space. Decides the aim, the laser, the reload gesture
/// (may add a button to `pad`) and the wrist panel. `wheel` = both grips held (the steering wheel).
pub(crate) fn update(pad: &mut VrPad, head: Option<Posef>, mut grips: [Option<Posef>; 2], right_aim: Option<Posef>) {
    let now = Instant::now();
    // Session 28: the right stick's up/down as LB/RB (weapon wheel, cover) and the steering wheel by hand.
    super::hands::set_fingers(pad.curl, [pad.left_trigger, pad.right_trigger], pad.index_touch, pad.thumb);
    stick_buttons(pad, right_aim, head);
    let wheel_hands = steer(pad, grips);
    // Session 33 (doors): a hand squeezing a car's door handle; after the steering (a hand on the wheel is not a handle).
    super::doorplay::update(pad, &mut grips, wheel_hands, head);
    // Session 31: drive-by: aiming needs the right hand off the wheel (the left may keep steering).
    let wheel = if driveby_on() { wheel_hands[1] } else { wheel_hands.iter().any(|&h| h) };
    let armed = armed();
    let vehicle = in_vehicle();
    // Session 32: draw/holster at the right hip (after the stick buttons: it drives the wheel the same way).
    holster(pad, head, grips[1], armed, vehicle);
    // The controllers' triggers, or the merged pad's (another pad, larp's input script in checks). Session 31: with
    // hysteresis (on past 0.35, off under 0.15): the user's Index log showed aiming flicking on/off every ~0.2 s.
    let (lt, rt) = {
        let mut h = TRIGGER_HELD.lock().unwrap_or_else(|e| e.into_inner());
        let v = [pad.left_trigger.max(f32::from_bits(TRIGGERS[0].load(Relaxed))), pad.right_trigger.max(f32::from_bits(TRIGGERS[1].load(Relaxed)))];
        for i in 0..2 {
            h[i] = if h[i] { v[i] > 0.15 } else { v[i] > 0.35 };
        }
        (h[0], h[1])
    };
    // Session 31: hip fire (RT without LT) keeps the aim on for `VICTORY_VR_HIP_HOLD_MS` (default 1500) after the last
    // shot, so the next shot finds the camera already on the laser (before, every shot started the loop from the body
    // frame and went out before the camera got there).
    let hip_now = rt && hip_fire() && !vehicle;
    let hip = {
        let mut last = HIP_LAST.lock().unwrap_or_else(|e| e.into_inner());
        if hip_now {
            *last = Some(now);
        }
        last.is_some_and(|t| now.duration_since(t) < Duration::from_millis(super::settings::num(super::settings::HIP_HOLD_MS) as u64))
    };
    // Aim: LT (drive-by too), or RT on foot (hip fire); with a weapon (or not known), not holding the wheel.
    let aiming = !wheel && armed != Some(false) && (lt || (hip && !vehicle));
    let aim = right_aim.map(|p| {
        let mut dir = rotate(p.orientation, [0.0, 0.0, -1.0]);
        let mut two_hand = false;
        if two_hand_on()
            && let Some(l) = grips[0]
        {
            let v = sub(l.position, p.position);
            let d = len(v);
            if (0.12..0.75).contains(&d) && dot(scale(v, 1.0 / d), dir) > 30f32.to_radians().cos() {
                dir = scale(v, 1.0 / d);
                two_hand = true;
            }
        }
        // Session 33: the 1-euro filter on the aim direction (`shoot.rs`): the laser, the title's aim and the gun follow it.
        let dir = super::shoot::smooth_dir(dir, two_hand, now);
        Aim { at: now, origin: p.position, dir, two_hand, aiming }
    });
    {
        let mut a = AIM.lock().unwrap_or_else(|e| e.into_inner());
        let was = a.is_some_and(|a| a.aiming);
        if aim.is_some_and(|a| a.aiming) != was || aim.is_some_and(|a| a.two_hand) != a.is_some_and(|a| a.two_hand) {
            static N: AtomicU32 = AtomicU32::new(0);
            if N.fetch_add(1, Relaxed) < 40 {
                tracing::info!(aiming = aim.is_some_and(|a| a.aiming), two_hand = aim.is_some_and(|a| a.two_hand), ?armed, vehicle, "VR: pointer aim");
            }
        }
        *a = aim;
    }
    if aim_loop_on() {
        // Not in vehicles: the held view would not turn with the car (drive-by aims with the title's own aim).
        // Session 31: not under a cinematic camera either (s30 `a1`: the loop began from the idle camera's 85 deg pitch).
        let loop_aim = aiming && (!vehicle || driveby_on()) && !cinematic_long() && !theatre();
        aim_loop(loop_aim, aim, pad.right_x);
        fire_gate(pad, loop_aim);
    }
    // Session 33: shots (the trigger past the gate, the title's rumble per round): recoil kick + pulse.
    super::shoot::detect(pad.right_trigger, armed == Some(true) && !vehicle, super::xr::rumble_high());
    let mut g = GESTURES.lock().unwrap_or_else(|e| e.into_inner());
    // Reload: the left hand from below (> 15 cm under the right grip in the last 0.8 s) to within 10 cm of it.
    if let (Some(_), Some(l), Some(r), Some(true), false) = (reload_button(), grips[0], grips[1], armed, vehicle) {
        let rel = sub(l.position, r.position);
        if rel[1] < -0.15 {
            g.left_low = Some(now);
        }
        let recent = g.left_low.is_some_and(|t| now.duration_since(t) < Duration::from_millis(800));
        if recent && len(rel) < 0.10 && g.reload_next.is_none_or(|t| now >= t) {
            g.reload_until = Some(now + Duration::from_millis(150));
            g.reload_next = Some(now + Duration::from_millis(1500));
            g.left_low = None;
            tracing::info!("VR: reload gesture");
            super::shoot::reload_haptic();
        }
    }
    if g.reload_until.is_some_and(|t| now < t)
        && let Some(bit) = reload_button()
    {
        pad.buttons |= bit;
    }
    // Session 31: a reload (B with a weapon, on foot): Jason's arms are left to the title's reload animation for a while.
    if armed == Some(true) && !vehicle && pad.buttons & super::xr::BUTTON_B != 0 {
        *RELOAD_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
    }
    // Wrist panel: the back of the left hand (grip +x points away from the left palm) turned to the face, the hand
    // within 55 cm of the head and not far below it, for 0.3 s.
    let wrist = match (head, grips[0]) {
        (Some(h), Some(l)) if help_wrist_on() => {
            let to_head = sub(h.position, l.position);
            let d = len(to_head);
            let back = rotate(l.orientation, [1.0, 0.0, 0.0]);
            d < 0.55 && d > 0.08 && to_head[1] < 0.45 && dot(back, scale(to_head, 1.0 / d)) > 0.55
        }
        _ => false,
    };
    if wrist {
        g.wrist_since.get_or_insert(now);
        g.wrist_last = Some(now);
    } else if g.wrist_last.is_none_or(|t| now.duration_since(t) > Duration::from_millis(300)) {
        g.wrist_since = None;
    }
    let shown = g.wrist_since.is_some_and(|t| now.duration_since(t) > Duration::from_millis(300));
    if WRIST_SHOWN.swap(shown, Relaxed) != shown && shown {
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Relaxed) < 20 {
            tracing::info!("VR: controls panel (wrist)");
        }
    }
    *GRIPS.lock().unwrap_or_else(|e| e.into_inner()) = Some((now, grips, head));
    // Session 38: the left hand's direction (walking where it points) and crouching by crouching.
    if let Some(l) = grips[0] {
        super::comfort::note_left_grip(l.orientation, l.position);
    }
    drop(g);
    super::crouch::update(pad, head);
    theatre_update(head);
    hud_update(head);
    auto_recentre(head.is_some());
}

/// Session 32: the wheel slot last picked by pointing (snapped to the wheel's 8 directions), unless it was the holster
/// slot (the fist): the holster gesture draws that weapon again.
static LAST_WEAPON: Mutex<Option<(f32, f32)>> = Mutex::new(None);

fn note_weapon_pick(x: f32, y: f32) {
    if x.hypot(y) < 0.5 {
        return;
    }
    let a = (y.atan2(x) / std::f32::consts::FRAC_PI_4).round() * std::f32::consts::FRAC_PI_4;
    let (sx, sy) = (a.cos(), a.sin());
    let away = holster_slot("VICTORY_VR_HOLSTER_AWAY", (1.0, 0.0));
    if (sx - away.0).hypot(sy - away.1) < 0.3 {
        return;
    }
    *LAST_WEAPON.lock().unwrap_or_else(|e| e.into_inner()) = Some((sx, sy));
    tracing::info!(slot = ?(sx, sy), "VR: holster: the weapon picked in the wheel is the one the hip draws now");
}

fn holster_slot(name: &str, default: (f32, f32)) -> (f32, f32) {
    std::env::var(name)
        .ok()
        .and_then(|v| {
            let v: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            (v.len() == 2).then(|| (v[0], v[1]))
        })
        .unwrap_or(default)
}

/// Session 32: holster gestures (`VICTORY_VR_HOLSTER`, default 1): squeezing the right grip with the right hand at the
/// right hip (more than `VICTORY_VR_HOLSTER_DROP` 0.40 m below the eyes, 8-45 cm to the right, from 30 cm behind to
/// 20 cm ahead of them, in the head's yaw frame) on foot draws the sidearm, and with a weapon out puts it away: the
/// title's weapon wheel is held 0.6 s with its stick on the slot (`VICTORY_VR_HOLSTER_DRAW`, else the weapon last
/// picked in the wheel, else "0,1" = up, the sidearms;
/// `VICTORY_VR_HOLSTER_AWAY` "1,0" = right, the fist; the picture frozen behind it like the wheel's), then let go: the title equips it with its own draw
/// animation (the arms are left to it, `EQUIP_ANIM`). Not while aiming, firing, in the wheel, in vehicles or the
/// theatre. A short buzz confirms. `VICTORY_VR_HOLSTER_TEST=<s>;<s>..` (checks): the gesture at these times.
fn holster(pad: &mut VrPad, head: Option<Posef>, grip: Option<Posef>, armed: Option<bool>, vehicle: bool) {
    struct H {
        held: bool,
        pick: Option<(Instant, (f32, f32))>,
        next_ok: Option<Instant>,
        test_i: usize,
    }
    static S: Mutex<H> = Mutex::new(H { held: false, pick: None, next_ok: None, test_i: 0 });
    if !super::settings::flag(super::settings::HOLSTER) {
        return;
    }
    let now = Instant::now();
    let mut s = S.lock().unwrap_or_else(|e| e.into_inner());
    // The wheel held `VICTORY_VR_HOLSTER_OPEN_MS` (0) alone, then with the stick on the slot for
    // `VICTORY_VR_HOLSTER_PICK_MS` (600), then let go (the title takes the slot ~0.5 s later). s32 `ho1`-`ho6` equipped
    // nothing: `comfort::pad` zeroed the stick's y (no stick pitch) unless the wheel counts as open (`wheel_held`);
    // `ho8`: 0.6 s, the weapon in hand 1.1 s after the gesture, away 1.1 s after the second.
    if let Some((from, (x, y))) = s.pick {
        let ms = now.duration_since(from).as_secs_f32() * 1000.0;
        let open = env_f32("VICTORY_VR_HOLSTER_OPEN_MS", 0.0);
        if ms < open + env_f32("VICTORY_VR_HOLSTER_PICK_MS", 600.0) && !vehicle {
            HOLSTER_PICK.store(true, Relaxed);
            pad.buttons |= super::xr::LEFT_SHOULDER;
            let (x, y) = if ms < open { (0.0, 0.0) } else { (x, y) };
            static D: AtomicU32 = AtomicU32::new(0);
            if D.fetch_add(1, Relaxed) % 20 == 0 && D.load(Relaxed) < 400 {
                tracing::debug!(ms, buttons = pad.buttons, x, y, "VR: holster pick");
            }
            if wheel_pick() == 2 {
                (pad.left_x, pad.left_y) = (x, y);
            } else {
                (pad.right_x, pad.right_y) = (x, y);
            }
            return;
        }
        s.pick = None;
        HOLSTER_PICK.store(false, Relaxed);
        wheel_shut();
    }
    let squeeze = pad.grab[1];
    let pressed = if s.held { squeeze > 0.4 } else { squeeze > 0.75 };
    let edge = pressed && !s.held;
    s.held = pressed;
    let test = std::env::var("VICTORY_VR_HOLSTER_TEST").ok().and_then(|v| {
        let times: Vec<f32> = v.split(';').filter_map(|t| t.trim().parse().ok()).collect();
        let due = times.get(s.test_i).is_some_and(|&t| super::since_start() >= t);
        due.then_some(())
    });
    if test.is_some() {
        s.test_i += 1;
    }
    let free = !vehicle
        && armed.is_some()
        && !theatre()
        && !cinematic()
        && !WHEEL_OPEN.load(Relaxed)
        && pad.left_trigger < 0.35
        && pad.right_trigger < 0.35
        && pad.buttons & super::xr::LEFT_SHOULDER == 0;
    if !free || s.next_ok.is_some_and(|t| now < t) || !(edge || test.is_some()) {
        return;
    }
    let at = match (head, grip) {
        (Some(h), Some(g)) => {
            let hr = rotate(h.orientation, [1.0, 0.0, 0.0]);
            let r = normalize([hr[0], 0.0, hr[2]]).unwrap_or([1.0, 0.0, 0.0]);
            let f = [r[2], 0.0, -r[0]];
            let d = sub(g.position, h.position);
            Some((-d[1], dot(d, r), dot(d, f)))
        }
        _ => None,
    };
    let at_hip = at.is_some_and(|(down, side, ahead)| {
        down > env_f32("VICTORY_VR_HOLSTER_DROP", 0.40) && (0.08..0.45).contains(&side) && (-0.30..0.20).contains(&ahead)
    });
    if !at_hip && test.is_none() {
        return;
    }
    let away = armed == Some(true);
    // Draw: `VICTORY_VR_HOLSTER_DRAW` if set, else the weapon last picked in the wheel, else the sidearms (up).
    let last = *LAST_WEAPON.lock().unwrap_or_else(|e| e.into_inner());
    let pick = if away {
        holster_slot("VICTORY_VR_HOLSTER_AWAY", (1.0, 0.0))
    } else {
        holster_slot("VICTORY_VR_HOLSTER_DRAW", last.unwrap_or((0.0, 1.0)))
    };
    s.pick = Some((now, pick));
    s.next_ok = Some(now + Duration::from_millis(1200));
    super::xr::pulse(1, 0.5, 30);
    static N: AtomicU32 = AtomicU32::new(0);
    if N.fetch_add(1, Relaxed) < 40 {
        tracing::info!(away, ?pick, hand_vs_eyes_m = ?at, test = test.is_some(), "VR: holster gesture (right hip)");
    }
}

/// Session 31 (`VICTORY_VR_AUTO_RECENTRE`, default 1): once, when play first shows (the game state known, no cinematic
/// camera, for 2 s), the yaw is recentred on where the head looks then. The first recentre happens at the headset's
/// first pose, usually before it is on the head (the user's s30 log: 65 deg off until F9). F9 still recentres.
fn auto_recentre(head: bool) {
    static DONE: AtomicBool = AtomicBool::new(false);
    static SINCE: Mutex<Option<Instant>> = Mutex::new(None);
    if DONE.load(Relaxed) || !env_flag("VICTORY_VR_AUTO_RECENTRE", true) {
        return;
    }
    let mut since = SINCE.lock().unwrap_or_else(|e| e.into_inner());
    if !head || armed().is_none() || cinematic() || theatre() {
        *since = None;
        return;
    }
    if since.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(2) {
        DONE.store(true, Relaxed);
        tracing::info!("VR: recentred once at the start of play (VICTORY_VR_AUTO_RECENTRE=0: off)");
        super::comfort::recentre();
    }
}

/// The laser in the space of a view at `view` (LOCAL): (origin, unit direction), x right, y up, -z forward.
pub(crate) fn laser(view: Posef) -> Option<([f32; 3], [f32; 3])> {
    let mode = laser_mode();
    if mode == 0 || point_aim_mode() < 2 {
        return None;
    }
    let a = aim()?;
    // The aim loop is off in vehicles (the title aims there): no laser that would not match.
    if aim_loop_on() && in_vehicle() && !driveby_on() && mode != 3 {
        return None;
    }
    let show = a.aiming || mode == 3 || (mode == 2 && armed() == Some(true) && !in_vehicle());
    if !show {
        return None;
    }
    let inv = [-view.orientation[0], -view.orientation[1], -view.orientation[2], view.orientation[3]];
    Some((rotate(inv, sub(laser_origin(&a), view.position)), rotate(inv, a.dir)))
}

// ------------------------------------------------------------------------------------------------
// The controls panel.

static WRIST_SHOWN: AtomicBool = AtomicBool::new(false);
/// F1: the panel pinned in front of the head.
static PINNED: AtomicBool = AtomicBool::new(false);
/// The last update's grips and head (LOCAL), with when.
static GRIPS: Mutex<Option<(Instant, [Option<Posef>; 2], Option<Posef>)>> = Mutex::new(None);

fn help_wrist_on() -> bool {
    super::settings::flag(super::settings::WRIST_HELP)
}

/// Session 33 `ui`: (F1 is the menu now; `VICTORY_VR_PANEL=1` pins the card in front for checks.)
pub fn toggle_panel() {
    let on = !PINNED.fetch_xor(true, Relaxed);
    tracing::info!(on, "VR: controls card pinned");
}

/// The panel in the space of a view at `view` (LOCAL), if shown: centre, half-width axis, half-height axis.
pub(crate) fn panel(view: Posef) -> Option<[[f32; 3]; 3]> {
    // `VICTORY_VR_PANEL=1`: pinned from the start (checks).
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| PINNED.store(env_flag("VICTORY_VR_PANEL", false), Relaxed));
    let inv = [-view.orientation[0], -view.orientation[1], -view.orientation[2], view.orientation[3]];
    let to_view = |p: [f32; 3]| rotate(inv, sub(p, view.position));
    if PINNED.load(Relaxed) {
        // Head-locked, 0.9 m ahead, a little low: 1.0 x 0.69 m (about 58 x 42 degrees).
        let (w, h) = (0.5f32, 0.5 * super::ui::ASPECT);
        return Some([[0.0, -0.04, -0.9], [w, 0.0, 0.0], [0.0, h, 0.0]]);
    }
    if !WRIST_SHOWN.load(Relaxed) {
        return None;
    }
    let (at, grips, head) = (*GRIPS.lock().unwrap_or_else(|e| e.into_inner()))?;
    if at.elapsed() > Duration::from_millis(250) {
        return None;
    }
    let (l, h) = (grips[0]?, head?);
    // Above the back of the left hand, facing the head: 0.36 x 0.24 m.
    let to_head = normalize(sub(h.position, l.position))?;
    let centre = add(add(l.position, scale(to_head, 0.04)), [0.0, 0.16, 0.0]);
    let facing = normalize(sub(h.position, centre))?;
    let right = normalize(cross([0.0, 1.0, 0.0], facing))?;
    let up = cross(facing, right);
    // Session 33 `ui`: the card's picture is the interface's (1280 x 800; `ui::ASPECT`).
    // s33 `ui` part 3: a watch-sized card (0.30 m wide on the wrist; the menu is 0.96 m at 1.3 m).
    let (w, hh) = (0.15f32, 0.15 * super::ui::ASPECT);
    let c = to_view(centre);
    let rv = rotate(inv, scale(right, w));
    let uv = rotate(inv, scale(up, hh));
    Some([c, rv, uv])
}



// ------------------------------------------------------------------------------------------------
// Session 28: the right stick's up/down as buttons (weapon wheel, cover), the weapon wheel picked by pointing, and the
// steering wheel turned with the hands.

/// `VICTORY_VR_STICK_BUTTONS` (default on): right stick down (held) = LB (the weapon / item wheel; pick a slot by
/// pointing the right controller, A switches the wheel's panel = RB), right stick up = RB (cover; in a vehicle the
/// title's RB action). Only in play (not in menus, where the stick's y goes to the title as it is).
fn stick_buttons_on() -> bool {
    static H: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *H.get_or_init(|| env_flag("VICTORY_VR_STICK_BUTTONS", true))
}

/// `VICTORY_VR_WHEEL_PICK` (`point` default: the right controller's direction against where it pointed when the wheel
/// opened picks the slot, on the right stick; `stick`: the title's own stick picking, `left`: pointing on the left stick).
fn wheel_pick() -> u8 {
    static M: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *M.get_or_init(|| match std::env::var("VICTORY_VR_WHEEL_PICK").as_deref().map(str::trim) {
        Ok("stick") => 0,
        Ok("left") => 2,
        _ => 1,
    })
}

struct StickButtons {
    wheel: bool,
    cover: bool,
    /// After the wheel closes: the last pick, sent 120 ms more (the title selects on LB's release).
    last_pick: Option<(Instant, f32, f32)>,
    /// The right controller's forward (LOCAL) when the wheel opened.
    wheel_from: Option<[f32; 3]>,
}
static STICK: Mutex<StickButtons> = Mutex::new(StickButtons { wheel: false, cover: false, last_pick: None, wheel_from: None });
static PICK_HOLD: AtomicBool = AtomicBool::new(false);

/// The pick is still being sent after the wheel closed (the right stick's y must reach the title).
pub(crate) fn pick_hold() -> bool {
    PICK_HOLD.load(Relaxed)
}
/// The weapon wheel is open (held by the right stick): the interface is drawn smaller (`hud_scale`).
static WHEEL_OPEN: AtomicBool = AtomicBool::new(false);

/// Session 32: the holster gesture holds the wheel (`holster`).
static HOLSTER_PICK: AtomicBool = AtomicBool::new(false);

/// When the wheel last closed (either way).
static WHEEL_SHUT: Mutex<Option<Instant>> = Mutex::new(None);

/// The wheel is open, or closed less than `VICTORY_VR_WHEEL_TAIL_MS` (700) ago: the title keeps its wheel and its
/// blur up ~0.5 s after the button is let go (s32 `ho7`: the weapon equipped 0.5 s after the release; the blur in a
/// capture 0.4 s after it), so the frozen picture stays that long too.
pub(crate) fn wheel_open() -> bool {
    WHEEL_OPEN.load(Relaxed)
        || HOLSTER_PICK.load(Relaxed)
        || WHEEL_SHUT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|t| t.elapsed().as_secs_f32() * 1000.0 < env_f32("VICTORY_VR_WHEEL_TAIL_MS", 700.0))
}

/// The wheel held now (no tail): the right stick's y goes to the wheel (`comfort::pad`).
pub(crate) fn wheel_held() -> bool {
    WHEEL_OPEN.load(Relaxed) || HOLSTER_PICK.load(Relaxed)
}

fn wheel_shut() {
    *WHEEL_SHUT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

/// The right stick's down/up as LB/RB, its y kept from the title; the wheel's slot picked by pointing.
fn stick_buttons(pad: &mut VrPad, right_aim: Option<Posef>, head: Option<Posef>) {
    use super::xr::{BUTTON_A, LEFT_SHOULDER, RIGHT_SHOULDER};
    let mut s = STICK.lock().unwrap_or_else(|e| e.into_inner());
    if !stick_buttons_on() || armed().is_none() {
        s.wheel = false;
        s.cover = false;
        s.wheel_from = None;
        WHEEL_OPEN.store(false, Relaxed);
        return;
    }
    let (x, y) = (pad.right_x, pad.right_y);
    let down = y < -0.6 && -y > 1.3 * x.abs();
    let up = y > 0.6 && y > 1.3 * x.abs();
    // Held until the stick comes back past 0.35 (a thumb resting on it does not flicker the wheel).
    s.wheel = if s.wheel { y < -0.35 } else { down };
    s.cover = if s.cover { y > 0.35 } else { up && !s.wheel };
    let fwd = right_aim.map(|p| rotate(p.orientation, [0.0, 0.0, -1.0]));
    if s.wheel {
        pad.buttons |= LEFT_SHOULDER;
        if s.wheel_from.is_none() {
            s.wheel_from = fwd;
            tracing::info!("VR: weapon wheel (right stick down)");
        }
        // A while the wheel is open: the wheel's other panel (the title's RB), not a jump.
        if pad.buttons & BUTTON_A != 0 {
            pad.buttons = (pad.buttons & !BUTTON_A) | RIGHT_SHOULDER;
        }
        pad.right_x = 0.0;
        pad.right_y = 0.0;
        if wheel_pick() != 0
            && let (Some(f0), Some(f), Some(h)) = (s.wheel_from, fwd, head)
        {
            // The pointing change in the head's yaw frame: right and up, as an angle each.
            let hr = rotate(h.orientation, [1.0, 0.0, 0.0]);
            let right = normalize([hr[0], 0.0, hr[2]]).unwrap_or([1.0, 0.0, 0.0]);
            let up = [0.0, 1.0, 0.0];
            let ang = |v: [f32; 3], axis: [f32; 3]| dot(v, axis).clamp(-1.0, 1.0).asin();
            let (dx, dy) = (ang(f, right) - ang(f0, right), ang(f, up) - ang(f0, up));
            let full = env_f32("VICTORY_VR_WHEEL_PICK_DEG", 14.0).to_radians();
            let mag = dx.hypot(dy);
            let (sx, sy) = if mag < 3f32.to_radians() {
                (0.0, 0.0)
            } else {
                let k = (mag / full).min(1.0) / mag;
                (dx * k, dy * k)
            };
            // `VICTORY_VR_PICK_TEST=x,y` (checks without controllers): the pick as a fixed stick.
            let (sx, sy) = std::env::var("VICTORY_VR_PICK_TEST")
                .ok()
                .and_then(|v| {
                    let v: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                    (v.len() == 2).then(|| (v[0], v[1]))
                })
                .unwrap_or((sx, sy));
            if wheel_pick() == 2 {
                (pad.left_x, pad.left_y) = (sx, sy);
            } else {
                (pad.right_x, pad.right_y) = (sx, sy);
            }
            s.last_pick = Some((Instant::now(), sx, sy));
        }
        PICK_HOLD.store(false, Relaxed);
    } else {
        s.wheel_from = None;
        if let Some((at, sx, sy)) = s.last_pick {
            // `VICTORY_VR_PICK_HOLD_MS` (default 0): the pick kept this long after LB's release. s28 t7 (120 ms): the
            // title selected fine but took the held stick as "look up" (+8.7 deg pitch) once the wheel was closed.
            if at.elapsed().as_secs_f32() * 1000.0 < env_f32("VICTORY_VR_PICK_HOLD_MS", 0.0) && wheel_pick() == 1 {
                (pad.right_x, pad.right_y) = (sx, sy);
                PICK_HOLD.store(true, Relaxed);
                if WHEEL_OPEN.swap(false, Relaxed) {
                    wheel_shut();
                }
                return;
            }
            note_weapon_pick(sx, sy);
            s.last_pick = None;
        }
        PICK_HOLD.store(false, Relaxed);
        if s.cover {
            pad.buttons |= RIGHT_SHOULDER;
        }
        // The stick's y is no look up/down; a push up/down does not turn either.
        if up || down || s.cover {
            pad.right_x = 0.0;
        }
        pad.right_y = 0.0;
    }
    if WHEEL_OPEN.swap(s.wheel, Relaxed) && !s.wheel {
        wheel_shut();
    }
}

fn env_f32(name: &str, default: f32) -> f32 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

/// `VICTORY_VR_HUD_SCALE` (session 28: default 0.85 in play, 1 in cinematic scenes, whose letterbox bars are in the
/// interface plane) and `VICTORY_VR_WHEEL_SCALE` (0.55: the weapon wheel fits in view without turning the head).
pub(crate) fn hud_scale() -> f32 {
    static WHEEL: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    let play = super::settings::num(super::settings::HUD_SCALE).clamp(0.2, 1.0);
    let wheel = *WHEEL.get_or_init(|| env_f32("VICTORY_VR_WHEEL_SCALE", 0.55).clamp(0.2, 1.0));
    // Smoothed so the interface does not jump: ~80 ms.
    static NOW: AtomicU32 = AtomicU32::new(0);
    static AT: Mutex<Option<Instant>> = Mutex::new(None);
    let target = if wheel_open() {
        wheel
    } else if GAME.load(Relaxed) & CINEMATIC != 0 || armed().is_none() {
        1.0
    } else {
        play
    };
    let mut at = AT.lock().unwrap_or_else(|e| e.into_inner());
    let dt = at.map_or(1.0, |t| t.elapsed().as_secs_f32());
    *at = Some(Instant::now());
    let was = f32::from_bits(NOW.load(Relaxed));
    let was = if was == 0.0 { target } else { was };
    let k = (dt / 0.08).min(1.0);
    let now = was + (target - was) * k;
    NOW.store(now.to_bits(), Relaxed);
    now
}

/// Session 32: the title's picture's height / width (eyes.rs sets it each picture; 9/16 until then).
static PICTURE_ASPECT: AtomicU32 = AtomicU32::new(0);

pub(crate) fn set_picture_aspect(a: f32) {
    PICTURE_ASPECT.store(a.to_bits(), Relaxed);
}

fn picture_aspect() -> f32 {
    let a = f32::from_bits(PICTURE_ASPECT.load(Relaxed));
    if a > 0.1 { a } else { 9.0 / 16.0 }
}

// ---- Session 32: the interface on a panel in the room that follows the head lazily ----
//
// The title draws its interface for a TV: minimap bottom-left, wanted level/ammo top-right, prompts bottom-right. The eye
// images cover the title's whole 16:9 picture at the headset's vertical FOV, ~136 deg wide, of which an Index shows ~104:
// sessions 28-31 shrank the interface to 85 % of that (`VICTORY_VR_HUD_SCALE`), which still put its corners ~65 deg out,
// past the lenses (the minimap and prompts were out of view or in the blurry edge). Now the interface is a flat panel
// `VICTORY_VR_HUD_DEPTH` (2.5 m) ahead, `VICTORY_VR_HUD_WIDTH_DEG` wide (62; the weapon wheel `_WHEEL_WIDTH_DEG` 48,
// menus and loading `_MENU_WIDTH_DEG` 80), that stays where it is while you look around within
// `VICTORY_VR_HUD_LAG_DEG` (14) of its centre and glides back in front once you look further (as menus in VR games do):
// the corners can be looked at. `VICTORY_VR_HUD=head` keeps it fixed in the view, `flat` = sessions 28-31.

fn hud_mode() -> u8 {
    // s33 `ui`: live (0 flat, 1 follows the head, 2 fixed in the room).
    super::settings::choice(super::settings::HUD) as u8
}

/// Session 32: how much the scene is dimmed now (0..1): `VICTORY_VR_WHEEL_DIM` (0.55) while the weapon wheel is open
/// (the title blurs the whole view then, with red/blue fringes: the user's recording 20-33-12 @ 2:31), eased ~0.15 s.
pub(crate) fn wheel_dim() -> f32 {
    static NOW: AtomicU32 = AtomicU32::new(0);
    static AT: Mutex<Option<Instant>> = Mutex::new(None);
    // 0.55 over the frozen picture; 0.3 over the live one (the title darkens it too).
    let dim = if super::eyes::wheel_freeze_on() { 0.55 } else { 0.3 };
    let target = if wheel_open() { env_f32("VICTORY_VR_WHEEL_DIM", dim).clamp(0.0, 0.95) } else { 0.0 };
    let mut at = AT.lock().unwrap_or_else(|e| e.into_inner());
    let dt = at.map_or(0.0, |t| t.elapsed().as_secs_f32());
    *at = Some(Instant::now());
    let was = f32::from_bits(NOW.load(Relaxed));
    let now = was + (target - was) * (dt / 0.15).min(1.0);
    NOW.store(now.to_bits(), Relaxed);
    now
}

/// Whether the interface goes on the panel (else sessions 28-31's flat plane, `hud_scale`).
pub(crate) fn hud_panel_on() -> bool {
    hud_mode() != 0
}

struct HudState {
    /// The panel's direction from the head (LOCAL, unit).
    dir: Option<[f32; 3]>,
    following: bool,
    width: f32,
    at: Option<Instant>,
}
static HUD: Mutex<HudState> = Mutex::new(HudState { dir: None, following: false, width: 0.0, at: None });
static HUD_HEAD: Mutex<Option<Posef>> = Mutex::new(None);

fn hud_update(head: Option<Posef>) {
    if !hud_panel_on() {
        return;
    }
    let Some(h) = head else { return };
    *HUD_HEAD.lock().unwrap_or_else(|e| e.into_inner()) = Some(h);
    let now = Instant::now();
    let mut s = HUD.lock().unwrap_or_else(|e| e.into_inner());
    let dt = s.at.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.1));
    s.at = Some(now);
    let want_w = if wheel_open() {
        env_f32("VICTORY_VR_WHEEL_WIDTH_DEG", 48.0)
    } else if GAME.load(Relaxed) & CINEMATIC != 0 || armed().is_none() {
        env_f32("VICTORY_VR_MENU_WIDTH_DEG", 80.0)
    } else {
        env_f32("VICTORY_VR_HUD_WIDTH_DEG", 62.0)
    }
    .clamp(20.0, 120.0);
    s.width = if s.width == 0.0 { want_w } else { s.width + (want_w - s.width) * (dt / 0.08).min(1.0) };
    let gaze = rotate(h.orientation, [0.0, 0.0, -1.0]);
    let Some(dir) = s.dir.filter(|_| hud_mode() == 1) else {
        s.dir = Some(gaze);
        return;
    };
    let ang = dot(dir, gaze).clamp(-1.0, 1.0).acos().to_degrees();
    let lag = env_f32("VICTORY_VR_HUD_LAG_DEG", 14.0);
    // The weapon wheel opens where you look (it is picked by pointing from there).
    if wheel_open() && !s.following && ang > 3.0 {
        s.following = true;
    }
    if ang > lag {
        s.following = true;
    } else if ang < 1.5 {
        s.following = false;
    }
    if s.following {
        let k = 1.0 - (-dt / 0.18).exp();
        s.dir = normalize(add(dir, scale(sub(gaze, dir), k)));
    }
}

/// The interface panel in the space of a view at `view` (LOCAL): centre, half-width axis, half-height axis (16:9).
pub(crate) fn hud_panel(view: Posef, aspect: f32) -> Option<[[f32; 3]; 3]> {
    if !hud_panel_on() {
        return None;
    }
    let (dir, width) = {
        let s = HUD.lock().unwrap_or_else(|e| e.into_inner());
        (s.dir?, s.width)
    };
    // Centred on the head that is shown (the panel turns with the head lazily, moves with it at once).
    let dist = env_f32("VICTORY_VR_HUD_DEPTH", 2.5).clamp(0.5, 20.0);
    let half_w = dist * (width.to_radians() * 0.5).tan();
    // The interface's own shape (height / width of the title's picture: 9/16, or 3/4 at 1920x1440).
    let half_h = half_w * aspect.clamp(0.2, 2.0);
    let right = normalize(cross(dir, [0.0, 1.0, 0.0])).unwrap_or([1.0, 0.0, 0.0]);
    let up = cross(right, dir);
    let centre = add(view.position, scale(dir, dist));
    let inv = [-view.orientation[0], -view.orientation[1], -view.orientation[2], view.orientation[3]];
    Some([rotate(inv, sub(centre, view.position)), rotate(inv, scale(right, half_w)), rotate(inv, scale(up, half_h))])
}

// ---- The steering wheel ----

/// `VICTORY_VR_WHEEL` (default 1): in a vehicle a steering wheel hangs in front of you (drawn); grab its rim with a hand
/// (Index: squeeze, or a closed hand on the rim) and turn it: the left stick's x. `0` = off.
fn wheel_on() -> bool {
    super::settings::flag(super::settings::WHEEL)
}

/// The wheel in LOCAL space: centre, the plane's right and up axes (unit), its normal (toward the driver), radius.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WheelGeom {
    pub centre: [f32; 3],
    pub u: [f32; 3],
    pub v: [f32; 3],
    pub n: [f32; 3],
    pub radius: f32,
    /// Turned (radians, + clockwise as the driver sees it = steering right).
    pub angle: f32,
    pub held: [bool; 2],
    /// Session 31: where each holding hand sits on the rim (radians clockwise from the top), turning with the wheel.
    pub hand_theta: [Option<f32>; 2],
}

struct Wheel {
    angle: f32,
    /// Per hand while it holds the rim: its angle on the wheel minus the wheel's angle at the grab.
    grip: [Option<f32>; 2],
    at: Option<Instant>,
}
static WHEEL: Mutex<Wheel> = Mutex::new(Wheel { angle: 0.0, grip: [None; 2], at: None });
static WHEEL_GEOM: Mutex<Option<WheelGeom>> = Mutex::new(None);

fn wheel_place() -> Option<([f32; 3], [f32; 3], [f32; 3], [f32; 3])> {
    let (yaw, at) = super::comfort::reference()?;
    // The body frame: forward = -z turned by the reference yaw (+ left).
    let (s, c) = yaw.sin_cos();
    let fwd = [-s, 0.0, -c];
    let right = [c, 0.0, -s];
    // `VICTORY_VR_WHEEL_AT=<forward>,<down>` (m from the head at recentre; default 0.42, 0.30), radius 0.19 m, the
    // face tilted 28 deg back (a car's wheel).
    static AT: std::sync::OnceLock<(f32, f32)> = std::sync::OnceLock::new();
    let (f, d) = *AT.get_or_init(|| {
        let v: Vec<f32> = std::env::var("VICTORY_VR_WHEEL_AT")
            .ok()
            .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
            .unwrap_or_default();
        match v[..] {
            [f, d, ..] => (f, d),
            _ => (0.42, 0.30),
        }
    });
    let centre = add(add(at, scale(fwd, f)), [0.0, -d, 0.0]);
    let tilt = 28f32.to_radians();
    // Normal toward the driver and up; the plane's up axis leans away.
    let n = normalize(add(scale(fwd, -tilt.cos()), [0.0, tilt.sin(), 0.0]))?;
    let v = normalize(cross(n, right))?;
    let v = if v[1] < 0.0 { scale(v, -1.0) } else { v };
    Some((centre, right, v, n))
}

/// Session 31: the wheel's parameters (`steer.rs`): `VICTORY_VR_WHEEL_GAIN` (the car's wheel turns this x yours,
/// default 1: Jason's hands stay on its rim; 0.7 = calmer, full lock at ~130 deg), `_WHEEL_DEAD` (0.7 deg),
/// `_WHEEL_CURVE` (1; > 1 finer near the centre), `_WHEEL_LOCK` (our wheel's stop, default the car's lock / gain + 10 %),
/// `_WHEEL_FILTER=<min cutoff Hz>,<beta>` (1.5, 0.6), `_WHEEL_CENTRE_S` (0.5: self-centring when let go).
fn steer_params() -> super::steer::Params {
    // s33 `ui`: the gain is live (the menu's Controls page); the other parameters are read once.
    static P: std::sync::OnceLock<(super::steer::Params, Option<f32>)> = std::sync::OnceLock::new();
    let (base, lock_env) = P.get_or_init(|| {
        let d = super::steer::Params::default();
        let filter: Vec<f32> = std::env::var("VICTORY_VR_WHEEL_FILTER")
            .ok()
            .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
            .unwrap_or_default();
        let p = super::steer::Params {
            gain: d.gain,
            dead_deg: env_f32("VICTORY_VR_WHEEL_DEAD", d.dead_deg).clamp(0.0, 30.0),
            curve: env_f32("VICTORY_VR_WHEEL_CURVE", d.curve).clamp(0.3, 4.0),
            lock_deg: d.lock_deg,
            min_cutoff: filter.first().copied().unwrap_or(d.min_cutoff),
            beta: filter.get(1).copied().unwrap_or(d.beta),
            centre_s: env_f32("VICTORY_VR_WHEEL_CENTRE_S", d.centre_s),
        };
        let lock_env = std::env::var("VICTORY_VR_WHEEL_LOCK").ok().and_then(|v| v.trim().parse::<f32>().ok());
        tracing::info!(?p, "VR: steering wheel parameters");
        (p, lock_env)
    });
    let mut p = *base;
    p.gain = super::settings::num(super::settings::WHEEL_GAIN).clamp(0.2, 4.0);
    // Our wheel's stop: the env value, else the car's lock / gain + 10 % (as before, now with the live gain).
    p.lock_deg = lock_env.unwrap_or(super::steer::TITLE_FULL_DEG / p.gain * 1.1).clamp(10.0, 900.0);
    p
}

/// `VICTORY_VR_WHEEL_TEST=<deg>` (checks without controllers): both hands hold the wheel turned that far; or a sweep
/// `<deg>/<deg>/..` (each held `VICTORY_VR_WHEEL_TEST_STEP_S`, default 3 s, from the first time in a vehicle).
fn wheel_test_angle() -> Option<f32> {
    static T: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    static T0: Mutex<Option<Instant>> = Mutex::new(None);
    let steps = T.get_or_init(|| {
        std::env::var("VICTORY_VR_WHEEL_TEST")
            .ok()
            .map(|v| v.split('/').filter_map(|x| x.trim().parse::<f32>().ok()).map(f32::to_radians).collect())
            .unwrap_or_default()
    });
    if steps.is_empty() {
        return None;
    }
    let t0 = *T0.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Instant::now);
    let step = env_f32("VICTORY_VR_WHEEL_TEST_STEP_S", 3.0).max(0.1);
    let i = ((t0.elapsed().as_secs_f32() / step) as usize).min(steps.len() - 1);
    Some(steps[i])
}

fn wheel_hands_test(g: &super::steer::Geom, n: [f32; 3]) -> Option<[Option<super::steer::Hand>; 2]> {
    static T: std::sync::OnceLock<Option<(f32, f32, f32)>> = std::sync::OnceLock::new();
    static T0: Mutex<Option<Instant>> = Mutex::new(None);
    let (amp, period, noise) = (*T.get_or_init(|| {
        let v: Vec<f32> =
            std::env::var("VICTORY_VR_WHEEL_HANDS_TEST").ok()?.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        Some((v.first()?.to_radians(), v.get(1).copied().unwrap_or(4.0).max(0.2), v.get(2).copied().unwrap_or(0.0) / 100.0))
    }))?;
    let t = T0.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Instant::now).elapsed().as_secs_f32();
    let a = amp * (std::f32::consts::TAU * t / period).sin();
    // A cheap deterministic jitter.
    let jit = |k: f32| noise * ((t * 37.0 + k).sin() * 0.6 + (t * 91.0 + 2.0 * k).sin() * 0.4);
    let hand = |theta: f32, k: f32| {
        let (s, c) = theta.sin_cos();
        let r = g.radius + 0.03;
        let pos = [0, 1, 2].map(|i| g.centre[i] + r * (s * g.u[i] + c * g.v[i]) + jit(k + i as f32));
        // Turned about the wheel's axis with the wheel (clockwise as the driver sees it = about n by -a).
        let (hs, hc) = (-a * 0.5).sin_cos();
        super::steer::Hand { pos, q: [n[0] * hs, n[1] * hs, n[2] * hs, hc], force: 1.0, curl: 1.0 }
    };
    Some([Some(hand(-std::f32::consts::FRAC_PI_2 + a, 0.0)), Some(hand(std::f32::consts::FRAC_PI_2 + a, 5.0))])
}

static LAST_STEER_STICK: AtomicU32 = AtomicU32::new(0);

/// The left stick's x as the wheel last left it (the calibration log).
pub(crate) fn last_steer_stick() -> f32 {
    f32::from_bits(LAST_STEER_STICK.load(Relaxed))
}

static STEER: Mutex<super::steer::Steer> = Mutex::new(super::steer::Steer::new());

/// Each update: the hands on the wheel, its angle, the stick. Returns which hands hold the wheel.
fn steer(pad: &mut VrPad, grips: [Option<Posef>; 2]) -> [bool; 2] {
    let mut w = WHEEL.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let dt = w.at.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.1));
    w.at = Some(now);
    // Session 29: with Jason's arms driven the car's own wheel (learnt from where the title puts his wrists), else ours.
    let real = if super::skel::on() { super::skel::real_wheel_local() } else { None };
    let place = if wheel_on() && in_vehicle() && armed().is_some() {
        match real {
            Some((c, u, v, n, _)) => Some((c, u, v, n)),
            None if super::skel::on() => None,
            None => wheel_place(),
        }
    } else {
        None
    };
    if !in_vehicle() {
        super::skel::left_vehicle();
    }
    let mut s = STEER.lock().unwrap_or_else(|e| e.into_inner());
    let Some((centre, u, v, n)) = place else {
        *w = Wheel { angle: 0.0, grip: [None; 2], at: Some(now) };
        s.reset();
        wires_reset();
        *WHEEL_GEOM.lock().unwrap_or_else(|e| e.into_inner()) = None;
        return [false; 2];
    };
    let radius = real.map_or(0.19f32, |r| r.4);
    let geom = super::steer::Geom { centre, u, v, radius };
    let p = steer_params();
    let test = wheel_test_angle();
    let hands: [Option<super::steer::Hand>; 2] = std::array::from_fn(|h| {
        grips[h].map(|g| super::steer::Hand {
            // The hand's palm centre (a little beyond the grip origin, toward the fingers).
            pos: add(g.position, rotate(g.orientation, [0.0, 0.0, -0.02])),
            q: g.orientation,
            force: pad.grab[h],
            curl: pad.curl[h],
        })
    });
    // `VICTORY_VR_WHEEL_HANDS_TEST=<amplitude deg>,<period s>[,<noise cm>]` (checks without controllers): two hands
    // squeeze the rim at 9 and 3 o'clock and turn it back and forth (the whole hand path: grab, line angle, filter),
    // with optional hand jitter.
    let hands = wheel_hands_test(&geom, n).unwrap_or(hands);
    // Session 32: twisting the wires (the hotwire minigame) with both hands together under the wheel.
    if let Some((l, r)) = wires(&geom, hands) {
        (pad.left_x, pad.left_y, pad.right_x, pad.right_y) = (l.0, l.1, r.0, r.1);
        s.reset();
        *WHEEL_GEOM.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(WheelGeom { centre, u, v, n, radius, angle: w.angle, held: [false; 2], hand_theta: [None; 2] });
        LAST_STEER_STICK.store(pad.left_x.to_bits(), Relaxed);
        return [false; 2];
    }
    let out = s.update(&p, dt, &geom, hands, test);
    for h in 0..2 {
        if out.grabbed[h] {
            super::xr::pulse(h, 0.35, 25);
        } else if out.released[h] {
            super::xr::pulse(h, 0.15, 15);
        }
    }
    w.angle = s.angle;
    let held = out.held;
    // Jason's hands on the car's rim turn as the car's wheel does (gain x ours).
    let hand_theta = if test.is_some() {
        [Some(-std::f32::consts::FRAC_PI_2 + s.angle * p.gain), Some(std::f32::consts::FRAC_PI_2 + s.angle * p.gain)]
    } else {
        out.hand_theta
    };
    *WHEEL_GEOM.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(WheelGeom { centre, u, v, n, radius, angle: w.angle, held, hand_theta });
    if let Some(x) = out.stick {
        static N: AtomicU32 = AtomicU32::new(0);
        let k = N.fetch_add(1, Relaxed);
        if k % 90 == 0 && (k < 90 * 400) {
            tracing::info!(angle_deg = w.angle.to_degrees(), raw_deg = s.raw.to_degrees(), stick = x, ?held, "VR: steering wheel held");
        }
        if x.abs() > pad.left_x.abs() || pad.left_x.abs() < 0.2 {
            pad.left_x = x;
        }
    }
    LAST_STEER_STICK.store(pad.left_x.to_bits(), Relaxed);
    held
}

struct Wires {
    q0: Option<[[f32; 4]; 2]>,
    since: Option<Instant>,
}
static WIRES: Mutex<Wires> = Mutex::new(Wires { q0: None, since: None });

/// Session 32 (`VICTORY_VR_WIRES`, default 1): the hotwire minigame ("bring together L and R at the right spots to fill
/// the semi-circles": each stick turned around its circle to a hidden spot) by twisting wires. In the driver's seat of
/// a stopped car (the title camera under 0.5 m/s), both grips squeezed with the hands within 15 cm of each other and
/// below the wheel's centre: each hand's twist about the wheel's axis since then turns its stick around the circle
/// (`VICTORY_VR_WIRES_GAIN` 2: 90 deg of wrist = half the circle), starting at the top; let go of either grip or move
/// the hands apart (25 cm) to stop. The sticks are full-length while it runs; the steering is off meanwhile.
/// `VICTORY_VR_WIRES_TEST=<start s>,<deg/s>` (checks): wire mode from then on, both hands twisting at that rate.
fn wires(g: &super::steer::Geom, hands: [Option<super::steer::Hand>; 2]) -> Option<((f32, f32), (f32, f32))> {
    let mut s = WIRES.lock().unwrap_or_else(|e| e.into_inner());
    let test = std::env::var("VICTORY_VR_WIRES_TEST").ok().and_then(|v| {
        let v: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        (v.len() == 2 && super::since_start() >= v[0]).then(|| (super::since_start() - v[0]) * v[1].to_radians())
    });
    let gain = env_f32("VICTORY_VR_WIRES_GAIN", 2.0);
    let stick = |a: f32| (a.sin(), a.cos());
    if let Some(t) = test {
        if s.since.is_none() {
            s.since = Some(Instant::now());
            tracing::info!("VR: hotwire: wires in both hands (test)");
        }
        let (l, r) = (stick(gain * t), stick(-gain * t));
        log_wires(t, l, r);
        return Some((l, r));
    }
    let (Some(a), Some(b)) = (hands[0], hands[1]) else {
        s.q0 = None;
        s.since = None;
        return None;
    };
    let on = s.q0.is_some();
    let apart = len(sub(a.pos, b.pos));
    let below = |p: [f32; 3]| dot(sub(p, g.centre), g.v) < -0.05;
    let squeeze = if on { 0.35 } else { 0.6 };
    let stopped = super::blink::speed() < 0.5;
    let want = env_flag("VICTORY_VR_WIRES", true)
        && a.force > squeeze
        && b.force > squeeze
        && apart < if on { 0.25 } else { 0.15 }
        && (on || (below(a.pos) && below(b.pos) && stopped));
    if !want {
        if on {
            tracing::info!("VR: hotwire: wires let go");
        }
        s.q0 = None;
        s.since = None;
        return None;
    }
    let q0 = *s.q0.get_or_insert_with(|| {
        super::xr::pulse(0, 0.4, 30);
        super::xr::pulse(1, 0.4, 30);
        tracing::info!(apart_m = apart, "VR: hotwire: wires in both hands (twist each to find its spot)");
        [a.q, b.q]
    });
    s.since.get_or_insert_with(Instant::now);
    let tl = super::steer::twist(g, q0[0], a.q);
    let tr = super::steer::twist(g, q0[1], b.q);
    let (l, r) = (stick(gain * tl), stick(gain * tr));
    log_wires(tr, l, r);
    Some((l, r))
}

/// Out of the driver's seat: no wire mode carried into the next car.
fn wires_reset() {
    let mut s = WIRES.lock().unwrap_or_else(|e| e.into_inner());
    s.q0 = None;
    s.since = None;
}

fn log_wires(t: f32, l: (f32, f32), r: (f32, f32)) {
    static N: AtomicU32 = AtomicU32::new(0);
    let k = N.fetch_add(1, Relaxed);
    if k % 45 == 0 && k < 45 * 200 {
        tracing::info!(twist_deg = t.to_degrees(), ?l, ?r, "VR: hotwire: sticks");
    }
}

/// The steering wheel to draw (LOCAL), while in a vehicle.
pub(crate) fn wheel_geom() -> Option<WheelGeom> {
    *WHEEL_GEOM.lock().unwrap_or_else(|e| e.into_inner())
}

/// The wheel is held (a hand on it): no swing-punch, no aim.
pub(crate) fn steering() -> bool {
    wheel_geom().is_some_and(|w| w.held.iter().any(|&h| h))
}

/// The last update's grips and head (LOCAL), if fresh (250 ms): the drawn hands and arms.
pub(crate) fn grips_and_head() -> ([Option<Posef>; 2], Option<Posef>) {
    match *GRIPS.lock().unwrap_or_else(|e| e.into_inner()) {
        Some((at, g, h)) if at.elapsed() < Duration::from_millis(250) => (g, h),
        _ => ([None; 2], None),
    }
}

// ---- Session 28: aim by steering the title's own camera (closed loop on the right stick) ----
//
// Session 27's pointer aim turned the global camera frame (0xa02cf40); session 28 also handed it to the commit itself.
// Neither moved the title's own aim: with a fixed 40 deg test aim, Jason's first-person arms and gun kept pointing ahead
// (s28 runs t2/t4). The weapon follows the gameplay camera's own heading/pitch state. So now (`VICTORY_VR_POINT_AIM=loop`,
// the default) while aiming the title's camera is steered onto the controller's ray through the right stick (the title's
// own aim input: arms, reticle, shots, aim assist all follow), and the eyes are held on a "body" frame (the title's
// camera direction when aiming started), so the view does not turn. When aiming ends the camera is steered back to the
// body frame before the view follows the title's camera again.

/// The title camera's forward now (yaw radians about world up, + left; pitch radians, + up), from each camera commit.
static TITLE_DIR: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
static TITLE_DIR_AT: Mutex<Option<Instant>> = Mutex::new(None);

pub(crate) fn set_title_frame(f: &[f32; 16]) {
    let fw = [f[4], f[5], f[6]];
    TITLE_DIR[0].store(fw[1].atan2(fw[0]).to_bits(), Relaxed);
    TITLE_DIR[1].store(fw[2].clamp(-1.0, 1.0).asin().to_bits(), Relaxed);
    *TITLE_DIR_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

pub(crate) fn title_dir() -> Option<(f32, f32)> {
    let fresh = TITLE_DIR_AT.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|t| t.elapsed() < Duration::from_millis(300));
    fresh.then(|| (f32::from_bits(TITLE_DIR[0].load(Relaxed)), f32::from_bits(TITLE_DIR[1].load(Relaxed))))
}

fn wrap_pi(a: f32) -> f32 {
    (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

#[derive(Clone, Copy)]
struct AimLoop {
    /// The view's frame while aiming / returning: (yaw, pitch).
    body: Option<(f32, f32)>,
    /// Integral of the error (yaw, pitch; stick units), for the last degrees, and when last updated.
    integral: (f32, f32),
    at: Option<Instant>,
    returning_since: Option<Instant>,
    stick: Option<(f32, f32)>,
    /// Session 31: the angle between the title camera and the wanted aim now (radians), while aiming.
    err: Option<f32>,
    /// Session 31: the player's heading at the last update (drive-by: the held view turns with the car).
    ped_yaw: Option<f32>,
}
const LOOP_OFF: AimLoop =
    AimLoop { body: None, integral: (0.0, 0.0), at: None, returning_since: None, stick: None, err: None, ped_yaw: None };
static LOOP: Mutex<AimLoop> = Mutex::new(LOOP_OFF);

/// The direction (yaw, pitch) of the game camera's axes basis for a (yaw, pitch): rows right, forward, up.
pub(crate) fn basis(yaw: f32, pitch: f32) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let fw = [cp * cy, cp * sy, sp];
    let r = [sy, -cy, 0.0];
    let u = cross(r, fw);
    (r, fw, u)
}

/// The frame the eyes are built from while the aim loop holds the view: (yaw, pitch); `None` = the title's.
pub(crate) fn view_hold() -> Option<(f32, f32)> {
    LOOP.lock().unwrap_or_else(|e| e.into_inner()).body
}

/// Session 31: how far (radians, + left) the title's camera is turned from the held view while the aim loop runs (the
/// left stick is turned back by it: `xr.rs`). `VICTORY_VR_AIM_MOVE_FIX=0`: off.
pub(crate) fn move_correction() -> Option<f32> {
    if !env_flag("VICTORY_VR_AIM_MOVE_FIX", true) || in_vehicle() {
        return None;
    }
    let (by, _) = LOOP.lock().unwrap_or_else(|e| e.into_inner()).body?;
    let (ty, _) = title_dir()?;
    Some(wrap_pi(ty - by))
}

/// The right stick the aim loop sends now (overrides the controllers' and the comfort mapping's).
pub(crate) fn aim_stick() -> Option<(f32, f32)> {
    LOOP.lock().unwrap_or_else(|e| e.into_inner()).stick
}

fn loop_gain() -> (f32, f32) {
    // Full stick at `VICTORY_VR_AIM_LOOP_FULL` deg of error (default 12), at least `_MIN` (0.3) past 0.3 deg: below ~0.3
    // the title's camera hardly moves (s28 t6: 0.19-0.26 left 1-3 deg for seconds).
    static G: std::sync::OnceLock<(f32, f32)> = std::sync::OnceLock::new();
    *G.get_or_init(|| (env_f32("VICTORY_VR_AIM_LOOP_FULL", 12.0).to_radians(), env_f32("VICTORY_VR_AIM_LOOP_MIN", 0.3)))
}

fn stick_for(err: f32) -> f32 {
    let (full, min) = loop_gain();
    if err.abs() < 0.3f32.to_radians() {
        0.0
    } else {
        (min + (1.0 - min) * (err.abs() / full).min(1.0)).copysign(err)
    }
}

/// Each update while the loop mode is on: `aiming` now, the aim ray (LOCAL, recentred inside).
fn aim_loop(aiming: bool, aim: Option<Aim>, turn: f32) {
    let mut l = LOOP.lock().unwrap_or_else(|e| e.into_inner());
    let Some((ty, tp)) = title_dir() else {
        *l = LOOP_OFF;
        *DIRECT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        return;
    };
    let now = Instant::now();
    let dt = l.at.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.05));
    l.at = Some(now);
    // The stick for an error (yaw, pitch; radians, already signed as the stick goes), with the integral (0.25 stick per
    // degree-second, at most 0.35) so a residue the title's response curve leaves still closes.
    let drive = |l: &mut AimLoop, ex: f32, ey: f32| {
        let ki = 0.25 / 1f32.to_radians();
        let (ix, iy) = l.integral;
        let ix = if ex.abs() < 0.3f32.to_radians() { ix * 0.9 } else { (ix + ex * dt * ki).clamp(-0.35, 0.35) };
        let iy = if ey.abs() < 0.3f32.to_radians() { iy * 0.9 } else { (iy + ey * dt * ki).clamp(-0.35, 0.35) };
        l.integral = (ix, iy);
        ((stick_for(ex) + ix).clamp(-1.0, 1.0), (stick_for(ey) + iy).clamp(-1.0, 1.0))
    };
    if aiming {
        l.returning_since = None;
        if l.body.is_none() {
            l.integral = (0.0, 0.0);
        }
        let (mut by, bp) = *l.body.get_or_insert_with(|| {
            tracing::info!(yaw_deg = ty.to_degrees(), pitch_deg = tp.to_degrees(), "VR: aim loop on (view held)");
            // The held view's pitch within +-40 deg (the head pitches the eyes; a camera left looking far up or down
            // would hold the whole view there).
            (ty, tp.clamp(-40f32.to_radians(), 40f32.to_radians()))
        });
        // Session 31 (drive-by): in a vehicle the held view turns with it (the player's heading change since the last
        // update).
        if in_vehicle()
            && let Some(py) = super::skel::entity_yaw()
        {
            if let Some(last) = l.ped_yaw {
                by = wrap_pi(by + wrap_pi(py - last));
                l.body = Some((by, bp));
            }
            l.ped_yaw = Some(py);
        } else {
            l.ped_yaw = None;
        }
        // The right stick's x still turns you while aiming (the held view and the aim with it; 100 deg/s at full).
        if turn.abs() > 0.3 {
            by = wrap_pi(by - turn * env_f32("VICTORY_VR_AIM_TURN_DEG_S", 100.0).to_radians() * dt);
            l.body = Some((by, bp));
        }
        // Wanted: the ray in the game's axes of the held view.
        let want = if let Some((yaw, pitch)) = aim_test() {
            Some((by - yaw, bp + pitch))
        } else {
            // The title shoots from its camera (the recentred origin), so aim it at the point the laser hits (its
            // distance read back from the eyes), not along a line parallel to the hand's.
            aim.and_then(|a| {
                let hit = add(laser_origin(&a), scale(a.dir, converge_at()));
                super::comfort::recentred_ray(hit, a.dir)
            })
            .and_then(|(t, _)| normalize(t))
            .map(|d| {
                let (r, fw, u) = basis(by, bp);
                let v: [f32; 3] = std::array::from_fn(|i| d[0] * r[i] + d[1] * u[i] - d[2] * fw[i]);
                (v[1].atan2(v[0]), v[2].clamp(-1.0, 1.0).asin())
            })
        };
        // Stick right turns right (yaw down); stick up looks up.
        let direct = aim_direct_on() && DIRECT_OK.load(Relaxed);
        if direct {
            // Session 31: straight into the camera (next frame); pitch within the title's own range.
            *DIRECT.lock().unwrap_or_else(|e| e.into_inner()) =
                want.map(|(wy, wp)| (wrap_pi(wy - std::f32::consts::FRAC_PI_2), wp.clamp(-1.2, 1.2)));
            l.stick = None;
            l.integral = (0.0, 0.0);
        } else {
            *DIRECT.lock().unwrap_or_else(|e| e.into_inner()) = None;
            l.stick = want.map(|(wy, wp)| drive(&mut l, -wrap_pi(wy - ty), wp - tp));
        }
        l.err = want.map(|(wy, wp)| wrap_pi(wy - ty).hypot(wp - tp));
        static N: AtomicU32 = AtomicU32::new(0);
        // Session 33: `VICTORY_VR_AIM_LOG_N` (45): every n-th update's sample (the checks use 3 for the sweeps).
        if let Some((wy, wp)) = want
            && N.fetch_add(1, Relaxed) % aim_log_every() == 0
        {
            tracing::info!(
                title_vs_body_deg = ?[wrap_pi(ty - by).to_degrees(), (tp - bp).to_degrees()],
                error_deg = ?[wrap_pi(wy - ty).to_degrees(), (wp - tp).to_degrees()],
                stick = ?l.stick,
                converge_m = converge_at(),
                hit_seen = LASER_HIT.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|(t, _)| t.elapsed() < Duration::from_millis(300)),
                body_yaw_deg = by.to_degrees(),
                player = ?super::skel::entity_pos(),
                "VR: aim loop"
            );
        }
    } else if let Some((by, bp)) = l.body {
        l.err = None;
        if l.returning_since.is_none() {
            l.integral = (0.0, 0.0);
        }
        let since = *l.returning_since.get_or_insert_with(Instant::now);
        let (ey, ep) = (wrap_pi(by - ty), bp - tp);
        if (ey.abs() < 1f32.to_radians() && ep.abs() < 1.5f32.to_radians()) || since.elapsed() > Duration::from_millis(1500) {
            tracing::info!(left_deg = ey.to_degrees(), "VR: aim loop off (view follows the title's camera again)");
            *l = LOOP_OFF;
            *DIRECT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        } else if aim_direct_on() && DIRECT_OK.load(Relaxed) {
            // Back onto the body frame at once.
            *DIRECT.lock().unwrap_or_else(|e| e.into_inner()) = Some((wrap_pi(by - std::f32::consts::FRAC_PI_2), bp));
            l.stick = None;
        } else {
            *DIRECT.lock().unwrap_or_else(|e| e.into_inner()) = None;
            l.stick = Some(drive(&mut l, -ey, ep));
        }
    }
}

/// Session 31: the fire gate (`VICTORY_VR_FIRE_GATE_DEG`, default 2.5; 0 = off): a trigger pull while the title's
/// camera is still further than that from the laser's point is held back from the title until it gets there (at most
/// `VICTORY_VR_FIRE_GATE_MS`, default 300 ms), so the shot lands at the laser, not where the camera was swinging past.
fn fire_gate(pad: &mut VrPad, aiming: bool) {
    let gate = env_f32("VICTORY_VR_FIRE_GATE_DEG", 2.5).to_radians();
    let mut g = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let pulled = pad.right_trigger > 0.35;
    if !pulled || gate <= 0.0 || !aiming {
        *g = None;
        return;
    }
    let err = LOOP.lock().unwrap_or_else(|e| e.into_inner()).err;
    let now = Instant::now();
    let since = *g.get_or_insert(now);
    let held = err.is_some_and(|e| e > gate) && now.duration_since(since) < Duration::from_millis(env_f32("VICTORY_VR_FIRE_GATE_MS", 300.0) as u64);
    if held {
        pad.right_trigger = 0.0;
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Relaxed) % 30 == 0 {
            tracing::info!(err_deg = err.map(f32::to_degrees), "VR: fire gate (shot held until the camera is on the laser)");
        }
    }
}

/// Session 33: every how many aim updates the "VR: aim loop" sample is logged (`VICTORY_VR_AIM_LOG_N`, default 45).
fn aim_log_every() -> u32 {
    static N: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *N.get_or_init(|| env_f32("VICTORY_VR_AIM_LOG_N", 45.0).max(1.0) as u32)
}

static GATE: Mutex<Option<Instant>> = Mutex::new(None);
static RELOAD_AT: Mutex<Option<Instant>> = Mutex::new(None);

/// Session 31: the title plays an arm animation we should not override now (a reload: `VICTORY_VR_RELOAD_ANIM_S`,
/// default 1.6 s after B with a weapon; 0 = never).
pub(crate) fn title_arms_anim() -> bool {
    let secs = env_f32("VICTORY_VR_RELOAD_ANIM_S", 1.6);
    RELOAD_AT.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|t| t.elapsed().as_secs_f32() < secs)
}
static TRIGGER_HELD: Mutex<[bool; 2]> = Mutex::new([false; 2]);
static HIP_LAST: Mutex<Option<Instant>> = Mutex::new(None);

/// Session 31: `VICTORY_VR_DRIVEBY` (default 0, unfinished): the aim loop also in vehicles (LT with the right hand off
/// the wheel), the held view turning with the car, the camera set directly (larp-hle's auto-centre hook). Off: in a car
/// LT is the brake and the title's in-car aim button is not known yet (s31 `db1`: the pistol holstered in the car).
fn driveby_on() -> bool {
    static D: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *D.get_or_init(|| env_flag("VICTORY_VR_DRIVEBY", false))
}

/// `VICTORY_VR_POINT_AIM=loop` (session 28 default).
pub(crate) fn aim_loop_on() -> bool {
    point_aim_mode() == 3
}

/// Session 28: where the laser starts (LOCAL): the drawn pistol's muzzle when one is in the right hand, else the aim pose.
fn laser_origin(a: &Aim) -> [f32; 3] {
    // Session 33: the drawn muzzle (the hand bone's barrel, as the pose holds it: `skel.rs` `drawn_muzzle_local`).
    if armed() == Some(true) && !in_vehicle()
        && let Some(m) = super::skel::drawn_muzzle_local()
    {
        return m;
    }
    match grips_and_head().0[1] {
        Some(g) if armed() == Some(true) && !in_vehicle() => super::hands::muzzle(g, a.dir),
        _ => a.origin,
    }
}

/// The laser's hit distance along its beam (metres) from the eye shader, read back a few pictures late.
static LASER_HIT: Mutex<Option<(Instant, f32)>> = Mutex::new(None);

pub(crate) fn set_laser_hit(d: Option<f32>) {
    if let Some(d) = d {
        *LASER_HIT.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), d));
    }
}

/// The distance the aim converges at: the laser's hit (if seen in the last 300 ms), else `VICTORY_VR_AIM_CONVERGE`
/// (default 40 m).
fn converge_at() -> f32 {
    let h = *LASER_HIT.lock().unwrap_or_else(|e| e.into_inner());
    h.filter(|(t, _)| t.elapsed() < Duration::from_millis(300))
        .map(|(_, d)| d)
        .unwrap_or_else(|| env_f32("VICTORY_VR_AIM_CONVERGE", 40.0))
}

// ---- Session 30: test grips (checks without a headset) ----

fn qmul4(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

fn about(axis: [f32; 3], deg: f32) -> [f32; 4] {
    let (s, c) = (deg.to_radians() * 0.5).sin_cos();
    [axis[0] * s, axis[1] * s, axis[2] * s, c]
}

/// `VICTORY_VR_GRIP_TEST=<x>,<y>,<z>,<pitch>,<yaw>,<roll>[;<the left hand's six>]` (metres and degrees, in the head's
/// yaw frame: x right, y up, z back; the grip turned by yaw about y, then pitch about x, then roll about z): the
/// controllers' grips put there each update (checks of Jason's arms and hands without a headset or with Monado's still
/// simulated controllers). One set = the right hand; the left one mirrored. A natural hold: `0.2,-0.3,-0.35,60,0,0`
/// (-z up the handle, 30 deg from upright). `VICTORY_VR_GRIP_ROLL_STEPS=<deg>,<deg>,..`: the roll stepped through these
/// every `VICTORY_VR_GRIP_STEP_S` seconds (default 4) from the first test pose (wrist twist checks).
/// Session 33: the grip sequence's segment now: (index, pitch, yaw) from `VICTORY_VR_GRIP_SEQ`.
fn grip_seq_now() -> Option<(usize, f32, f32)> {
    static SEQ: std::sync::OnceLock<Option<(Vec<(f32, f32, f32)>, f32)>> = std::sync::OnceLock::new();
    let (segs, at) = SEQ.get_or_init(|| {
        let v = std::env::var("VICTORY_VR_GRIP_SEQ").ok()?;
        let segs: Vec<(f32, f32, f32)> = v
            .split(';')
            .filter_map(|p| {
                let x: Vec<f32> = p.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                (x.len() == 3).then(|| (x[0], x[1], x[2]))
            })
            .collect();
        (!segs.is_empty()).then_some((segs, env_f32("VICTORY_VR_GRIP_SEQ_AT", 0.0)))
    }).as_ref()?;
    // The sequence starts when the trigger is first pulled (the aim begins), `at` seconds later.
    static T0: Mutex<Option<Instant>> = Mutex::new(None);
    let t0 = {
        let mut g = T0.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() && f32::from_bits(TRIGGERS[0].load(Relaxed)) > 0.35 {
            *g = Some(Instant::now());
        }
        *g
    };
    let t = t0?.elapsed().as_secs_f32() - at;
    if t < 0.0 {
        return None;
    }
    let mut acc = 0.0;
    for (i, &(p, y, secs)) in segs.iter().enumerate() {
        if t < acc + secs {
            return Some((i, p, y));
        }
        acc += secs;
    }
    let &(p, y, _) = segs.last()?;
    Some((segs.len() - 1, p, y))
}

pub(crate) fn grip_test(head: Option<Posef>, grips: &mut [Option<Posef>; 2]) {
    type Spec = [[f32; 6]; 2];
    static SPEC: std::sync::OnceLock<Option<Spec>> = std::sync::OnceLock::new();
    let Some(spec) = *SPEC.get_or_init(|| {
        let v = std::env::var("VICTORY_VR_GRIP_TEST").ok()?;
        let sets: Vec<Vec<f32>> = v.split(';').map(|p| p.split(',').filter_map(|x| x.trim().parse().ok()).collect()).collect();
        let r: [f32; 6] = sets.first()?.as_slice().try_into().ok()?;
        let l: [f32; 6] = match sets.get(1).map(|s| <[f32; 6]>::try_from(s.as_slice())) {
            Some(Ok(l)) => l,
            _ => [-r[0], r[1], r[2], r[3], -r[4], -r[5]],
        };
        tracing::info!(left = ?l, right = ?r, "VR: test grips");
        Some([l, r])
    }) else {
        return;
    };
    let Some(h) = head else { return };
    // Session 33 (body): `VICTORY_VR_GRIP_PATH=<s>:<x>,<y>,<z>,<pitch>,<yaw>,<roll>;..` moves the right hand through
    // keyframes (linear, held at the ends; the left hand mirrored), for fast-arm checks (the elbow, the wrist, jank).
    static PATH: std::sync::OnceLock<Vec<(f32, [f32; 6])>> = std::sync::OnceLock::new();
    static PATH_T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let path = PATH.get_or_init(|| {
        std::env::var("VICTORY_VR_GRIP_PATH")
            .ok()
            .map(|v| {
                v.split(';')
                    .filter_map(|k| {
                        let (t, a) = k.split_once(':')?;
                        let n: Vec<f32> = a.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                        Some((t.trim().parse().ok()?, <[f32; 6]>::try_from(n.as_slice()).ok()?))
                    })
                    .collect()
            })
            .unwrap_or_default()
    });
    let path_pose: Option<[f32; 6]> = (!path.is_empty()).then(|| {
        let t = PATH_T0.get_or_init(Instant::now).elapsed().as_secs_f32();
        let i = path.iter().rposition(|k| k.0 <= t).unwrap_or(0);
        let (a, b) = (path[i], path[(i + 1).min(path.len() - 1)]);
        let f = if b.0 > a.0 { ((t - a.0) / (b.0 - a.0)).clamp(0.0, 1.0) } else { 0.0 };
        std::array::from_fn(|j| a.1[j] + (b.1[j] - a.1[j]) * f)
    });
    // Session 33 (barrel sweep): `VICTORY_VR_GRIP_SEQ=pitch,yaw,secs;...` from the first LT pull + `VICTORY_VR_GRIP_SEQ_AT` s (0):
    // the right grip's pitch/yaw (degrees, as the spec) changes per segment; logged "VR: grip sequence segment".
    let mut spec = spec;
    if let Some((seg, pitch, yaw)) = grip_seq_now() {
        spec[1][3] = pitch;
        spec[1][4] = yaw;
        static LAST: AtomicU32 = AtomicU32::new(u32::MAX);
        if LAST.swap(seg as u32, Relaxed) != seg as u32 {
            tracing::info!(segment = seg, pitch, yaw, "VR: grip sequence segment");
        }
    }
    static STEPS: std::sync::OnceLock<(Vec<f32>, f32)> = std::sync::OnceLock::new();
    let (steps, every) = STEPS.get_or_init(|| {
        let v: Vec<f32> = std::env::var("VICTORY_VR_GRIP_ROLL_STEPS")
            .ok()
            .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
            .unwrap_or_default();
        (v, env_f32("VICTORY_VR_GRIP_STEP_S", 4.0).max(0.5))
    });
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let t = T0.get_or_init(Instant::now).elapsed().as_secs_f32();
    let extra = if steps.is_empty() { 0.0 } else { steps[((t / every) as usize).min(steps.len() - 1)] };
    {
        static LAST: AtomicU32 = AtomicU32::new(u32::MAX);
        if LAST.swap(extra.to_bits(), Relaxed) != extra.to_bits() {
            tracing::info!(roll_extra_deg = extra, t_s = t, "VR: test grips roll step");
        }
    }
    // The head's yaw only.
    let f = rotate(h.orientation, [0.0, 0.0, -1.0]);
    let yaw = (-f[0]).atan2(-f[2]);
    let qy = about([0.0, 1.0, 0.0], yaw.to_degrees());
    for side in 0..2 {
        let [x, y, z, pitch, yaw_d, roll] = match path_pose {
            Some(p) if side == 1 => p,
            Some(p) => [-p[0], p[1], p[2], p[3], -p[4], -p[5]],
            None => spec[side],
        };
        let roll = roll + if side == 1 { extra } else { -extra };
        let q = qmul4(qy, qmul4(about([0.0, 1.0, 0.0], yaw_d), qmul4(about([1.0, 0.0, 0.0], pitch), about([0.0, 0.0, 1.0], roll))));
        let off = rotate(qy, [x, y, z]);
        grips[side] = Some(Posef { orientation: q, position: add(h.position, off) });
    }
}

// ---- Session 30: theatre (cinematic cameras on a screen) ----
//
// The user's first Index run of session 29: "my view was placed on top of the car sometimes": the title's cinematic camera
// (vehicle cinematic / auto drive, the idle camera, cutscenes) took over and the head pose was put on it, so the view
// floated above and around the car. Now while a cinematic camera shows (larp's director check: `cinematic`), the title
// renders its own shot (its FOV, no head pose) and the eyes show it on a screen fixed in the room, where you looked when
// it began (`VICTORY_VR_THEATRE`, default 1; `_DIST` 3 m, `_WIDTH_DEG` 70 degrees wide), as GTAVXR does for cutscenes.

/// `VICTORY_VR_THEATRE` (default 1).
pub(crate) fn theatre_on() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| env_flag("VICTORY_VR_THEATRE", true))
}

static THEATRE: AtomicBool = AtomicBool::new(false);
struct TheatreState {
    since: Option<Instant>,
    /// The screen (LOCAL): centre, half-width axis, half-height axis.
    screen: Option<[[f32; 3]; 3]>,
}
static THEATRE_STATE: Mutex<TheatreState> = Mutex::new(TheatreState { since: None, screen: None });

/// The theatre shows now (cam.rs: no head pose, the title's FOV; eyes.rs: the screen).
/// Session 33: a cinematic camera that lasts `VICTORY_VR_CINE_AIM_MS` (400) ends the aim loop. Before, one flicker of
/// the flag ended the aim: the held view swung back to the title's camera (the user's logs: "aim loop off ... left_deg"
/// 47 deg, straight after "cinematic=true" in the middle of aims; the title's camera changes for a moment on a draw).
fn cinematic_long() -> bool {
    static SINCE: Mutex<Option<Instant>> = Mutex::new(None);
    let mut since = SINCE.lock().unwrap_or_else(|e| e.into_inner());
    if !cinematic() {
        *since = None;
        return false;
    }
    let t = *since.get_or_insert_with(Instant::now);
    t.elapsed() >= Duration::from_millis(env_f32("VICTORY_VR_CINE_AIM_MS", 400.0) as u64)
}

pub(crate) fn theatre() -> bool {
    THEATRE.load(Relaxed)
}

/// Each update: in or out of the theatre (a cinematic camera for 0.25 s; out at once), the screen anchored at entry.
fn theatre_update(head: Option<Posef>) {
    // Session 32: also loading and menus (no game state known for 1.5 s: the opening aerial shots, the loading screens,
    // the pause menu), as the user asked (recording 15-45-15 @ 0:21): `VICTORY_VR_THEATRE_MENUS=0` = cinematic only.
    let menus = {
        static SINCE: Mutex<Option<Instant>> = Mutex::new(None);
        let mut since = SINCE.lock().unwrap_or_else(|e| e.into_inner());
        if armed().is_none() && env_flag("VICTORY_VR_THEATRE_MENUS", true) {
            since.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(1500)
        } else {
            *since = None;
            false
        }
    };
    let want = theatre_on() && (cinematic() || menus);
    let mut t = THEATRE_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if !want {
        t.since = None;
        t.screen = None;
        if THEATRE.swap(false, Relaxed) {
            tracing::info!("VR: theatre off (the view follows the head again)");
        }
        return;
    }
    let since = *t.since.get_or_insert_with(Instant::now);
    if since.elapsed() < Duration::from_millis(250) || THEATRE.load(Relaxed) {
        return;
    }
    let Some(h) = head else { return };
    let f = rotate(h.orientation, [0.0, 0.0, -1.0]);
    let Some(fw) = normalize([f[0], 0.0, f[2]]) else { return };
    let right = [-fw[2], 0.0, fw[0]];
    let dist = env_f32("VICTORY_VR_THEATRE_DIST", 3.0).clamp(0.5, 50.0);
    let half_w = dist * (env_f32("VICTORY_VR_THEATRE_WIDTH_DEG", 70.0).clamp(10.0, 170.0).to_radians() * 0.5).tan();
    let half_h = half_w * picture_aspect();
    let centre = add(h.position, scale(fw, dist));
    t.screen = Some([centre, scale(right, half_w), [0.0, half_h, 0.0]]);
    THEATRE.store(true, Relaxed);
    tracing::info!(dist, width_m = 2.0 * half_w, ?centre, "VR: theatre on (a cinematic camera: on a screen)");
}

/// The theatre's screen in the space of a view at `view` (LOCAL): centre, half-width axis, half-height axis.
pub(crate) fn theatre_screen(view: Posef) -> Option<[[f32; 3]; 3]> {
    if !theatre() {
        return None;
    }
    let [c, u, v] = THEATRE_STATE.lock().unwrap_or_else(|e| e.into_inner()).screen?;
    let inv = [-view.orientation[0], -view.orientation[1], -view.orientation[2], view.orientation[3]];
    Some([rotate(inv, sub(c, view.position)), rotate(inv, u), rotate(inv, v)])
}
