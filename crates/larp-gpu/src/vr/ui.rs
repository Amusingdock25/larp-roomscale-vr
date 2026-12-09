//! The VR interface (session 33 `ui`; docs/s33/ui.md): the mod's menu and the wrist help card, drawn on the CPU into one
//! premultiplied RGBA picture (1280 x 800, a mip chain made here) that the eye shader draws on a plane in front of the
//! player (`eyes.rs`: the panel slot, re-uploaded when [`Picture::version`] changes).
//!
//! - **The menu**: F1, or a hold (0.5 s) of the left Menu button, opens it; a panel is placed in front of the head and
//!   then kept in the room. Either controller points at it (the laser's hit on the plane; the grip points 30 deg down
//!   as held); the trigger clicks; the left stick moves the focus when nothing is pointed at (up/down the rows, left/
//!   right the values or the tabs), A selects, B closes. While it is open the title gets a neutral pad ([`frame`]), so
//!   clicking does not shoot. A short press of the Menu button still reaches the title (its pause), delivered on release.
//! - **The wrist card** (`VICTORY_VR_HELP`, default on): the controls for what you are doing (on foot, driving), shown
//!   when you look at the back of the left wrist (`play::panel`).
//! - Text comes from `ui_font.bin` (`tools/vr-ui-atlas.py`: Noto Sans baked at the pixel sizes drawn, so no resampling).
//!
//! Cost when closed: [`frame`] does a few comparisons; the wrist card is re-rendered only when the context changes.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::settings as st;
use super::ui_paint::{self as paint, Act, Canvas, Ctx, Hit, MenuView, PAGES, Row, hit, page_rows};
use super::xr::{BUTTON_A, BUTTON_B, MENU, Posef, VrPad, rotate};

pub use super::ui_paint::{H, W};
/// The picture's height over its width (the plane's half axes are `MENU_HALF_W` and `MENU_HALF_W * ASPECT`).
pub const ASPECT: f32 = H as f32 / W as f32;
/// The menu's half width (m): 0.96 m across, 1.3 m away: ~42 deg, ~30 texels a degree (the Index shows ~14).
const MENU_HALF_W: f32 = 0.48;
const MENU_DIST: f32 = 1.3;
/// The picture is re-rendered at most this often (the laser moves; a render is a few ms on this thread).
const MIN_RENDER: Duration = Duration::from_millis(25);
/// Holding the left Menu button this long opens the menu (shorter presses reach the title as before).
const HOLD_OPEN: Duration = Duration::from_millis(500);
/// The countdown before Recentre and Calibrate fire (the user faces forward meanwhile).
const COUNTDOWN: Duration = Duration::from_secs(3);
/// Jason's standing eye height above the floor (m): the eyes go here when the player calibrates. An estimate of the
/// on-foot eye height (not measured from the title): the Eye height setting moves it afterwards.
const JASON_EYE_M: f32 = 1.65;
/// The status line under the menu (calibration results) stays this long.
const STATUS_FOR: Duration = Duration::from_secs(5);

// ------------------------------------------------------------------------------------------------
// The picture (painted in `ui_paint.rs`): published for the eye shader.

/// The picture the eyes draw (premultiplied RGBA8 mip levels). `version` changes with each new picture.
pub(crate) struct Picture {
    pub version: u64,
    pub w: u32,
    pub h: u32,
    pub levels: Vec<Vec<u8>>,
}

static VERSION: AtomicU64 = AtomicU64::new(1);
static PICTURE: Mutex<Option<Arc<Picture>>> = Mutex::new(None);

/// The picture to show now (the menu when open, else the wrist card), for `eyes.rs`.
pub(crate) fn picture() -> Option<Arc<Picture>> {
    PICTURE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn publish(c: &Canvas) {
    let version = VERSION.fetch_add(1, Relaxed);
    let levels = paint::finish(c);
    *PICTURE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(Picture { version, w: c.w, h: c.h, levels }));
}

// ------------------------------------------------------------------------------------------------
// Menu state.

