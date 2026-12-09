//! The title's addresses that the VR code and the HLE read, in one table (s33 `pub`).
//!
//! Every value is an RVA of build 1.0.2.1 (VA - 0x140000000). The table is the default; an
//! offsets file written by `tools/sigscan.py` (key=value lines, the exe's own patterns located) can
//! replace the values for the same build. The file is used only when its `build_blake3` is the
//! running executable's BLAKE3 (the hash `larp` prints as `build`), so an offsets file for another
//! build can never move a hook.
//!
//! Use `active()` where a value is read (per call, or once in a `static`); call `install()` once,
//! after the executable is identified, from the launcher. The names match the sigscan entries.

use std::sync::OnceLock;

/// BLAKE3 of the build these defaults were read from (`KNOWN_BUILDS`).
pub const BUILD_BLAKE3: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// Every title address the VR code and `larp-hle` use. Code addresses are function entries (their
/// prologue bytes are checked by the hook that places them); data addresses are globals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offsets {
    /// Render frame setup: the per-eye camera's copy point (`vr::cam`).
    pub cam_frame_setup: usize,
    /// Camera update: the field of view and depth of field (`vr::cam`).
    pub cam_update: usize,
    /// Gameplay camera commit `(camera frame)`: the only writer of `camera_frame` (`vr::cam`).
    pub cam_commit: usize,
    /// The follow camera's auto-centre (`larp-hle::vehicle`).
    pub auto_center_update: usize,
    /// The call of `auto_center_update` that the hook redirects (`larp-hle::vehicle`).
    pub auto_center_call_site: usize,
    /// "Set a bone's local transform" (`vr::skel`, `larp-hle::skelprobe`).
    pub bone_set_local: usize,
    /// "A bone's object transform from its parent's" (`larp-hle::skelprobe`).
    pub bone_obj_from_parent: usize,
    /// "A bone's parent" (`larp-hle::skelprobe`).
    pub bone_parent: usize,
    /// The heap defragmenter's pointer fix-up for the pose buffer (`vr::skel`).
    pub pose_defrag_fixup: usize,
    /// The global camera frame: 16 floats, rows right, forward, up, position (`vr::cam`).
    pub camera_frame: usize,
    /// The gameplay camera director object pointer (`vr::cam`, `larp-hle::vehicle`).
    pub gameplay_director: usize,
    /// The cinematic camera director pointers (`larp-hle::vehicle`).
    pub cine_director: usize,
    pub cine_alt_director: usize,
    pub dominant_director: usize,
    /// The local player pointer (`larp-hle::vehicle`, `vr::play`).
    pub local_player: usize,
    /// The ped pool and the entity pool for peds (`larp-hle::vehicle`).
    pub ped_pool: usize,
    pub entity_pool_ped: usize,
    /// The ped component table: stride, map and pools (`larp-hle::vehicle`).
    pub ped_comp_stride: usize,
    pub ped_comp_map: usize,
    pub ped_comp_pools: usize,
    /// The global component registry (`larp-hle::vehicle`).
    pub global_comp_registry: usize,
    /// The user and system pause flags (`larp-hle::vehicle`, `larp-hle::mousehook`).
    pub user_pause: usize,
    pub sys_pause: usize,
    /// The front end's active flag and the HUD manager (`larp-hle`).
    pub ui_frontend_active: usize,
    pub ui_hud_mgr: usize,
    /// The engine clock in milliseconds (`larp-hle::mousehook`).
    pub engine_time_ms: usize,
}

/// Build 1.0.2.1 (the values the code used before the table; `tools/sigscan.py` finds the same).
pub const V1_0_2_1: Offsets = Offsets {
    cam_frame_setup: 0xa8_1940,
    cam_update: 0x4a_247e0,
    cam_commit: 0xf5_1cb0,
    auto_center_update: 0xb6_9900,
    auto_center_call_site: 0x7c_5ee1,
    bone_set_local: 0x4e_72ff0,
    bone_obj_from_parent: 0x4d_a4e20,
    bone_parent: 0x4d_a5a50,
    pose_defrag_fixup: 0x4f_87700,
    camera_frame: 0xa0_2cf40,
    gameplay_director: 0x99_fece8,
    cine_director: 0x98_c1470,
    cine_alt_director: 0x98_c1478,
    dominant_director: 0x98_c14e8,
    local_player: 0xab_56e38,
    ped_pool: 0xabb_6918,
    entity_pool_ped: 0xabb_e7d8,
    ped_comp_stride: 0xabb_eecc,
    ped_comp_map: 0xabb_eed8,
    ped_comp_pools: 0xabb_eee8,
    global_comp_registry: 0xabb_f3b0,
    user_pause: 0xabb_e2e0,
    sys_pause: 0x744_6278,
    ui_frontend_active: 0x984_8c01,
    ui_hud_mgr: 0x999_abd8,
    engine_time_ms: 0xabb_ef40,
};

