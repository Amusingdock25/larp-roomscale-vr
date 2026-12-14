//! The VR mod's user-facing settings (session 33 `ui`): one table, read live (atomics), changed by the in-VR menu
//! (`ui.rs`) and by nothing else. Precedence at start: an environment variable that is set (the command line,
//! `data/larp/vr.conf` through `tools/run-larp.sh`, the checks) > the saved file > the default below. Saving
//! writes every setting to the file (`VICTORY_VR_SETTINGS=<path>`, `none` = no file; default
//! `$LARP_CACHE_DIR/vr-settings.txt`, the sandbox's writable cache dir). So a value set in the menu survives a
//! restart unless the same key is also set in the environment (then the environment wins, as before).
//!
//! Defaults file (`VICTORY_VR_DEFAULTS=<file>`, `none` or unset = none; `tools/run-larp.sh` writes `data/larp/vr.conf`
//! there): the values a player wants as their defaults, read under the saved file. Precedence at start:
//! environment > saved file > defaults file > the table's default. Saving writes only the values that differ from the
//! defaults file (so a later edit of the defaults file still reaches a player who never changed that setting), and
//! never a value the environment sets (that value wins at start anyway). "Reset" goes back to the defaults file.
//!
//! Adding a switch: a row in [`TABLE`] (same position as its index constant) and an accessor below.

use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