struct Menu {
    open: bool,
    /// When it opened (the checks' scripted cursor counts from here).
    opened: Option<Instant>,
    page: usize,
    /// Keyboard/stick focus: a row index, or the tab row.
    focus_row: usize,
    focus_tab: bool,
    /// The panel's centre and half axes (LOCAL), placed when it opens.
    plane: Option<([f32; 3], [f32; 3], [f32; 3])>,
    place_pending: bool,
    /// Where the laser hits the panel (canvas pixels), which hand, and what it hit last (a tick when it changes).
    cursor: Option<(f32, f32)>,
    hand: usize,
    last_hit: Hit,
    /// The last rendered state (re-render only on change), and when.
    shown: Option<(usize, Option<(i32, i32)>, usize, bool, u64, Option<(Act, u8)>, Option<String>)>,
    last_render: Option<Instant>,
    dirty: bool,
    /// Edge detection: trigger per hand, A, B, Menu; the stick's steps repeat at most every 260 ms.
    trig_was: [bool; 2],
    a_was: bool,
    b_was: bool,
    menu_was: bool,
    stick_at: Option<Instant>,
    /// The left Menu button held since (menu closed).
    menu_hold: Option<Instant>,
    /// The wrist card's context last rendered.
    help_ctx: Option<(bool, bool)>,
    /// A row counting down to its action (Recentre, Calibrate), and when it started.
    countdown: Option<(Act, Instant)>,
    /// A message for the footer (what the last action did), and when.
    status: Option<(String, Instant)>,
}

static MENU_STATE: Mutex<Menu> = Mutex::new(Menu {
    open: false,
    opened: None,
    page: 0,
    focus_row: 0,
    focus_tab: false,
    plane: None,
    place_pending: false,
    cursor: None,
    hand: 1,
    last_hit: Hit::None,
    shown: None,
    last_render: None,
    dirty: false,
    trig_was: [false; 2],
    a_was: false,
    b_was: false,
    menu_was: false,
    stick_at: None,
    menu_hold: None,
    help_ctx: None,
    countdown: None,
    status: None,
});

/// Checks (`VICTORY_VR_UI_TEST=<s>:<x>,<y>;..`: seconds after the menu opened, canvas pixels, `-` = no hit): the
/// right hand's hit where the list says, instead of the laser's. Without controllers the checks click with the
/// script's trigger (`trigger r 1`) at these points.
fn test_cursor(at: f32) -> Option<Option<(f32, f32)>> {
    static T: OnceLock<Vec<(f32, Option<(f32, f32)>)>> = OnceLock::new();
    let list = T.get_or_init(|| {
        let Ok(v) = std::env::var("VICTORY_VR_UI_TEST") else { return Vec::new() };
        v.split(';')
            .filter_map(|e| {
                let (t, p) = e.split_once(':')?;
                let t: f32 = t.trim().parse().ok()?;
                let p = match p.trim() {
                    "-" => None,
                    xy => {
                        let (x, y) = xy.split_once(',')?;
                        Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
                    }
                };
                Some((t, p))
            })
            .collect()
    });
    list.iter().rev().find(|(t, _)| at >= *t).map(|&(_, p)| p)
}

/// `VICTORY_VR_UI_DEBUG=1`: the menu's rays are logged (the laser checks); off in a normal run.
fn debug_on() -> bool {
    static D: OnceLock<bool> = OnceLock::new();
    *D.get_or_init(|| std::env::var("VICTORY_VR_UI_DEBUG").is_ok_and(|v| v == "1"))
}

/// Whether the menu is open (the title's pad is neutral then).
pub(crate) fn open() -> bool {
    super::on() && MENU_STATE.lock().unwrap_or_else(|e| e.into_inner()).open
}

/// F1: open or close the menu.
pub fn toggle() {
    let mut guard = MENU_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let open = !guard.open;
    set_open(&mut guard, open);
}

