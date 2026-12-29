use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HotkeyBinding {
    None,
    Keyboard {
        vk: u16,
        ctrl: bool,
        alt: bool,
        shift: bool,
        label: String,
    },
    Joystick {
        device_guid: String,
        device_name: String,
        button: u16, // 1-based button number (1..=128)
        label: String,
    },
}

impl HotkeyBinding {
    pub fn default_toggle_key() -> Self {
        Self::Keyboard {
            vk: 0x56, // 'V'
            ctrl: true,
            alt: true,
            shift: false,
            label: "Ctrl+Alt+V".to_string(),
        }
    }

    pub fn default_calib_key() -> Self {
        Self::Keyboard {
            vk: 0x43, // 'C'
            ctrl: true,
            alt: false,
            shift: true,
            label: "Ctrl+Shift+C".to_string(),
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::None => "未绑定".to_string(),
            Self::Keyboard { label, .. } => label.clone(),
            Self::Joystick { label, .. } => label.clone(),
        }
    }
}

impl Default for HotkeyBinding {
    fn default() -> Self {
        Self::default_toggle_key()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub source: String,
    pub layer_port: u16,
    pub udp_host: String,
    pub udp_port: u16,
    pub blendshape_offset: usize,

    // Calibration (end-to-end VIEW-space normalized tangents -> DCS viewport UV)
    pub zero_x: f32,
    pub zero_y: f32,
    pub scale_left: f32,
    pub scale_right: f32,
    pub scale_up: f32,
    pub scale_down: f32,
    pub gamma: f32,
    pub invert_x: bool,
    pub invert_y: bool,
    pub edge_margin: f32,

    // Stage 1: Blink freeze & pre-blink lookback
    pub blink_close_threshold: f32,
    pub blink_open_threshold: f32,
    pub blink_lookback_ms: f32,
    pub blink_post_hold_ms: f32,

    // Stage 2: One-Euro Filter
    pub one_euro_min_cutoff: f32,
    pub one_euro_beta: f32,
    pub one_euro_d_cutoff: f32,

    // Stage 3: Fixation magnetic lock
    pub lock_enter_radius: f32,
    pub lock_enter_time_ms: f32,
    pub lock_exit_radius: f32,

    // Stage 4: 3D Cockpit Switch Snapping
    pub cockpit_snap_enabled: bool,
    pub cockpit_snap_port: u16,
    pub cockpit_snap_enter_deg: f32,
    pub cockpit_snap_exit_deg: f32,
    pub cockpit_catalog_dir: String,
    pub dcs_install_dir: String,

    // Stage 5: Ergonomics, separate keyboard/mouse & HOTAS bindings, mouse coexistence
    pub toggle_key_binding: HotkeyBinding,
    pub toggle_joy_binding: HotkeyBinding,
    pub calib_key_binding: HotkeyBinding,
    pub calib_joy_binding: HotkeyBinding,
    pub freeze_on_mouse_buttons: bool,
    pub physical_mouse_yield_sec: f32,
    pub physical_mouse_force_reclaim_sec: f32,
    pub mouse_reclaim_saccade_radius: f32,
    pub physical_mouse_threshold_px: i32,
    pub injection_mode: String,
    pub only_when_dcs_focused: bool,
    pub audio_feedback: bool,
    pub vr_overlay_enabled: bool,
    pub vr_overlay_calib_target: bool,

    // Stage 6: 6DoF 3D flat-plane menu projection (LOCAL head pos+rot + eye ray-plane intersection)
    pub menu_plane_enabled: bool,
    pub menu_distance_m: f32,
    pub menu_zero_x: f32,
    pub menu_zero_y: f32,
    pub menu_scale_left: f32,
    pub menu_scale_right: f32,
    pub menu_scale_up: f32,
    pub menu_scale_down: f32,
    pub menu_calib_notice_acknowledged: bool,
    pub theme: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            source: "layer".to_string(),
            layer_port: 29777,
            udp_host: "0.0.0.0".to_string(),
            udp_port: 29765,
            blendshape_offset: 24,

            zero_x: 0.0,
            zero_y: 0.0,
            scale_left: 0.48,
            scale_right: 0.48,
            scale_up: 0.35,
            scale_down: 0.35,
            gamma: 1.0,
            invert_x: false,
            invert_y: false,
            edge_margin: 0.14,

            blink_close_threshold: 0.42,
            blink_open_threshold: 0.25,
            blink_lookback_ms: 45.0,
            blink_post_hold_ms: 80.0,

            one_euro_min_cutoff: 0.8,
            one_euro_beta: 12.0,
            one_euro_d_cutoff: 1.0,

            lock_enter_radius: 0.006,
            lock_enter_time_ms: 110.0,
            lock_exit_radius: 0.011,

            cockpit_snap_enabled: true,
            cockpit_snap_port: 29778,
            cockpit_snap_enter_deg: 2.2,
            cockpit_snap_exit_deg: 3.2,
            cockpit_catalog_dir: String::new(),
            dcs_install_dir: String::new(),

            toggle_key_binding: HotkeyBinding::default_toggle_key(),
            toggle_joy_binding: HotkeyBinding::None,
            calib_key_binding: HotkeyBinding::default_calib_key(),
            calib_joy_binding: HotkeyBinding::None,
            freeze_on_mouse_buttons: true,
            physical_mouse_yield_sec: 2.5,
            physical_mouse_force_reclaim_sec: 6.0,
            mouse_reclaim_saccade_radius: 0.055,
            physical_mouse_threshold_px: 6,
            injection_mode: "sendinput".to_string(),
            only_when_dcs_focused: true,
            audio_feedback: true,
            vr_overlay_enabled: true,
            vr_overlay_calib_target: true,

            menu_plane_enabled: true,
            menu_distance_m: 2.0,
            menu_zero_x: 0.0,
            menu_zero_y: 0.0,
            menu_scale_left: 0.62,
            menu_scale_right: 0.62,
            menu_scale_up: 0.82,
            menu_scale_down: 0.82,
            menu_calib_notice_acknowledged: false,
            theme: "dark".to_string(),
        }
    }
}

impl AppConfig {
    pub fn find_project_root() -> PathBuf {
        if let Ok(exe) = std::env::current_exe() {
            for ancestor in exe.ancestors().skip(1).take(5) {
                if ancestor.join("config.json").exists() || ancestor.join("openxr_layer").exists() {
                    return ancestor.to_path_buf();
                }
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            for ancestor in cwd.ancestors().take(4) {
                if ancestor.join("config.json").exists() || ancestor.join("openxr_layer").exists() {
                    return ancestor.to_path_buf();
                }
            }
            return cwd;
        }
        PathBuf::from(".")
    }

    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => {
                let cfg = Self::default();
                let _ = cfg.save(path);
                cfg
            }
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string());
        fs::write(path, format!("{text}\n"))
    }
}
