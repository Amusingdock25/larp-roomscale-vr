//! Session 38: crouch by crouching (`VICTORY_VR_CROUCH`, menu Body, default on). The title's crouch is a toggle (B on
//! foot, unarmed; with a weapon B reloads). The player's standing head height is learnt from the headset (an upper
//! envelope: rises over ~1 s, so a physical jump barely moves it; sinks 3 mm/s, so a long crouch does not become the
//! new standing; taken anew at each recentre); a head `VICTORY_VR_CROUCH_DROP` (default 0.30 m) under it for 0.15 s is
//! a crouch, back above 60 % of that is standing. On those edges only (a crouch toggled with the button stays as it
//! is), B is pressed when Jason is not already in that stance. Jason's stance is read from his own skeleton (the
//! shoulders' height in his model, `skel.rs`), so a press the title ignored is retried once and a press is never sent
//! twice; without the skeleton (body arms off) one press per edge.
//!
//! `VICTORY_VR_CROUCH_ARMED=1`: also with a weapon in hand (B reloads there, so off by default).
//! `VICTORY_VR_CROUCH_LOG=1`: a line per frame with the head drop and the shoulders (`VR crouch:`).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::xr::{BUTTON_B, Posef, VrPad};

fn env_f32(name: &str, default: f32) -> f32 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

fn env_on(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v.trim() == "1")
}

/// Jason's shoulders' height in his model (m), as the body code last read his skeleton, and when.
static SHOULDERS: Mutex<Option<(f32, Instant)>> = Mutex::new(None);

/// From `skel.rs` each frame it reads Jason's skeleton: the mean height of his clavicles in his model (z up).
pub(crate) fn note_shoulders(z: f32) {
    if z.is_finite() {
        *SHOULDERS.lock().unwrap_or_else(|e| e.into_inner()) = Some((z, Instant::now()));
    }
}

/// The shoulders' height read in the last 0.3 s.
fn shoulders() -> Option<f32> {
    (*SHOULDERS.lock().unwrap_or_else(|e| e.into_inner()))
        .filter(|(_, at)| at.elapsed() < Duration::from_millis(300))
        .map(|(z, _)| z)
}

struct State {
    /// The learnt standing head height (LOCAL y, m) and the last update.
    stand: Option<f32>,
    at: Option<Instant>,
    /// The recentre count `stand` was learnt under.
    recentres: u32,
    /// The head under the crouch line since.
    low_since: Option<Instant>,
    /// The player crouches (with hysteresis).
    crouched: bool,
    /// Jason's standing shoulder height (learnt like `stand`, on foot only).
    title_stand: Option<f32>,
    /// A stance asked for on an edge: (crouched, asked at, presses sent, the last press and Jason's shoulders then).
    want: Option<(bool, Instant, u8, Option<(Instant, Option<f32>)>)>,
    /// B held until.
    press_until: Option<Instant>,
}

static STATE: Mutex<State> = Mutex::new(State {
    stand: None,
    at: None,
    recentres: u32::MAX,
    low_since: None,
    crouched: false,
    title_stand: None,
    want: None,
    press_until: None,
});

/// Counted crouch presses (the log's `presses=`).
static PRESSES: AtomicU32 = AtomicU32::new(0);

/// Jason's stance as last read: 0 unknown, 1 standing, 2 crouched.
static TITLE_STANCE: AtomicU32 = AtomicU32::new(0);

/// The eyes' correction while Jason crouches (m, f32 bits: up, forward), and its state.
static LIFT: AtomicU32 = AtomicU32::new(0);
static PULL: AtomicU32 = AtomicU32::new(0);

struct LiftState {
    /// Jason's standing eyes against his shoulders (model forward, up), learnt.
    stand: Option<[f32; 2]>,
    /// The correction now (up, forward) and the last update.
    now: [f32; 2],
    at: Option<Instant>,
    /// The last raw sample (for the log).
    raw: [f32; 2],
}

static LIFT_STATE: Mutex<LiftState> = Mutex::new(LiftState { stand: None, now: [0.0; 2], at: None, raw: [0.0; 2] });

