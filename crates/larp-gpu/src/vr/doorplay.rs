//! Session 33 DOORS, the game side (`doors.rs` is the geometry and the gesture; this is what the frame does with it).
//!
//! The vehicles near the player come from larp-hle (`doorprobe::nearby`, the title's vehicle pool, `set_vehicles`
//! each input poll). On foot every vehicle has four outside handles (two sides, front and rear door; the hinge is
//! 0.6 m ahead of each handle); in a vehicle the nearest vehicle (the one we are in) has four inside handles. A hand
//! that squeezes near a handle grabs it (`doors::step`): pulling it round the hinge far enough asks for the title's
//! entry (Y, the title's own enter / exit), buzzes while pulling, ticks when the hand reaches a handle and thunks at the
//! entry. Inside, the same gesture on the inside handle is the exit.
//!
//! Local frame of a vehicle (the title's entity transform: rows x = right, y = forward, z = up, then the position):
//! handles at x = +-0.85 m (outside) / +-0.42 m (inside), y = +0.25 m (front door) / -0.85 m (rear door), z = 0.45 m
//! above the origin (`VICTORY_VR_DOOR_Z`). These are estimates for a sedan; checked against captures in the session 33
//! notes (`docs/s33/doors.md`), not measured.
//!
//! Switches: `VICTORY_VR_DOORS` (default 1 since session 34, `0` = off), `VICTORY_VR_DOOR_Z`, `VICTORY_VR_DOOR_TEST=1`
//! (the scripted check: the right hand walks to the nearest outside handle, squeezes and swings the door 45 deg; then in the
//! car it walks to the inside handle and pushes; `tools/check/s33-doors.sh`). Any value enables it.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Instant;

use super::doors::{self, Door, Frame, State};
use super::xr::{BUTTON_Y, Posef, VrPad};

/// The latest scan: (vehicle handle, rows x, y, z, position, model box min xyz + max xyz).
static VEHICLES: Mutex<Vec<(u32, [[f32; 3]; 4], [f32; 6])>> = Mutex::new(Vec::new());

/// A car's outside grab zone (session 33 doors-h6): the front door panel, in the CAR's frame (x right, y forward, z up,
/// origin = the car's transform position): the hand within `lo`..`hi` is at that door. The zone belongs to one car, so a
/// grab can only be that car's door.
#[derive(Clone, Copy, Debug)]
struct Zone {
    rows: [[f32; 3]; 4],
    lo: [f32; 3],
    hi: [f32; 3],
}

/// Session 33 doors-h6: the model box the zones are measured from when the scan could not read it (a 2.1 x 4.7 x 1.3 m car).
const BOX_DEFAULT: [f32; 6] = [-1.0, -2.3, -0.35, 1.0, 2.3, 1.0];

/// The front door panel of one car on each side (`VICTORY_VR_DOOR_ZONE`-free: the zone is the panel, not a point):
/// outside the side surface by 5 cm inside to 25 cm out (the side = the box's own extent on that side), the front door's
/// span from 12 % of the length behind the centre to 13 % ahead of it, from 35 % to 85 % of the height. The handle (the
/// target of the scripted test and the swing's reference) is the panel's middle; the hinge is the front edge.
fn outside_doors(handle: u32, rows: [[f32; 3]; 4], bbox: [f32; 6]) -> Vec<(Door, Zone)> {
    let bbox = if bbox.iter().all(|v| v.abs() < 1e-6) { BOX_DEFAULT } else { bbox };
    let (right, fwd, up, pos) = (rows[0], rows[1], rows[2], rows[3]);
    let (xmin, ymin, zmin, xmax, ymax, zmax) = (bbox[0], bbox[1], bbox[2], bbox[3], bbox[4], bbox[5]);
    let (len, hgt) = (ymax - ymin, zmax - zmin);
    let (yc, y_lo, y_hi) = (0.5 * (ymin + ymax), 0.5 * (ymin + ymax) - 0.12 * len, 0.5 * (ymin + ymax) + 0.13 * len);
    let (z_lo, z_hi) = (zmin + 0.35 * hgt, zmin + 0.85 * hgt);
    let z_mid = zmin + 0.6 * hgt;
    let mut out = Vec::with_capacity(2);
    for s in [-1.0f32, 1.0] {
        let side_x = if s > 0.0 { xmax } else { xmin };
        let (x_lo, x_hi) = if s > 0.0 { (side_x - 0.05, side_x + 0.25) } else { (side_x - 0.25, side_x + 0.05) };
        let local = |x: f32, y: f32, z: f32| add(pos, add(scale(right, x), add(scale(fwd, y), scale(up, z))));
        let handle_w = local(side_x + 0.08 * s, yc - 0.02 * len, z_mid);
        let hinge_w = local(side_x, y_hi, z_mid);
        out.push((
            Door { vehicle: handle, seat: Some(if s < 0.0 { 0 } else { 1 }), handle: handle_w, hinge: hinge_w, up, open_dir: scale(right, s) },
            Zone { rows, lo: [x_lo, y_lo, z_lo], hi: [x_hi, y_hi, z_hi] },
        ));
    }
    out
}

