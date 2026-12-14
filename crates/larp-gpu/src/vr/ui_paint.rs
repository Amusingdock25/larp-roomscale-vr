//! The VR interface's painter (session 33 `ui`; docs/s33/ui.md): everything that draws a picture, std only, so the
//! host preview (`tools/check/ui-preview.sh`) compiles this file with `settings.rs` and writes PNGs. `ui.rs` holds the
//! menu's state (open, focus, laser, clicks) and publishes what is painted here.
//!
//! The canvas is premultiplied RGBA8 (1280 x 800): anti-aliased rounded rectangles and discs (signed distance), the
//! font's coverage (`ui_font.bin`, `tools/vr-ui-atlas.py`), and the controller diagrams (`ui_icons.bin`,
//! `tools/vr-ui-icons.py`: a fill plane and a line plane per icon, baked at the size drawn).

use super::settings as st;

pub const W: u32 = 1280;
pub const H: u32 = 800;

// ------------------------------------------------------------------------------------------------
// The font (`ui_font.bin`).

const FONT_BIN: &[u8] = include_bytes!("ui_font.bin");

struct Glyph {
    style: u32,
    cp: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    adv: f32,
}

struct Font {
    aw: u32,
    /// Per style: the glyph origin (baseline point) inside its cell.
    origin: Vec<(u32, u32)>,
    glyphs: Vec<Glyph>,
    atlas: &'static [u8],
}

fn font() -> &'static Font {
    static F: std::sync::OnceLock<Font> = std::sync::OnceLock::new();
    F.get_or_init(|| {
        let b = FONT_BIN;
        let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let u16_at = |i: usize| u32::from(u16::from_le_bytes([b[i], b[i + 1]]));
        let f32_at = |i: usize| f32::from_bits(u32_at(i));
        assert_eq!(&b[0..4], b"VUI1", "ui_font.bin: bad magic");
        let aw = u32_at(4);
        let styles = u32_at(12) as usize;
        let mut at = 16;
        let mut origin = Vec::with_capacity(styles);
        for _ in 0..styles {
            origin.push((u32_at(at + 4), u32_at(at + 8)));
            at += 16;
        }
        let n = u32_at(at) as usize;
        at += 4;
        let mut glyphs = Vec::with_capacity(n);
        for _ in 0..n {
            glyphs.push(Glyph {
                style: u32_at(at),
                cp: u32_at(at + 4),
                x: u16_at(at + 8),
                y: u16_at(at + 10),
                w: u16_at(at + 12),
                h: u16_at(at + 14),
                adv: f32_at(at + 16),
            });
            at += 20;
        }
        glyphs.sort_by_key(|g| (g.style, g.cp));
        Font { aw, origin, glyphs, atlas: &b[at..at + (aw * u32_at(8)) as usize] }
    })
}

/// The styles of `ui_font.bin`, in its order (sizes: body 30, small 24, heading 36 bold, title 50 bold).
pub const BODY: usize = 0;
pub const SMALL: usize = 1;
pub const HEADING: usize = 2;
pub const TITLE: usize = 3;

fn glyph(style: usize, ch: char) -> Option<&'static Glyph> {
    let f = font();
    f.glyphs.binary_search_by_key(&(style as u32, ch as u32), |g| (g.style, g.cp)).ok().map(|i| &f.glyphs[i])
}

pub fn text_width(style: usize, s: &str) -> f32 {
    s.chars().map(|c| glyph(style, c).map_or(0.0, |g| g.adv)).sum()
}

// ------------------------------------------------------------------------------------------------
// The controller diagrams (`ui_icons.bin`).

const ICONS_BIN: &[u8] = include_bytes!("ui_icons.bin");

/// Which controller the diagrams show: the Touch-style one when `LARP_PROMPTS=xbox` (the title's Xbox prompts, which
/// also marks the Touch/WMR setups), else the Valve Index.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Device {
    Index,
    Touch,
}

pub fn device() -> Device {
    static D: std::sync::OnceLock<Device> = std::sync::OnceLock::new();
    *D.get_or_init(|| match std::env::var("VICTORY_VR_CONTROLLERS").as_deref().or(std::env::var("LARP_PROMPTS").as_deref()) {
        Ok("touch") | Ok("xbox") => Device::Touch,
        _ => Device::Index,
    })
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hand {
    Right,
    Left,
}

pub struct Icon {
    pub w: u32,
    pub h: u32,
    pub anchors: Vec<(String, f32, f32)>,
    fill: &'static [u8],
    line: &'static [u8],
}

fn icons() -> &'static [Icon] {
    static I: std::sync::OnceLock<Vec<Icon>> = std::sync::OnceLock::new();
    I.get_or_init(|| {
        let b = ICONS_BIN;
        let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let f32_at = |i: usize| f32::from_bits(u32_at(i));
        assert_eq!(&b[0..4], b"VUC1", "ui_icons.bin: bad magic");
        let n = u32_at(4) as usize;
        let mut at = 8;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let (w, h, na) = (u32_at(at + 4), u32_at(at + 8), u32_at(at + 12) as usize);
            at += 16;
            let mut anchors = Vec::with_capacity(na);
            for _ in 0..na {
                let name = b[at..at + 8].split(|&c| c == 0).next().unwrap_or(&[]);
                anchors.push((String::from_utf8_lossy(name).into_owned(), f32_at(at + 8), f32_at(at + 12)));
                at += 16;
            }
            let plane = (w * h) as usize;
            let fill = &b[at..at + plane];
            let line = &b[at + plane..at + 2 * plane];
            at += 2 * plane;
            out.push(Icon { w, h, anchors, fill, line });
        }
        out
    })
    .as_slice()
}

