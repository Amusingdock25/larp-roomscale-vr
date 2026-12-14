//! The title's camera for VR (ported from VIctory's `vrscan.rs`, depth stereo only; gta6 workspace,
//! session 26). Two hooks on build 1.0.2.1, each checked byte for byte:
//!
//! - the per-frame render setup at image offset `0xa81940` (no arguments): before it copies the
//!   title's global camera frame (`0xa02cf40`: rows right, forward, up, position; z up), the frame
//!   gets the comfort filters (`super::comfort`: head bob, snap turn) and the headset's head pose
//!   (orientation and position between the eyes, recentred); the title's own frame goes back if it
//!   did not write a new one (no drift);
//! - the camera update at `0x4a247e0` `(camera, ?, viewport)`: the headset's vertical field of view
//!   at camera `+0x50` (`VICTORY_VR_FOV`: unset = the headset's, `game`, or degrees) and depth of
//!   field off (f/1000 at `+0x70`; `VICTORY_VR_DOF=game` keeps the title's), put back after.
//!
//! - session 27: the gameplay camera commit at `0xf51cb0` `(camera frame)` (the only writer of the global frame,
//!   found in VIctory with a write watchpoint): after it, while aiming with the controllers, the global frame is
//!   turned onto the right controller's ray (`super::play::aimed_frame`), so the title aims where the hand points;
//!   the frame setup recognises that frame, makes the eyes from the title's own, and writes the aimed one back
//!   after it for the gameplay code.
//!
//! The pose each frame was set up with is queued and taken by its present ([`presented`]), so the
//! headset layer reports the pose the image was drawn from.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use larp_game::title_offsets;

use super::patch::{hook, title_image};
use super::xr::Posef;

const FRAME_SETUP_ENTRY: [u8; 23] = [
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0, 1, 0, 0, 0xc5, 0xf8, 0x29, 0xbc, 0x24, 0xf0, 0, 0, 0,
];
const CAMERA_UPDATE_ENTRY: [u8; 18] =
    [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x48, 0xc5, 0xf8, 0x29, 0x74, 0x24, 0x30, 0x4c, 0x89, 0xc6];

/// Gameplay camera commit `(camera frame)`: rcx only. push rsi, rdi; sub rsp, 0xf8; vmovaps [rsp+0xe0], xmm15.
const CAMERA_COMMIT_ENTRY: [u8; 18] = [0x56, 0x57, 0x48, 0x81, 0xec, 0xf8, 0, 0, 0, 0xc5, 0x78, 0x29, 0xbc, 0x24, 0xe0, 0, 0, 0];

static SETUP_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static COMMIT_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
/// While aiming: the frame pointer aim wrote and the title's own (15 floats compared: float 15, the position's w,
/// is written apart by the title).
static AIMED: Mutex<Option<([f32; 16], [f32; 16])>> = Mutex::new(None);
static UPDATE_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn install() {
    match hook(title_offsets::active().cam_frame_setup, &FRAME_SETUP_ENTRY, frame_setup as *const () as usize, &SETUP_TRAMPOLINE) {
        Ok(at) => tracing::info!(at = format_args!("{at:#x}"), "VR: frame-setup hook placed"),
        Err(why) => tracing::warn!(why, "VR: frame-setup hook not placed (no head tracking)"),
    }
    match hook(title_offsets::active().cam_update, &CAMERA_UPDATE_ENTRY, camera_update as *const () as usize, &UPDATE_TRAMPOLINE) {
        Ok(at) => tracing::info!(at = format_args!("{at:#x}"), "VR: camera-update hook placed"),
        Err(why) => tracing::warn!(why, "VR: camera-update hook not placed (title FOV, depth of field on)"),
    }
    match hook(title_offsets::active().cam_commit, &CAMERA_COMMIT_ENTRY, camera_commit as *const () as usize, &COMMIT_TRAMPOLINE) {
        Ok(at) => tracing::info!(at = format_args!("{at:#x}"), "VR: camera-commit hook placed (pointer aim)"),
        Err(why) => tracing::warn!(why, "VR: camera-commit hook not placed (no pointer aim)"),
    }
}

