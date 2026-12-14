//! Session 33 (`doors-*`): VR car doors, Half-Life Alyx style. On foot, a hand near a door handle and squeezing grabs it;
//! pulling the hand round the hinge's arc opens the door, and once it is open far enough the title's own entry for the
//! seat runs (`play.rs` asks for it through the Y path). Inside, grabbing the inside handle and pushing exits.
//!
//! This module is the geometry and the gesture state, pure math (host-tested, `tools/check/doors-test.sh`): the title's
//! door geometry comes from larp-hle (`vehicle::door_handles`), the hands from `xr.rs`, the title's actions from `play.rs`.
//!
//! The door angle follows the hand on the hinge's arc: the handle's closed position is the reference, the hand's
//! horizontal offset from the hinge gives the angle swept (`angle`), clamped to `MAX_DEG`. Entry is requested once the
//! door is open `ENTER_OPEN` (fraction of `MAX_DEG`) with the hand still on the handle, or when the hand lets go past it.

/// A door as the title places it (world metres, the car's up axis `up`): `handle` the handle's closed position, `hinge`
/// the hinge's point on the same height, `open_dir` the horizontal direction the door swings out in when closed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Door {
    /// The title's entity handle of the vehicle (its door's identity).
    pub vehicle: u32,
    /// Seat index this door opens for (0 driver, 1 passenger, ...), or `None` for a door without a seat.
    pub seat: Option<u8>,
    pub handle: [f32; 3],
    pub hinge: [f32; 3],
    pub up: [f32; 3],
    pub open_dir: [f32; 3],
}

/// How far a door swings (degrees, a car door's stop).
pub const MAX_DEG: f32 = 65.0;
/// Hand within this distance of the handle's closed position counts as on it.
pub const REACH_M: f32 = 0.10;
/// Open fraction (of `MAX_DEG`) at which the door is open enough for the title's entry (~25 cm of pull at the handle).
pub const ENTER_OPEN: f32 = 0.28;
/// Grip force (0..1) that counts as a squeeze.
pub const GRIP_ON: f32 = 0.6;
/// Below this grip force a held door lets go.
pub const GRIP_OFF: f32 = 0.35;

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = sub(a, b);
    dot(d, d).sqrt()
}

/// Unit vector, or zero.
fn unit(v: [f32; 3]) -> [f32; 3] {
    let l = dot(v, v).sqrt();
    if l > 1e-6 { [v[0] / l, v[1] / l, v[2] / l] } else { [0.0; 3] }
}

/// The door's swing in degrees for a hand at `hand` (the hinge arc about `door.up`): 0 at the closed handle, positive when
/// the hand has swung out in the door's opening sense. Only the horizontal offsets matter (the hinge is vertical).
pub fn swing_deg(door: &Door, hand: [f32; 3]) -> f32 {
    let r0 = unit(sub(sub(door.handle, door.hinge), scale_along(sub(door.handle, door.hinge), door.up)));
    let rh = sub(sub(hand, door.hinge), scale_along(sub(hand, door.hinge), door.up));
    let rh_len = dot(rh, rh).sqrt();
    if r0 == [0.0; 3] || rh_len < 1e-6 {
        return 0.0;
    }
    let ru = [rh[0] / rh_len, rh[1] / rh_len, rh[2] / rh_len];
    // Signed angle from r0 to ru about `up`: the sense the door opens in is `open_dir`.
    let s = dot(cross(r0, ru), door.up);
    let c = dot(r0, ru).clamp(-1.0, 1.0);
    let a = s.atan2(c).to_degrees();
    // Positive = opening: the hand is on the open side of the closed handle.
    if dot(ru, door.open_dir) >= 0.0 { a.abs().min(MAX_DEG) } else { 0.0 }
}

/// `v` projected onto `axis` (a unit vector): `dot(v, axis) * axis`.
fn scale_along(v: [f32; 3], axis: [f32; 3]) -> [f32; 3] {
    let k = dot(v, axis);
    [axis[0] * k, axis[1] * k, axis[2] * k]
}