/// The diagram of a controller (`hand`): index 0 right Index, 1 left Index, 2 right Touch, 3 left Touch.
pub fn icon(device: Device, hand: Hand) -> &'static Icon {
    let i = match (device, hand) {
        (Device::Index, Hand::Right) => 0,
        (Device::Index, Hand::Left) => 1,
        (Device::Touch, Hand::Right) => 2,
        (Device::Touch, Hand::Left) => 3,
    };
    &icons()[i]
}

impl Icon {
    pub fn anchor(&self, name: &str) -> Option<(f32, f32)> {
        self.anchors.iter().find(|(n, _, _)| n == name).map(|&(_, x, y)| (x, y))
    }
}

// ------------------------------------------------------------------------------------------------
// The canvas: premultiplied RGBA8, anti-aliased shapes and the font's coverage.

pub struct Canvas {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

/// A straight (not premultiplied) colour, 0..1.
pub type Rgba = [f32; 4];

const CARD: Rgba = [0.055, 0.067, 0.086, 0.94];
const CARD_EDGE: Rgba = [1.0, 1.0, 1.0, 0.12];
const PANEL: Rgba = [1.0, 1.0, 1.0, 0.035];
const ACCENT: Rgba = [0.31, 0.78, 0.98, 1.0];
const ACCENT_DARK: Rgba = [0.03, 0.09, 0.13, 1.0];
const INK: Rgba = [0.95, 0.96, 0.98, 1.0];
const MUTED: Rgba = [0.66, 0.70, 0.76, 1.0];
const DIM: Rgba = [0.46, 0.50, 0.57, 1.0];
const TRACK: Rgba = [1.0, 1.0, 1.0, 0.16];
const HOVER: Rgba = [1.0, 1.0, 1.0, 0.07];
const SEPARATOR: Rgba = [1.0, 1.0, 1.0, 0.08];
const KNOB: Rgba = [0.97, 0.98, 1.0, 1.0];

impl Canvas {
    pub fn new(w: u32, h: u32) -> Self {
        Canvas { w, h, px: vec![0; (w * h * 4) as usize] }
    }

    /// Source-over of a straight colour with coverage `a` (0..1) at a pixel (premultiplied store).
    #[inline]
    fn over(&mut self, x: u32, y: u32, c: Rgba, a: f32) {
        let a = (c[3] * a).clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let i = ((y * self.w + x) * 4) as usize;
        let p = &mut self.px[i..i + 4];
        let inv = 1.0 - a;
        for k in 0..3 {
            p[k] = ((c[k] * a + f32::from(p[k]) / 255.0 * inv) * 255.0 + 0.5) as u8;
        }
        p[3] = ((a + f32::from(p[3]) / 255.0 * inv) * 255.0 + 0.5) as u8;
    }