fn set_open(m: &mut Menu, open: bool) {
    m.open = open;
    m.dirty = true;
    m.opened = open.then(Instant::now);
    if open {
        // The Menu button that opened it is still down: its release, not that hold, closes the menu.
        m.menu_was = true;
        m.page = 0;
        m.focus_row = 0;
        m.focus_tab = false;
        m.place_pending = true;
        m.cursor = None;
        tracing::info!("VR: menu open");
    } else {
        m.plane = None;
        m.help_ctx = None;
        m.countdown = None;
        tracing::info!("VR: menu closed");
    }
}

/// The menu's plane in the space of a view at `view` (LOCAL), when open: centre, half-width axis, half-height axis.
pub(crate) fn plane(view: Posef) -> Option<[[f32; 3]; 3]> {
    let m = MENU_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if !m.open {
        return None;
    }
    let (c, u, v) = m.plane?;
    let inv = [-view.orientation[0], -view.orientation[1], -view.orientation[2], view.orientation[3]];
    let to_view = |p: [f32; 3]| rotate(inv, sub(p, view.position));
    Some([to_view(c), rotate(inv, u), rotate(inv, v)])
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn normalize(a: [f32; 3]) -> Option<[f32; 3]> {
    let l = dot(a, a).sqrt();
    (l > 1e-5).then(|| scale(a, 1.0 / l))
}

/// A pointer ray from a hand pose (LOCAL): a held grip points 30 deg down from its -z, an aim pose along its -z.
fn pointer(p: Posef, grip: bool) -> ([f32; 3], [f32; 3]) {
    let d = if grip { [0.0, -0.5, -0.866] } else { [0.0, 0.0, -1.0] };
    (p.position, rotate(p.orientation, d))
}

/// Where a ray hits the plane (centre, half-width axis, half-height axis): the canvas pixel, or None when it misses.
fn ray_hit(plane: ([f32; 3], [f32; 3], [f32; 3]), o: [f32; 3], d: [f32; 3]) -> Option<(f32, f32)> {
    let (c, u, v) = plane;
    let n = cross(u, v);
    let dn = dot(d, n);
    if dn.abs() < 1e-6 {
        return None;
    }
    let t = dot(sub(c, o), n) / dn;
    if t <= 0.0 {
        return None;
    }
    let p = sub(add(o, scale(d, t)), c);
    let l = (dot(p, u) / dot(u, u), dot(p, v) / dot(v, v));
    if l.0.abs() > 1.0 || l.1.abs() > 1.0 {
        return None;
    }
    Some(((l.0 * 0.5 + 0.5) * W as f32, (0.5 - l.1 * 0.5) * H as f32))
}

/// The per-poll hook (xr.rs, after the title's pad is built and before it is stored): opens the menu (F1 or a long
/// press of the left Menu), points and clicks, and makes the title's pad neutral while the menu is open. Off the menu,
/// it only renders the wrist card when the context changes.
pub(crate) fn frame(pad: &mut VrPad, head: Option<Posef>, grips: [Option<Posef>; 2], right_aim: Option<Posef>) {
    if !super::on() {
        return;
    }
    // The settings are read at the first frame (the start log then shows what the menu and the switches will use).
    let _ = st::get(0);
    let now = Instant::now();
    let mut guard = MENU_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let m: &mut Menu = &mut guard;
    let menu_btn = pad.buttons & MENU != 0;

    if !m.open {
        // The left Menu button: a short press goes to the title as before (delivered one poll late, on release); a
        // hold of HOLD_OPEN opens this menu instead, and the title does not see it.
        match (m.menu_hold, menu_btn) {
            (None, true) => {
                m.menu_hold = Some(now);
                pad.buttons &= !MENU;
            }
            (Some(t), true) => {
                pad.buttons &= !MENU;
                if now.duration_since(t) >= HOLD_OPEN {
                    m.menu_hold = None;
                    set_open(m, true);
                }
            }
            (Some(_), false) => {
                m.menu_hold = None;
                pad.buttons |= MENU;
            }
            (None, false) => {}
        }
    }

    if m.open {
        if m.place_pending {
            // In front of the head (yaw only), a little low; then it stays where it is in the room.
            let (c, right) = match head {
                Some(h) => {
                    let f = rotate(h.orientation, [0.0, 0.0, -1.0]);
                    let fwd = normalize([f[0], 0.0, f[2]]).unwrap_or([0.0, 0.0, -1.0]);
                    let right = normalize(cross(fwd, [0.0, 1.0, 0.0])).unwrap_or([1.0, 0.0, 0.0]);
                    (add(add(h.position, scale(fwd, MENU_DIST)), [0.0, -0.04, 0.0]), right)
                }
                None => ([0.0, 1.0, -MENU_DIST], [1.0, 0.0, 0.0]),
            };
            m.plane = Some((c, scale(right, MENU_HALF_W), [0.0, MENU_HALF_W * ASPECT, 0.0]));
            m.place_pending = false;
        }
        let plane = m.plane.unwrap_or(([0.0, 1.0, -MENU_DIST], [MENU_HALF_W, 0.0, 0.0], [0.0, MENU_HALF_W * ASPECT, 0.0]));
        // The pointers: the left grip (held, 30 deg down) and the right aim (or grip). A hit beats none; with both,
        // the hand whose trigger is pulled, else the right.
        let rays = [grips[0].map(|g| pointer(g, true)), right_aim.map(|a| pointer(a, false)).or_else(|| grips[1].map(|g| pointer(g, true)))];
        let mut hits: [Option<(f32, f32)>; 2] = [0, 1].map(|i| rays[i].and_then(|(o, d)| ray_hit(plane, o, d)));
        if let Some(opened) = m.opened
            && let Some(p) = test_cursor(now.duration_since(opened).as_secs_f32())
        {
            hits = [None, p];
        }
        // Debug for the laser checks: the rays and the plane, one line a second while the menu is open (rate-limited).
        static DBG_AT: Mutex<Option<Instant>> = Mutex::new(None);
        if debug_on() {
            let mut at = DBG_AT.lock().unwrap_or_else(|e| e.into_inner());
            if at.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1)) {
                *at = Some(now);
                tracing::info!(rays = ?rays, plane = ?plane, hits = ?hits, "VR: menu rays");
            }
        }
        let trig = [pad.left_trigger > 0.5, pad.right_trigger > 0.5];
        let pick = match (hits[0], hits[1]) {
            (Some(_), Some(_)) if trig[0] && !trig[1] => 0,
            (Some(_), Some(_)) | (None, Some(_)) => 1,
            (Some(_), None) => 0,
            (None, None) => m.hand,
        };
        m.hand = pick;
        m.cursor = hits[pick];

        let mut h = Hit::None;
        if let Some((x, y)) = m.cursor {
            h = hit(m.page, x, y);
            match h {
                Hit::Row(i, _) => {
                    m.focus_row = i;
                    m.focus_tab = false;
                }
                Hit::Tab(_) => m.focus_tab = true,
                Hit::None => {}
            }
            if h != m.last_hit && h != Hit::None {
                super::xr::pulse(pick, 0.12, 12);
            }
            if h != Hit::None && trig[pick] && !m.trig_was[pick] {
                click(m, h, pick);
            }
        }
        m.last_hit = h;

        // The stick (the title has no pad now): up/down the rows (up from the first row: the tabs), left/right the
        // values or the tabs; A selects.
        let (stick_x, stick_y) = if pad.left_x.abs() + pad.left_y.abs() > pad.right_x.abs() + pad.right_y.abs() {
            (pad.left_x, pad.left_y)
        } else {
            (pad.right_x, pad.right_y)
        };
        let repeat_ok = m.stick_at.is_none_or(|t| now.duration_since(t) > Duration::from_millis(260));
        if (stick_x.abs() > 0.6 || stick_y.abs() > 0.6) && repeat_ok {
            m.stick_at = Some(now);
            if stick_y.abs() >= stick_x.abs() {
                let rows = page_rows(m.page).len();
                if stick_y > 0.0 {
                    if !m.focus_tab {
                        if m.focus_row == 0 {
                            m.focus_tab = true;
                        } else {
                            m.focus_row -= 1;
                        }
                    }
                } else if m.focus_tab {
                    m.focus_tab = false;
                    m.focus_row = 0;
                } else {
                    m.focus_row = (m.focus_row + 1).min(rows.saturating_sub(1));
                }
            } else if m.focus_tab {
                let n = PAGES.len();
                m.page = if stick_x > 0.0 { (m.page + 1) % n } else { (m.page + n - 1) % n };
            } else if let Some((_, _, Row::Set(s))) = page_rows(m.page).get(m.focus_row).copied() {
                st::step(s, if stick_x > 0.0 { 1.0 } else { -1.0 });
                st::save();
            }
            m.dirty = true;
        }
        if let Some((act, t0)) = m.countdown {
            m.dirty = true;
            if now.duration_since(t0) >= COUNTDOWN {
                m.countdown = None;
                match act {
                    Act::Recentre => super::comfort::recentre(),
                    Act::Calibrate => calibrate(m, head, now),
                    Act::ResetAll => {}
                }
            }
        }
        let a = pad.buttons & BUTTON_A != 0;
        if a && !m.a_was {
            let target = if m.focus_tab { Hit::Tab(m.page) } else { Hit::Row(m.focus_row, None) };
            click(m, target, 1);
        }
        let b = pad.buttons & BUTTON_B != 0;
        // The raw Menu state of this poll (the hold that opened the menu strips the bit from the pad below, and its
        // release is not a press): a press edge closes, and the opening poll records the hold as already seen.
        let menu_now = menu_btn;
        let close = (b && !m.b_was) || (menu_now && !m.menu_was);
        m.a_was = a;
        m.b_was = b;
        m.menu_was = menu_now;
        m.trig_was = trig;
        if close {
            set_open(m, false);
            return;
        }
        // The title gets nothing while the menu is open (no shots while clicking).
        *pad = VrPad::default();
        // Every poll checks the picture (hover, tab and page changes do not set `dirty` themselves; `render_menu`'s
        // key decides whether a paint is needed: s33 `ui` part 6 `ui-readback9`, the View tab click stayed unpainted).
        m.dirty = true;
        if m.dirty && m.last_render.is_none_or(|t| now.duration_since(t) >= MIN_RENDER) {
            render_menu(m, now);
        }
    } else {
        m.trig_was = [false; 2];
        m.a_was = false;
        m.b_was = false;
        m.menu_was = false;
        let ctx = (super::play::in_vehicle(), super::play::armed() == Some(true));
        if st::flag(st::WRIST_HELP) && m.help_ctx != Some(ctx) {
            m.help_ctx = Some(ctx);
            render_help(ctx);
        }
    }
}