/// The table's names, in the order of the struct (the file's keys are these names).
const NAMES: &[&str] = &[
    "cam_frame_setup",
    "cam_update",
    "cam_commit",
    "auto_center_update",
    "auto_center_call_site",
    "bone_set_local",
    "bone_obj_from_parent",
    "bone_parent",
    "pose_defrag_fixup",
    "camera_frame",
    "gameplay_director",
    "cine_director",
    "cine_alt_director",
    "dominant_director",
    "local_player",
    "ped_pool",
    "entity_pool_ped",
    "ped_comp_stride",
    "ped_comp_map",
    "ped_comp_pools",
    "global_comp_registry",
    "user_pause",
    "sys_pause",
    "ui_frontend_active",
    "ui_hud_mgr",
    "engine_time_ms",
];

impl Offsets {
    /// By name (the tests check the names against the struct).
    #[cfg(test)]
    fn get(&self, name: &str) -> Option<usize> {
        Some(match name {
            "cam_frame_setup" => self.cam_frame_setup,
            "cam_update" => self.cam_update,
            "cam_commit" => self.cam_commit,
            "auto_center_update" => self.auto_center_update,
            "auto_center_call_site" => self.auto_center_call_site,
            "bone_set_local" => self.bone_set_local,
            "bone_obj_from_parent" => self.bone_obj_from_parent,
            "bone_parent" => self.bone_parent,
            "pose_defrag_fixup" => self.pose_defrag_fixup,
            "camera_frame" => self.camera_frame,
            "gameplay_director" => self.gameplay_director,
            "cine_director" => self.cine_director,
            "cine_alt_director" => self.cine_alt_director,
            "dominant_director" => self.dominant_director,
            "local_player" => self.local_player,
            "ped_pool" => self.ped_pool,
            "entity_pool_ped" => self.entity_pool_ped,
            "ped_comp_stride" => self.ped_comp_stride,
            "ped_comp_map" => self.ped_comp_map,
            "ped_comp_pools" => self.ped_comp_pools,
            "global_comp_registry" => self.global_comp_registry,
            "user_pause" => self.user_pause,
            "sys_pause" => self.sys_pause,
            "ui_frontend_active" => self.ui_frontend_active,
            "ui_hud_mgr" => self.ui_hud_mgr,
            "engine_time_ms" => self.engine_time_ms,
            _ => return None,
        })
    }

    fn set(&mut self, name: &str, value: usize) -> bool {
        let slot = match name {
            "cam_frame_setup" => &mut self.cam_frame_setup,
            "cam_update" => &mut self.cam_update,
            "cam_commit" => &mut self.cam_commit,
            "auto_center_update" => &mut self.auto_center_update,
            "auto_center_call_site" => &mut self.auto_center_call_site,
            "bone_set_local" => &mut self.bone_set_local,
            "bone_obj_from_parent" => &mut self.bone_obj_from_parent,
            "bone_parent" => &mut self.bone_parent,
            "pose_defrag_fixup" => &mut self.pose_defrag_fixup,
            "camera_frame" => &mut self.camera_frame,
            "gameplay_director" => &mut self.gameplay_director,
            "cine_director" => &mut self.cine_director,
            "cine_alt_director" => &mut self.cine_alt_director,
            "dominant_director" => &mut self.dominant_director,
            "local_player" => &mut self.local_player,
            "ped_pool" => &mut self.ped_pool,
            "entity_pool_ped" => &mut self.entity_pool_ped,
            "ped_comp_stride" => &mut self.ped_comp_stride,
            "ped_comp_map" => &mut self.ped_comp_map,
            "ped_comp_pools" => &mut self.ped_comp_pools,
            "global_comp_registry" => &mut self.global_comp_registry,
            "user_pause" => &mut self.user_pause,
            "sys_pause" => &mut self.sys_pause,
            "ui_frontend_active" => &mut self.ui_frontend_active,
            "ui_hud_mgr" => &mut self.ui_hud_mgr,
            "engine_time_ms" => &mut self.engine_time_ms,
            _ => return false,
        };
        *slot = value;
        true
    }
}