    /// A rounded rectangle (x0, y0)-(x1, y1) with corner radius `r`, anti-aliased (signed distance, one pixel wide).
    pub fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, c: Rgba) {
        let (cx, cy) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
        let (hx, hy) = ((x1 - x0) * 0.5 - r, (y1 - y0) * 0.5 - r);
        let ix0 = x0.floor().max(0.0) as u32;
        let iy0 = y0.floor().max(0.0) as u32;
        let ix1 = (x1.ceil().max(0.0) as u32).min(self.w);
        let iy1 = (y1.ceil().max(0.0) as u32).min(self.h);
        for y in iy0..iy1 {
            for x in ix0..ix1 {
                let qx = (x as f32 + 0.5 - cx).abs() - hx;
                let qy = (y as f32 + 0.5 - cy).abs() - hy;
                let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
                let inside = qx.max(qy).min(0.0);
                let cov = (0.5 - (outside + inside - r)).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.over(x, y, c, cov);
                }
            }
        }
    }

    pub fn disc(&mut self, cx: f32, cy: f32, r: f32, c: Rgba) {
        self.rect(cx - r, cy - r, cx + r, cy + r, r, c);
    }

    /// A straight line of width `w` from `a` to `b` (anti-aliased capsule).
    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), w: f32, c: Rgba) {
        let (x0, y0) = (a.0.min(b.0) - w, a.1.min(b.1) - w);
        let (x1, y1) = (a.0.max(b.0) + w, a.1.max(b.1) + w);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        for y in (y0.floor().max(0.0) as u32)..(y1.ceil().max(0.0) as u32).min(self.h) {
            for x in (x0.floor().max(0.0) as u32)..(x1.ceil().max(0.0) as u32).min(self.w) {
                let (px, py) = (x as f32 + 0.5 - a.0, y as f32 + 0.5 - a.1);
                let t = ((px * dx + py * dy) / len2).clamp(0.0, 1.0);
                let (qx, qy) = (px - dx * t, py - dy * t);
                let d = (qx * qx + qy * qy).sqrt();
                let cov = (0.5 + w * 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.over(x, y, c, cov);
                }
            }
        }
    }

    /// Text with its baseline at `base` (pixel-snapped), from `x`; returns the advance.
    pub fn text(&mut self, style: usize, x: f32, base: f32, c: Rgba, s: &str) -> f32 {
        let f = font();
        let (ox, oy) = f.origin[style];
        let mut pen = x.round();
        let base = base.round();
        for ch in s.chars() {
            let Some(g) = glyph(style, ch) else { continue };
            let (dx0, dy0) = (pen as i32 - ox as i32, base as i32 - oy as i32);
            for gy in 0..g.h {
                let y = dy0 + gy as i32;
                if y < 0 || y >= self.h as i32 {
                    continue;
                }
                for gx in 0..g.w {
                    let xx = dx0 + gx as i32;
                    if xx < 0 || xx >= self.w as i32 {
                        continue;
                    }
                    let v = f.atlas[((g.y + gy) * f.aw + g.x + gx) as usize];
                    if v > 0 {
                        self.over(xx as u32, y as u32, c, f32::from(v) / 255.0);
                    }
                }
            }
            pen += g.adv;
        }
        pen - x.round()
    }

    /// Text right-aligned at `right`.
    pub fn text_right(&mut self, style: usize, right: f32, base: f32, c: Rgba, s: &str) {
        let w = text_width(style, s);
        self.text(style, right - w, base, c, s);
    }

    /// A controller diagram at (x, y): its fill plane tinted `fill`, its line plane `line`.
    pub fn icon(&mut self, ic: &Icon, x: f32, y: f32, fill: Rgba, line: Rgba) {
        let (x0, y0) = (x.round() as i32, y.round() as i32);
        for gy in 0..ic.h as i32 {
            let yy = y0 + gy;
            if yy < 0 || yy >= self.h as i32 {
                continue;
            }
            for gx in 0..ic.w as i32 {
                let xx = x0 + gx;
                if xx < 0 || xx >= self.w as i32 {
                    continue;
                }
                let i = (gy as u32 * ic.w + gx as u32) as usize;
                let (f, l) = (ic.fill[i], ic.line[i]);
                if f > 0 {
                    self.over(xx as u32, yy as u32, fill, f32::from(f) / 255.0);
                }
                if l > 0 {
                    self.over(xx as u32, yy as u32, line, f32::from(l) / 255.0);
                }
            }
        }
    }

    /// The picture's mip chain (box filter on premultiplied RGBA): level 0 first.
    pub fn mips(&self, levels: u32) -> Vec<Vec<u8>> {
        let mut out: Vec<Vec<u8>> = vec![self.px.clone()];
        let (mut pw, mut ph) = (self.w, self.h);
        for _ in 1..levels {
            let src: &[u8] = out.last().map_or(&self.px, |v| v.as_slice());
            let (nw, nh) = ((pw / 2).max(1), (ph / 2).max(1));
            let mut dst = vec![0u8; (nw * nh * 4) as usize];
            for y in 0..nh {
                for x in 0..nw {
                    for k in 0..4 {
                        let at = |dx: u32, dy: u32| {
                            let sx = (2 * x + dx).min(pw - 1);
                            let sy = (2 * y + dy).min(ph - 1);
                            u32::from(src[((sy * pw + sx) * 4 + k) as usize])
                        };
                        dst[((y * nw + x) * 4 + k) as usize] = ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8;
                    }
                }
            }
            out.push(dst);
            (pw, ph) = (nw, nh);
        }
        out
    }
}

/// The card every picture sits on: a rounded, translucent panel with a hairline edge.
pub fn card(c: &mut Canvas) {
    c.rect(0.0, 0.0, W as f32, H as f32, 30.0, CARD_EDGE);
    c.rect(1.5, 1.5, W as f32 - 1.5, H as f32 - 1.5, 28.5, CARD);
}

// ------------------------------------------------------------------------------------------------
// The menu's pages and rows (layout is shared with the hit test in `ui.rs`).

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Recentre,
    /// Sets the eye height from the head's height above the floor (`ui.rs` `calibrate`).
    Calibrate,
    ResetAll,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Row {
    /// A setting (its index in `settings`).
    Set(usize),
    Act(Act),
    /// A page that is a controller diagram (no rows).
    Diagram(Hand),
}