#[derive(Clone, Copy)]
pub enum Kind {
    Bool,
    /// Labelled choices; each choice's environment spellings are '|'-separated ("" = an empty value).
    Choice(&'static [(&'static str, &'static str)]),
    /// A number from `min` to `max` in `step`s; `zero` is what 0 reads as in the menu (if not empty).
    Num { min: f32, max: f32, step: f32, unit: &'static str, zero: &'static str },
}

pub struct Setting {
    /// The environment variable (also the key in the saved file).
    pub key: &'static str,
    pub page: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    pub default: f32,
    bits: AtomicU32,
}

const fn s(key: &'static str, page: &'static str, label: &'static str, kind: Kind, default: f32) -> Setting {
    Setting { key, page, label, kind, default, bits: AtomicU32::new(0) }
}

const ON_OFF: Kind = Kind::Bool;

// Indices (the table below has the same order; `tests` checks the keys).
pub const BLINK: usize = 0;
pub const SNAP: usize = 1;
pub const VIGNETTE: usize = 2;
pub const BOB_FILTER: usize = 3;
pub const LEVEL: usize = 4;
pub const HUD: usize = 5;
pub const HUD_SCALE: usize = 6;
pub const HUD_DEPTH: usize = 7;
pub const MIRROR: usize = 8;
pub const EYE_UP: usize = 9;
pub const WHEEL_GAIN: usize = 10;
pub const WHEEL: usize = 11;
pub const HOLSTER: usize = 12;
pub const TWO_HAND: usize = 13;
pub const LASER: usize = 14;
pub const HIP_HOLD_MS: usize = 15;
pub const PUNCH: usize = 16;
pub const HAPTICS: usize = 17;
pub const HANDS: usize = 18;
pub const BODY_ARMS: usize = 19;
pub const WRIST_HELP: usize = 20;
// Session 33 (orchestrator): the shooting, body and doors switches of the other tracks.
pub const LASER_STYLE: usize = 21;
pub const RECOIL: usize = 22;
pub const SHOT_HAPTIC: usize = 23;
pub const TORSO_YAW: usize = 24;
pub const DOORS: usize = 25;
// Session 38.
pub const CROUCH: usize = 26;
pub const MOVE: usize = 27;

pub static TABLE: [Setting; N] = [
    s("VICTORY_VR_BLINK", "Comfort", "Comfort blink", ON_OFF, 1.0),
    s(
        "VICTORY_VR_SNAP",
        "Comfort",
        "Turning",
        Kind::Num { min: 0.0, max: 90.0, step: 15.0, unit: "deg", zero: "smooth" },
        0.0,
    ),
    s(
        "VICTORY_VR_VIGNETTE",
        "Comfort",
        "Vignette while turning fast",
        Kind::Num { min: 0.0, max: 1.0, step: 0.1, unit: "", zero: "off" },
        0.0,
    ),
    s("VICTORY_VR_NO_BOB", "Comfort", "Head-bob filter", ON_OFF, 1.0),
    s(
        "VICTORY_VR_LEVEL",
        "Comfort",
        "Level horizon",
        Kind::Choice(&[("On foot", "foot|"), ("Always", "1|on|always"), ("Off", "0|off|false")]),
        0.0,
    ),
    s(
        "VICTORY_VR_HUD",
        "View",
        "Interface placement",
        Kind::Choice(&[("Flat in the view", "flat"), ("Follows your head", "|"), ("Fixed in the room", "head")]),
        1.0,
    ),
    s(
        "VICTORY_VR_HUD_SCALE",
        "View",
        "Interface size",
        Kind::Num { min: 0.4, max: 1.0, step: 0.05, unit: "", zero: "" },
        0.85,
    ),
    s(
        "VICTORY_VR_HUD_DEPTH",
        "View",
        "Interface distance",
        Kind::Num { min: 1.0, max: 4.0, step: 0.1, unit: "m", zero: "" },
        2.5,
    ),
    s(
        "VICTORY_VR_MIRROR",
        "View",
        "Desktop window shows",
        Kind::Choice(&[("Flat (the title's picture)", "flat"), ("Left eye (checks)", "eye"), ("Spectator view", "|")]),
        2.0,
    ),
    s(
        "VICTORY_VR_EYE_OFFSET",
        "View",
        "Eye height",
        Kind::Num { min: -0.8, max: 0.8, step: 0.01, unit: "m", zero: "" },
        0.0,
    ),
    s(
        "VICTORY_VR_WHEEL_GAIN",
        "Controls",
        "Steering wheel gain",
        Kind::Num { min: 0.5, max: 1.5, step: 0.05, unit: "x", zero: "" },
        1.0,
    ),
    s("VICTORY_VR_WHEEL", "Controls", "Steering wheel (both grips)", ON_OFF, 1.0),
    s("VICTORY_VR_HOLSTER", "Controls", "Holster gesture", ON_OFF, 1.0),
    s("VICTORY_VR_TWO_HAND", "Controls", "Two-handed aim", ON_OFF, 1.0),
    s(
        "VICTORY_VR_LASER",
        "Controls",
        "Laser sight",
        Kind::Choice(&[("Off", "0|off"), ("While aiming", "|"), ("Whenever armed on foot", "always"), ("Always (checks)", "test")]),
        1.0,
    ),
    s(
        "VICTORY_VR_HIP_HOLD_MS",
        "Controls",
        "Hip fire keeps the aim for",
        Kind::Num { min: 0.0, max: 5000.0, step: 250.0, unit: "ms", zero: "" },
        1500.0,
    ),
    s(
        "VICTORY_VR_PUNCH",
        "Controls",
        "Melee button",
        Kind::Choice(&[("Off", "0|off"), ("Left A / X", "|x"), ("B", "b"), ("A", "a"), ("Right trigger", "rt")]),
        1.0,
    ),
    s(
        "VICTORY_VR_HAPTICS",
        "Controls",
        "Controller vibration",
        Kind::Num { min: 0.0, max: 2.0, step: 0.1, unit: "x", zero: "off" },
        1.0,
    ),
    s("VICTORY_VR_HANDS", "Body", "Gloves at the controllers", ON_OFF, 1.0),
    s("VICTORY_VR_BODY_ARMS", "Body", "Jason's arms follow the hands", ON_OFF, 1.0),
    s("VICTORY_VR_HELP", "View", "Wrist card (left wrist)", ON_OFF, 1.0),
    s("VICTORY_VR_LASER_STYLE", "Guns", "Laser style", Kind::Choice(&[("Beam and dot", "|beam"), ("Dot only", "dot")]), 0.0),
    s(
        "VICTORY_VR_RECOIL",
        "Guns",
        "Recoil kick",
        Kind::Num { min: 0.0, max: 2.0, step: 0.25, unit: "x", zero: "off" },
        1.0,
    ),
    s(
        "VICTORY_VR_SHOT_HAPTIC",
        "Guns",
        "Vibration per shot",
        Kind::Num { min: 0.0, max: 1.0, step: 0.1, unit: "", zero: "off" },
        0.8,
    ),
    s("VICTORY_VR_TORSO_YAW", "Body", "Chest turns with your head", ON_OFF, 1.0),
    s("VICTORY_VR_DOORS", "Controls", "Car doors by hand", ON_OFF, 1.0),
    s("VICTORY_VR_CROUCH", "Body", "Crouch when you crouch", ON_OFF, 1.0),
    s(
        "VICTORY_VR_MOVE",
        "Comfort",
        "Walking direction",
        Kind::Choice(&[("The game's camera", "|game"), ("Where you look", "head"), ("Where the left hand points", "hand")]),
        0.0,
    ),
];

static INIT: Once = Once::new();

/// The number of settings (`TABLE`'s length; `tests` checks it).
const N: usize = 28;
/// Per setting: the value its defaults file (or the table) gives, and whether the environment sets it.
static BASE: [AtomicU32; N] = [const { AtomicU32::new(0) }; N];
static FROM_ENV: [AtomicBool; N] = [const { AtomicBool::new(false) }; N];

fn file_path() -> Option<std::path::PathBuf> {
    match std::env::var("VICTORY_VR_SETTINGS") {
        Ok(p) if p == "none" => None,
        Ok(p) if !p.is_empty() => Some(p.into()),
        _ => std::env::var("LARP_CACHE_DIR").ok().filter(|d| !d.is_empty()).map(|d| std::path::PathBuf::from(d).join("vr-settings.txt")),
    }
}

fn defaults_path() -> Option<std::path::PathBuf> {
    match std::env::var("VICTORY_VR_DEFAULTS") {
        Ok(p) if p == "none" || p.is_empty() => None,
        Ok(p) => Some(p.into()),
        Err(_) => None,
    }
}

/// The text of a key=value file ("" when it is missing).
fn read_file(path: Option<std::path::PathBuf>) -> String {
    path.and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default()
}

/// The value of a key in a key=value text (the first line that has it).
fn in_text<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim() == key).map(|(_, v)| v)
}