/// Session 38 (`c-crouch2`/`c-crouch3`: in the title's crouch Jason's arms, which we pose from his shoulders to the
/// controllers, ran past the eyes and filled the view): while he crouches, the eyes (and the hands with them, `cam.rs`)
/// are moved so they stand against his shoulders as when he stands: lifted by how much his eyes-above-shoulders fell
/// short and pulled back by how far they went ahead (his head pitches forward in the crouch). `VICTORY_VR_CROUCH_LIFT=0`
/// off.
/// From `skel.rs` each frame: the eyes against the mid-shoulders (model forward, up) with our own correction taken out.
pub(crate) fn note_eye_rel(fwd: f32, up: f32) {
    if !fwd.is_finite() || !up.is_finite() || std::env::var("VICTORY_VR_CROUCH_LIFT").is_ok_and(|v| v.trim() == "0") {
        return;
    }
    let mut g = LIFT_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let dt = g.at.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.1));
    g.at = Some(now);
    g.raw = [fwd, up];
    let stance = TITLE_STANCE.load(Relaxed);
    let on_foot = !super::play::in_vehicle() && !super::play::theatre();
    if stance == 1 && on_foot {
        // Standing: learnt over ~2 s.
        let k = 1.0 - (-dt / 2.0).exp();
        g.stand = Some(match g.stand {
            None => [fwd, up],
            Some(s) => [s[0] + k * (fwd - s[0]), s[1] + k * (up - s[1])],
        });
    }
    let target = match (g.stand, stance) {
        (Some(s), 2) if on_foot => [(s[1] - up).clamp(0.0, 0.5), (s[0] - fwd).clamp(-0.5, 0.0)],
        _ => [0.0, 0.0],
    };
    let k = 1.0 - (-dt / 0.25).exp();
    for i in 0..2 {
        g.now[i] += k * (target[i] - g.now[i]);
    }
    LIFT.store(g.now[0].to_bits(), Relaxed);
    PULL.store(g.now[1].to_bits(), Relaxed);
}

/// The eyes' correction now (m): (up, forward), for `cam.rs`.
pub(crate) fn eye_correction() -> (f32, f32) {
    (f32::from_bits(LIFT.load(Relaxed)), f32::from_bits(PULL.load(Relaxed)))
}

/// An upper envelope: rises toward `v` with a 1 s time constant, sinks at most `sink` m/s, and only while `v` is
/// within `hold` under it (a value further down, a crouch, does not pull it down).
fn envelope(e: &mut Option<f32>, v: f32, dt: f32, sink: f32, hold: f32) -> f32 {
    let x = match *e {
        None => v,
        Some(x) if v > x => x + (v - x) * (1.0 - (-dt / 1.0).exp()),
        Some(x) if v > x - hold => (x - sink * dt).max(v),
        Some(x) => x,
    };
    *e = Some(x);
    x
}

/// Jason's shoulders under his standing height by this much = crouched (`VICTORY_VR_CROUCH_TITLE_DROP`, default 0.30 m;
/// measured `c-crouch1`: ~0.46 m standing, ~-0.15 crouched, in his model).
fn title_drop() -> f32 {
    env_f32("VICTORY_VR_CROUCH_TITLE_DROP", 0.30)
}

/// Whether Jason crouches now, from his shoulders against his learnt standing height, or `None` when his skeleton is
/// not read.
fn title_crouched(st: &mut State, dt: f32, on_foot: bool) -> Option<bool> {
    let z = shoulders()?;
    if on_foot {
        envelope(&mut st.title_stand, z, dt, 0.003, title_drop());
    }
    let stand = st.title_stand?;
    Some(z < stand - title_drop())
}

/// The player's crouch line: this far under the standing head height (`VICTORY_VR_CROUCH_DROP`, default 0.30 m).
fn drop_line_m() -> f32 {
    env_f32("VICTORY_VR_CROUCH_DROP", 0.30).clamp(0.1, 0.8)
}

