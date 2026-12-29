use crate::cockpit_snap::{CockpitCatalog, CockpitSnapper, SnapResult, default_catalog_dirs};
use crate::config::{AppConfig, HotkeyBinding};
use crate::dcs_scanner::scan_and_export_dcs_cockpits;
use crate::gaze_filter::{CalibStepOutcome, EyeSample, FivePointCalibrator, GazeStabilizer};
use crate::input_bind::{
    BindAction, BindingController, DirectInputManager, RecordOutcome, RecordSlot, RecordTarget,
};
use crate::menu_plane::MenuPlaneTracker;
use crate::vr_overlay::{ToastTone, VrOverlayWriter, calib_point_to_view_pos};
use crate::win32::{
    HotkeyEvent, HotkeyTracker, ModalKeyAction, ModalKeyTracker, beep_async, get_cursor_pos,
    get_dcs_foreground_rect, get_primary_monitor_rect, is_dcs_hook_installed,
    is_mouse_button_held, is_vr_recenter_key_down, move_cursor,
};
use std::collections::VecDeque;
use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LAYER_MAGIC: &[u8; 4] = b"PXEY";
const LAYER_PACKET_SIZE: usize = 76;
const LAYER_PACKET_V2_SIZE: usize = 108;
const FLAG_VALID: u32 = 0x1;
const FLAG_FB_SOCIAL: u32 = 0x2;
const FLAG_QUAD_VIEWS: u32 = 0x4;
const FLAG_HEAD_POSE: u32 = 0x8;

#[derive(Debug, Clone)]
pub struct TelemetrySnapshot {
    pub status: String,
    pub paused: bool,
    pub desktop_test: bool,
    pub hz: f32,
    pub source_tag: String,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub target_label: String,
    pub target_size: (i32, i32),
    pub aircraft: String,
    pub snap_state: String,
    pub snap_control_hint: String,
    pub snap_angle_deg: f32,
    pub snap_candidates: usize,
    pub snap_paired: bool,
    pub loaded_aircraft: Vec<String>,
    pub hook_installed: bool,
    pub scanning_dcs: bool,
    pub scan_status: String,
    pub calibrating: bool,
    pub calib_awaiting_confirm: bool,
    pub calib_label: String,
    pub recording_slot: Option<RecordSlot>,
    pub recording_hint: String,
    pub joystick_names: Vec<String>,
    pub logs: Vec<String>,
}