/// `VICTORY_VR_AIM_AT` (session 28): `commit` (default) = the aimed frame is handed to the commit itself (rcx), so the
/// title's values derived from the frame inside it (heading/pitch globals at 0xa951450/0xa02cff8 and others the
/// weapon code may read) follow the aim too; the camera director's own frame is put back after. `after` = session 27's
/// way: the global frame overwritten after the commit (the derived values stayed the title's: shots did not follow).
fn aim_in_commit() -> bool {
    static H: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *H.get_or_init(|| std::env::var("VICTORY_VR_AIM_AT").map_or(true, |v| v.trim() != "after"))
}

unsafe extern "system" fn camera_commit(a: usize, b: usize, c: usize, d: usize) -> usize {
    // SAFETY: the original function through its trampoline, with the registers it was called with.
    let original: unsafe extern "system" fn(usize, usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(COMMIT_TRAMPOLINE.load(Relaxed)) };
    let on = super::active() && a != 0;
    let src = a as *mut [f32; 16];
    // The director's frame (same layout as the global: rows right, forward, up, position).
    // SAFETY: rcx = the camera frame the commit copies into the global (at least 0x40 bytes; +0x5c/+0xa4 read too).
    let title_src = if on { Some(unsafe { *src }) } else { None };
    let pre = title_src.filter(|_| aim_in_commit()).and_then(|t| super::play::aimed_frame(&t));
    if let Some(f) = pre {
        // SAFETY: as above; the first 15 floats (the position's w stays the title's).
        unsafe { std::ptr::copy_nonoverlapping(f.as_ptr(), src.cast::<f32>(), 15) };
    }
    let ret = unsafe { original(a, b, c, d) };
    // Session 31: direct aim (the camera's own heading/pitch set for the next frame; `play::direct_aim`).
    if let Some(t) = title_src {
        direct_aim(&t);
    }
    super::skel::apply(1);
    if let (Some(_), Some(t)) = (pre, title_src) {
        // SAFETY: as above: the director's own frame back.
        unsafe { std::ptr::copy_nonoverlapping(t.as_ptr(), src.cast::<f32>(), 15) };
    }
    let mut aimed = AIMED.lock().unwrap_or_else(|e| e.into_inner());
    *aimed = None;
    // Session 28: the title camera's own direction, for the aim loop (`play::aim_loop`).
    if let Some(t) = title_src {
        super::play::set_title_frame(&t);
        super::camprobe::commit(&t);
    }
    if on && let Some(base) = title_image() {
        let m = (base + title_offsets::active().camera_frame) as *mut [f32; 16];
        // SAFETY: the title's global camera frame (image data, 64 bytes), just written by the title.
        unsafe {
            let global = *m;
            // Once: the global is a copy of the commit's frame (the eyes start from the title's frame by that).
            static CHECKED: std::sync::Once = std::sync::Once::new();
            if pre.is_none()
                && let Some(t) = title_src
            {
                CHECKED.call_once(|| {
                    let diff = (0..15).map(|i| (global[i] - t[i]).abs()).fold(0f32, f32::max);
                    tracing::info!(max_diff = diff, "VR: camera commit copies its frame to the global frame (0 = a copy)");
                });
            }
            let made = match (pre, title_src) {
                (Some(_), Some(t)) => {
                    let mut title = global;
                    title[..15].copy_from_slice(&t[..15]);
                    Some((global, title))
                }
                _ => super::play::aimed_frame(&global).filter(|_| !aim_in_commit()).map(|f| {
                    *m = f;
                    (f, global)
                }),
            };
            if let Some((f, title)) = made {
                *aimed = Some((f, title));
                static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let n = N.fetch_add(1, Relaxed);
                if n < 2 || n.is_power_of_two() {
                    let d = (0..3).map(|i| f[4 + i] * title[4 + i]).sum::<f32>().clamp(-1.0, 1.0).acos().to_degrees();
                    let moved = (0..3).map(|i| (f[12 + i] - title[12 + i]).powi(2)).sum::<f32>().sqrt();
                    tracing::info!(n, turned_deg = d, moved_m = moved, in_commit = pre.is_some(), "VR: pointer aim turned the gameplay camera frame");
                }
            }
        }
    }
    ret
}

