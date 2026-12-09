//! The steering wheel held with the hands (gta6 workspace, session 31; docs/vr-mod.md "Session 31"). Pure math, no
//! title or OpenXR state, so it can be checked on the host (`rustc --test steer.rs`; `tools/check/steer-test.sh`).
//!
//! Session 28-30 took each holding hand's angle around the wheel's centre and averaged them. On the Index that was
//! "too sensitive" (the user, session 30): the car's own wheel (learnt from Jason's wrists) is small (r ~0.135 m), so
//! 1 cm of hand drift along the rim was 4 deg of wheel, a hand off the rim or a centre a few cm off gave angle without
//! turning, and full stick came at 80 deg, linear. Now:
//! - **two hands**: the wheel turns as the line between the hands turns in the wheel's plane (no centre needed);
//! - **one hand**: half the hand's angle around the centre (less as it nears the centre), half the controller's own
//!   twist about the wheel's axis (a hand closed on a rim turns with it; no centre needed);
//! - the set of hands changing never jumps the wheel (each measurement is relative to the last frame's);
//! - a 1-euro filter on the angle (jitter out, quick turns kept);
//! - the stick from the angle: a small dead zone, full at `full` degrees, a response curve (fine near the centre);
//! - grab: a firm squeeze anywhere near the wheel, or a closed hand on (8 cm of) the rim; held while the hand stays
//!   closed (hysteresis) and within 35 cm of the rim.

use std::f32::consts::{PI, TAU};

pub type V3 = [f32; 3];
pub type Q = [f32; 4];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: V3) -> V3 {
    let l = dot(a, a).sqrt().max(1e-6);
    [a[0] / l, a[1] / l, a[2] / l]
}
fn qconj(q: Q) -> Q {
    [-q[0], -q[1], -q[2], q[3]]
}
fn qmul(a: Q, b: Q) -> Q {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}
pub fn wrap(a: f32) -> f32 {
    (a + PI).rem_euclid(TAU) - PI
}

/// The wheel: centre, plane axes `u` (right as the driver sees it), `v` (up), radius (m). Any space, as long as the
/// hands are in the same one.
#[derive(Clone, Copy, Debug)]
pub struct Geom {
    pub centre: V3,
    pub u: V3,
    pub v: V3,
    pub radius: f32,
}

/// A hand this update: its palm centre and orientation, the grip's force (Index: squeeze force; others: squeeze
/// value) and how closed the fingers are (Index: capacitive curl; others: squeeze value).
#[derive(Clone, Copy, Debug)]
pub struct Hand {
    pub pos: V3,
    pub q: Q,
    pub force: f32,
    pub curl: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// The car's own wheel turns `gain` x ours (1 = it turns with your hands; Jason's hands stay on its rim).
    pub gain: f32,
    /// Dead zone (degrees of our wheel).
    pub dead_deg: f32,
    /// Response exponent on the car's wheel angle (1 = as the hands turn; > 1 = finer near the centre).
    pub curve: f32,
    /// Our wheel stops at this angle (degrees); default: the car's full lock / gain + 10 %.
    pub lock_deg: f32,
    /// 1-euro filter: cutoff at rest (Hz) and its rise per rad/s.
    pub min_cutoff: f32,
    pub beta: f32,
    /// Self-centring time when let go (s).
    pub centre_s: f32,
}

impl Default for Params {
    fn default() -> Self {
        Params { gain: 1.0, dead_deg: 0.7, curve: 1.0, lock_deg: TITLE_FULL_DEG * 1.1, min_cutoff: 1.5, beta: 0.6, centre_s: 0.5 }
    }
}

/// The title's own steering response, measured (session 31, `tools/lvrcheck.sh steer`, a parked car, each stick value
/// held 2.5 s): the car's steering wheel angle (from Jason's wrists on its rim, degrees) for the left stick's x. A dead
/// zone up to ~0.22, then about linear to ~93 deg (88.6-101 seen) at full.
const TITLE_CURVE: [(f32, f32); 12] = [
    (0.0, 0.0),
    (0.22, 0.0),
    (0.25, 2.2),
    (0.30, 5.6),
    (0.35, 9.9),
    (0.40, 14.5),
    (0.50, 25.6),
    (0.60, 39.6),
    (0.70, 54.3),
    (0.80, 65.4),
    (0.90, 75.8),
    (1.00, 93.0),
];
pub const TITLE_FULL_DEG: f32 = 93.0;