/// The zone test: the hand (world) inside the car's panel, in the car's frame.
fn in_zone(z: &Zone, hand: [f32; 3]) -> bool {
    let d = add(hand, scale(z.rows[3], -1.0));
    let c = [dot(d, z.rows[0]), dot(d, z.rows[1]), dot(d, z.rows[2])];
    (0..3).all(|i| c[i] >= z.lo[i] && c[i] <= z.hi[i])
}

/// `VICTORY_VR_DOOR_SWEEP=1` (the handle check): the points along the car's side (car frame y, m) the hand holds in turn.
/// The sweep's points (car frame y, z; m) with `VICTORY_VR_DOOR_SWEEP_PTS="y,z:y,z:..."` (':' not ';': the shell) (diagnostics; default: the
/// handle line, y +1.2 .. -2.0 at z 0.46). s33 doors-h2 uses the car's two ends (y +-2.4) as a frame check.
fn sweep_pts() -> &'static [(f32, f32)] {
    static P: std::sync::OnceLock<Vec<(f32, f32)>> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        let parsed: Vec<(f32, f32)> = std::env::var("VICTORY_VR_DOOR_SWEEP_PTS")
            .ok()
            .map(|v| {
                v.split(':')
                    .filter_map(|p| {
                        let mut it = p.split(',').map(|x| x.trim().parse::<f32>().ok());
                        Some((it.next()??, it.next()??))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if parsed.is_empty() {
            [1.2, 0.8, 0.4, 0.0, -0.4, -0.8, -1.2, -1.6, -2.0].iter().map(|&y| (y, 0.46)).collect()
        } else {
            parsed
        }
    })
}

/// The sweep's lateral position (car frame x, m): `VICTORY_VR_DOOR_SWEEP_X` (s33 doors-h5: +1.2 = the car's right side,
/// the side the player stood on in doors-h4; default -handle_x, the driver's side).
fn sweep_x() -> f32 {
    static X: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *X.get_or_init(|| std::env::var("VICTORY_VR_DOOR_SWEEP_X").ok().and_then(|v| v.trim().parse().ok()).filter(|v: &f32| v.is_finite()).unwrap_or(-handle_x()))
}

/// Seconds per point of the sweep (`VICTORY_VR_DOOR_SWEEP_HOLD`, default 2.5 s).
fn sweep_hold_s() -> f32 {
    static H: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *H.get_or_init(|| std::env::var("VICTORY_VR_DOOR_SWEEP_HOLD").ok().and_then(|v| v.trim().parse().ok()).filter(|v: &f32| *v > 0.0).unwrap_or(2.5))
}
static SWEEP_T0: Mutex<Option<(Instant, u32)>> = Mutex::new(None);
static SWEEP_LAST: Mutex<Option<usize>> = Mutex::new(None);

fn sweep_on() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| std::env::var("VICTORY_VR_DOOR_SWEEP").is_ok_and(|v| v.trim() != "0"))
}

/// Live state of the gesture (per update: the hands, the doors, the Y pulse).
struct Live {
    state: State,
    was_in_vehicle: bool,
    y_frames: u32,
    last_log: Option<Instant>,
    /// Frames until the next Y while a door is open enough and the title has not let us in (`doors-d9`).
    retry: u32,
    /// Where the ped stood at the gesture's last Y (session 34): a retry only when it has not moved since (the title
    /// ignored the press); once the entry runs the ped moves and no more Y is pressed.
    y_at: Option<[f32; 3]>,
    test_t0: Option<Instant>,
    test_in: bool,
    /// The scripted test's door for the current phase (vehicle, slot), chosen once (session 34 `grab1`).
    test_key: Option<(u32, Option<u8>)>,
    test_done: bool,
}