// ---- Session 31: the gameplay camera's own heading and pitch ----
//
// Found with the camera probe (`VICTORY_VR_CAM_PROBE`, `tools/check/camprobe.py`, run s31 `cp2`): the gameplay director
// (`*(image + 0x99fece8)`) holds its active camera at `+0x230`; on foot in first person that camera keeps the world
// heading (radians, 0 = +y, i.e. the frame's yaw - 90 deg) at `+0x1090` (copies at `+0x1098`, `+0x109c`) and the pitch
// (radians) at `+0x1094`; the stick turns them each frame and the frame (and the weapon's aim) is built from them.

const DIR_ACTIVE_CAMERA: usize = 0x230;
const CAM_HEADING: usize = 0x1090;
const CAM_PITCH: usize = 0x1094;
const CAM_HEADING_COPIES: [usize; 2] = [0x1098, 0x109c];
/// The inputs the camera builds the above from each frame (`0x14420a0e0`: heading = (v + off) * scale of the value
/// record at +0x10c0, pitch likewise at +0x1260; value +8, scale +0xc (1), offset +0x10 (0)).
const CAM_HEADING_IN: usize = 0x10c8;
const CAM_PITCH_IN: usize = 0x1268;

/// The active gameplay camera, if its stored heading/pitch match the frame it just built (`t`, the director's frame):
/// a check that this camera keeps them where we think (other camera kinds: vehicles, cover, may not).
fn gameplay_camera(t: &[f32; 16]) -> Option<*mut f32> {
    let base = title_image()?;
    // SAFETY: image data (a pointer-sized global).
    let dir = unsafe { ((base + title_offsets::active().gameplay_director) as *const u64).read_unaligned() };
    let cam = super::skel::read(dir + DIR_ACTIVE_CAMERA as u64, 8).map(|b| u64::from_le_bytes(b[..8].try_into().unwrap_or_default()))?;
    let v = super::skel::read(cam + CAM_HEADING as u64, 16)?;
    let f = |i: usize| f32::from_le_bytes(v[i * 4..i * 4 + 4].try_into().unwrap_or_default());
    let (heading, pitch) = (f(0), f(1));
    let fw = [t[4], t[5], t[6]];
    let want_h = fw[1].atan2(fw[0]) - std::f32::consts::FRAC_PI_2;
    let want_p = fw[2].clamp(-1.0, 1.0).asin();
    let dh = (heading - want_h + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
    // Session 33 (shoot track, docs/s33/shoot.md): the frame is built BEFORE the auto-centre springs step in the same
    // frame, so while the aim moves the camera the stored heading/pitch lead the frame by the spring's step: s32's
    // 2 deg / 6 deg slack failed on every quick aim (the user's logs: "not usable (stick loop)" in the middle of aims,
    // back to found 50 ms later). Slack now `VICTORY_VR_DIRECT_TOL_DEG` (20) / 15 deg, and the copies must agree.
    let (tol_h, tol_p) = direct_tolerance();
    let dp = pitch - want_p;
    let ok = dh.abs() < tol_h && dp.abs() < tol_p && (f(2) - heading).abs() < 1e-3;
    if !ok {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 60 == 0 {
            tracing::info!(dh_deg = dh.to_degrees(), dp_deg = dp.to_degrees(), copies_ok = (f(2) - heading).abs() < 1e-3, "VR: direct aim: the camera's heading/pitch off the frame (see VICTORY_VR_DIRECT_TOL_DEG)");
        }
    }
    ok.then_some(cam as *mut f32)
}

/// Session 33: the slack (degrees) between the camera's stored heading/pitch and the frame it built (`VICTORY_VR_DIRECT_TOL_DEG`
/// heading, default 20; pitch 15).
fn direct_tolerance() -> (f32, f32) {
    static T: std::sync::OnceLock<(f32, f32)> = std::sync::OnceLock::new();
    *T.get_or_init(|| {
        let h = std::env::var("VICTORY_VR_DIRECT_TOL_DEG").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(20.0);
        (h.to_radians(), (h * 0.75).to_radians())
    })
}

fn direct_aim(t: &[f32; 16]) {
    let cam = gameplay_camera(t);
    // Diagnostic (`VICTORY_VR_WATCH_CAM_AIM=<hex offsets,..>`, default 1090,2cc0,2cf0): write watchpoints on the
    // camera's heading fields, once (the writers' code and stacks go to the log: "VR watch").
    if let (Some(c), Ok(v)) = (cam, std::env::var("VICTORY_VR_WATCH_CAM_AIM")) {
        static W: std::sync::Once = std::sync::Once::new();
        W.call_once(|| {
            let offs: Vec<usize> = if v.trim() == "1" {
                vec![0x1090, 0x2cc0, 0x2cf0]
            } else {
                v.split(',').filter_map(|x| usize::from_str_radix(x.trim().trim_start_matches("0x"), 16).ok()).collect()
            };
            tracing::info!(camera = format_args!("{:#x}", c as usize), ?offs, "VR: watching the gameplay camera's heading fields");
            let list: Vec<super::watch::Watch> =
                offs.iter().take(4).map(|&o| super::watch::Watch { at: c as usize + o, rw: 1, len: 4 }).collect();
            super::watch::arm(&list);
        });
    }
    super::play::set_direct_ok(cam.is_some());
    // Writing these fields does nothing (s31 runs ad1, ad2: the camera rebuilds them every frame from its heading/pitch
    // springs, the "auto-centre" object): the aim is set there instead (larp-hle `vehicle.rs` `ac_entered`, through
    // `super::direct_aim_target`). This check only says the gameplay camera is the one we know.
    let _ = (cam, CAM_HEADING_COPIES, CAM_HEADING_IN, CAM_PITCH_IN);
}

/// `VICTORY_VR_HEAD_TEST=yaw,pitch` (degrees; yaw + left, pitch + up): added to the head's orientation (checks
/// without a headset: e.g. `0,-60` looks down at the body).
fn head_test() -> Option<[f32; 4]> {
    static T: std::sync::OnceLock<Option<[f32; 4]>> = std::sync::OnceLock::new();
    *T.get_or_init(|| {
        let v: Vec<f32> =
            std::env::var("VICTORY_VR_HEAD_TEST").ok()?.split(',').filter_map(|s| s.trim().parse().ok()).collect();
        let [yaw, pitch] = v[..] else { return None };
        let (sy, cy) = (yaw.to_radians() * 0.5).sin_cos();
        let (sp, cp) = (pitch.to_radians() * 0.5).sin_cos();
        // about y (yaw) then about the new x (pitch): q = qy * qx.
        Some([cy * sp, sy * cp, -sy * sp, cy * cp])
    })
}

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

/// Poses of frames set up, not yet presented (oldest first).
static UNPRESENTED: Mutex<VecDeque<Option<Posef>>> = Mutex::new(VecDeque::new());
/// By presented frame (ring): (frame, pose it was set up with).
static PRESENTED: Mutex<[(u64, Option<Posef>); 16]> = Mutex::new([(0, None); 16]);
/// The poses of the eye images last handed to the headset.
static SHOWN: Mutex<[Option<Posef>; 2]> = Mutex::new([None; 2]);

/// At the title's present of `frame` (its thread, frame order): the pose its setup used.
pub(crate) fn presented(frame: u64) -> Option<Posef> {
    let pose = UNPRESENTED.lock().unwrap_or_else(|e| e.into_inner()).pop_front().flatten();
    PRESENTED.lock().unwrap_or_else(|e| e.into_inner())[(frame % 16) as usize] = (frame, pose);
    pose
}

pub(crate) fn pose_of(frame: u64) -> Option<Posef> {
    let p = PRESENTED.lock().unwrap_or_else(|e| e.into_inner())[(frame % 16) as usize];
    (p.0 == frame).then_some(p.1).flatten()
}

/// The eye images now handed over show `centre` with the eyes `ipd` apart.
pub(crate) fn set_shown(centre: Option<Posef>, ipd: f32) {
    let poses = centre.map(|c| {
        [-0.5f32, 0.5].map(|side| {
            let off = super::xr::rotate(c.orientation, [side * ipd, 0.0, 0.0]);
            Posef { orientation: c.orientation, position: std::array::from_fn(|i| c.position[i] + off[i]) }
        })
    });
    *SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = match poses {
        Some([l, r]) => [Some(l), Some(r)],
        None => [None, None],
    };
}

pub(crate) fn shown_poses() -> [Option<Posef>; 2] {
    *SHOWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Spherical blend of two poses (`t` 0 = `a`): a generated frame's pose between its two frames.
pub(crate) fn blend(a: Posef, b: Posef, t: f32) -> Posef {
    let (qa, mut qb) = (a.orientation, b.orientation);
    let mut dot: f32 = (0..4).map(|i| qa[i] * qb[i]).sum();
    if dot < 0.0 {
        qb = qb.map(|v| -v);
        dot = -dot;
    }
    let q: [f32; 4] = std::array::from_fn(|i| qa[i] + t * (qb[i] - qa[i]));
    let l = q.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-6);
    let _ = dot;
    Posef { orientation: q.map(|v| v / l), position: std::array::from_fn(|i| a.position[i] + t * (b.position[i] - a.position[i])) }
}

unsafe extern "system" fn frame_setup() {
    // What we wrote last and what the title had there.
    static LAST: Mutex<Option<([f32; 16], [f32; 16])>> = Mutex::new(None);
    if super::active()
        && let Some(base) = title_image()
    {
        let m = (base + title_offsets::active().camera_frame) as *mut [f32; 16];
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the title's global camera frame (image data, 64 bytes).
        unsafe {
            let mut f = *m;
            if let Some((a, title)) = *AIMED.lock().unwrap_or_else(|e| e.into_inner())
                && a[..15] == f[..15]
            {
                // Pointer aim turned the gameplay frame: the eyes start from the title's.
                f[..15].copy_from_slice(&title[..15]);
            } else if let Some((wrote, title)) = *last
                && wrote == f
            {
                f = title;
            }
            let title = f;
            // Session 32: the comfort blink measures the title's own camera motion (`blink.rs`).
            super::blink::observe(&title);
            // Session 30: the theatre: the title's own shot, no head pose (shown on a screen, `play::theatre`).
            let theatre = super::play::theatre();
            let hold = if theatre { 0.0 } else { super::comfort::title_frame(&mut f) };
            if let Some((yaw, pitch)) = super::play::view_hold() {
                // Session 28: the aim loop holds the view on the body frame while it steers the title's camera.
                let (r, fw, u) = super::play::basis(yaw, pitch);
                f[0..3].copy_from_slice(&r);
                f[4..7].copy_from_slice(&fw);
                f[8..11].copy_from_slice(&u);
            } else if hold != 0.0 {
                let (s, c) = hold.sin_cos();
                for row in [0usize, 4, 8] {
                    let (x, y) = (f[row], f[row + 1]);
                    f[row] = c * x - s * y;
                    f[row + 1] = s * x + c * y;
                }
            }
            // Session 30: `VICTORY_VR_EYE_OFFSET=<up>,<forward>` (metres): the eyes (and the hands with them, so the arms
            // keep their shape) moved against Jason's body, world up and the view's level forward. Default 0, 0.
            // Session 38: + the crouch's eye lift on foot (`crouch.rs`: Jason's crouch hunches his head to his shoulders).
            let (lift, pull) = if super::play::in_vehicle() { (0.0, 0.0) } else { super::crouch::eye_correction() };
            let offset = match eye_offset(super::play::in_vehicle()) {
                Some((up, fwd)) => Some((up + lift, fwd + pull)),
                None => (lift != 0.0 || pull != 0.0).then_some((lift, pull)),
            };
            if !theatre && let Some((up, fwd)) = offset {
                let h = (f[4].hypot(f[5])).max(1e-4);
                f[12] += fwd * f[4] / h;
                f[13] += fwd * f[5] / h;
                f[14] += up;
            }
            let (r, fw, u) = ([f[0], f[1], f[2]], [f[4], f[5], f[6]], [f[8], f[9], f[10]]);
            // Session 29: the LOCAL -> world mapping of this frame (Jason's arms to the controllers).
            super::skel::set_map(&f);
            let raw = super::xr::centre_pose();
            {
                let mut q = UNPRESENTED.lock().unwrap_or_else(|e| e.into_inner());
                q.push_back(raw);
                while q.len() > 4 {
                    q.pop_front();
                }
            }
            if let Some(p) = raw.filter(|_| !theatre) {
                let (mut orientation, position) = super::comfort::recentred(p.orientation, p.position);
                if let Some(t) = head_test() {
                    orientation = qmul(orientation, t);
                }
                super::comfort::set_head_yaw(super::comfort::yaw_of(orientation));
                // OpenXR (x right, y up, -z forward) -> the game camera's axes.
                let g = |v: [f32; 3]| -> [f32; 3] { std::array::from_fn(|i| v[0] * r[i] + v[1] * u[i] - v[2] * fw[i]) };
                let rot = |v| super::xr::rotate(orientation, v);
                let (r2, f2, u2) = (g(rot([1.0, 0.0, 0.0])), g(rot([0.0, 0.0, -1.0])), g(rot([0.0, 1.0, 0.0])));
                let at = g(position);
                for i in 0..3 {
                    f[i] = r2[i];
                    f[4 + i] = f2[i];
                    f[8 + i] = u2[i];
                    f[12 + i] += at[i];
                }
            }
            *m = f;
            *last = Some((f, title));
        }
    }
    super::skel::apply(2);
    // SAFETY: the trampoline runs the function's first bytes and jumps back.
    let original: unsafe extern "system" fn() = unsafe { std::mem::transmute(SETUP_TRAMPOLINE.load(Relaxed)) };
    unsafe { original() };
    super::skel::apply(4);
    // Pointer aim: the gameplay code (between this setup and the next commit) sees the aimed frame again.
    if let (Some((a, _)), Some(base)) = (*AIMED.lock().unwrap_or_else(|e| e.into_inner()), title_image()) {
        // SAFETY: the title's global camera frame, as above.
        unsafe { std::ptr::copy_nonoverlapping(a.as_ptr(), (base + title_offsets::active().camera_frame) as *mut f32, 15) };
    }
}

/// `VICTORY_VR_EYE_OFFSET=<up>,<forward>` (session 30) on foot; session 32: `VICTORY_VR_CAR_EYE_OFFSET` in vehicles.
/// s33 `ui`: the up part is the menu's "Eye height" (live, both on foot and in cars unless the car variable is set);
/// the forward part stays an environment value (read once).
fn eye_offset(vehicle: bool) -> Option<(f32, f32)> {
    fn parse(name: &str) -> Option<(f32, f32)> {
        let v: Vec<f32> = std::env::var(name).ok()?.split(',').filter_map(|s| s.trim().parse().ok()).collect();
        match v[..] {
            [up] => Some((up, 0.0)),
            [up, fwd, ..] => Some((up, fwd)),
            _ => None,
        }
    }
    static FOOT_FWD: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    static CAR: std::sync::OnceLock<Option<(f32, f32)>> = std::sync::OnceLock::new();
    let fwd = *FOOT_FWD.get_or_init(|| parse("VICTORY_VR_EYE_OFFSET").map_or(0.0, |(_, f)| f));
    let car = *CAR.get_or_init(|| parse("VICTORY_VR_CAR_EYE_OFFSET"));
    let up = super::settings::num(super::settings::EYE_UP);
    let (up, fwd) = match car {
        Some((cu, cf)) if vehicle => (cu, cf),
        _ => (up, fwd),
    };
    (up != 0.0 || fwd != 0.0).then_some((up, fwd))
}

enum Fov {
    Game,
    Hmd,
    Degrees(f32),
}

fn fov_setting() -> &'static Fov {
    static S: std::sync::OnceLock<Fov> = std::sync::OnceLock::new();
    S.get_or_init(|| match std::env::var("VICTORY_VR_FOV").ok().as_deref().map(str::trim) {
        None | Some("hmd") => Fov::Hmd,
        Some("game") => Fov::Game,
        Some(v) => v.parse().map_or(Fov::Game, Fov::Degrees),
    })
}