/// The stick that turns the car's wheel to `deg` (>= 0), by the measured response.
pub fn stick_for_title(deg: f32) -> f32 {
    if deg <= 0.0 {
        return 0.0;
    }
    for w in TITLE_CURVE.windows(2) {
        let ((s0, d0), (s1, d1)) = (w[0], w[1]);
        if deg <= d1 && d1 > d0 {
            return s0 + (s1 - s0) * ((deg - d0) / (d1 - d0)).clamp(0.0, 1.0);
        }
    }
    1.0
}

#[derive(Clone, Copy, Debug, Default)]
struct Hold {
    /// The hand's angle on the rim at the grab and the wheel's (filtered) angle then.
    theta0: f32,
    angle0: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Steer {
    /// The wheel's angle (radians, + clockwise as the driver sees it = right), unfiltered and filtered.
    pub raw: f32,
    pub angle: f32,
    dx: f32,
    hold: [Option<Hold>; 2],
    closed: [bool; 2],
    /// Last update's measurements: which hands held, the line angle (two hands), each hand's angle around the centre
    /// and twist.
    mask: u8,
    line: f32,
    theta: [f32; 2],
    twist: [f32; 2],
    /// Each hand's orientation when it grabbed (the twist is measured from it).
    q0: [Q; 2],
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Out {
    pub held: [bool; 2],
    pub grabbed: [bool; 2],
    pub released: [bool; 2],
    /// Where each holding hand sits on the rim (radians clockwise from the top), turned with the wheel.
    pub hand_theta: [Option<f32>; 2],
    /// The stick's x (-1..1) while any hand holds.
    pub stick: Option<f32>,
}

/// Plane coordinates of `p`: (right, up, out of the plane).
fn plane(g: &Geom, p: V3) -> (f32, f32, f32) {
    let d = sub(p, g.centre);
    let n = norm(cross(g.u, g.v));
    (dot(d, g.u), dot(d, g.v), dot(d, n))
}

/// The twist of `q` against `q0` about the wheel's axis, clockwise as the driver sees it (radians).
pub fn twist(g: &Geom, q0: Q, q: Q) -> f32 {
    let r = qmul(q, qconj(q0));
    let n = norm(cross(g.u, g.v));
    // Swing-twist: the twist about n is 2 atan2(q.xyz . n, q.w); + = counter-clockwise seen from where n points (the
    // driver), so clockwise is minus that.
    -wrap(2.0 * dot([r[0], r[1], r[2]], n).atan2(r[3]))
}

/// The stick for our wheel's angle (radians): the car's wheel at `gain` x it (after the dead zone and curve).
pub fn stick_for(p: &Params, angle: f32) -> f32 {
    let a = angle.abs().to_degrees();
    if a <= p.dead_deg {
        return 0.0;
    }
    let w = ((a - p.dead_deg) * p.gain / TITLE_FULL_DEG).min(1.0);
    stick_for_title(w.powf(p.curve.max(0.2)) * TITLE_FULL_DEG).copysign(angle)
}

impl Steer {
    pub const fn new() -> Steer {
        Steer {
            raw: 0.0,
            angle: 0.0,
            dx: 0.0,
            hold: [None; 2],
            closed: [false; 2],
            mask: 0,
            line: 0.0,
            theta: [0.0; 2],
            twist: [0.0; 2],
            q0: [[0.0, 0.0, 0.0, 1.0]; 2],
        }
    }

    pub fn reset(&mut self) {
        *self = Steer::new();
    }

    /// One update (`dt` seconds since the last). `test`: hold the wheel at that angle with both hands (checks).
    pub fn update(&mut self, p: &Params, dt: f32, g: &Geom, hands: [Option<Hand>; 2], test: Option<f32>) -> Out {
        let mut out = Out::default();
        let r_wheel = g.radius.max(0.05);
        let mut coords = [None; 2];
        for h in 0..2 {
            let Some(hand) = hands[h] else {
                if self.hold[h].take().is_some() {
                    out.released[h] = true;
                }
                self.closed[h] = false;
                continue;
            };
            let (a, b, c) = plane(g, hand.pos);
            let r = a.hypot(b);
            let rim = (r - r_wheel).hypot(c);
            coords[h] = Some((a, b, r));
            // Closed, with hysteresis.
            self.closed[h] = if self.closed[h] { hand.force > 0.2 || hand.curl > 0.7 } else { hand.force > 0.35 || hand.curl > 0.85 };
            let squeeze = hand.force > 0.35;
            let near = rim < 0.15 || (r < r_wheel + 0.08 && c.abs() < 0.15);
            let holding = self.hold[h].is_some();
            let hold = self.closed[h] && if holding { rim < 0.35 } else { (squeeze && near) || rim < 0.08 };
            if hold && !holding {
                self.hold[h] = Some(Hold { theta0: a.atan2(b), angle0: self.angle });
                self.q0[h] = hand.q;
                out.grabbed[h] = true;
            } else if !hold && holding {
                self.hold[h] = None;
                out.released[h] = true;
            }
        }
        let mask = u8::from(self.hold[0].is_some()) | u8::from(self.hold[1].is_some()) << 1;
        // Measurements now.
        let mut line = 0.0;
        let mut theta = [0.0f32; 2];
        let mut tw = [0.0f32; 2];
        if let (Some((al, bl, _)), Some((ar, br, _))) = (coords[0], coords[1]) {
            line = (-(br - bl)).atan2(ar - al);
        }
        for h in 0..2 {
            if let (Some((a, b, _)), Some(hand)) = (coords[h], hands[h]) {
                theta[h] = a.atan2(b);
                tw[h] = twist(g, self.q0[h], hand.q);
            }
        }
        // The wheel turns by what the holding hands did since the last update (none when the set of hands changed).
        if let Some(t) = test {
            self.raw = t;
        } else if mask != 0 && mask == self.mask {
            let d = match mask {
                3 => wrap(line - self.line),
                m => {
                    let h = if m == 1 { 0 } else { 1 };
                    let r = coords[h].map_or(0.0, |c| c.2);
                    let w_pos = 0.5 * ((r - 0.04) / 0.08).clamp(0.0, 1.0);
                    w_pos * wrap(theta[h] - self.theta[h]) + (1.0 - w_pos) * wrap(tw[h] - self.twist[h])
                }
            };
            let lock = p.lock_deg.to_radians();
            self.raw = (self.raw + d).clamp(-lock, lock);
        } else if mask == 0 {
            self.raw *= (1.0 - dt / p.centre_s.max(0.05)).max(0.0);
        }
        self.mask = mask;
        self.line = line;
        self.theta = theta;
        self.twist = tw;
        // 1-euro filter (Casiez et al. 2012) on the angle.
        if dt > 0.0 && test.is_none() {
            let alpha = |cutoff: f32| {
                let tau = 1.0 / (TAU * cutoff);
                1.0 / (1.0 + tau / dt)
            };
            let dx = (self.raw - self.angle) / dt;
            self.dx += alpha(1.0) * (dx - self.dx);
            let cutoff = p.min_cutoff + p.beta * self.dx.abs();
            self.angle += alpha(cutoff) * (self.raw - self.angle);
        } else {
            self.angle = self.raw;
        }
        for h in 0..2 {
            out.held[h] = self.hold[h].is_some() || test.is_some();
            out.hand_theta[h] = self.hold[h].map(|s| s.theta0 + p.gain * (self.angle - s.angle0));
        }
        if mask != 0 || test.is_some() {
            out.stick = Some(stick_for(p, self.angle));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geom() -> Geom {
        Geom { centre: [0.0, 1.0, -0.4], u: [1.0, 0.0, 0.0], v: [0.0, 1.0, 0.0], radius: 0.135 }
    }
    /// A quaternion about z (toward the viewer: counter-clockwise seen by the driver) by `a` radians.
    fn about_z(a: f32) -> Q {
        let (s, c) = (a * 0.5).sin_cos();
        [0.0, 0.0, s, c]
    }
    /// A hand on the rim at `theta` (clockwise from the top), its orientation turned with the wheel by `turn`.
    fn on_rim(g: &Geom, theta: f32, turn: f32, r: f32) -> Hand {
        let (s, c) = theta.sin_cos();
        Hand {
            pos: [g.centre[0] + r * s, g.centre[1] + r * c, g.centre[2]],
            q: about_z(-turn),
            force: 1.0,
            curl: 1.0,
        }
    }
    fn run(s: &mut Steer, p: &Params, g: &Geom, f: impl Fn(f32) -> [Option<Hand>; 2], secs: f32) -> Out {
        let mut out = Out::default();
        let n = (secs / 0.011) as usize;
        for i in 0..n {
            out = s.update(p, 0.011, g, f(i as f32 * 0.011), None);
        }
        out
    }

    #[test]
    fn two_hands_turn_the_wheel_by_their_line() {
        let (g, p) = (geom(), Params::default());
        let mut s = Steer::new();
        // Grab at 9 and 3 o'clock, then turn 60 deg clockwise over 1 s, then hold 1 s.
        let turn = |t: f32| (t.min(1.0) * 60f32).to_radians();
        let out = run(
            &mut s,
            &p,
            &g,
            |t| {
                let a = turn(t);
                [Some(on_rim(&g, -PI / 2.0 + a, a, 0.135)), Some(on_rim(&g, PI / 2.0 + a, a, 0.135))]
            },
            2.0,
        );
        assert!(out.held == [true, true]);
        assert!((s.angle.to_degrees() - 60.0).abs() < 0.5, "angle {}", s.angle.to_degrees());
        // Off-centre hands (the user's wheel 6 cm left and larger than Jason's): the same turn.
        let mut s2 = Steer::new();
        let g2 = Geom { centre: [g.centre[0] + 0.06, g.centre[1], g.centre[2]], ..g };
        run(
            &mut s2,
            &p,
            &g2,
            |t| {
                let a = turn(t);
                let gw = Geom { centre: g.centre, ..g };
                [Some(on_rim(&gw, -PI / 2.0 + a, a, 0.19)), Some(on_rim(&gw, PI / 2.0 + a, a, 0.19))]
            },
            2.0,
        );
        assert!((s2.angle.to_degrees() - 60.0).abs() < 0.5, "off-centre angle {}", s2.angle.to_degrees());
    }

    #[test]
    fn sliding_hands_sideways_does_not_turn() {
        let (g, p) = (geom(), Params::default());
        let mut s = Steer::new();
        // Both hands slide 5 cm right together (drift, a lean): no turn with the line measurement.
        run(
            &mut s,
            &p,
            &g,
            |t| {
                let dx = 0.05 * t.min(1.0);
                let mut l = on_rim(&g, -PI / 2.0, 0.0, 0.135);
                let mut r = on_rim(&g, PI / 2.0, 0.0, 0.135);
                l.pos[0] += dx;
                r.pos[0] += dx;
                [Some(l), Some(r)]
            },
            1.5,
        );
        assert!(s.angle.to_degrees().abs() < 0.1, "angle {}", s.angle.to_degrees());
    }

    #[test]
    fn one_hand_turns_with_twist_and_rim() {
        let (g, p) = (geom(), Params::default());
        let mut s = Steer::new();
        let out = run(
            &mut s,
            &p,
            &g,
            |t| {
                let a = (t.min(1.0) * 45f32).to_radians();
                [None, Some(on_rim(&g, a, a, 0.135))]
            },
            2.0,
        );
        assert!(out.held == [false, true]);
        assert!((s.angle.to_degrees() - 45.0).abs() < 0.5, "angle {}", s.angle.to_degrees());
        // The hand's place on the rim turns with the wheel.
        assert!((out.hand_theta[1].unwrap().to_degrees() - 45.0).abs() < 1.0);
    }

    #[test]
    fn changing_hands_does_not_jump() {
        let (g, p) = (geom(), Params::default());
        let mut s = Steer::new();
        // Right hand turns 30 deg, then the left joins at an odd place, then the right lets go.
        run(&mut s, &p, &g, |t| {
            let a = (t.min(1.0) * 30f32).to_radians();
            [None, Some(on_rim(&g, PI / 2.0 + a, a, 0.135))]
        }, 1.5);
        let before = s.angle;
        let a = 30f32.to_radians();
        run(&mut s, &p, &g, |_| [Some(on_rim(&g, -2.0, 0.3, 0.12)), Some(on_rim(&g, PI / 2.0 + a, a, 0.135))], 0.5);
        let mut r = on_rim(&g, PI / 2.0 + a, a, 0.135);
        r.force = 0.0;
        r.curl = 0.0;
        run(&mut s, &p, &g, |_| [Some(on_rim(&g, -2.0, 0.3, 0.12)), Some(r)], 0.5);
        assert!((s.angle - before).abs().to_degrees() < 0.5, "jumped {} -> {}", before.to_degrees(), s.angle.to_degrees());
    }

    #[test]
    fn let_go_centres() {
        let (g, p) = (geom(), Params::default());
        let mut s = Steer::new();
        run(&mut s, &p, &g, |t| {
            let a = (t.min(1.0) * 40f32).to_radians();
            [Some(on_rim(&g, -PI / 2.0 + a, a, 0.135)), Some(on_rim(&g, PI / 2.0 + a, a, 0.135))]
        }, 1.5);
        let out = run(&mut s, &p, &g, |_| [None, None], 2.0);
        assert!(out.stick.is_none() && s.angle.to_degrees().abs() < 1.0);
    }

    #[test]
    fn grab_rules() {
        let (g, p) = (geom(), Params::default());
        let mut s = Steer::new();
        // A loosely held controller (curl 0.75, no force) on the rim: not a grab.
        let mut h = on_rim(&g, PI / 2.0, 0.0, 0.135);
        h.force = 0.0;
        h.curl = 0.75;
        assert!(!s.update(&p, 0.011, &g, [None, Some(h)], None).held[1]);
        // A closed hand 12 cm off the rim: not a grab; squeezed: a grab.
        let mut far = on_rim(&g, PI / 2.0, 0.0, 0.135 + 0.12);
        far.force = 0.0;
        assert!(!s.update(&p, 0.011, &g, [None, Some(far)], None).held[1]);
        far.force = 0.6;
        assert!(s.update(&p, 0.011, &g, [None, Some(far)], None).grabbed[1]);
        // Kept while the force eases to 0.25 (hysteresis), released when the hand opens.
        far.force = 0.25;
        far.curl = 0.5;
        assert!(s.update(&p, 0.011, &g, [None, Some(far)], None).held[1]);
        far.force = 0.1;
        assert!(s.update(&p, 0.011, &g, [None, Some(far)], None).released[1]);
    }

    #[test]
    fn stick_curve() {
        let p = Params::default();
        assert_eq!(stick_for(&p, 0.5f32.to_radians()), 0.0);
        // Past the dead zone the stick starts beyond the title's own dead zone (0.22).
        assert!(stick_for(&p, 1.0f32.to_radians()) > 0.22);
        assert!((stick_for(&p, 95f32.to_radians()) - 1.0).abs() < 1e-6);
        assert!((stick_for(&p, -200f32.to_radians()) + 1.0).abs() < 1e-6);
        // 1:1: our 40 deg turns the car's wheel ~40 deg (stick ~0.6).
        let s40 = stick_for(&p, 40.7f32.to_radians());
        assert!((s40 - 0.6).abs() < 0.01, "{s40}");
        // Monotonic.
        let mut last = 0.0;
        for d in 0..100 {
            let s = stick_for(&p, (d as f32).to_radians());
            assert!(s >= last);
            last = s;
        }
    }
}