/// Distance from the hand to the handle, the grab test.
pub fn reach(door: &Door, hand: [f32; 3]) -> f32 {
    dist(door.handle, hand)
}

/// One hand's state on a door.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hold {
    /// Index into the door list it holds (None: not holding); re-found every frame by `key` (session 34 `grab1`: the
    /// list is re-sorted by distance every scan, so an index alone drifted onto another car's door).
    pub door: Option<usize>,
    /// The held door's identity: (vehicle, seat slot). A hold never moves to another door.
    pub vehicle: u32,
    pub slot: Option<u8>,
    /// Swing in degrees (0..MAX_DEG) while held.
    pub swing: f32,
    /// Previous swing, for the haptic thunk when the door stops.
    pub was_full: bool,
}

/// What the frame's gesture asks the title and the controllers to do.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    /// The door to enter (the title's entry for its seat), if any.
    pub enter: Option<usize>,
    /// Haptic: a tick (hand arrived at a handle), a buzz (pulling), a thunk (door at its stop), per hand.
    pub tick: [bool; 2],
    pub thunk: [bool; 2],
    /// The open door per door index (for the visual swing; max over the holding hands).
    pub open_deg: f32,
}

/// The state of the gesture across frames: one hold per hand, and which handles the hands were near last frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct State {
    pub hold: [Hold; 2],
    pub near: [Option<usize>; 2],
    pub entered: bool,
}