/// The height calibration: the eyes go to Jason's standing eye height from the head's height above the floor
/// (`EYE_UP` = `JASON_EYE_M` - the head's height; seated, the value is positive, so a seated player gets the standing
/// view). Needs the runtime's stage space (`xr::floor_y`); without it the menu says so and nothing changes.
fn calibrate(m: &mut Menu, head: Option<Posef>, now: Instant) {
    let (Some(h), Some(floor)) = (head, super::xr::floor_y()) else {
        m.status = Some(("Height not calibrated: this headset has no floor reference (stage) space.".to_string(), now));
        tracing::info!("VR: height calibration not possible (no stage space)");
        return;
    };
    let head_m = floor + h.position[1];
    let eye_up = (JASON_EYE_M - head_m).clamp(-0.8, 0.8);
    st::set(st::EYE_UP, eye_up);
    st::save();
    m.status = Some((format!("Calibrated: head {head_m:.2} m above the floor, eyes {:.2} m (Eye height {eye_up:+.2} m).", head_m + eye_up), now));
    tracing::info!(head_m, eye_up, "VR: height calibrated");
    m.dirty = true;
}

/// A click (or A) on an element.
fn click(m: &mut Menu, h: Hit, hand: usize) {
    match h {
        Hit::None => {}
        Hit::Tab(i) => {
            tracing::info!(page = PAGES[i].0, "VR: menu page");
            m.page = i;
            m.focus_row = 0;
            m.focus_tab = false;
            super::xr::pulse(hand, 0.5, 25);
        }
        Hit::Row(i, frac) => {
            let Some((_, _, row)) = page_rows(m.page).get(i).copied() else { return };
            m.focus_row = i;
            m.focus_tab = false;
            super::xr::pulse(hand, 0.5, 25);
            match row {
                Row::Set(s) => {
                    match (st::TABLE[s].kind, frac) {
                        (st::Kind::Num { min, max, step, .. }, Some(f)) => {
                            let v = min + f * (max - min);
                            st::set(s, (v / step).round() * step);
                        }
                        _ => st::step(s, 1.0),
                    }
                    st::save();
                    tracing::info!(key = st::TABLE[s].key, value = %st::text(s), "VR: menu set");
                }
                Row::Act(act @ (Act::Recentre | Act::Calibrate)) => {
                    m.countdown = Some((act, Instant::now()));
                }
                Row::Act(Act::ResetAll) => {
                    st::reset_all();
                    st::save();
                }
                Row::Diagram(_) => {}
            }
            m.dirty = true;
        }
    }
}