static LIVE: Mutex<Live> = Mutex::new(Live {
    state: State { hold: [doors::Hold { door: None, vehicle: 0, slot: None, swing: 0.0, was_full: false }; 2], near: [None; 2], entered: false },
    was_in_vehicle: false,
    y_frames: 0,
    last_log: None,
    retry: 0,
    y_at: None,
    test_t0: None,
    test_in: false,
    test_key: None,
    test_done: false,
});

/// Called by larp-hle's input poll with the nearby vehicles (the title's pool, read through `ReadProcessMemory`).
pub fn set_vehicles(v: Vec<(u32, [[f32; 3]; 4], [f32; 6])>) {
    *VEHICLES.lock().unwrap_or_else(|e| e.into_inner()) = v;
}

/// `VICTORY_VR_DOOR_DEBUG=1`: the map's inputs in the log (diagnostics, default off).
pub(crate) fn debug_on() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| std::env::var("VICTORY_VR_DOOR_DEBUG").is_ok_and(|v| v.trim() != "0"))
}

/// `VICTORY_VR_DOORS` (default 1 since session 34: the grab zone is the front door panel of an activated, settled car
/// at the player's height, the hold is keyed by car and door; `0` turns the gesture off). Live (settings.rs, Controls).
fn on() -> bool {
    super::settings::flag(super::settings::DOORS)
}

/// Height of the handles above the vehicle's origin, m (`VICTORY_VR_DOOR_Z`, default 0.45).
fn handle_z() -> f32 {
    static Z: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *Z.get_or_init(|| {
        std::env::var("VICTORY_VR_DOOR_Z").ok().and_then(|v| v.trim().parse().ok()).filter(|v: &f32| v.is_finite()).unwrap_or(0.33)
    })
}

/// Lateral distance of the outside handles from the car's centre line (m; `VICTORY_VR_DOOR_X`, default 1.2). Measured
/// (session 33 `doors-d11`): the title's left hand at the driver's front door during its own entry stood at (x -1.2,
/// y +0.24, z +0.33) in the car's frame (right = +x, forward = +y, up = +z, origin = the car's transform position); the
/// passenger side is assumed symmetric.
fn handle_x() -> f32 {
    static X: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *X.get_or_init(|| {
        std::env::var("VICTORY_VR_DOOR_X").ok().and_then(|v| v.trim().parse().ok()).filter(|v: &f32| v.is_finite()).unwrap_or(1.2)
    })
}

fn test_pull() -> Option<f32> {
    static T: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("VICTORY_VR_DOOR_TEST").ok().and_then(|v| v.trim().parse().ok()))
}

/// The handle swung `deg` degrees round the hinge's vertical axis toward the open side (the door's arc).
fn arc_point(d: &Door, deg: f32) -> [f32; 3] {
    let r0 = add(d.handle, scale(d.hinge, -1.0));
    let (s, c) = deg.to_radians().sin_cos();
    let cross = [d.up[1] * r0[2] - d.up[2] * r0[1], d.up[2] * r0[0] - d.up[0] * r0[2], d.up[0] * r0[1] - d.up[1] * r0[0]];
    // the sense that moves the handle toward the open side
    let sign = if cross[0] * d.open_dir[0] + cross[1] * d.open_dir[1] + cross[2] * d.open_dir[2] >= 0.0 { 1.0 } else { -1.0 };
    let rot = add(scale(r0, c), scale(cross, sign * s));
    add(d.hinge, rot)
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}

/// The doors of one vehicle (outside: four handles; inside: four inside handles), in the world frame.
fn doors_of(handle: u32, rows: [[f32; 3]; 4], inside: bool, bbox: [f32; 6]) -> Vec<Door> {
    let (right, fwd, up, pos) = (rows[0], rows[1], rows[2], rows[3]);
    let z = handle_z();
    // Session 34: the inside handles on the door itself, 18 cm in from the box's side (was car x +-0.42: 8 cm from the
    // steering wheel's left grip at (-0.5, +0.23, +0.53) and 20 cm below it, so a low grab on the wheel could exit).
    let inner = if bbox.iter().all(|v| v.abs() < 1e-6) { 0.85 } else { (0.5 * (bbox[3] - bbox[0]) - 0.18).max(0.6) };
    let mut out = Vec::with_capacity(4);
    for (si, s) in [-1.0f32, 1.0].into_iter().enumerate() {
        for (yi, y) in [0.25f32, -0.85].into_iter().enumerate() {
            let x = if inside { inner * s } else { handle_x() * s };
            let local = |x: f32, y: f32, z: f32| add(pos, add(scale(right, x), add(scale(fwd, y), scale(up, z))));
            let handle_w = local(x, y, z);
            let hinge_w = local(x, y + 0.6, z);
            out.push(Door {
                vehicle: handle,
                seat: Some((si * 2 + yi) as u8),
                handle: handle_w,
                hinge: hinge_w,
                up,
                open_dir: scale(right, s),
            });
        }
    }
    out
}