/// The tabs and their rows, in order.
pub const PAGES: [(&str, &[Row]); 8] = [
    (
        "Comfort",
        &[
            Row::Set(st::BLINK),
            Row::Set(st::SNAP),
            Row::Set(st::MOVE),
            Row::Set(st::VIGNETTE),
            Row::Set(st::BOB_FILTER),
            Row::Set(st::LEVEL),
        ],
    ),
    (
        "View",
        &[
            Row::Set(st::HUD),
            Row::Set(st::HUD_SCALE),
            Row::Set(st::HUD_DEPTH),
            Row::Set(st::EYE_UP),
            Row::Set(st::MIRROR),
            Row::Set(st::WRIST_HELP),
        ],
    ),
    (
        "Controls",
        &[
            Row::Set(st::WHEEL_GAIN),
            Row::Set(st::WHEEL),
            Row::Set(st::HOLSTER),
            Row::Set(st::PUNCH),
            Row::Set(st::HAPTICS),
            Row::Set(st::DOORS),
        ],
    ),
    (
        "Guns",
        &[
            Row::Set(st::LASER),
            Row::Set(st::LASER_STYLE),
            Row::Set(st::TWO_HAND),
            Row::Set(st::HIP_HOLD_MS),
            Row::Set(st::RECOIL),
            Row::Set(st::SHOT_HAPTIC),
        ],
    ),
    ("Body", &[Row::Set(st::HANDS), Row::Set(st::BODY_ARMS), Row::Set(st::TORSO_YAW), Row::Set(st::CROUCH)]),
    ("Right hand", &[Row::Diagram(Hand::Right)]),
    ("Left hand", &[Row::Diagram(Hand::Left)]),
    ("Reset", &[Row::Act(Act::Recentre), Row::Act(Act::Calibrate), Row::Act(Act::ResetAll)]),
];

const BAR_Y0: f32 = 126.0;
const BAR_H: f32 = 58.0;
const TAB_Y0: f32 = 132.0;
const TAB_H: f32 = 46.0;
const ROWS_Y0: f32 = 206.0;
const ROWS_Y1: f32 = H as f32 - 112.0;
const FOOT_RULE: f32 = H as f32 - 96.0;
/// Number tracks run from `TRACK_X0` to `TRACK_X1`.
pub const TRACK_X0: f32 = 640.0;
pub const TRACK_X1: f32 = 880.0;
const ROW_X0: f32 = 40.0;
const ROW_X1: f32 = W as f32 - 40.0;

/// The rows of a page with their tops: (top, height, row), in canvas pixels.
pub fn page_rows(page: usize) -> Vec<(f32, f32, Row)> {
    let rows: Vec<Row> = PAGES[page].1.iter().copied().filter(|r| !matches!(r, Row::Diagram(_))).collect();
    // The rows share the height above the footer (68 px at most, so a short page stays airy).
    let h = ((ROWS_Y1 - ROWS_Y0) / rows.len().max(1) as f32).min(68.0);
    rows.into_iter().enumerate().map(|(i, r)| (ROWS_Y0 + i as f32 * h, h, r)).collect()
}

/// The tabs' horizontal extents, from the labels' widths (inside the tab bar).
pub fn tab_rects() -> Vec<(f32, f32)> {
    let mut x = 56.0;
    PAGES
        .iter()
        .map(|(name, _)| {
            let w = text_width(BODY, name) + 40.0;
            let r = (x, x + w);
            x += w + 6.0;
            r
        })
        .collect()
}

/// What a point on the menu's picture is over.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    None,
    Tab(usize),
    /// A row of the page, and the position along a number's track (0..1) when it is on one.
    Row(usize, Option<f32>),
}

pub fn hit(page: usize, x: f32, y: f32) -> Hit {
    if (TAB_Y0..TAB_Y0 + TAB_H).contains(&y) {
        return tab_rects().iter().position(|&(a, b)| x >= a && x <= b).map_or(Hit::None, Hit::Tab);
    }
    for (i, (top, h, row)) in page_rows(page).into_iter().enumerate() {
        if y >= top && y < top + h && (ROW_X0..=ROW_X1).contains(&x) {
            let frac = match row {
                Row::Set(s) if matches!(st::TABLE[s].kind, st::Kind::Num { .. }) && (TRACK_X0 - 24.0..=TRACK_X1 + 24.0).contains(&x) => {
                    Some(((x - TRACK_X0) / (TRACK_X1 - TRACK_X0)).clamp(0.0, 1.0))
                }
                _ => None,
            };
            return Hit::Row(i, frac);
        }
    }
    Hit::None
}

/// What the picture shows of the menu: the page, the laser's point, the keyboard/stick focus.
pub struct MenuView {
    /// A countdown running on a row (Recentre, Calibrate): the seconds left (3, 2, 1).
    pub countdown: Option<(Act, u8)>,
    /// A message for the footer for a few seconds (e.g. the calibration's result).
    pub status: Option<String>,
    pub page: usize,
    pub cursor: Option<(f32, f32)>,
    pub focus_row: usize,
    pub focus_tab: bool,
    /// The controller the diagrams show (`device()` in the game).
    pub device: Device,
}