// ------------------------------------------------------------------------------------------------
// Rendering.

fn render_menu(m: &mut Menu, now: Instant) {
    let counting = m.countdown.map(|(a, t0)| (a, (COUNTDOWN.saturating_sub(now.duration_since(t0)).as_secs_f32().ceil() as u8).max(1)));
    let status = m.status.as_ref().filter(|(_, t)| now.duration_since(*t) < STATUS_FOR).map(|(s, _)| s.clone());
    // The pointer in whole pixels: laser jitter does not repaint the picture (the dot is drawn at the rounded point).
    let cursor_px = m.cursor.map(|(x, y)| (x.round() as i32, y.round() as i32));
    let key = (m.page, cursor_px, m.focus_row * 2 + usize::from(m.focus_tab), m.focus_tab, settings_version_hash(), counting, status.clone());
    if m.shown.as_ref() == Some(&key) {
        m.dirty = false;
        return;
    }
    let mut c = Canvas::new(W, H);
    paint::draw_menu(
        &mut c,
        &MenuView {
            countdown: counting,
            status,
            page: m.page,
            cursor: m.cursor,
            focus_row: m.focus_row,
            focus_tab: m.focus_tab,
            device: paint::device(),
        },
    );
    publish(&c);
    m.shown = Some(key);
    m.last_render = Some(now);
    m.dirty = false;
}