/// Reads an offsets file's text for build `running_blake3`. `Err` when the file is for another build,
/// has no build hash, or has a malformed value; unknown keys are ignored (newer sigscan output).
pub fn parse(text: &str, running_blake3: &str) -> Result<Offsets, String> {
    let mut build = None;
    let mut out = V1_0_2_1;
    let mut set = 0usize;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("malformed line `{line}`"));
        };
        let (key, value) = (key.trim(), value.trim());
        if key == "build_blake3" {
            build = Some(value.to_owned());
            continue;
        }
        if !NAMES.contains(&key) {
            continue;
        }
        let hex = value.strip_prefix("0x").unwrap_or(value);
        let v = usize::from_str_radix(hex, 16)
            .map_err(|_| format!("bad value for {key}: `{value}`"))?;
        if out.set(key, v) {
            set += 1;
        }
    }
    match build.as_deref() {
        None | Some("") => {
            Err("no build_blake3 (the file cannot be checked against this build)".into())
        }
        Some(b) if !b.eq_ignore_ascii_case(running_blake3) => Err(format!(
            "offsets are for build {b}, this is {running_blake3}"
        )),
        Some(_) if set != NAMES.len() => {
            Err(format!("only {set} of {} offsets present", NAMES.len()))
        }
        Some(_) => Ok(out),
    }
}

static ACTIVE: OnceLock<Offsets> = OnceLock::new();

/// The table in use: `V1_0_2_1` until `install()` accepted an offsets file.
pub fn active() -> &'static Offsets {
    ACTIVE.get().unwrap_or(&V1_0_2_1)
}

/// Called once by the launcher, after the executable is identified. Reads `LARP_TITLE_OFFSETS`
/// (a `tools/sigscan.py` output) when it is set; logs why a file was not used.
pub fn install(running_blake3: &str) {
    let Some(path) = std::env::var_os("LARP_TITLE_OFFSETS") else {
        let _ = ACTIVE.set(V1_0_2_1);
        return;
    };
    let table = match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text, running_blake3),
        Err(e) => Err(format!(
            "reading {}: {e}",
            std::path::Path::new(&path).display()
        )),
    };
    match table {
        Ok(t) => {
            tracing::info!("VR: title offsets from LARP_TITLE_OFFSETS (build checked)");
            let _ = ACTIVE.set(t);
        }
        Err(why) => {
            tracing::warn!(
                why,
                "VR: LARP_TITLE_OFFSETS not used, the built-in 1.0.2.1 offsets stay"
            );
            let _ = ACTIVE.set(V1_0_2_1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(build: &str, bump: usize) -> String {
        let mut s = format!("build_blake3={build}\nexe_sha256=00\nfuture_key=0x1\n");
        for n in NAMES {
            let mut v = V1_0_2_1.get(n).unwrap();
            if *n == "cam_commit" {
                v += bump;
            }
            s += &format!("{n}={v:#x}\n");
        }
        s
    }

    #[test]
    fn defaults_match_the_table_names() {
        for n in NAMES {
            assert!(V1_0_2_1.get(n).is_some(), "{n}");
        }
        assert_eq!(V1_0_2_1.get("cam_commit"), Some(0xf5_1cb0));
    }

    #[test]
    fn same_build_overrides_values() {
        let t = parse(&file(BUILD_BLAKE3, 0x10), BUILD_BLAKE3).unwrap();
        assert_eq!(t.cam_commit, V1_0_2_1.cam_commit + 0x10);
        assert_eq!(t.camera_frame, V1_0_2_1.camera_frame);
    }

    #[test]
    fn other_build_is_refused() {
        let e = parse(&file("00", 0), BUILD_BLAKE3).unwrap_err();
        assert!(e.contains("offsets are for build"), "{e}");
    }

    #[test]
    fn missing_build_hash_is_refused() {
        let text = file("", 0).replace("build_blake3=\n", "");
        assert!(parse(&text, BUILD_BLAKE3).is_err());
    }

    #[test]
    fn incomplete_file_is_refused() {
        let text = format!("build_blake3={BUILD_BLAKE3}\ncam_commit=0x1\n");
        assert!(parse(&text, BUILD_BLAKE3).unwrap_err().contains("only 1"));
    }
}