/// Paints the menu (the card, the tabs, the rows of the page or the controller diagram, the footer, the laser's dot).
pub fn draw_menu(c: &mut Canvas, v: &MenuView) {
    card(c);
    c.text(TITLE, 56.0, 88.0, INK, "VR settings");
    c.text_right(SMALL, W as f32 - 56.0, 88.0, MUTED, "Point with either hand, pull the trigger to pick  ·  B closes");
    // The tab bar and its tabs.
    c.rect(40.0, BAR_Y0, W as f32 - 40.0, BAR_Y0 + BAR_H, BAR_H * 0.5, PANEL);
    for (i, ((name, _), (x0, x1))) in PAGES.iter().zip(tab_rects()).enumerate() {
        let active = i == v.page;
        if active {
            c.rect(x0, TAB_Y0, x1, TAB_Y0 + TAB_H, TAB_H * 0.5, ACCENT);
        } else if v.cursor.is_some_and(|(x, y)| hit(v.page, x, y) == Hit::Tab(i)) {
            c.rect(x0, TAB_Y0, x1, TAB_Y0 + TAB_H, TAB_H * 0.5, HOVER);
        }
        if v.focus_tab && active {
            c.rect(x0 - 4.0, TAB_Y0 - 4.0, x1 + 4.0, TAB_Y0 + TAB_H + 4.0, TAB_H * 0.5 + 4.0, [1.0, 1.0, 1.0, 0.4]);
        }
        let col = if active { ACCENT_DARK } else { MUTED };
        let w = text_width(BODY, name);
        c.text(BODY, (x0 + x1) * 0.5 - w * 0.5, TAB_Y0 + 31.0, col, name);
    }
    // The page.
    let hovered = v.cursor.map(|(x, y)| hit(v.page, x, y));
    let rows = page_rows(v.page);
    if let Some(&(top, _, _)) = rows.first() {
        let bottom = rows.last().map_or(top, |&(t, h, _)| t + h);
        c.rect(40.0, top - 4.0, W as f32 - 40.0, bottom + 4.0, 20.0, PANEL);
    }
    for (i, (top, h, row)) in rows.iter().copied().enumerate() {
        let is_focus = !v.focus_tab && i == v.focus_row;
        let is_hover = matches!(hovered, Some(Hit::Row(j, _)) if j == i);
        if i > 0 {
            c.rect(72.0, top - 0.5, W as f32 - 72.0, top + 0.5, 0.5, SEPARATOR);
        }
        if is_focus || is_hover {
            c.rect(40.0, top + 3.0, W as f32 - 40.0, top + h - 3.0, 16.0, if is_focus { HOVER } else { [1.0, 1.0, 1.0, 0.04] });
            if is_focus {
                c.rect(40.0, top + 18.0, 46.0, top + h - 18.0, 3.0, ACCENT);
            }
        }
        match row {
            Row::Set(s) => draw_setting(c, s, top, h),
            Row::Act(a) => draw_action(c, a, top, h, v.countdown.filter(|(x, _)| *x == a).map(|(_, n)| n)),
            Row::Diagram(_) => {}
        }
    }
    if let Some(Row::Diagram(hand)) = PAGES[v.page].1.first().copied() {
        draw_hand(c, v.device, hand);
    }
    // The footer: the focused setting's note, or the keys.
    c.rect(56.0, FOOT_RULE, W as f32 - 56.0, FOOT_RULE + 1.0, 0.5, SEPARATOR);
    let foot: String = match rows.get(v.focus_row).map(|r| r.2) {
        _ if v.status.is_some() => v.status.clone().unwrap_or_default(),
        Some(Row::Set(s)) if !v.focus_tab => setting_note(s).to_string(),
        Some(Row::Act(a)) if !v.focus_tab => act_note(a).to_string(),
        _ if matches!(PAGES[v.page].1.first(), Some(Row::Diagram(_))) => {
            format!("Each callout: what it does on foot and in a car.  ·  Settings: {}", menu_hint(v.device))
        }
        _ => "Stick: move  ·  A selects  ·  left and right change a value  ·  up from the first row: the tabs".to_string(),
    };
    c.text(SMALL, 56.0, H as f32 - 52.0, MUTED, &foot);
    // The laser's dot.
    if let Some((x, y)) = v.cursor {
        c.disc(x, y, 14.0, [0.0, 0.0, 0.0, 0.5]);
        c.disc(x, y, 9.5, [1.0, 1.0, 1.0, 0.95]);
        c.disc(x, y, 4.5, ACCENT);
    }
}

fn draw_setting(c: &mut Canvas, s: usize, top: f32, h: f32) {
    let mid = top + h * 0.5;
    let base = mid + 11.0;
    c.text(BODY, 72.0, base, INK, st::TABLE[s].label);
    let right = W as f32 - 72.0;
    match st::TABLE[s].kind {
        st::Kind::Bool => {
            let on = st::flag(s);
            let (x0, x1) = (right - 84.0, right);
            c.rect(x0, mid - 20.0, x1, mid + 20.0, 20.0, if on { ACCENT } else { TRACK });
            c.disc(if on { x1 - 20.0 } else { x0 + 20.0 }, mid, 16.0, KNOB);
        }
        st::Kind::Choice(_) => {
            let v = st::text(s);
            c.text_right(BODY, right, base, ACCENT, &format!("‹   {v}   ›"));
        }
        st::Kind::Num { min, max, .. } => {
            let value = st::text(s);
            c.text_right(BODY, right, base, INK, &value);
            let f = ((st::num(s) - min) / (max - min)).clamp(0.0, 1.0);
            let kx = TRACK_X0 + f * (TRACK_X1 - TRACK_X0);
            c.rect(TRACK_X0, mid - 4.0, TRACK_X1, mid + 4.0, 4.0, TRACK);
            c.rect(TRACK_X0, mid - 4.0, kx, mid + 4.0, 4.0, ACCENT);
            c.disc(kx, mid, 13.0, KNOB);
        }
    }
}