/// Session 33 (doors, diagnostics): the handles nearest the eyes, in LOCAL space (drawn as small capsules by `hands.rs`
/// when `VICTORY_VR_DOOR_DEBUG` is set, so a capture shows where the gesture thinks the handles are).
static MARKS: Mutex<Vec<([f32; 3], [f32; 3], f32, f32)>> = Mutex::new(Vec::new());

/// The markers as capsules (`hands::Seg`-shaped: a, b, radius, material), empty unless `VICTORY_VR_DOOR_DEBUG`.
pub(crate) fn markers() -> Vec<([f32; 3], [f32; 3], f32, f32)> {
    if !debug_on() {
        return Vec::new();
    }
    MARKS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Session 33 doors (item 3, the hint): a hand within `HINT_M` of a handle shows a small ring at it (`VICTORY_VR_DOOR_HINT`,
/// default on). Stored as (handle, eye), both LOCAL; `hint_segs` makes the capsules (in `hands.rs`, group 7).
static HINT: Mutex<Vec<([f32; 3], [f32; 3])>> = Mutex::new(Vec::new());

/// Within this distance of a handle (m) the hand shows the hint and the grip grabs.
pub const HINT_M: f32 = 0.25;

/// `VICTORY_VR_DOOR_HINT` (default 0 since doors-h6: haptics are the affordance; `1` = the ring at a handle a hand is near).
pub(crate) fn hint_on() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| std::env::var("VICTORY_VR_DOOR_HINT").is_ok_and(|v| v.trim() == "1"))
}

/// The hint's capsules (local space): a ring of 12 short capsules, radius 3.5 cm, in the plane facing the eye.
pub(crate) fn hint_segs() -> Vec<([f32; 3], [f32; 3], f32, f32)> {
    if !hint_on() {
        return Vec::new();
    }
    let h = HINT.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::with_capacity(12 * h.len());
    for &(c, eye) in h.iter() {
        let n = match normalize3(add(eye, scale(c, -1.0))) {
            Some(n) => n,
            None => continue,
        };
        let u = normalize3(cross(n, [0.0, 1.0, 0.0])).unwrap_or([1.0, 0.0, 0.0]);
        let v = cross(n, u);
        let at = |phi: f32| {
            let (sn, cs) = phi.sin_cos();
            add(c, add(scale(u, cs * 0.035), scale(v, sn * 0.035)))
        };
        for k in 0..12 {
            let a0 = std::f32::consts::TAU * k as f32 / 12.0;
            let a1 = std::f32::consts::TAU * (k + 1) as f32 / 12.0;
            out.push((at(a0), at(a1), 0.0035, super::hands::RIM));
        }
    }
    out
}

fn normalize3(v: [f32; 3]) -> Option<[f32; 3]> {
    let n = dot(v, v).sqrt();
    (n > 1e-5 && n.is_finite()).then(|| scale(v, 1.0 / n))
}

/// Session 33 doors (item 2 of the follow-up): the hands' frame is Jason's (`skel::grip_to_world`: the title camera's frame
/// with the eye offset, and the recentre as the grips take it), so a hand is on a handle in the title's world exactly
/// where its glove is drawn. The inverse (`skel::world_to_local`) places the scripted hand and the markers.
fn to_world_hand(g: Posef) -> Option<[f32; 3]> {
    super::skel::grip_to_world(g.orientation, g.position)
}