/// One frame: `hands` the palms' positions and the grip force per hand (`None`: no tracked hand).
///
/// `hits[h]`: the door whose grab zone the hand is in this frame (the caller's zone test; the zone belongs to one car, so
/// the grab can only be that car's door).
pub fn step(state: &mut State, doors: &[Door], hands: [Option<([f32; 3], f32)>; 2], hits: [Option<usize>; 2]) -> Frame {
    let mut out = Frame::default();
    for h in 0..2 {
        let Some((pos, grip)) = hands[h] else {
            state.hold[h] = Hold::default();
            state.near[h] = None;
            continue;
        };
        if state.hold[h].door.is_some() {
            let key = (state.hold[h].vehicle, state.hold[h].slot);
            let found = doors.iter().position(|d| (d.vehicle, d.seat) == key);
            state.hold[h].door = found;
            if grip < GRIP_OFF || found.is_none() {
                state.hold[h] = Hold::default();
            } else if let Some(i) = found {
                let swing = swing_deg(&doors[i], pos);
                let full = swing >= MAX_DEG * 0.98;
                if full && !state.hold[h].was_full {
                    out.thunk[h] = true;
                }
                state.hold[h].swing = swing.max(0.0);
                state.hold[h].was_full = full;
                out.open_deg = out.open_deg.max(state.hold[h].swing);
                if swing / MAX_DEG >= ENTER_OPEN && !state.entered {
                    state.entered = true;
                    out.enter = Some(i);
                }
                continue;
            }
        }
        // Not holding: the door whose grab zone the hand is in; a squeeze grabs it.
        let near = hits[h].filter(|&i| i < doors.len());
        if near.is_some() && state.near[h] != near {
            out.tick[h] = true;
        }
        state.near[h] = near;
        if let Some(i) = near
            && grip >= GRIP_ON
        {
            state.hold[h] = Hold { door: Some(i), vehicle: doors[i].vehicle, slot: doors[i].seat, swing: 0.0, was_full: false };
            state.entered = false;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A car's left front door: hinge at the front edge, handle at the rear edge, the door opens outward (-x).
    fn door() -> Door {
        Door {
            vehicle: 1,
            seat: Some(0),
            handle: [-0.55, 0.9, 0.0],
            hinge: [0.0; 3],
            up: [0.0, 1.0, 0.0],
            open_dir: [-1.0, 0.0, 0.0],
        }
        .with_hinge_forward()
    }

    impl Door {
        /// The hinge sits 0.6 m ahead (along -z) of the handle (a front door hinged at its front edge).
        fn with_hinge_forward(mut self) -> Self {
            self.hinge = [self.handle[0] + 0.02, self.handle[1], self.handle[2] - 0.6];
            self
        }
    }

    #[test]
    fn swing_grows_with_the_hand_on_the_arc() {
        let d = door();
        assert!(swing_deg(&d, d.handle).abs() < 1.0);
        // Pull the hand out and back on the arc (around the hinge, which is ahead): the swing grows.
        let r = 0.6f32;
        let a = 30f32.to_radians();
        let out = [d.hinge[0] - r * a.sin(), d.hinge[1], d.hinge[2] + r * a.cos()];
        let s = swing_deg(&d, out);
        assert!((s - 30.0).abs() < 2.0, "swing {s}");
        // Pushing inward (towards the car) is not an opening.
        let inn = [d.handle[0] + 0.1, d.handle[1], d.handle[2]];
        assert_eq!(swing_deg(&d, inn), 0.0);
    }

    #[test]
    fn grab_pull_open_then_enter_once() {
        let d = door();
        let doors = [d];
        let mut s = State::default();
        // Hand arrives at the handle without a squeeze: a tick, no grab.
        let f = step(&mut s, &doors, [Some((d.handle, 0.0)), None], [Some(0), None]);
        assert!(f.tick[0] && f.enter.is_none() && s.hold[0].door.is_none());
        // Squeeze: grabbed.
        step(&mut s, &doors, [Some((d.handle, 0.9)), None], [Some(0), None]);
        assert_eq!(s.hold[0].door, Some(0));
        // Pull around the arc to 40 deg (ENTER_OPEN 0.45 of 65 = 29 deg): enter requested, once.
        let r = 0.6f32;
        let a = 40f32.to_radians();
        let pulled = [d.hinge[0] - r * a.sin(), d.hinge[1], d.hinge[2] + r * a.cos()];
        let f = step(&mut s, &doors, [Some((pulled, 0.9)), None], [Some(0), None]);
        assert_eq!(f.enter, Some(0));
        assert!(f.open_deg > 35.0);
        let f = step(&mut s, &doors, [Some((pulled, 0.9)), None], [Some(0), None]);
        assert_eq!(f.enter, None, "entry is asked once");
    }

    #[test]
    fn release_before_open_enough_does_nothing() {
        let d = door();
        let doors = [d];
        let mut s = State::default();
        step(&mut s, &doors, [Some((d.handle, 0.9)), None], [Some(0), None]);
        let f = step(&mut s, &doors, [Some((d.handle, 0.1)), None], [Some(0), None]);
        assert!(f.enter.is_none());
        assert!(s.hold[0].door.is_none(), "let go below GRIP_OFF");
    }

    #[test]
    fn hold_follows_its_door_when_the_list_is_reordered() {
        // Session 34 `grab1`: the scan re-sorts the cars by distance; the hold must stay on its own car's door.
        let a = door();
        let mut b = door();
        b.vehicle = 2;
        b.handle[2] += 5.0;
        b.hinge[2] += 5.0;
        let mut s = State::default();
        step(&mut s, &[a, b], [Some((a.handle, 0.9)), None], [Some(0), None]);
        assert_eq!((s.hold[0].door, s.hold[0].vehicle), (Some(0), 1));
        // Same hand, list reordered: the hold now points at index 1, still vehicle 1, no entry from a bogus swing.
        let f = step(&mut s, &[b, a], [Some((a.handle, 0.9)), None], [Some(1), None]);
        assert_eq!((s.hold[0].door, s.hold[0].vehicle), (Some(1), 1));
        assert!(f.enter.is_none());
        // The held car left the list: let go.
        step(&mut s, &[b], [Some((a.handle, 0.9)), None], [None, None]);
        assert!(s.hold[0].door.is_none());
    }
}