fn draw_action(c: &mut Canvas, a: Act, top: f32, h: f32, count: Option<u8>) {
    let mid = top + h * 0.5;
    let label = match (a, count) {
        (Act::Recentre, None) => "Recentre the view",
        (Act::Recentre, Some(_)) => "Recentring: face forward",
        (Act::Calibrate, None) => "Calibrate the eye height",
        (Act::Calibrate, Some(_)) => "Calibrating: stand or sit as you play",
        (Act::ResetAll, _) => "Reset every VR setting",
    };
    c.text(BODY, 72.0, mid + 11.0, INK, label);
    let (x0, x1) = (W as f32 - 232.0, W as f32 - 72.0);
    c.rect(x0, mid - 22.0, x1, mid + 22.0, 22.0, ACCENT);
    let text = match count {
        Some(n) => n.to_string(),
        None => "Do it".to_string(),
    };
    c.text(BODY, (x0 + x1) * 0.5 - text_width(BODY, &text) * 0.5, mid + 11.0, ACCENT_DARK, &text);
}

/// A line under the menu for the focused setting.
pub fn setting_note(s: usize) -> &'static str {
    match s {
        st::BLINK => "A short fade to black when you get in or out of a car, or when the game turns you without asking.",
        st::SNAP => "Smooth turning, or the view jumps by this many degrees for each push of the right stick.",
        st::VIGNETTE => "Darkens the edges of the view while the game turns you fast (smooth turning and vehicles).",
        st::BOB_FILTER => "Takes the walking head-bob out of the view: your own head moves it instead. F8 toggles it too.",
        st::LEVEL => "Keeps the horizon level. On foot the game's pitch for vaults and falls is taken out.",
        st::HUD => "Where the phone, map and ammo panels are: flat in the view, following your head, or fixed in the room.",
        st::HUD_SCALE => "How big the interface is on its panel.",
        st::HUD_DEPTH => "How far away the interface panel is.",
        st::MIRROR => "What the desktop window shows: a spectator view (a third-person picture) or the game's own picture.",
        st::EYE_UP => "Raises or lowers the eyes, on foot and in cars.",
        st::WHEEL_GAIN => "How far the car's wheel turns for your hands. 1.0 = the wheel follows your hands one to one.",
        st::WHEEL => "Both grips on a car's steering wheel grab it and turn it with your hands.",
        st::HOLSTER => "Squeeze the right grip at your right hip to draw the weapon, or to put it away.",
        st::TWO_HAND => "The left hand ahead of the right (a rifle's support hand): the aim follows both hands.",
        st::LASER => "A red sight from the right hand: off, only while aiming, or whenever a weapon is in hand on foot.",
        st::HIP_HOLD_MS => "Hip fire (right trigger without aiming) keeps the aim for this long after the last shot.",
        st::PUNCH => "The button that a fast swing of the right fist presses for melee. Off = no punch from the swing.",
        st::HAPTICS => "The controllers' vibration, from the game and from the mod's gestures. 0 = off.",
        st::HANDS => "Drawn gloves at the controllers. Jason's own arms are set under Body.",
        st::BODY_ARMS => "Jason's own arms follow the controllers, with the game's own pose. Off: the game moves them as before.",
        st::WRIST_HELP => "Look at the back of the left wrist for the controls card.",
        st::LASER_STYLE => "A thin beam from the gun's muzzle with a dot where it hits, or just the dot.",
        st::RECOIL => "How hard the gun kicks back and up in your hand on each shot (what you see; the aim is not moved).",
        st::SHOT_HAPTIC => "A sharp pulse in the right controller for every shot fired.",
        st::TORSO_YAW => "Jason's chest turns to follow your head once you look past 40 degrees to the side.",
        st::DOORS => "Grip a car's front door and pull it open to get in; inside, grip the door and push to get out.",
        _ => "",
    }
}

fn act_note(a: Act) -> &'static str {
    match a {
        Act::Recentre => "Look straight ahead first: Do it counts 3, 2, 1, then recentres. Both stick clicks held recentre too.",
        Act::Calibrate => "Stand or sit the way you play, then Do it: counts 3, 2, 1, then the eyes go to Jason's standing height.",
        Act::ResetAll => "Puts every setting on this menu back to its default. Nothing else changes.",
    }
}

// ------------------------------------------------------------------------------------------------
// The controller diagrams: the picture of one hand with a callout per control.

/// One line of a callout: an optional context tag (drawn in accent) and the text.
pub type Line = (&'static str, &'static str);

pub struct Callout {
    /// The anchor's name in the diagram (`ui_icons.bin`).
    pub at: &'static str,
    pub name: &'static str,
    pub lines: &'static [Line],
}