/// The value a spelling reads as (None = not a value of this setting).
fn parse(set: &Setting, v: &str) -> Option<f32> {
    let v = v.trim();
    match set.kind {
        Kind::Bool => Some(if matches!(v, "0" | "off" | "false") { 0.0 } else { 1.0 }),
        Kind::Choice(opts) => opts.iter().position(|(_, alts)| alts.split('|').any(|a| a == v)).map(|i| i as f32),
        Kind::Num { min, max, .. } => {
            // `VICTORY_VR_EYE_OFFSET=<up>,<forward>`: the first field is this setting's.
            let first = v.split(',').next()?.trim();
            first.parse::<f32>().ok().filter(|x| x.is_finite()).map(|x| x.clamp(min, max))
        }
    }
}

fn load() {
    let defaults = read_file(defaults_path());
    let file = read_file(file_path());
    for (i, set) in TABLE.iter().enumerate() {
        let from_env = std::env::var(set.key).ok().and_then(|v| parse(set, &v));
        let base = in_text(&defaults, set.key).and_then(|v| parse(set, v)).unwrap_or(set.default);
        let from_file = in_text(&file, set.key).and_then(|v| parse(set, v));
        let v = from_env.or(from_file).unwrap_or(base);
        BASE[i].store(base.to_bits(), Relaxed);
        FROM_ENV[i].store(from_env.is_some(), Relaxed);
        set.bits.store(v.to_bits(), Relaxed);
    }
    // The values as read (raw: `get` would re-enter this function), for the checks' logs.
    let values: Vec<String> = TABLE.iter().map(|set| format!("{}={}", set.key, f32::from_bits(set.bits.load(Relaxed)))).collect();
    tracing::info!(file = ?file_path(), defaults = ?defaults_path(), values = %values.join(" "), "VR: settings loaded (env > saved file > defaults file > table)");
}

#[inline]
fn ensure() {
    INIT.call_once(load);
}

/// The raw value (bool: 0/1; choice: its index; number: its value).
pub fn get(i: usize) -> f32 {
    ensure();
    f32::from_bits(TABLE[i].bits.load(Relaxed))
}

/// Sets a value (clamped to the range; choices rounded), without saving.
pub fn set(i: usize, v: f32) {
    ensure();
    let entry = &TABLE[i];
    let v = match entry.kind {
        Kind::Bool => if v >= 0.5 { 1.0 } else { 0.0 },
        Kind::Choice(opts) => v.round().clamp(0.0, opts.len() as f32 - 1.0),
        Kind::Num { min, max, .. } => v.clamp(min, max),
    };
    entry.bits.store(v.to_bits(), Relaxed);
}