/// Each display slot, from `play::update`: may hold B on `pad` (after the other gestures, before the title gets it).
pub(crate) fn update(pad: &mut VrPad, head: Option<Posef>) {
    let now = Instant::now();
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let dt = st.at.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.1));
    st.at = Some(now);
    let on_foot = !super::play::in_vehicle() && !super::play::cinematic() && !super::play::theatre();
    let title = title_crouched(&mut st, dt, on_foot);
    TITLE_STANCE.store(match title { None => 0, Some(false) => 1, Some(true) => 2 }, Relaxed);
    let Some(head) = head else { return };
    if env_on("VICTORY_VR_CROUCH_LOG") {
        let (eye_stand, eye_raw, corr) = {
            let l = LIFT_STATE.lock().unwrap_or_else(|e| e.into_inner());
            (l.stand, l.raw, l.now)
        };
        tracing::info!(head_y = head.position[1], stand_m = ?st.stand, shoulders = ?shoulders(), title_stand = ?st.title_stand, title = ?title, on_foot, ?eye_stand, ?eye_raw, ?corr, "VR crouch: (eyes vs shoulders: model forward, up; correction: up, forward)");
    }
    if !super::settings::flag(super::settings::CROUCH) {
        st.want = None;
        st.press_until = None;
        return;
    }
    // A recentre (F9, both stick clicks, the menu's height calibration) starts the standing height anew.
    let recentres = super::comfort::recentres();
    if st.recentres != recentres {
        st.recentres = recentres;
        st.stand = None;
        st.low_since = None;
        st.crouched = false;
    }
    let y = head.position[1];
    let stand = envelope(&mut st.stand, y, dt, 0.003, 0.6 * drop_line_m());
    let drop_line = drop_line_m();
    let drop = stand - y;
    let was = st.crouched;
    if !st.crouched {
        if drop > drop_line {
            let since = *st.low_since.get_or_insert(now);
            st.crouched = now.duration_since(since) >= Duration::from_millis(150);
        } else {
            st.low_since = None;
        }
    } else if drop < 0.6 * drop_line {
        st.crouched = false;
        st.low_since = None;
    }
    let allowed = on_foot
        && !super::play::wheel_open()
        && (super::play::armed() == Some(false) || env_on("VICTORY_VR_CROUCH_ARMED"));
    if st.crouched != was {
        tracing::info!(crouched = st.crouched, drop_m = drop, stand_m = stand, title = ?title, allowed, "VR crouch: the player's stance changed");
        st.want = (allowed && title != Some(st.crouched)).then_some((st.crouched, now, 0, None));
    }
    // The press asked for: until Jason is in that stance; a second press only when, 1.2 s after the first, his shoulders
    // have not moved 5 cm toward it (the title ignored the press; standing up takes over a second: c-crouch1's retry at
    // 0.9 s crouched him again mid-way), only with his stance known; given up after 3.5 s or when crouching is no longer
    // allowed (a car, a menu, a weapon drawn).
    if let Some((target, asked, sent, last)) = st.want {
        let done = title == Some(target);
        let expired = now.duration_since(asked) > Duration::from_millis(3500);
        if done || expired || !allowed {
            if !done {
                tracing::info!(target, ?title, sent, allowed, "VR crouch: Jason did not follow (given up)");
            } else {
                tracing::info!(target, sent, ms = now.duration_since(asked).as_millis() as u64, "VR crouch: Jason followed");
                // His camera moves with him now: the head's own drop out of the view quickly (no double drop).
                super::comfort::settle_quick(1.5);
            }
            st.want = None;
        } else {
            let z = shoulders();
            let unmoved = last.is_some_and(|(t, z0)| {
                now.duration_since(t) > Duration::from_millis(1200)
                    && match (z0, z) {
                        (Some(a), Some(b)) => (if target { a - b } else { b - a }) < 0.05,
                        _ => false,
                    }
            });
            let may_retry = title.is_some() && sent < 2 && unmoved;
            if sent == 0 || may_retry {
                st.press_until = Some(now + Duration::from_millis(120));
                st.want = Some((target, asked, sent + 1, Some((now, z))));
                PRESSES.fetch_add(1, Relaxed);
                tracing::info!(target, press = sent + 1, total = PRESSES.load(Relaxed), "VR crouch: B pressed");
                if title.is_none() {
                    // Not knowing Jason's stance: one press per edge.
                    st.want = None;
                }
            }
        }
    }
    if st.press_until.is_some_and(|t| now < t) {
        pad.buttons |= BUTTON_B;
    } else {
        st.press_until = None;
    }
}

#[cfg(test)]
mod tests {
    use super::envelope;

    #[test]
    fn the_standing_height_rises_slowly_and_sinks_slower() {
        let mut e = None;
        assert_eq!(envelope(&mut e, 1.6, 0.0, 0.003, 0.18), 1.6);
        // A 0.2 m jump for 0.3 s moves it a little.
        let mut x = 0.0;
        for _ in 0..30 {
            x = envelope(&mut e, 1.8, 0.01, 0.003, 0.18);
        }
        assert!(x > 1.6 && x < 1.66, "{x}");
        // A 10 s crouch 0.5 m lower does not sink it.
        let top = x;
        for _ in 0..1000 {
            x = envelope(&mut e, 1.1, 0.01, 0.003, 0.18);
        }
        assert_eq!(top, x);
        // Standing 0.1 m lower (a lower standing height than learnt) sinks it 3 mm/s toward it.
        for _ in 0..1000 {
            x = envelope(&mut e, top - 0.1, 0.01, 0.003, 0.18);
        }
        assert!(top - x > 0.029 && top - x < 0.031, "{}", top - x);
    }
}