/// The wrist card for a context: (in a vehicle, armed on foot).
fn render_help((vehicle, armed): (bool, bool)) {
    let ctx = if vehicle {
        Ctx::Car
    } else if armed {
        Ctx::Armed
    } else {
        Ctx::Foot
    };
    let mut c = Canvas::new(W, H);
    paint::draw_card(&mut c, ctx, paint::device());
    publish(&c);
}

/// The settings' values hashed: the menu's picture is re-rendered when one of them changes.
fn settings_version_hash() -> u64 {
    (0..st::TABLE.len()).fold(0u64, |a, i| a.wrapping_mul(31).wrapping_add(u64::from(st::get(i).to_bits())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_tabs_and_rows() {
        let tabs = paint::tab_rects();
        let (x0, _) = tabs[1];
        assert_eq!(hit(0, x0 + 2.0, 150.0), Hit::Tab(1));
        assert_eq!(hit(0, 100.0, 220.0), Hit::Row(0, None));
        assert_eq!(hit(0, 100.0, 5.0), Hit::None);
    }

    #[test]
    fn ray_hits_the_plane() {
        let plane = ([0.0, 0.0, -1.0], [0.48, 0.0, 0.0], [0.0, 0.3, 0.0]);
        let (x, y) = ray_hit(plane, [0.0, 0.0, 0.0], [0.0, 0.0, -1.0]).expect("centre");
        assert!((x - W as f32 * 0.5).abs() < 0.5 && (y - H as f32 * 0.5).abs() < 0.5);
        assert!(ray_hit(plane, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]).is_none());
    }
}