/// Writes the settings that differ from the defaults to the file (the menu calls this after a change; failures are
/// logged, not fatal). A setting the environment sets is not written (the environment wins at start).
pub fn save() {
    ensure();
    let Some(path) = file_path() else { return };
    let mut out = String::from("# VR mod settings, changed in the in-VR menu (other values: the defaults file or the defaults)\n");
    for (i, set) in TABLE.iter().enumerate() {
        if FROM_ENV[i].load(Relaxed) {
            continue;
        }
        let v = get(i);
        if (v - f32::from_bits(BASE[i].load(Relaxed))).abs() < 1e-6 {
            continue;
        }
        let text = match set.kind {
            Kind::Bool => if v >= 0.5 { "1".to_string() } else { "0".to_string() },
            Kind::Choice(opts) => opts[v as usize].1.split('|').next().unwrap_or("").to_string(),
            Kind::Num { .. } => format!("{v}"),
        };
        out.push_str(&format!("{}={}\n", set.key, text));
    }
    if let Err(e) = std::fs::write(&path, out) {
        tracing::warn!(?path, %e, "VR: settings not saved");
    }
}

/// A switch that is on (bool settings).
pub fn flag(i: usize) -> bool {
    get(i) >= 0.5
}

/// The chosen index (choice settings).
pub fn choice(i: usize) -> usize {
    get(i).round().max(0.0) as usize
}

/// A number (number settings).
pub fn num(i: usize) -> f32 {
    get(i)
}

/// The value as the menu shows it.
pub fn text(i: usize) -> String {
    let set = &TABLE[i];
    let v = get(i);
    match set.kind {
        Kind::Bool => if v >= 0.5 { "On" } else { "Off" }.to_string(),
        Kind::Choice(opts) => opts[v as usize].0.to_string(),
        Kind::Num { unit, zero, step, .. } => {
            if v == 0.0 && !zero.is_empty() {
                zero.to_string()
            } else {
                let digits = if step >= 1.0 { 0 } else if step >= 0.1 { 1 } else { 2 };
                if unit.is_empty() { format!("{v:.digits$}") } else { format!("{v:.digits$} {unit}") }
            }
        }
    }
}

/// Steps a setting by `dir` (+1 / -1): bools flip, choices move (wrapping), numbers move one step (clamped).
pub fn step(i: usize, dir: f32) {
    let entry = &TABLE[i];
    let v = get(i);
    let nv = match entry.kind {
        Kind::Bool => 1.0 - v,
        Kind::Choice(opts) => (v + dir).rem_euclid(opts.len() as f32),
        Kind::Num { step, .. } => {
            // Snap to the grid so repeated steps do not drift.
            ((v / step).round() + dir.signum()) * step
        }
    };
    set(i, nv);
}

/// Restores every setting to its default (the defaults file's value, else the table's): the menu's "Reset".
pub fn reset_all() {
    ensure();
    for i in 0..N {
        TABLE[i].bits.store(BASE[i].load(Relaxed), Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_spellings() {
        assert_eq!(parse(&TABLE[LEVEL], "1"), Some(1.0));
        assert_eq!(parse(&TABLE[LEVEL], ""), Some(0.0));
        assert_eq!(parse(&TABLE[LASER], "always"), Some(2.0));
        assert_eq!(parse(&TABLE[HUD], "head"), Some(2.0));
        assert_eq!(parse(&TABLE[HUD], "bogus"), None);
        assert_eq!(parse(&TABLE[BLINK], "off"), Some(0.0));
        assert_eq!(parse(&TABLE[EYE_UP], "0.1,0.2"), Some(0.1));
        assert_eq!(parse(&TABLE[HUD_DEPTH], "99"), Some(4.0));
        assert_eq!(TABLE.len(), N);
        assert_eq!(TABLE[WRIST_HELP].key, "VICTORY_VR_HELP");
        assert_eq!(TABLE[CROUCH].key, "VICTORY_VR_CROUCH");
        assert_eq!(TABLE[MOVE].key, "VICTORY_VR_MOVE");
        assert_eq!(parse(&TABLE[MOVE], "head"), Some(1.0));
        assert_eq!(parse(&TABLE[MOVE], "hand"), Some(2.0));
        assert_eq!(parse(&TABLE[MOVE], ""), Some(0.0));
    }
}