/// The callouts of a hand, by device. Lines are what the control does: "Foot" on foot, "Armed" with a weapon,
/// "Car" in a vehicle (the mod's own mapping; see `docs/s33/ui.md`).
pub fn callouts(device: Device, hand: Hand) -> &'static [Callout] {
    match (device, hand) {
        (Device::Index, Hand::Right) => &[
            Callout { at: "rs", name: "Right stick", lines: &[("", "turn"), ("Down", "weapon wheel"), ("Up", "cover")] },
            Callout { at: "rpad", name: "Right trackpad", lines: &[("Press", "first person (hold)")] },
            Callout { at: "ra", name: "Right A", lines: &[("Foot", "jump")] },
            Callout { at: "rb", name: "Right B", lines: &[("Foot", "crouch"), ("Armed", "reload")] },
            Callout { at: "rt", name: "Right trigger", lines: &[("Foot", "shoot"), ("Car", "accelerate")] },
            Callout { at: "rg", name: "Right grip", lines: &[("Hip", "holster"), ("Car", "grab the wheel")] },
        ],
        (Device::Touch, Hand::Right) => &[
            Callout { at: "rs", name: "Right stick", lines: &[("", "turn"), ("Down", "weapon wheel"), ("Up", "cover")] },
            Callout { at: "ra", name: "A", lines: &[("Foot", "jump")] },
            Callout { at: "rb", name: "B", lines: &[("Foot", "crouch"), ("Armed", "reload")] },
            Callout { at: "rt", name: "Right trigger", lines: &[("Foot", "shoot"), ("Car", "accelerate")] },
            Callout { at: "rg", name: "Right grip", lines: &[("Hip", "holster"), ("Car", "grab the wheel")] },
        ],
        (Device::Index, Hand::Left) => &[
            Callout { at: "ls", name: "Left stick", lines: &[("", "walk"), ("Press", "sprint")] },
            Callout { at: "lpad", name: "Left trackpad", lines: &[("Centre", "pause; hold: VR settings"), ("Up", "phone"), ("Left", "radio")] },
            Callout { at: "lt", name: "Left trigger", lines: &[("Foot", "aim"), ("Car", "brake")] },
            Callout { at: "lg", name: "Left grip", lines: &[("Car", "grab the wheel"), ("Aim", "hand on the gun")] },
            Callout { at: "la", name: "Left A", lines: &[("Foot", "melee")] },
            Callout { at: "lb", name: "Left B", lines: &[("Car", "get out")] },
        ],
        (Device::Touch, Hand::Left) => &[
            Callout { at: "ls", name: "Left stick", lines: &[("", "walk")] },
            Callout { at: "menu", name: "Menu", lines: &[("Hold", "this menu"), ("Tap", "pause")] },
            Callout { at: "lt", name: "Left trigger", lines: &[("Foot", "aim"), ("Car", "brake")] },
            Callout { at: "lg", name: "Left grip", lines: &[("Car", "grab the wheel"), ("Aim", "hand on the gun")] },
            Callout { at: "la", name: "X", lines: &[("Foot", "melee")] },
            Callout { at: "lb", name: "Y", lines: &[("Car", "get out")] },
        ],
    }
}

/// The diagram and its callouts: the picture in the centre, the labels on each side with a leader line.
fn draw_hand(c: &mut Canvas, device: Device, hand: Hand) {
    let ic = icon(device, hand);
    let (ix, iy) = (W as f32 * 0.5 - ic.w as f32 * 0.5, 196.0);
    c.icon(ic, ix, iy, [1.0, 1.0, 1.0, 0.12], [0.80, 0.86, 0.93, 0.85]);
    // Each callout's anchor (canvas pixels) and the side its label goes to (by the anchor's side of the picture).
    let mut sides: [Vec<(f32, f32, &Callout)>; 2] = [Vec::new(), Vec::new()];
    for co in callouts(device, hand) {
        let Some((ax, ay)) = ic.anchor(co.at) else { continue };
        let side = usize::from(ax >= ic.w as f32 * 0.5);
        sides[side].push((ix + ax, iy + ay, co));
    }
    for (side, list) in sides.iter_mut().enumerate() {
        let left = side == 0;
        list.sort_by(|a, b| a.1.total_cmp(&b.1));
        let n = list.len();
        for (i, &(px, py, co)) in list.iter().enumerate() {
            // The labels spread evenly down the picture's height, in the order of their anchors.
            let slot = match n {
                1 => 430.0,
                2 => [322.0, 566.0][i],
                _ => [292.0, 446.0, 600.0][i.min(2)],
            };
            let edge = if left { 436.0 } else { W as f32 - 436.0 };
            let end = (edge + if left { 12.0 } else { -12.0 }, slot);
            c.line((px, py), end, 2.0, [1.0, 1.0, 1.0, 0.38]);
            c.disc(px, py, 6.0, [0.0, 0.0, 0.0, 0.5]);
            c.disc(px, py, 4.0, ACCENT);
            draw_callout(c, co, left, edge, slot);
        }
    }
}