impl Default for TelemetrySnapshot {
    fn default() -> Self {
        Self {
            status: "WAIT".to_string(),
            paused: false,
            desktop_test: false,
            hz: 0.0,
            source_tag: "WAIT".to_string(),
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            target_label: "等待 DCS 窗口".to_string(),
            target_size: (0, 0),
            aircraft: String::new(),
            snap_state: "IDLE".to_string(),
            snap_control_hint: String::new(),
            snap_angle_deg: 0.0,
            snap_candidates: 0,
            snap_paired: false,
            loaded_aircraft: Vec::new(),
            hook_installed: false,
            scanning_dcs: false,
            scan_status: String::new(),
            calibrating: false,
            calib_awaiting_confirm: false,
            calib_label: String::new(),
            recording_slot: None,
            recording_hint: String::new(),
            joystick_names: Vec::new(),
            logs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum EngineCommand {
    TogglePause,
    StartCalibrate,
    ConfirmCalibrate,
    CancelCalibrate,
    QuickRecenter,
    ResetCalibration,
    SetDesktopTest(bool),
    UpdateConfig(AppConfig),
    ReloadCatalog,
    ScanDcsModules,
    ScanDcsFinished(String),
    RefreshHookStatus,
    StartRecord(RecordSlot),
    CancelRecord,
    ClearBinding(RecordSlot),
    RefreshJoysticks,
    PushLog(String),
}

pub struct EngineShared {
    pub config: AppConfig,
    pub config_path: PathBuf,
    pub project_root: PathBuf,
    pub snapshot: TelemetrySnapshot,
    commands: VecDeque<EngineCommand>,
}

impl EngineShared {
    pub fn send(&mut self, cmd: EngineCommand) {
        self.commands.push_back(cmd);
    }
}

pub type SharedState = Arc<Mutex<EngineShared>>;

fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn read_f32(b: &[u8], off: usize) -> f32 {
    f32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn decode_layer_packet(
    data: &[u8],
    last_valid_xy: (f32, f32),
    now_s: f64,
) -> Option<(EyeSample, &'static str)> {
    if data.len() < LAYER_PACKET_SIZE || &data[0..4] != LAYER_MAGIC {
        return None;
    }
    let ver = read_u32(data, 4);
    if ver != 1 && ver != 2 {
        return None;
    }
    let flags = read_u32(data, 8);
    let gaze_tx = read_f32(data, 24);
    let gaze_ty = read_f32(data, 28);
    let yaw_deg = read_f32(data, 32);
    let pitch_deg = read_f32(data, 36);
    let fov_l = read_f32(data, 44);
    let fov_r = read_f32(data, 48);
    let fov_u = read_f32(data, 52);
    let fov_d = read_f32(data, 56);

    let (head_quat, head_pos) =
        if ver >= 2 && data.len() >= LAYER_PACKET_V2_SIZE && (flags & FLAG_HEAD_POSE) != 0 {
            let q = [
                read_f32(data, 76),
                read_f32(data, 80),
                read_f32(data, 84),
                read_f32(data, 88),
            ];
            let quat = if q.iter().all(|v| v.is_finite()) {
                Some(q)
            } else {
                None
            };
            let head_flags = read_u32(data, 104);
            let pos = if (head_flags & 0x2) != 0 {
                let p = [read_f32(data, 92), read_f32(data, 96), read_f32(data, 100)];
                if p.iter().all(|v| v.is_finite()) {
                    Some(p)
                } else {
                    None
                }
            } else {
                None
            };
            (quat, pos)
        } else {
            (None, None)
        };

    let tan_l = if fov_l.abs() > 0.05 { fov_l.tan() } else { -(52.5f32.to_radians().tan()) };
    let tan_r = if fov_r.abs() > 0.05 { fov_r.tan() } else { 52.5f32.to_radians().tan() };
    let tan_u = if fov_u.abs() > 0.05 { fov_u.tan() } else { 43.11f32.to_radians().tan() };
    let tan_d = if fov_d.abs() > 0.05 { fov_d.tan() } else { -(43.11f32.to_radians().tan()) };

    let half_tan_x = (0.5 * (tan_r - tan_l)).max(0.2);
    let half_tan_y = (0.5 * (tan_u - tan_d)).max(0.2);

    let valid = (flags & FLAG_VALID) != 0;
    let src_tag = if (flags & FLAG_FB_SOCIAL) != 0 {
        "FB_3D"
    } else if (flags & FLAG_QUAD_VIEWS) != 0 {
        "QV_3D"
    } else {
        "BLINK"
    };

    if valid && gaze_tx.is_finite() && gaze_ty.is_finite() {
        let raw_x = gaze_tx / half_tan_x;
        let raw_y = -gaze_ty / half_tan_y;
        return Some((
            EyeSample {
                timestamp_s: now_s,
                raw_x,
                raw_y,
                blink_max: 0.0,
                yaw_deg,
                pitch_deg,
                half_tan_x,
                half_tan_y,
                head_quat,
                head_pos,
                valid: true,
            },
            src_tag,
        ));
    }

    Some((
        EyeSample {
            timestamp_s: now_s,
            raw_x: last_valid_xy.0,
            raw_y: last_valid_xy.1,
            blink_max: 1.0,
            yaw_deg,
            pitch_deg,
            half_tan_x,
            half_tan_y,
            head_quat,
            head_pos,
            valid: false,
        },
        "BLINK",
    ))
}

fn push_log(logs: &mut VecDeque<String>, msg: impl Into<String>) {
    if logs.len() >= 18 {
        logs.pop_front();
    }
    logs.push_back(msg.into());
}

pub fn start_engine() -> SharedState {
    let project_root = AppConfig::find_project_root();
    let config_path = project_root.join("config.json");
    let config = AppConfig::load(&config_path);
    let dirs = default_catalog_dirs(&project_root, &config.cockpit_catalog_dir);
    let initial_catalog = CockpitCatalog::load(&dirs);
    let initial_aircraft = initial_catalog.loaded_aircraft.clone();
    let hook_ok = is_dcs_hook_installed();

    let mut snap = TelemetrySnapshot::default();
    snap.loaded_aircraft = initial_aircraft;
    snap.hook_installed = hook_ok;

    let shared = Arc::new(Mutex::new(EngineShared {
        config: config.clone(),
        config_path: config_path.clone(),
        project_root: project_root.clone(),
        snapshot: snap,
        commands: VecDeque::new(),
    }));

    let thread_shared = shared.clone();
    std::thread::Builder::new()
        .name("pico-eye-engine".to_string())
        .spawn(move || run_loop(thread_shared, initial_catalog))
        .expect("Failed to spawn eye-tracking engine thread");

    shared
}

fn run_loop(shared: SharedState, initial_catalog: CockpitCatalog) {
    let (mut cfg, cfg_path, project_root) = {
        let g = shared.lock().unwrap();
        (g.config.clone(), g.config_path.clone(), g.project_root.clone())
    };

    let mut logs: VecDeque<String> = VecDeque::with_capacity(20);
    push_log(
        &mut logs,
        format!(
            "引擎已启动 · 监听 OpenXR UDP :{} / DCS 座舱 UDP :{}",
            cfg.layer_port, cfg.cockpit_snap_port
        ),
    );
    if !initial_catalog.loaded_aircraft.is_empty() {
        push_log(
            &mut logs,
            format!("已加载座舱机型: {}", initial_catalog.loaded_aircraft.join(", ")),
        );
    }

    let gaze_sock = UdpSocket::bind(("127.0.0.1", cfg.layer_port)).ok();
    if let Some(s) = &gaze_sock {
        let _ = s.set_read_timeout(Some(Duration::from_millis(16)));
    } else {
        push_log(
            &mut logs,
            format!("[WARN] UDP :{} 端口被占用，请关闭旧的 run.py 终端", cfg.layer_port),
        );
    }

    let mut snapper = CockpitSnapper::new(initial_catalog, cfg.cockpit_snap_port);
    let mut stabilizer = GazeStabilizer::new();
    let mut calibrator = FivePointCalibrator::new();
    let mut hotkeys = HotkeyTracker::default();
    let mut modal_keys = ModalKeyTracker::default();
    let mut dinput = DirectInputManager::new();
    let mut binding_ctrl = BindingController::default();
    let mut overlay = VrOverlayWriter::new();
    let mut menu_plane = MenuPlaneTracker::default();
    let mut hook_installed_cached = is_dcs_hook_installed();
    let mut prev_menu_active = false;
    let mut prev_num5_down = false;
    let mut recording_hint = String::new();

    if !dinput.devices.is_empty() {
        push_log(
            &mut logs,
            format!("已识别外设: {}", dinput.device_names().join(", ")),
        );
    }

    let start_instant = Instant::now();
    let mut paused = false;
    let mut desktop_test = false;
    let mut saved_lock_enter = if cfg.lock_enter_radius > 0.0 {
        cfg.lock_enter_radius
    } else {
        0.006
    };

    let mut last_valid_xy = (0.0f32, 0.0f32);
    let mut ever_valid = false;
    let mut hz_win_start = start_instant;
    let mut hz_win_count: u32 = 0;
    let mut current_hz: f32 = 0.0;
    let mut last_source_tag = "WAIT".to_string();

    let mut last_injected_px: Option<(i32, i32)> = None;
    let mut mouse_owned = false;
    let mut mouse_last_active_t = 0.0f64;
    let mut mouse_last_pos = (0i32, 0i32);
    let mut mouse_yield_gaze_uv = (0.5f32, 0.5f32);

    let mut recenter_until = 0.0f64;
    let mut recenter_in_menu = false;
    let mut recenter_samples: Vec<(f32, f32)> = Vec::new();
    let mut last_publish = Instant::now() - Duration::from_secs(1);

    let mut udp_buf = [0u8; 2048];
    let mut last_yaw_deg = 0.0f32;
    let mut last_pitch_deg = 0.0f32;
    let mut last_status = "WAIT".to_string();
    let mut last_target_label;
    let mut last_target_size;
    let mut last_snap = SnapResult::default();
    let mut last_final_uv = (0.5f32, 0.5f32);

    loop {
        let now_s = start_instant.elapsed().as_secs_f64();

        // 1. Drain commands from UI
        {
            let mut g = shared.lock().unwrap();
            while let Some(cmd) = g.commands.pop_front() {
                match cmd {
                    EngineCommand::TogglePause => {
                        if calibrator.active {
                            calibrator.cancel();
                        }
                        paused = !paused;
                        last_injected_px = None;
                        mouse_owned = false;
                        beep_async(if paused { 520 } else { 880 }, 90, cfg.audio_feedback);
                        overlay.show_toast(
                            if paused { "GAZE PAUSED" } else { "GAZE ACTIVE" },
                            if paused { ToastTone::Warning } else { ToastTone::Success },
                            1500,
                        );
                        push_log(&mut logs, if paused { "眼追光标已暂停" } else { "眼追光标已恢复" });
                    }
                    EngineCommand::StartCalibrate => {
                        paused = false;
                        let start_in_menu = cfg.menu_plane_enabled
                            && snapper.is_menu_active(hook_installed_cached)
                            && !desktop_test;
                        let need_confirm = start_in_menu && !cfg.menu_calib_notice_acknowledged;
                        if start_in_menu {
                            menu_plane.reset_heading();
                        }
                        if need_confirm {
                            modal_keys.arm();
                        }
                        let msg = calibrator.start(now_s, start_in_menu, need_confirm);
                        beep_async(660, 100, cfg.audio_feedback);
                        push_log(&mut logs, msg);
                    }
                    EngineCommand::ConfirmCalibrate => {
                        if calibrator.active && calibrator.awaiting_confirm {
                            cfg.menu_calib_notice_acknowledged = true;
                            let _ = cfg.save(&cfg_path);
                            g.config = cfg.clone();
                            menu_plane.reset_heading();
                            let msg = calibrator.confirm_menu_start(now_s);
                            beep_async(1040, 90, cfg.audio_feedback);
                            push_log(&mut logs, msg);
                        }
                    }
                    EngineCommand::CancelCalibrate => {
                        calibrator.cancel();
                        beep_async(380, 120, cfg.audio_feedback);
                        overlay.show_toast("CALIB CANCELLED", ToastTone::Warning, 1400);
                        push_log(&mut logs, "已取消五点校准");
                    }
                    EngineCommand::QuickRecenter => {
                        calibrator.cancel();
                        recenter_in_menu = cfg.menu_plane_enabled
                            && snapper.is_menu_active(hook_installed_cached)
                            && !desktop_test;
                        if recenter_in_menu {
                            menu_plane.reset_heading();
                        }
                        recenter_samples.clear();
                        recenter_until = now_s + 0.25;
                        beep_async(1040, 80, cfg.audio_feedback);
                        push_log(
                            &mut logs,
                            if recenter_in_menu {
                                "菜单平面回中中（请直视菜单中心 0.25 秒）..."
                            } else {
                                "单点中心归零中（请直视中心 0.25 秒）..."
                            },
                        );
                    }
                    EngineCommand::ResetCalibration => {
                        calibrator.cancel();
                        cfg.zero_x = 0.0;
                        cfg.zero_y = 0.0;
                        cfg.scale_left = 0.48;
                        cfg.scale_right = 0.48;
                        cfg.scale_up = 0.35;
                        cfg.scale_down = 0.35;
                        cfg.invert_x = false;
                        cfg.invert_y = false;
                        cfg.menu_distance_m = 2.0;
                        cfg.menu_zero_x = 0.0;
                        cfg.menu_zero_y = 0.0;
                        cfg.menu_scale_left = 0.62;
                        cfg.menu_scale_right = 0.62;
                        cfg.menu_scale_up = 0.82;
                        cfg.menu_scale_down = 0.82;
                        menu_plane.reset_heading();
                        let _ = cfg.save(&cfg_path);
                        g.config = cfg.clone();
                        stabilizer.reset(0.5, 0.5);
                        last_final_uv = (0.5, 0.5);
                        last_snap = SnapResult::default();
                        push_log(&mut logs, "座舱与菜单校准参数已恢复默认值");
                    }
                    EngineCommand::SetDesktopTest(v) => {
                        desktop_test = v;
                        push_log(
                            &mut logs,
                            if v {
                                "桌面测试模式：开启（非 DCS 前台也控鼠标）"
                            } else {
                                "桌面测试模式：关闭（仅 DCS.exe 前台生效）"
                            },
                        );
                    }
                    EngineCommand::UpdateConfig(new_cfg) => {
                        let cat_changed = new_cfg.cockpit_catalog_dir != cfg.cockpit_catalog_dir;
                        cfg = new_cfg;
                        let _ = cfg.save(&cfg_path);
                        g.config = cfg.clone();
                        if cat_changed {
                            let dirs = default_catalog_dirs(&project_root, &cfg.cockpit_catalog_dir);
                            snapper.catalog = CockpitCatalog::load(&dirs);
                            g.snapshot.loaded_aircraft = snapper.catalog.loaded_aircraft.clone();
                        }
                    }
                    EngineCommand::ReloadCatalog => {
                        let dirs = default_catalog_dirs(&project_root, &cfg.cockpit_catalog_dir);
                        snapper.catalog = CockpitCatalog::load(&dirs);
                        g.snapshot.loaded_aircraft = snapper.catalog.loaded_aircraft.clone();
                        push_log(
                            &mut logs,
                            format!(
                                "已重新扫描座舱目录 ({} 款机型)",
                                snapper.catalog.loaded_aircraft.len()
                            ),
                        );
                    }
                    EngineCommand::ScanDcsModules => {
                        if !g.snapshot.scanning_dcs {
                            g.snapshot.scanning_dcs = true;
                            g.snapshot.scan_status = "正在扫描本机 DCS 安装目录与座舱 EDM...".to_string();
                            push_log(&mut logs, "开始扫描本机 DCS 全模拟机模...");
                            let custom_dir = cfg.dcs_install_dir.clone();
                            let out_dir = project_root.join("cockpits");
                            let shared_bg = shared.clone();
                            std::thread::Builder::new()
                                .name("pico-dcs-scanner".to_string())
                                .spawn(move || {
                                    let report = scan_and_export_dcs_cockpits(&custom_dir, &out_dir);
                                    let summary = report.summary_zh();
                                    if let Ok(mut guard) = shared_bg.lock() {
                                        guard.send(EngineCommand::ScanDcsFinished(summary));
                                    }
                                })
                                .ok();
                        }
                    }
                    EngineCommand::ScanDcsFinished(summary) => {
                        let dirs = default_catalog_dirs(&project_root, &cfg.cockpit_catalog_dir);
                        snapper.catalog = CockpitCatalog::load(&dirs);
                        g.snapshot.loaded_aircraft = snapper.catalog.loaded_aircraft.clone();
                        g.snapshot.scanning_dcs = false;
                        g.snapshot.scan_status = summary.clone();
                        push_log(&mut logs, summary);
                    }
                    EngineCommand::RefreshHookStatus => {
                        hook_installed_cached = is_dcs_hook_installed();
                        g.snapshot.hook_installed = hook_installed_cached;
                    }
                    EngineCommand::StartRecord(slot) => {
                        binding_ctrl.start_recording(slot, &mut dinput);
                        recording_hint = "正在准备录制...".to_string();
                        push_log(
                            &mut logs,
                            match slot.target {
                                RecordTarget::Keyboard => {
                                    format!("开始录制键鼠{}快捷键", slot.action.label_zh())
                                }
                                RecordTarget::Joystick => format!(
                                    "开始录制外设{}按键（自动屏蔽常按拨片开关）",
                                    slot.action.label_zh()
                                ),
                            },
                        );
                    }
                    EngineCommand::CancelRecord => {
                        binding_ctrl.cancel_recording();
                        recording_hint.clear();
                        push_log(&mut logs, "已取消按键录制");
                    }
                    EngineCommand::ClearBinding(slot) => {
                        if binding_ctrl.recording_slot() == Some(slot) {
                            binding_ctrl.cancel_recording();
                            recording_hint.clear();
                        }
                        match (slot.action, slot.target) {
                            (BindAction::Toggle, RecordTarget::Keyboard) => {
                                cfg.toggle_key_binding = HotkeyBinding::None;
                            }
                            (BindAction::Toggle, RecordTarget::Joystick) => {
                                cfg.toggle_joy_binding = HotkeyBinding::None;
                            }
                            (BindAction::Calibrate, RecordTarget::Keyboard) => {
                                cfg.calib_key_binding = HotkeyBinding::None;
                            }
                            (BindAction::Calibrate, RecordTarget::Joystick) => {
                                cfg.calib_joy_binding = HotkeyBinding::None;
                            }
                        }
                        let _ = cfg.save(&cfg_path);
                        g.config = cfg.clone();
                        push_log(
                            &mut logs,
                            format!(
                                "已清除{}{}",
                                if slot.target == RecordTarget::Keyboard {
                                    "键鼠"
                                } else {
                                    "外设"
                                },
                                slot.action.label_zh()
                            ),
                        );
                    }
                    EngineCommand::RefreshJoysticks => {
                        dinput.refresh_devices();
                        let names = dinput.device_names();
                        push_log(
                            &mut logs,
                            if names.is_empty() {
                                "未检测到 DirectInput 摇杆/油门设备".to_string()
                            } else {
                                format!("已刷新外设 ({} 台): {}", names.len(), names.join(", "))
                            },
                        );
                    }
                    EngineCommand::PushLog(msg) => push_log(&mut logs, msg),
                }
            }
        }

        // 2. Poll DirectInput HOTAS + custom toggle binding + auxiliary hotkeys
        dinput.poll();

        if let Some(outcome) = binding_ctrl.poll_recording(&dinput) {
            match outcome {
                RecordOutcome::Pending(hint) => {
                    recording_hint = hint;
                }
                RecordOutcome::Captured(slot, new_binding) => {
                    let lbl = new_binding.display_label();
                    recording_hint.clear();
                    match (slot.action, slot.target) {
                        (BindAction::Toggle, RecordTarget::Keyboard) => {
                            cfg.toggle_key_binding = new_binding;
                        }
                        (BindAction::Toggle, RecordTarget::Joystick) => {
                            cfg.toggle_joy_binding = new_binding;
                        }
                        (BindAction::Calibrate, RecordTarget::Keyboard) => {
                            cfg.calib_key_binding = new_binding;
                        }
                        (BindAction::Calibrate, RecordTarget::Joystick) => {
                            cfg.calib_joy_binding = new_binding;
                        }
                    }
                    let _ = cfg.save(&cfg_path);
                    shared.lock().unwrap().config = cfg.clone();
                    beep_async(1180, 90, cfg.audio_feedback);
                    push_log(
                        &mut logs,
                        format!(
                            "已绑定{}{}快捷键 -> {lbl}",
                            if slot.target == RecordTarget::Keyboard {
                                "键鼠"
                            } else {
                                "外设"
                            },
                            slot.action.label_zh(),
                        ),
                    );
                }
                RecordOutcome::Cancelled(reason) => {
                    recording_hint.clear();
                    beep_async(420, 80, cfg.audio_feedback);
                    push_log(&mut logs, reason);
                }
            }
        } else {
            let triggers = binding_ctrl.poll_bindings(
                &cfg.toggle_key_binding,
                &cfg.toggle_joy_binding,
                &cfg.calib_key_binding,
                &cfg.calib_joy_binding,
                &dinput,
            );
            if let Some(triggered_label) = triggers.toggle {
                if calibrator.active {
                    calibrator.cancel();
                }
                paused = !paused;
                last_injected_px = None;
                mouse_owned = false;
                beep_async(if paused { 520 } else { 880 }, 90, cfg.audio_feedback);
                overlay.show_toast(
                    if paused { "GAZE PAUSED" } else { "GAZE ACTIVE" },
                    if paused { ToastTone::Warning } else { ToastTone::Success },
                    1500,
                );
                push_log(
                    &mut logs,
                    if paused {
                        format!("[快捷键 {triggered_label}] 已暂停眼追光标")
                    } else {
                        format!("[快捷键 {triggered_label}] 已启用眼追光标")
                    },
                );
            }
            if let Some(triggered_label) = triggers.calibrate {
                if calibrator.active && calibrator.awaiting_confirm {
                    cfg.menu_calib_notice_acknowledged = true;
                    let _ = cfg.save(&cfg_path);
                    shared.lock().unwrap().config = cfg.clone();
                    menu_plane.reset_heading();
                    let msg = calibrator.confirm_menu_start(now_s);
                    beep_async(1040, 90, cfg.audio_feedback);
                    push_log(&mut logs, format!("[快捷键 {triggered_label}] {msg}"));
                } else if calibrator.active {
                    calibrator.cancel();
                    beep_async(380, 120, cfg.audio_feedback);
                    overlay.show_toast("CALIB CANCELLED", ToastTone::Warning, 1400);
                    push_log(&mut logs, format!("[快捷键 {triggered_label}] 取消五点校准"));
                } else {
                    paused = false;
                    let start_in_menu = cfg.menu_plane_enabled
                        && snapper.is_menu_active(hook_installed_cached)
                        && !desktop_test;
                    let need_confirm = start_in_menu && !cfg.menu_calib_notice_acknowledged;
                    if start_in_menu {
                        menu_plane.reset_heading();
                    }
                    if need_confirm {
                        modal_keys.arm();
                    }
                    let msg = calibrator.start(now_s, start_in_menu, need_confirm);
                    beep_async(660, 100, cfg.audio_feedback);
                    push_log(&mut logs, format!("[快捷键 {triggered_label}] {msg}"));
                }
            }
        }

        // Poll Space / Enter / Backspace / Esc while Menu Calibration confirmation modal is open
        if calibrator.active && calibrator.awaiting_confirm && !binding_ctrl.is_recording() {
            if let Some(act) = modal_keys.poll() {
                match act {
                    ModalKeyAction::Confirm => {
                        cfg.menu_calib_notice_acknowledged = true;
                        let _ = cfg.save(&cfg_path);
                        shared.lock().unwrap().config = cfg.clone();
                        menu_plane.reset_heading();
                        let msg = calibrator.confirm_menu_start(now_s);
                        beep_async(1040, 90, cfg.audio_feedback);
                        push_log(&mut logs, msg);
                    }
                    ModalKeyAction::Cancel => {
                        calibrator.cancel();
                        beep_async(380, 120, cfg.audio_feedback);
                        overlay.show_toast("CALIB CANCELLED", ToastTone::Warning, 1400);
                        push_log(&mut logs, "已取消菜单五点校准");
                    }
                }
            }
        }

        // Sync menu plane heading automatically when user presses DCS VR Recenter (Num5)
        let num5_down = is_vr_recenter_key_down();
        if num5_down && !prev_num5_down {
            menu_plane.reset_heading();
            if cfg.menu_plane_enabled && snapper.is_menu_active(hook_installed_cached) {
                overlay.show_toast("MENU RECENTERED", ToastTone::Info, 1200);
            }
        }
        prev_num5_down = num5_down;

        if !binding_ctrl.is_recording() {
            for ev in hotkeys.poll() {
                match ev {
                    HotkeyEvent::Recenter => {
                        calibrator.cancel();
                        recenter_in_menu = cfg.menu_plane_enabled
                            && snapper.is_menu_active(hook_installed_cached)
                            && !desktop_test;
                        if recenter_in_menu {
                            menu_plane.reset_heading();
                        }
                        recenter_samples.clear();
                        recenter_until = now_s + 0.25;
                        beep_async(1040, 80, cfg.audio_feedback);
                        push_log(
                            &mut logs,
                            if recenter_in_menu {
                                "[热键] 菜单平面回中中..."
                            } else {
                                "[热键] 快速中心归零中..."
                            },
                        );
                    }
                    HotkeyEvent::ToggleLock => {
                        if cfg.lock_enter_radius > 0.0 {
                            saved_lock_enter = cfg.lock_enter_radius;
                            cfg.lock_enter_radius = 0.0;
                        } else {
                            cfg.lock_enter_radius = saved_lock_enter;
                        }
                        let _ = cfg.save(&cfg_path);
                        shared.lock().unwrap().config = cfg.clone();
                        beep_async(700, 70, cfg.audio_feedback);
                        push_log(
                            &mut logs,
                            format!(
                                "[热键] 凝视磁吸防抖 -> {}",
                                if cfg.lock_enter_radius > 0.0 { "开启" } else { "关闭" }
                            ),
                        );
                    }
                    HotkeyEvent::ToggleSnap => {
                        cfg.cockpit_snap_enabled = !cfg.cockpit_snap_enabled;
                        let _ = cfg.save(&cfg_path);
                        shared.lock().unwrap().config = cfg.clone();
                        beep_async(if cfg.cockpit_snap_enabled { 900 } else { 460 }, 75, cfg.audio_feedback);
                        overlay.show_toast(
                            if cfg.cockpit_snap_enabled { "3D SNAP ON" } else { "3D SNAP OFF" },
                            if cfg.cockpit_snap_enabled { ToastTone::Success } else { ToastTone::Warning },
                            1400,
                        );
                        push_log(
                            &mut logs,
                            format!(
                                "[热键] 3D 座舱开关吸附 -> {}",
                                if cfg.cockpit_snap_enabled { "开启" } else { "关闭" }
                            ),
                        );
                    }
                    HotkeyEvent::ToggleInjectMode => {
                        cfg.injection_mode = if cfg.injection_mode == "sendinput" {
                            "setcursorpos".to_string()
                        } else {
                            "sendinput".to_string()
                        };
                        let _ = cfg.save(&cfg_path);
                        shared.lock().unwrap().config = cfg.clone();
                        beep_async(780, 70, cfg.audio_feedback);
                        push_log(&mut logs, format!("[热键] 光标注入模式 -> {}", cfg.injection_mode));
                    }
                }
            }
        }

        // 3. Poll DCS Lua cockpit pose UDP (non-blocking)
        snapper.poll_udp();

        // 4. Read latest eye gaze UDP packet (blocking up to 16ms, then drain backlog)
        let mut latest_sample: Option<EyeSample> = None;
        if let Some(sock) = &gaze_sock {
            if let Ok(mut n) = sock.recv(&mut udp_buf) {
                let mut drained = 1u32;
                let _ = sock.set_nonblocking(true);
                while let Ok(k) = sock.recv(&mut udp_buf) {
                    n = k;
                    drained += 1;
                }
                let _ = sock.set_nonblocking(false);
                let _ = sock.set_read_timeout(Some(Duration::from_millis(16)));

                hz_win_count += drained;
                let elapsed = hz_win_start.elapsed().as_secs_f32();
                if elapsed >= 0.5 {
                    current_hz = hz_win_count as f32 / elapsed;
                    hz_win_count = 0;
                    hz_win_start = Instant::now();
                }

                if let Some((sample, tag)) = decode_layer_packet(&udp_buf[..n], last_valid_xy, now_s) {
                    if sample.valid {
                        ever_valid = true;
                        last_valid_xy = (sample.raw_x, sample.raw_y);
                        last_source_tag = tag.to_string();
                        latest_sample = Some(sample);
                    } else if ever_valid {
                        last_source_tag = "BLINK".to_string();
                        latest_sample = Some(sample);
                    } else {
                        last_source_tag = "NO_GAZE".to_string();
                    }
                }
            } else {
                let elapsed = hz_win_start.elapsed().as_secs_f32();
                if elapsed >= 0.75 {
                    current_hz = hz_win_count as f32 / elapsed;
                    hz_win_count = 0;
                    hz_win_start = Instant::now();
                }
            }
        } else {
            std::thread::sleep(Duration::from_millis(16));
        }

        // 5. Quick single-point recenter (cockpit zero OR menu plane heading + zero)
        if recenter_until > 0.0 {
            if let Some(s) = &latest_sample {
                if s.blink_max < cfg.blink_close_threshold {
                    if recenter_in_menu {
                        if let Some(hq) = s.head_quat {
                            let gx = (s.raw_x - cfg.zero_x) * s.half_tan_x;
                            let gy = -(s.raw_y - cfg.zero_y) * s.half_tan_y;
                            if let Some(mp) = menu_plane.project(gx, gy, hq, s.head_pos, &cfg) {
                                recenter_samples.push((mp.menu_tx, mp.menu_ty));
                            }
                        }
                    } else {
                        recenter_samples.push((s.raw_x, s.raw_y));
                    }
                }
            }
            if now_s >= recenter_until {
                recenter_until = 0.0;
                if !recenter_samples.is_empty() {
                    let mut xs: Vec<f32> = recenter_samples.iter().map(|p| p.0).collect();
                    let mut ys: Vec<f32> = recenter_samples.iter().map(|p| p.1).collect();
                    xs.sort_by(|a, b| a.total_cmp(b));
                    ys.sort_by(|a, b| a.total_cmp(b));
                    let mx = (xs[xs.len() / 2] * 100000.0).round() / 100000.0;
                    let my = (ys[ys.len() / 2] * 100000.0).round() / 100000.0;
                    if recenter_in_menu {
                        cfg.menu_zero_x = mx;
                        cfg.menu_zero_y = my;
                    } else {
                        cfg.zero_x = mx;
                        cfg.zero_y = my;
                    }
                    let _ = cfg.save(&cfg_path);
                    shared.lock().unwrap().config = cfg.clone();
                    stabilizer.reset(0.5, 0.5);
                    last_final_uv = (0.5, 0.5);
                    last_snap = SnapResult::default();
                    beep_async(1320, 110, cfg.audio_feedback);
                    overlay.show_toast(
                        if recenter_in_menu { "MENU RECENTERED" } else { "CENTER ZEROED" },
                        ToastTone::Info,
                        1400,
                    );
                    push_log(
                        &mut logs,
                        format!(
                            "{}完成: zero=({:+.4}, {:+.4}) [{} 帧]",
                            if recenter_in_menu { "菜单回中" } else { "单点归零" },
                            mx,
                            my,
                            recenter_samples.len()
                        ),
                    );
                } else {
                    push_log(&mut logs, "归零跳过：未收到有效眼动帧");
                }
            }
        }

        // 6. Determine active target viewport
        let dcs_rect = get_dcs_foreground_rect();
        let target_rect = if desktop_test || !cfg.only_when_dcs_focused {
            dcs_rect.or_else(|| Some(get_primary_monitor_rect()))
        } else {
            dcs_rect
        };
        if let Some(r) = &target_rect {
            last_target_label = r.label.clone();
            last_target_size = (r.width, r.height);
        } else {
            last_target_label = "等待 DCS 前台".to_string();
            last_target_size = (0, 0);
        }

        // 7. Process eye sample
        let in_menu_mode = cfg.menu_plane_enabled
            && snapper.is_menu_active(hook_installed_cached)
            && !desktop_test;
        if in_menu_mode != prev_menu_active {
            prev_menu_active = in_menu_mode;
            stabilizer.reset(0.5, 0.5);
            last_final_uv = (0.5, 0.5);
            last_snap = SnapResult::default();
            if in_menu_mode {
                menu_plane.reset_heading();
            }
        }

        if let Some(sample) = latest_sample {
            last_yaw_deg = sample.yaw_deg;
            last_pitch_deg = sample.pitch_deg;

            if calibrator.active {
                if calibrator.awaiting_confirm {
                    last_status = "CALIB_WAIT".to_string();
                    overlay.update_menu_calibration_confirm_modal(cfg.vr_overlay_enabled);
                } else {
                    let use_vr_target = !calibrator.menu_mode
                        && cfg.vr_overlay_enabled
                        && cfg.vr_overlay_calib_target;
                    if use_vr_target || target_rect.is_some() {
                        last_status = "CALIB".to_string();
                        let calib_outcome = if calibrator.menu_mode {
                            if let Some(hq) = sample.head_quat {
                                let gx = (sample.raw_x - cfg.zero_x) * sample.half_tan_x;
                                let gy = -(sample.raw_y - cfg.zero_y) * sample.half_tan_y;
                                if let Some(mp) =
                                    menu_plane.project(gx, gy, hq, sample.head_pos, &cfg)
                                {
                                    calibrator.update_xy(
                                        now_s,
                                        mp.menu_tx,
                                        mp.menu_ty,
                                        sample.blink_max,
                                        &cfg,
                                    )
                                } else {
                                    calibrator.update_xy(now_s, 0.0, 0.0, 1.0, &cfg)
                                }
                            } else {
                                calibrator.update(now_s, &sample, &cfg)
                            }
                        } else {
                            calibrator.update(now_s, &sample, &cfg)
                        };

                        match calib_outcome {
                            CalibStepOutcome::Running {
                                u,
                                v,
                                keepalive_px,
                                beep_hz,
                                prompt,
                            } => {
                                if let Some((f, d)) = beep_hz {
                                    beep_async(f, d, cfg.audio_feedback);
                                }
                                if let Some(p) = prompt {
                                    push_log(&mut logs, p);
                                }
                                if use_vr_target {
                                    let (capturing, progress) = calibrator.phase_progress(now_s);
                                    let pos = calib_point_to_view_pos(
                                        u,
                                        v,
                                        sample.half_tan_x,
                                        sample.half_tan_y,
                                    );
                                    overlay.update_calibration_target(
                                        true,
                                        calibrator.step_idx,
                                        calibrator.current_tag(),
                                        capturing,
                                        progress,
                                        pos,
                                    );
                                } else if let Some(rect) = &target_rect {
                                    if calibrator.menu_mode && cfg.vr_overlay_enabled {
                                        let (capturing, progress) = calibrator.phase_progress(now_s);
                                        overlay.update_menu_calibration_banner(
                                            true,
                                            calibrator.step_idx,
                                            calibrator.current_tag(),
                                            capturing,
                                            progress,
                                        );
                                    }
                                    let px = rect.left
                                        + (u * (rect.width - 1) as f32).round() as i32
                                        + keepalive_px;
                                    let py =
                                        rect.top + (v * (rect.height - 1) as f32).round() as i32;
                                    move_cursor(px, py, &cfg.injection_mode);
                                    last_injected_px = Some((px, py));
                                }
                            }
                            CalibStepOutcome::Completed(solved) => {
                                if calibrator.menu_mode {
                                    cfg.menu_zero_x = solved.zero_x;
                                    cfg.menu_zero_y = solved.zero_y;
                                    cfg.menu_scale_left = solved.scale_left;
                                    cfg.menu_scale_right = solved.scale_right;
                                    cfg.menu_scale_up = solved.scale_up;
                                    cfg.menu_scale_down = solved.scale_down;
                                } else {
                                    cfg.zero_x = solved.zero_x;
                                    cfg.zero_y = solved.zero_y;
                                    cfg.scale_left = solved.scale_left;
                                    cfg.scale_right = solved.scale_right;
                                    cfg.scale_up = solved.scale_up;
                                    cfg.scale_down = solved.scale_down;
                                    cfg.invert_x = solved.invert_x;
                                    cfg.invert_y = solved.invert_y;
                                }
                                let _ = cfg.save(&cfg_path);
                                shared.lock().unwrap().config = cfg.clone();
                                stabilizer.reset(0.5, 0.5);
                                last_final_uv = (0.5, 0.5);
                                last_snap = SnapResult::default();
                                beep_async(1480, 140, cfg.audio_feedback);
                                overlay.show_toast(
                                    if calibrator.menu_mode {
                                        "MENU CALIB SAVED"
                                    } else {
                                        "CALIB SAVED"
                                    },
                                    ToastTone::Success,
                                    1800,
                                );
                                overlay.tick_idle(cfg.vr_overlay_enabled);
                                push_log(
                                    &mut logs,
                                    if calibrator.menu_mode {
                                        format!(
                                            "菜单五点校准完成！zero=({:+.4},{:+.4}) L={:.2} R={:.2} U={:.2} D={:.2}",
                                            cfg.menu_zero_x,
                                            cfg.menu_zero_y,
                                            cfg.menu_scale_left,
                                            cfg.menu_scale_right,
                                            cfg.menu_scale_up,
                                            cfg.menu_scale_down
                                        )
                                    } else {
                                        format!(
                                            "座舱五点校准完成！zero=({:+.4},{:+.4}) L={:.2} R={:.2} U={:.2} D={:.2}",
                                            cfg.zero_x,
                                            cfg.zero_y,
                                            cfg.scale_left,
                                            cfg.scale_right,
                                            cfg.scale_up,
                                            cfg.scale_down
                                        )
                                    },
                                );
                            }
                            CalibStepOutcome::Failed(err) => {
                                beep_async(320, 220, cfg.audio_feedback);
                                overlay.show_toast("CALIB FAILED", ToastTone::Warning, 1800);
                                overlay.tick_idle(cfg.vr_overlay_enabled);
                                push_log(&mut logs, format!("五点校准失败: {err}"));
                            }
                        }
                    } else {
                        last_status = "CALIB_WAIT".to_string();
                        overlay.tick_idle(cfg.vr_overlay_enabled);
                    }
                }
            } else {
                overlay.tick_idle(cfg.vr_overlay_enabled);
                let btn_held = cfg.freeze_on_mouse_buttons && is_mouse_button_held();
                let gaze_tx = (sample.raw_x - cfg.zero_x) * sample.half_tan_x;
                let gaze_ty = -(sample.raw_y - cfg.zero_y) * sample.half_tan_y;

                let mut menu_3d_used = false;
                let mut stab = if in_menu_mode {
                    if let Some(hq) = sample.head_quat {
                        if let Some(mp) =
                            menu_plane.project(gaze_tx, gaze_ty, hq, sample.head_pos, &cfg)
                        {
                            menu_3d_used = true;
                            stabilizer.update_uv(
                                &cfg,
                                mp.u,
                                mp.v,
                                sample.timestamp_s,
                                sample.blink_max,
                                btn_held,
                                0.01,
                            )
                        } else {
                            stabilizer.update(&cfg, &sample, btn_held)
                        }
                    } else {
                        stabilizer.update(&cfg, &sample, btn_held)
                    }
                } else {
                    stabilizer.update(&cfg, &sample, btn_held)
                };

                // Stage 4: 3D Cockpit Switch Snapping (only in cockpit mode)
                // Preserve post-snap UV & snap state during mouse-button freeze (and
                // blinks while snapped) so holding LMB/RMB never drops back to the
                // pre-snap gaze coordinate.
                let snap = if menu_3d_used {
                    SnapResult {
                        state: "MENU_3D".to_string(),
                        ..Default::default()
                    }
                } else if stab.button_frozen {
                    stab.u = last_final_uv.0;
                    stab.v = last_final_uv.1;
                    last_snap.clone()
                } else if stab.blink_frozen {
                    if last_snap.snapped {
                        stab.u = last_final_uv.0;
                        stab.v = last_final_uv.1;
                    }
                    last_snap.clone()
                } else {
                    let evaluated = snapper.evaluate(
                        gaze_tx,
                        gaze_ty,
                        cfg.cockpit_snap_enabled,
                        cfg.cockpit_snap_enter_deg,
                        cfg.cockpit_snap_exit_deg,
                    );
                    if evaluated.snapped {
                        let snap_raw_x = (evaluated.snap_tx / sample.half_tan_x) + cfg.zero_x;
                        let snap_raw_y = (-evaluated.snap_ty / sample.half_tan_y) + cfg.zero_y;
                        let (su, sv) = GazeStabilizer::map_raw_to_uv(&cfg, snap_raw_x, snap_raw_y);
                        stab.u = su;
                        stab.v = sv;
                    }
                    evaluated
                };
                last_final_uv = (stab.u, stab.v);
                last_snap = snap;

                // Smart physical mouse coexistence
                if !paused && target_rect.is_some() {
                    let cur_pos = get_cursor_pos();
                    if !mouse_owned {
                        if let Some((lx, ly)) = last_injected_px {
                            let dist = ((cur_pos.0 - lx) as f32).hypot((cur_pos.1 - ly) as f32);
                            if dist >= cfg.physical_mouse_threshold_px as f32 {
                                mouse_owned = true;
                                mouse_last_active_t = now_s;
                                mouse_last_pos = cur_pos;
                                mouse_yield_gaze_uv = (stab.u, stab.v);
                                last_injected_px = None;
                            }
                        }
                    } else {
                        let moved = ((cur_pos.0 - mouse_last_pos.0) as f32)
                            .hypot((cur_pos.1 - mouse_last_pos.1) as f32)
                            >= 2.0;
                        if moved || btn_held {
                            mouse_last_active_t = now_s;
                            mouse_last_pos = cur_pos;
                            mouse_yield_gaze_uv = (stab.u, stab.v);
                        } else {
                            let idle_sec = (now_s - mouse_last_active_t) as f32;
                            let gaze_shift = (stab.u - mouse_yield_gaze_uv.0)
                                .hypot(stab.v - mouse_yield_gaze_uv.1);
                            let can_saccade = idle_sec >= cfg.physical_mouse_yield_sec
                                && gaze_shift >= cfg.mouse_reclaim_saccade_radius
                                && !stab.blink_frozen;
                            let force = idle_sec >= cfg.physical_mouse_force_reclaim_sec
                                && !stab.blink_frozen;
                            if can_saccade || force {
                                mouse_owned = false;
                            }
                        }
                    }
                } else {
                    mouse_owned = false;
                }

                if paused {
                    last_status = "PAUSED".to_string();
                } else if target_rect.is_none() {
                    last_status = "WAIT_DCS".to_string();
                    last_injected_px = None;
                } else if mouse_owned {
                    last_status = "MOUSE_OWN".to_string();
                } else if let Some(rect) = &target_rect {
                    last_status = if stab.button_frozen {
                        "BTN_HOLD"
                    } else if stab.blink_frozen {
                        "BLINK"
                    } else if last_snap.snapped {
                        "SNAP_3D"
                    } else if menu_3d_used {
                        "MENU_3D"
                    } else if stab.fixation_locked {
                        "LOCKED"
                    } else {
                        "RUN"
                    }
                    .to_string();
                    if !stab.button_frozen {
                        let px = rect.left + (stab.u * (rect.width - 1) as f32).round() as i32;
                        let py = rect.top + (stab.v * (rect.height - 1) as f32).round() as i32;
                        move_cursor(px, py, &cfg.injection_mode);
                        last_injected_px = Some((px, py));
                    }
                }
            }
        } else {
            last_status = if paused {
                "PAUSED"
            } else if calibrator.active && calibrator.awaiting_confirm {
                "CALIB_WAIT"
            } else {
                "WAIT_XR"
            }
            .to_string();
            if calibrator.active && calibrator.awaiting_confirm {
                overlay.update_menu_calibration_confirm_modal(cfg.vr_overlay_enabled);
            } else if !calibrator.active {
                overlay.tick_idle(cfg.vr_overlay_enabled);
            }
        }

        // 8. Publish UI snapshot at ~10 Hz (plenty for status & logs, minimal CPU)
        if last_publish.elapsed() >= Duration::from_millis(100) {
            last_publish = Instant::now();
            let mut g = shared.lock().unwrap();
            let s = &mut g.snapshot;
            s.status = last_status.clone();
            s.paused = paused;
            s.desktop_test = desktop_test;
            s.hz = current_hz;
            s.source_tag = last_source_tag.clone();
            s.yaw_deg = last_yaw_deg;
            s.pitch_deg = last_pitch_deg;
            s.target_label = last_target_label.clone();
            s.target_size = last_target_size;
            s.aircraft = last_snap.aircraft.clone();
            s.snap_state = if last_snap.state.is_empty() {
                "IDLE".to_string()
            } else {
                last_snap.state.clone()
            };
            s.snap_control_hint = last_snap.control_hint.clone();
            s.snap_angle_deg = last_snap.angle_deg;
            s.snap_candidates = last_snap.candidates;
            s.snap_paired = last_snap.paired;
            s.calibrating = calibrator.active;
            s.calib_awaiting_confirm = calibrator.active && calibrator.awaiting_confirm;
            s.calib_label = calibrator.current_label();
            s.recording_slot = binding_ctrl.recording_slot();
            s.recording_hint = recording_hint.clone();
            s.joystick_names = dinput.device_names();
            s.logs = logs.iter().cloned().collect();
        }
    }
}