/// The update: the hands (raw local grips) are compared with the handles in the title's world (`skel`'s transform).
/// Without a fresh camera frame (`skel::eye_world` None: out of play, or the frame stale) no hand reaches a handle.
pub(crate) fn update(pad: &mut VrPad, grips: &mut [Option<Posef>; 2], wheel_hands: [bool; 2], head: Option<Posef>) {
    if !on() {
        return;
    }
    let in_vehicle = super::play::in_vehicle();
    let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    if live.was_in_vehicle != in_vehicle {
        live.state = State::default();
        live.was_in_vehicle = in_vehicle;
        // Session 34 `grab14`: a Y still held (or retried) across the seat change read as "get out" 1.4 s after the
        // entry; nothing pressed by the gesture survives a seat change.
        live.y_frames = 0;
        live.retry = 0;
        live.y_at = None;
    }
    let vehs: Vec<(u32, [[f32; 3]; 4], [f32; 6])> = VEHICLES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let near: Vec<(u32, [[f32; 3]; 4])> = vehs.iter().map(|&(h, r, _)| (h, r)).collect();
    // Nearest first (the scan sorts by distance): in a vehicle that is the one we sit in. Outside: each car's front
    // door panels (`outside_doors`); a grab takes the car whose panel the hand is in (`hit_for`), never another.
    let mut zones: Vec<Option<Zone>> = Vec::new();
    let doors: Vec<Door> = if in_vehicle {
        vehs.first().map(|&(h, r, b)| doors_of(h, r, true, b)).unwrap_or_default().into_iter().map(|d| { zones.push(None); d }).collect()
    } else {
        let mut v = Vec::new();
        // Session 34 (`near3`): the pool lists entries that are not drawn cars; a car's door panel is offered only when
        // its box is car-shaped (height 0.9-3.5 m, length 2.5-9 m, origin not at the roof) and its handle is within
        // 0.5 m of the player's hip height (the ped origin; the handle sat 0.18 m below it on the motorway save's car).
        let hip = super::skel::entity_pos().map(|p| p[2]);
        for &(h, r, b) in &vehs {
            let (len, hgt) = (b[4] - b[1], b[5] - b[2]);
            let boxed = b.iter().all(|x| x.abs() < 1e-6) || ((0.9..3.5).contains(&hgt) && (2.5..9.0).contains(&len) && b[5] > 0.3);
            let handle_z = r[3][2] + r[2][2] * (b[2] + 0.6 * hgt);
            if !boxed || hip.is_some_and(|z| (handle_z - z).abs() > 0.5) {
                continue;
            }
            for (d, z) in outside_doors(h, r, b) {
                v.push(d);
                zones.push(Some(z));
            }
        }
        v
    };
    let eye = super::skel::eye_world();
    // Session 33 doors (`VICTORY_VR_DOOR_SWEEP=1`, the handle check): the right hand holds still (no squeeze, no Y) at
    // the nearest car's side, one point of `SWEEP_Y` every 2.5 s, so a capture shows where the chrome handle is.
    if sweep_on() && !in_vehicle {
        if let (Some(&(h0, _)), Some(_)) = (near.first(), eye) {
            let mut last_sweep = SWEEP_LAST.lock().unwrap_or_else(|e| e.into_inner());
            if !super::play::cinematic() {
                // s33 doors-h1: the car is locked at the sweep's start (the nearest car changes as the player walks;
                // doors-sw1..4 stopped there). Its rows come from the scan while it is in range.
                let t0 = *SWEEP_T0.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(|| (Instant::now(), h0));
                let (t_start, h) = t0;
                if let Some(&(_, rows)) = near.iter().find(|(v, _)| *v == h) {
                    let k = (t_start.elapsed().as_secs_f32() / sweep_hold_s()) as usize;
                    if let Some(&(y, z)) = sweep_pts().get(k) {
                        let w = add(rows[3], add(scale(rows[0], sweep_x()), add(scale(rows[1], y), scale(rows[2], z))));
                        if let Some(local) = super::skel::world_to_local(w) {
                            let orientation = grips[1].map_or([0.0, 0.0, 0.0, 1.0], |g| g.orientation);
                            grips[1] = Some(Posef { orientation, position: local });
                            pad.grab[1] = 0.0;
                        }
                        if last_sweep.replace(k) != Some(k) {
                            tracing::info!(k, y, z, car = format_args!("{h:#x}"), "VR: door sweep: the hand at the car's side (car frame y, z; x = -handle_x)");
                        }
                    }
                }
            }
        }
    }
    // The scripted check: the right hand walks to the nearest handle, squeezes, pulls; then the inside handle.
    if let (Some(_), Some(eye), false) = (test_pull(), eye, sweep_on()) {
        if !live.test_done && !doors.is_empty() && (live.test_t0.is_some() || !super::play::cinematic()) {
            // one clock per phase (outside, then inside after the entry)
            if live.test_in != in_vehicle {
                live.test_in = in_vehicle;
                live.test_t0 = None;
                live.test_key = None;
            }
            // (session 34 `grab18`: a clock started in the cinematic was past the squeeze when the doors came: the
            // approach starts again whenever 4.5 s pass without a hold)
            let holding = live.state.hold.iter().any(|h| h.door.is_some());
            if live.test_t0.is_some_and(|t0| t0.elapsed().as_secs_f32() > 4.5) && !holding {
                live.test_t0 = Some(Instant::now());
                live.test_key = None;
            }
            live.test_t0.get_or_insert_with(Instant::now);
            // (session 34 `grab15`: the clock started in a 0.5 s gap of the save's idle cinematic, before any door was
            // offered, and the test ran out on no door: a door that is not offered restarts the phase)
            if live.test_key.is_some_and(|k| !doors.iter().any(|d| (d.vehicle, d.seat) == k)) {
                live.test_key = None;
                live.test_t0 = Some(Instant::now());
            }
            let t = live.test_t0.map_or(0.0, |t0| t0.elapsed().as_secs_f32());
            let key = *live.test_key.get_or_insert_with(|| {
                doors
                    .iter()
                    .min_by(|a, b| doors::reach(a, eye).total_cmp(&doors::reach(b, eye)))
                    .map_or((0, Some(255)), |d| (d.vehicle, d.seat))
            });
            let nearest = |d: &[Door]| -> Option<Door> { d.iter().find(|d| (d.vehicle, d.seat) == key).copied() };
            // the test's hand: a world target, placed in the controller's raw local space
            let mut put = |grips: &mut [Option<Posef>; 2], w: [f32; 3], grab: f32| {
                if let Some(local) = super::skel::world_to_local(w) {
                    let orientation = grips[1].map_or([0.0, 0.0, 0.0, 1.0], |g| g.orientation);
                    grips[1] = Some(Posef { orientation, position: local });
                    pad.grab[1] = grab;
                }
            };
            if !in_vehicle {
                if let Some(d) = nearest(&doors) {
                    // approach from outside, squeeze at the handle, then swing it round the hinge (the arc)
                    let (p, grab) = if t < 1.5 {
                        (add(d.handle, scale(d.open_dir, 0.3 * (1.0 - t / 1.5))), 0.0)
                    } else if t < 2.5 {
                        (d.handle, 0.9)
                    } else {
                        let k = ((t - 2.5) / 1.5).clamp(0.0, 1.0);
                        (arc_point(&d, 45.0 * k), 0.9)
                    };
                    put(grips, p, grab);
                }
            } else if let Some(d) = nearest(&doors) {
                // inside: walk to the inside handle at the door, squeeze, push outward (the same arc)
                let (p, grab) = if t < 1.0 {
                    (add(d.handle, scale(d.open_dir, -0.25)), 0.0)
                } else if t < 1.5 {
                    (d.handle, 0.9)
                } else {
                    let k = ((t - 1.5) / 1.5).clamp(0.0, 1.0);
                    (arc_point(&d, 45.0 * k), 0.9)
                };
                put(grips, p, grab);
            }
            if t > 8.0 && in_vehicle {
                live.test_done = true;
            }
            if t > 12.0 {
                live.test_done = true;
            }
        }
    }
    let hands: [Option<([f32; 3], f32)>; 2] = std::array::from_fn(|h| {
        if wheel_hands[h] {
            return None;
        }
        let g = grips[h]?;
        Some((to_world_hand(g)?, pad.grab[h]))
    });
    // The door each hand is in (a grab's door): inside the car the old reach to the inside handles; outside the car's
    // front door panel the hand is in (the nearest panel when two overlap; never a car the hand is not in).
    let hits: [Option<usize>; 2] = std::array::from_fn(|h| {
        let (p, _) = hands[h]?;
        if in_vehicle {
            doors.iter().enumerate().filter(|(_, d)| doors::reach(d, p) < doors::REACH_M).min_by(|a, b| doors::reach(a.1, p).total_cmp(&doors::reach(b.1, p))).map(|(i, _)| i)
        } else {
            doors
                .iter()
                .enumerate()
                .filter(|(i, d)| zones[*i].is_some_and(|z| in_zone(&z, p)) && doors::reach(d, p).is_finite())
                .min_by(|a, b| doors::reach(a.1, p).total_cmp(&doors::reach(b.1, p)))
                .map(|(i, _)| i)
        }
    });
    // Session 33 doors trace (`VICTORY_VR_DOOR_TRACE=1`, every 50 ms): the nearest car (rows, position), the player, the
    // title's hands and ours, all in the CAR's frame (x right, y forward, z up, origin = the car's transform position).
    if trace_on() {
        trace(near.first().copied(), in_vehicle, &hands, grips, eye);
    }
    // The hint (item 3): the nearest handle of each hand within `HINT_M`; the ring is drawn in the raw local space
    // (`hands.rs`), facing the head.
    {
        let mut hint = Vec::new();
        if let (Some(h), Some(_)) = (head, eye) {
            for hand in hands.iter().flatten() {
                if let Some(d) = doors.iter().min_by(|a, b| doors::reach(a, hand.0).total_cmp(&doors::reach(b, hand.0))) {
                    if doors::reach(d, hand.0) < HINT_M {
                        if let Some(local) = super::skel::world_to_local(d.handle) {
                            hint.push((local, h.position));
                        }
                    }
                }
            }
        }
        *HINT.lock().unwrap_or_else(|e| e.into_inner()) = hint;
    }
    // The debug markers: the 8 handles nearest the eye, drawn at their local positions.
    if debug_on() {
        let marks: Vec<([f32; 3], [f32; 3], f32, f32)> = match eye {
            Some(eye) => {
                let mut v: Vec<&Door> = doors.iter().collect();
                v.sort_by(|a, b| doors::reach(a, eye).total_cmp(&doors::reach(b, eye)));
                v.iter()
                    .take(8)
                    .filter_map(|d| super::skel::world_to_local(d.handle))
                    .map(|p| (p, add(p, [0.0, 0.004, 0.0]), 0.02, super::hands::RIM))
                    .collect()
            }
            None => Vec::new(),
        };
        *MARKS.lock().unwrap_or_else(|e| e.into_inner()) = marks;
    }
    let Live { state, y_frames, last_log, retry, y_at, .. } = &mut *live;
    // Diagnostics (`VICTORY_VR_DOOR_DEBUG=1`, once in 2 s): the eye and the hands in the world, against the handles.
    // (its own clock: sharing `last_log` hid the "pulled far enough" lines in session 34 `grab2`)
    static FRAME_LOG: Mutex<Option<Instant>> = Mutex::new(None);
    let due = debug_on() && {
        let mut frame_log = FRAME_LOG.lock().unwrap_or_else(|e| e.into_inner());
        let due = frame_log.is_none_or(|t| t.elapsed().as_secs_f32() > 2.0) && eye.is_some();
        if due {
            *frame_log = Some(Instant::now());
        }
        due
    };
    if due {
        if let Some(eye) = eye {
            let cars: Vec<String> = doors
                .iter()
                .map(|d| format!("{:#x}@{:.1},{:.1},{:.1}", d.vehicle, d.handle[0], d.handle[1], d.handle[2]))
                .collect();
            tracing::info!(
                eye = ?eye.map(|v| (v * 100.0).round() / 100.0),
                doors = doors.len(),
                handles = %cars.join(" "),
                in_vehicle,
                "VR: door: frame"
            );
        }
    }
    let f: Frame = doors::step(state, &doors, hands, hits);
    for h in 0..2 {
        if f.tick[h] {
            super::xr::pulse(h, 0.3, 20);
        }
        if f.thunk[h] {
            super::xr::pulse(h, 0.5, 60);
        }
        if state.hold[h].door.is_some() && state.hold[h].swing > 3.0 {
            super::xr::pulse(h, 0.15, 40);
        }
    }
    if let Some(i) = f.enter {
        *y_frames = 12;
        *y_at = super::skel::entity_pos();
        for h in 0..2 {
            super::xr::pulse(h, 0.6, 80);
        }
        if last_log.is_none_or(|t| t.elapsed().as_secs_f32() > 0.5) {
            *last_log = Some(Instant::now());
            let car = doors.get(i).map_or(0, |d| d.vehicle);
            tracing::info!(door = i, car = format_args!("{car:#x}"), in_vehicle, doors = doors.len(), "VR: door: pulled far enough, the title's entry (Y)");
        }
    }
    // The title ignored the first Y in `doors-d9` (it came as a cinematic ended): while the door is open enough and we
    // are still outside, Y is pressed again about once a second, until we are in (or the hand lets go).
    let open = (0..2).any(|h| state.hold[h].door.is_some() && state.hold[h].swing >= doors::MAX_DEG * doors::ENTER_OPEN);
    let ped = super::skel::entity_pos();
    let still = match (*y_at, ped) {
        (Some(a), Some(b)) => (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f32>() < 0.05 * 0.05,
        _ => false,
    };
    if open && !in_vehicle && !super::play::cinematic() && still {
        if *retry == 0 {
            *retry = 75;
        } else {
            *retry -= 1;
            if *retry == 0 {
                *y_frames = (*y_frames).max(12);
                *y_at = ped;
                tracing::info!("VR: door: the title did not start the entry: Y again");
            }
        }
    } else {
        *retry = 0;
        if !still {
            *y_at = None;
        }
    }
    if *y_frames > 0 {
        *y_frames -= 1;
        pad.buttons |= BUTTON_Y;
    }
    static LAST_HOLD: AtomicU32 = AtomicU32::new(0);
    let held = (state.hold[0].door.is_some() as u32) | ((state.hold[1].door.is_some() as u32) << 1);
    if LAST_HOLD.swap(held, Relaxed) != held && held != 0 {
        let car = (0..2).find_map(|h| state.hold[h].door.and_then(|i| doors.get(i)).map(|d| d.vehicle)).unwrap_or(0);
        tracing::info!(held, car = format_args!("{car:#x}"), in_vehicle, "VR: door: handle grabbed");
    }
}

/// `VICTORY_VR_DOOR_TRACE=1` (session 33 doors, diagnostics): see `update`. One line every 50 ms while a car is near.
pub(crate) fn trace_on() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| std::env::var("VICTORY_VR_DOOR_TRACE").is_ok_and(|v| v.trim() != "0"))
}

