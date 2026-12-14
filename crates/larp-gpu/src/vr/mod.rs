//! VR for larp (gta6 workspace, session 26; a port of VIctory's VR mod: docs/vr-mod.md in the
//! workspace). `VICTORY_VR_XR=1` (set by the workspace's `VR=1 tools/run-larp.sh`):
//!
//! - OpenXR through Proton's `wineopenxr.dll` to the host runtime (Monado in its own sandbox),
//!   a session on our D3D12 device with a queue and thread of its own ([`xr`]);
//! - the title renders one view a frame from the headset's head pose ([`cam`]: hooks on the
//!   title's camera setup; field of view from the headset, depth of field off, head bob out);
//! - both eyes are drawn from each picture shown and its depth ([`eyes`]: "depth stereo"), also
//!   from the pictures larp's frame generation makes between the title's frames, so each eye gets
//!   the full shown rate;
//! - controllers on the title's pad 0 (`larp_hle` gameinput: [`pad`]), haptics from the title's
//!   rumble ([`rumble`]), comfort switches ([`comfort`]).
#![allow(dead_code)]

pub(crate) mod blink;
pub(crate) mod cam;
pub(crate) mod camprobe;
pub(crate) mod crouch;
pub mod comfort;
pub mod doorplay;
pub mod doors;
pub(crate) mod eyes;
pub(crate) mod hands;
pub(crate) mod patch;
pub mod watch;
pub mod play;
pub mod skel;
pub(crate) mod shoot;
pub(crate) mod settings;
pub(crate) mod ui;
pub(crate) mod ui_paint;
pub(crate) mod steer;
mod rootstring;
pub(crate) mod xr;

pub use play::set_game_state;
pub use xr::VrPad;
pub use xr::{feed_script, script_on};

/// When VR was installed (process start, near enough: larp's input script times count from there too).
pub(crate) static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// Seconds since process start (about).
pub(crate) fn since_start() -> f32 {
    START.get().map_or(0.0, |t| t.elapsed().as_secs_f32())
}

/// Session 32: the title's two full-screen blur composite passes (shader container hashes of build 1.0.2.1): dropping them leaves the picture unblurred under the
/// weapon wheel (s32 `bl1`) with nothing else seen to change (`car-bl`, `th-bl2`, `mn-bl`: the pause menu).
pub(crate) const SCREEN_BLUR_COMPOSITES: &[&str] = &["75a4cb4d44ec7302", "2b628d3a190a187b"];

/// Whether the screen blur composites are dropped: in VR unless `VICTORY_VR_SCREEN_BLUR=1`.
pub(crate) fn screen_blur_dropped() -> bool {
    static D: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *D.get_or_init(|| on() && std::env::var("VICTORY_VR_SCREEN_BLUR").map_or(true, |v| v != "1"))
}

/// VR asked for (`VICTORY_VR_XR=1`).
pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_VR_XR").is_ok_and(|v| v == "1"))
}

/// VR asked for and the hooks placed.
pub(crate) fn active() -> bool {
    on() && patch::title_image().is_some()
}

/// Once the title image is mapped, before it runs (`apps/larp` `run.rs`): the camera hooks.
pub fn install(base: usize) {
    if !on() {
        return;
    }
    patch::BASE.store(base, std::sync::atomic::Ordering::Relaxed);
    let _ = START.set(std::time::Instant::now());
    cam::install();
    tracing::info!("VR: on (VICTORY_VR_XR=1): depth stereo, headset FOV, first person");
}

/// At each of the title's presents (its thread): starts the OpenXR side once.
pub(crate) fn presented() {
    if on() {
        skel::note("present");
        xr::presented();
    }
}

/// The controllers as a pad, for the title's pad 0.
pub fn pad() -> Option<VrPad> {
    if on() { xr::pad() } else { None }
}

/// Session 32: the controllers have been read at least once (the title's pad 0 then stays connected while they rest).
pub fn pad_seen() -> bool {
    on() && xr::pad_seen()
}

/// The title's pad rumble (motor speeds), for the controllers' haptics.
pub fn rumble(low: u16, high: u16) {
    if on() {
        xr::rumble(low, high);
    }
}

/// Session 31: while the VR aim loop aims directly, the gameplay camera's heading and pitch (radians; heading = the
/// frame's yaw - 90 deg) for its heading/pitch springs (larp-hle `vehicle.rs` auto-centre hook, on foot).
pub fn direct_aim_target() -> Option<(f32, f32)> {
    if on() { play::direct_aim() } else { None }
}

/// Keys: F1 the VR menu (open / close; session 33 `ui`), F8 head-bob filter on/off, F9 recentre.
pub fn key(vk: u8) {
    if !on() {
        return;
    }
    match vk {
        0x70 => ui::toggle(),
        0x77 => comfort::toggle_bob(),
        0x78 => comfort::recentre(),
        _ => {}
    }
}

/// Session 28 (the skeleton probe): the title camera's position now (world, from the global camera frame).
pub fn title_camera_position() -> Option<[f32; 3]> {
    cam::title_camera_position()
}