unsafe extern "system" fn camera_update(camera: *mut u8, b: *mut u8, viewport: *mut u8) {
    let on = super::active();
    // Session 30: in the theatre the title keeps its own FOV and depth of field (a shot shown on a screen); the eye
    // images still cover the headset's FOV (the layer).
    let theatre = on && super::play::theatre();
    // SAFETY: the title's camera, at least 0xa4 bytes (it writes +0xa0): +0x50 vertical FOV (deg),
    // +0x70 f-number of its depth of field.
    let (fov_at, dof_at) = unsafe { (camera.add(0x50) as *mut f32, camera.add(0x70) as *mut f32) };
    let (game_fov, game_dof) = unsafe { (*fov_at, *dof_at) };
    let fov = if on && !theatre {
        match fov_setting() {
            Fov::Game => None,
            Fov::Hmd => super::xr::hmd_vfov_deg(),
            Fov::Degrees(d) => Some(*d),
        }
        .filter(|_| (5.0..170.0).contains(&game_fov))
    } else {
        None
    };
    static DOF_OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let dof_off = on && !theatre && *DOF_OFF.get_or_init(|| std::env::var("VICTORY_VR_DOF").map_or(true, |v| v != "game"));
    // SAFETY: as above.
    unsafe {
        if let Some(f) = fov {
            *fov_at = f;
        }
        if dof_off {
            *dof_at = 1000.0;
        }
    }
    if theatre {
        if let Some(h) = super::xr::hmd_vfov_deg() {
            super::xr::set_game_vfov(h);
        }
    } else if on {
        super::xr::set_game_vfov(fov.unwrap_or(game_fov));
    }
    // SAFETY: the original function through its trampoline.
    let original: unsafe extern "system" fn(*mut u8, *mut u8, *mut u8) =
        unsafe { std::mem::transmute(UPDATE_TRAMPOLINE.load(Relaxed)) };
    unsafe { original(camera, b, viewport) };
    // SAFETY: as above.
    unsafe {
        if fov.is_some() {
            *fov_at = game_fov;
        }
        if dof_off {
            *dof_at = game_dof;
        }
    }
}

/// The global camera frame's position (as the title last wrote it, or as the frame setup left it: the eyes' centre).
pub(crate) fn title_camera_position() -> Option<[f32; 3]> {
    let base = title_image()?;
    // SAFETY: the title's global camera frame (image data).
    let f = unsafe { *((base + title_offsets::active().camera_frame) as *const [f32; 16]) };
    Some([f[12], f[13], f[14]])
}