fn trace(car: Option<(u32, [[f32; 3]; 4])>, in_vehicle: bool, hands: &[Option<([f32; 3], f32)>; 2], grips: &[Option<Posef>; 2], eye: Option<[f32; 3]>) {
    static AT: Mutex<Option<Instant>> = Mutex::new(None);
    let Some((h, rows)) = car else { return };
    {
        let mut at = AT.lock().unwrap_or_else(|e| e.into_inner());
        if at.is_some_and(|t| t.elapsed().as_secs_f32() < 0.05) {
            return;
        }
        *at = Some(Instant::now());
    }
    let to_car = |w: [f32; 3]| -> [f32; 3] {
        let d = add(w, scale(rows[3], -1.0));
        [dot(d, rows[0]), dot(d, rows[1]), dot(d, rows[2])]
    };
    let r3 = |v: [f32; 3]| -> [f32; 3] { [(v[0] * 1000.0).round() / 1000.0, (v[1] * 1000.0).round() / 1000.0, (v[2] * 1000.0).round() / 1000.0] };
    let th = super::skel::title_hands().unwrap_or([None, None]);
    let ped = super::skel::entity_pos();
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let t_ms = START.get_or_init(Instant::now).elapsed().as_millis() as u64;
    let ped_s = ped.map(|p| r3(to_car(p)));
    let ped_w = ped.map(r3);
    let hl = th[0].map(|w| (r3(w), r3(to_car(w))));
    let hr = th[1].map(|w| (r3(w), r3(to_car(w))));
    let ours = hands[1].map(|(w, g)| (r3(w), r3(to_car(w)), g));
    let ours0 = hands[0].map(|(w, _)| r3(to_car(w)));
    let raw = grips[1].map(|g| r3(g.position));
    tracing::info!(
        t_ms,
        car = format_args!("{h:#x}"),
        car_pos = ?r3(rows[3]),
        car_r = ?r3(rows[0]),
        car_f = ?r3(rows[1]),
        car_u = ?r3(rows[2]),
        ped_w = ?ped_w,
        ped_car = ?ped_s,
        in_vehicle,
        title_l_w = ?hl.map(|x| x.0),
        title_l_car = ?hl.map(|x| x.1),
        title_r_w = ?hr.map(|x| x.0),
        title_r_car = ?hr.map(|x| x.1),
        our_r_car = ?ours.map(|x| x.1),
        our_r_grab = ?ours.map(|x| x.2),
        our_l_car = ?ours0,
        raw_r = ?raw,
        eye_car = ?eye.map(|e| r3(to_car(e))),
        "VR: door trace"
    );
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