fn draw_callout(c: &mut Canvas, co: &Callout, left: bool, edge: f32, mid: f32) {
    const LINE_H: f32 = 32.0;
    const GAP: f32 = 14.0;
    let top = mid - (44.0 + co.lines.len() as f32 * LINE_H) * 0.5;
    let x_of = |w: f32| if left { edge - w } else { edge };
    c.text(HEADING, x_of(text_width(HEADING, co.name)), top + 30.0, INK, co.name);
    for (i, (tag, text)) in co.lines.iter().enumerate() {
        let base = top + 44.0 + i as f32 * LINE_H + 22.0;
        let tag_w = if tag.is_empty() { 0.0 } else { text_width(BODY, tag) + GAP };
        let x = x_of(tag_w + text_width(BODY, text));
        if !tag.is_empty() {
            c.text(BODY, x, base, ACCENT, tag);
        }
        c.text(BODY, x + tag_w, base, MUTED, text);
    }
}

// ------------------------------------------------------------------------------------------------
// The wrist card: the controls for what you are doing, as keys and words.

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ctx {
    Foot,
    Armed,
    Car,
}

/// The key caps, by device: a semantic name for each control, the printed name for each device.
fn key_name(device: Device, key: &str) -> &'static str {
    match (device, key) {
        (Device::Index, "ls") => "LS",
        (Device::Index, "rs") => "RS",
        (Device::Index, "ra") => "RA",
        (Device::Index, "rb") => "RB",
        (Device::Index, "la") => "LA",
        (Device::Index, "lb") => "LB",
        (Device::Index, "lt") => "LT",
        (Device::Index, "rt") => "RT",
        (Device::Index, "lg") => "LG",
        (Device::Index, "rg") => "RG",
        (Device::Index, "lpad") => "LPAD",
        (Device::Index, "rpad") => "RPAD",
        (Device::Index, "menu") => "LPAD",
        (Device::Touch, "ls") => "LS",
        (Device::Touch, "rs") => "RS",
        (Device::Touch, "ra") => "A",
        (Device::Touch, "rb") => "B",
        (Device::Touch, "la") => "X",
        (Device::Touch, "lb") => "Y",
        (Device::Touch, "lt") => "LT",
        (Device::Touch, "rt") => "RT",
        (Device::Touch, "lg") => "LG",
        (Device::Touch, "rg") => "RG",
        (Device::Touch, "menu") => "Menu",
        _ => "",
    }
}

/// The card's rows for a context: (keys, what they do).
fn card_rows(ctx: Ctx) -> (&'static str, &'static [(&'static str, &'static str)]) {
    match ctx {
        Ctx::Foot => ("On foot", &[("ls", "walk"), ("rs", "turn"), ("ra", "jump"), ("rb", "crouch"), ("menu", "hold: VR settings")]),
        Ctx::Armed => ("On foot, armed", &[("lt", "aim"), ("rt", "shoot"), ("la", "melee"), ("rb", "reload"), ("rs", "weapons down, cover up")]),
        Ctx::Car => ("Driving", &[("rt", "accelerate"), ("lt", "brake"), ("lg", "grab the wheel with both hands"), ("lb", "get out"), ("rs", "camera")]),
    }
}

/// The control that opens the menu, as the device names it (the hint under the diagrams and the card).
pub fn menu_hint(device: Device) -> &'static str {
    match device {
        Device::Index => "hold the centre of the left trackpad",
        Device::Touch => "hold the Menu button",
    }
}

/// The wrist card: the context, its five controls in two columns, and how to open the settings. The picture is shown
/// small on the wrist (`play.rs` `panel`: 0.30 m wide), so the type is the menu's, the layout is tight.
pub fn draw_card(c: &mut Canvas, ctx: Ctx, device: Device) {
    card(c);
    let (title, rows) = card_rows(ctx);
    c.text(SMALL, 56.0, 84.0, MUTED, "CONTROLS");
    c.text(HEADING, 56.0, 136.0, INK, title);
    c.rect(56.0, 162.0, W as f32 - 56.0, 163.0, 0.5, SEPARATOR);
    // Two columns: the first three controls left, the rest right.
    for (i, (key, what)) in rows.iter().enumerate() {
        let (col, slot) = if i < 3 { (0.0, i) } else { (1.0, i - 3) };
        let x = 56.0 + col * 620.0;
        let mid = 230.0 + slot as f32 * 112.0;
        let label = key_name(device, key);
        let w = (text_width(BODY, label) + 36.0).max(92.0);
        c.rect(x, mid - 24.0, x + w, mid + 24.0, 24.0, ACCENT);
        c.text(BODY, x + (w - text_width(BODY, label)) * 0.5, mid + 11.0, ACCENT_DARK, label);
        c.text(BODY, x + w + 22.0, mid + 11.0, INK, what);
    }
    c.rect(56.0, H as f32 - 110.0, W as f32 - 56.0, H as f32 - 109.0, 0.5, SEPARATOR);
    c.text(SMALL, 56.0, H as f32 - 60.0, MUTED, &format!("Open the settings: {}.", menu_hint(device)));
}

/// Mip levels of a finished canvas (the eye shader samples them).
pub fn finish(c: &Canvas) -> Vec<Vec<u8>> {
    c.mips(6)
}
