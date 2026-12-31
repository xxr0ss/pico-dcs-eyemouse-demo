use crate::config::AppConfig;
use std::collections::VecDeque;
use std::f32::consts::PI;

#[derive(Debug, Clone, Copy)]
pub struct EyeSample {
    pub timestamp_s: f64,
    pub raw_x: f32,
    pub raw_y: f32,
    pub blink_max: f32,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub half_tan_x: f32,
    pub half_tan_y: f32,
    pub head_quat: Option<[f32; 4]>,
    pub head_pos: Option<[f32; 3]>,
    pub valid: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct StabilizedGaze {
    pub u: f32,
    pub v: f32,
    pub blink_frozen: bool,
    pub fixation_locked: bool,
    pub button_frozen: bool,
}

#[derive(Default)]
struct LowPass {
    y: f32,
    initialized: bool,
}

impl LowPass {
    fn reset(&mut self, value: f32, initialized: bool) {
        self.y = value;
        self.initialized = initialized;
    }

    fn filter(&mut self, x: f32, alpha: f32) -> f32 {
        if !self.initialized {
            self.y = x;
            self.initialized = true;
        } else {
            self.y = alpha * x + (1.0 - alpha) * self.y;
        }
        self.y
    }
}

#[derive(Default)]
struct OneEuroFilter1D {
    x_filt: LowPass,
    dx_filt: LowPass,
    last_t: Option<f64>,
}

impl OneEuroFilter1D {
    fn alpha(cutoff_hz: f32, dt: f32) -> f32 {
        let cutoff = cutoff_hz.max(0.01);
        let tau = 1.0 / (2.0 * PI * cutoff);
        1.0 / (1.0 + tau / dt)
    }

    fn reset(&mut self, value: f32, t: Option<f64>) {
        match t {
            None => {
                self.x_filt.reset(0.0, false);
                self.dx_filt.reset(0.0, false);
                self.last_t = None;
            }
            Some(ts) => {
                self.x_filt.reset(value, true);
                self.dx_filt.reset(0.0, true);
                self.last_t = Some(ts);
            }
        }
    }

    fn filter(&mut self, x: f32, t: f64, min_cutoff: f32, beta: f32, d_cutoff: f32) -> f32 {
        let Some(prev_t) = self.last_t else {
            self.last_t = Some(t);
            self.dx_filt.reset(0.0, true);
            return self.x_filt.filter(x, 1.0);
        };
        let dt = (t - prev_t) as f32;
        if dt <= 1e-5 {
            return self.x_filt.y;
        }
        let dt = dt.min(0.25);
        self.last_t = Some(t);

        let dx = (x - self.x_filt.y) / dt;
        let edx = self.dx_filt.filter(dx, Self::alpha(d_cutoff, dt));
        let cutoff = min_cutoff + beta * edx.abs();
        self.x_filt.filter(x, Self::alpha(cutoff, dt))
    }
}

pub struct GazeStabilizer {
    fx: OneEuroFilter1D,
    fy: OneEuroFilter1D,
    history: VecDeque<(f64, f32, f32)>,
    blinking: bool,
    blink_hold_until: f64,
    frozen_uv: (f32, f32),
    locked: bool,
    lock_uv: (f32, f32),
    dwell_anchor: (f32, f32),
    dwell_start_t: Option<f64>,
    last_out_uv: (f32, f32),
}

impl Default for GazeStabilizer {
    fn default() -> Self {
        Self::new()
    }
}

impl GazeStabilizer {
    pub fn new() -> Self {
        Self {
            fx: OneEuroFilter1D::default(),
            fy: OneEuroFilter1D::default(),
            history: VecDeque::with_capacity(36),
            blinking: false,
            blink_hold_until: 0.0,
            frozen_uv: (0.5, 0.5),
            locked: false,
            lock_uv: (0.5, 0.5),
            dwell_anchor: (0.5, 0.5),
            dwell_start_t: None,
            last_out_uv: (0.5, 0.5),
        }
    }

    pub fn reset(&mut self, u: f32, v: f32) {
        self.fx.reset(0.0, None);
        self.fy.reset(0.0, None);
        self.history.clear();
        self.blinking = false;
        self.blink_hold_until = 0.0;
        self.frozen_uv = (u, v);
        self.locked = false;
        self.lock_uv = (u, v);
        self.dwell_anchor = (u, v);
        self.dwell_start_t = None;
        self.last_out_uv = (u, v);
    }

    pub fn map_raw_to_uv(cfg: &AppConfig, raw_x: f32, raw_y: f32) -> (f32, f32) {
        let mut dx = raw_x - cfg.zero_x;
        let mut dy = raw_y - cfg.zero_y;
        if cfg.invert_x {
            dx = -dx;
        }
        if cfg.invert_y {
            dy = -dy;
        }
        if (cfg.gamma - 1.0).abs() > 1e-4 {
            dx = dx.abs().powf(cfg.gamma).copysign(dx);
            dy = dy.abs().powf(cfg.gamma).copysign(dy);
        }
        let sx = if dx >= 0.0 { cfg.scale_right } else { cfg.scale_left };
        let sy = if dy >= 0.0 { cfg.scale_down } else { cfg.scale_up };
        let m = cfg.edge_margin.clamp(0.0, 0.2);
        let u = (0.5 + dx * sx).clamp(m, 1.0 - m);
        let v = (0.5 + dy * sy).clamp(m, 1.0 - m);
        (u, v)
    }

    fn lookup_pre_blink_uv(&self, cfg: &AppConfig, now_s: f64) -> (f32, f32) {
        let target_t = now_s - (cfg.blink_lookback_ms as f64 / 1000.0);
        let mut chosen = self.last_out_uv;
        for &(ts, u, v) in &self.history {
            if ts <= target_t {
                chosen = (u, v);
            } else {
                break;
            }
        }
        chosen
    }

    pub fn update(
        &mut self,
        cfg: &AppConfig,
        sample: &EyeSample,
        external_freeze: bool,
    ) -> StabilizedGaze {
        let (mapped_u, mapped_v) = Self::map_raw_to_uv(cfg, sample.raw_x, sample.raw_y);
        let m = cfg.edge_margin.clamp(0.0, 0.2);
        self.update_uv(
            cfg,
            mapped_u,
            mapped_v,
            sample.timestamp_s,
            sample.blink_max,
            external_freeze,
            m,
        )
    }

    pub fn update_uv(
        &mut self,
        cfg: &AppConfig,
        mapped_u: f32,
        mapped_v: f32,
        t: f64,
        blink_max: f32,
        external_freeze: bool,
        edge_margin: f32,
    ) -> StabilizedGaze {
        if external_freeze {
            return StabilizedGaze {
                u: self.last_out_uv.0,
                v: self.last_out_uv.1,
                blink_frozen: false,
                fixation_locked: self.locked,
                button_frozen: true,
            };
        }

        // Stage 1: Blink freeze with pre-blink lookback
        if !self.blinking {
            if blink_max >= cfg.blink_close_threshold {
                self.blinking = true;
                self.frozen_uv = self.lookup_pre_blink_uv(cfg, t);
                self.fx.reset(self.frozen_uv.0, Some(t));
                self.fy.reset(self.frozen_uv.1, Some(t));
                self.last_out_uv = self.frozen_uv;
            }
        } else if blink_max <= cfg.blink_open_threshold {
            self.blinking = false;
            self.blink_hold_until = t + (cfg.blink_post_hold_ms as f64 / 1000.0);
        }

        if self.blinking || t < self.blink_hold_until {
            return StabilizedGaze {
                u: self.frozen_uv.0,
                v: self.frozen_uv.1,
                blink_frozen: true,
                fixation_locked: self.locked,
                button_frozen: false,
            };
        }

        if self.history.len() >= 32 {
            self.history.pop_front();
        }
        self.history.push_back((t, self.last_out_uv.0, self.last_out_uv.1));

        // Stage 2: One-Euro adaptive filter
        let fu = self.fx.filter(
            mapped_u,
            t,
            cfg.one_euro_min_cutoff,
            cfg.one_euro_beta,
            cfg.one_euro_d_cutoff,
        );
        let fv = self.fy.filter(
            mapped_v,
            t,
            cfg.one_euro_min_cutoff,
            cfg.one_euro_beta,
            cfg.one_euro_d_cutoff,
        );

        // Stage 3: Fixation magnetic lock with hysteresis
        let (out_u, out_v) = if cfg.lock_enter_radius > 0.0
            && cfg.lock_exit_radius >= cfg.lock_enter_radius
        {
            if self.locked {
                let dist = (fu - self.lock_uv.0).hypot(fv - self.lock_uv.1);
                if dist > cfg.lock_exit_radius {
                    self.locked = false;
                    self.dwell_anchor = (fu, fv);
                    self.dwell_start_t = Some(t);
                    (fu, fv)
                } else {
                    self.lock_uv
                }
            } else {
                match self.dwell_start_t {
                    None => {
                        self.dwell_anchor = (fu, fv);
                        self.dwell_start_t = Some(t);
                    }
                    Some(start) => {
                        let dist = (fu - self.dwell_anchor.0).hypot(fv - self.dwell_anchor.1);
                        if dist <= cfg.lock_enter_radius {
                            if (t - start) * 1000.0 >= cfg.lock_enter_time_ms as f64 {
                                self.locked = true;
                                self.lock_uv = (fu, fv);
                            }
                        } else {
                            self.dwell_anchor = (fu, fv);
                            self.dwell_start_t = Some(t);
                        }
                    }
                }
                if self.locked { self.lock_uv } else { (fu, fv) }
            }
        } else {
            self.locked = false;
            (fu, fv)
        };

        let m = edge_margin.clamp(0.0, 0.2);
        let out_u = out_u.clamp(m, 1.0 - m);
        let out_v = out_v.clamp(m, 1.0 - m);
        self.last_out_uv = (out_u, out_v);

        StabilizedGaze {
            u: out_u,
            v: out_v,
            blink_frozen: false,
            fixation_locked: self.locked,
            button_frozen: false,
        }
    }
}

pub const CALIB_POINTS: [(&str, &str, f32, f32); 5] = [
    ("center", "正中 Center", 0.50, 0.50),
    ("left", "左侧 Left", 0.37, 0.50),
    ("right", "右侧 Right", 0.63, 0.50),
    ("up", "上方 Up", 0.50, 0.39),
    ("down", "下方 Down", 0.50, 0.61),
];

pub const MENU_CALIB_POINTS: [(&str, &str, f32, f32); 5] = [
    ("center", "菜单中心 Center", 0.50, 0.50),
    ("left", "菜单左侧 Left", 0.26, 0.50),
    ("right", "菜单右侧 Right", 0.74, 0.50),
    ("up", "菜单上方 Up", 0.50, 0.28),
    ("down", "菜单下方 Down", 0.50, 0.72),
];

/// Physical radius (meters) of the hexagonal calibration ring at `z = -1.50 m`
/// (`186 / 256 * 0.62 m ~= 0.4505 m`, ~16.7 deg eccentricity).
pub const HEX_ORBIT_RADIUS_M: f32 = 186.0 / 256.0 * 0.62;
pub const HEX_QUAD_SIZE_M: f32 = 1.24;
pub const HEX_CALIB_DEPTH_M: f32 = 1.50;
pub const HEX_NOMINAL_SCALE_X: f32 = 0.488;

/// Computes exact `(u, v)` targets for the 7-point hexagonal VR calibration
/// (Center + 6 clockwise vertices starting at 12 o'clock) matching the exact 3D
/// geometry of the `1.24 m x 1.24 m` VR Quad at `z = -1.50 m`.
pub fn hex_calib_points_uv(half_tan_x: f32) -> [(f32, f32); 7] {
    let htx = half_tan_x.max(0.2);
    let r_uv = (HEX_ORBIT_RADIUS_M / HEX_CALIB_DEPTH_M) * (HEX_NOMINAL_SCALE_X / htx);
    let mut pts = [(0.50f32, 0.50f32); 7];
    for k in 0..6 {
        let ang = (k as f32) * (PI / 3.0); // 0, 60, 120, 180, 240, 300 deg clockwise from 12 o'clock
        pts[k + 1] = (0.50 + r_uv * ang.sin(), 0.50 - r_uv * ang.cos());
    }
    pts
}

#[derive(Debug, Clone, Copy)]
pub enum OrbitalVisualPhase {
    /// Centered text "注视圆点，直至消失" fading in, holding, and fading out.
    Intro { alpha: f32 },
    /// Straight luminous beam rising from Center to 12 o'clock (0..1).
    CenterToTop { t: f32 },
    /// Clockwise rainbow arc sweeping from hex vertex `from_hex` (0..5) to `from_hex + 1` (0..1).
    ArcTransit { from_hex: usize, t: f32 },
    /// Active fixation orb at point `step_idx` (0 = center, 1..=6 = hex vertex 0..5).
    /// `appear` in 0..1 during settle; `shrink` in 0..1 during capture (orb shrinks to vanish).
    Point {
        step_idx: usize,
        appear: f32,
        capturing: bool,
        shrink: f32,
    },
}

#[derive(Debug, Clone)]
pub struct SolvedCalibration {
    pub zero_x: f32,
    pub zero_y: f32,
    pub scale_left: f32,
    pub scale_right: f32,
    pub scale_up: f32,
    pub scale_down: f32,
    pub invert_x: bool,
    pub invert_y: bool,
}

fn median(values: &mut [f32]) -> f32 {
    values.sort_by(|a, b| a.total_cmp(b));
    let n = values.len();
    if n == 0 {
        return 0.0;
    }
    if n % 2 == 1 {
        values[n / 2]
    } else {
        0.5 * (values[n / 2 - 1] + values[n / 2])
    }
}

/// Least-squares asymmetric calibration solver supporting any multi-point layout
/// where `points[0]` is Center `(0.50, 0.50)` and `points[1..]` are outer targets
/// (works identically for 5-point cross Menu calibration and 7-point hexagonal VR calibration).
pub fn solve_calibration_points(
    samples: &[(f32, f32)],
    points_uv: &[(f32, f32)],
) -> Result<SolvedCalibration, String> {
    if samples.len() < 5 || samples.len() != points_uv.len() {
        return Err("Calibration point count mismatch".to_string());
    }
    let (cx, cy) = samples[0];

    let mut corr_x = 0.0f32;
    let mut corr_y = 0.0f32;
    let mut min_x = cx;
    let mut max_x = cx;
    let mut min_y = cy;
    let mut max_y = cy;
    for (&(sx, sy), &(u, v)) in samples.iter().zip(points_uv.iter()).skip(1) {
        min_x = min_x.min(sx);
        max_x = max_x.max(sx);
        min_y = min_y.min(sy);
        max_y = max_y.max(sy);
        corr_x += (u - 0.5) * (sx - cx);
        corr_y += (v - 0.5) * (sy - cy);
    }

    if (max_x - min_x).abs() < 0.03 {
        return Err(format!("Horizontal eye span too small ({:.4})", max_x - min_x));
    }
    if (max_y - min_y).abs() < 0.03 {
        return Err(format!("Vertical eye span too small ({:.4})", max_y - min_y));
    }

    let invert_x = corr_x < 0.0;
    let invert_y = corr_y < 0.0;
    let sign_x = if invert_x { -1.0 } else { 1.0 };
    let sign_y = if invert_y { -1.0 } else { 1.0 };

    let mut num_l = 0.0f32;
    let mut den_l = 0.0f32;
    let mut num_r = 0.0f32;
    let mut den_r = 0.0f32;
    let mut num_u = 0.0f32;
    let mut den_u = 0.0f32;
    let mut num_d = 0.0f32;
    let mut den_d = 0.0f32;

    for (&(sx, sy), &(u, v)) in samples.iter().zip(points_uv.iter()).skip(1) {
        let du = u - 0.5;
        let dv = v - 0.5;
        let dx = (sx - cx) * sign_x;
        let dy = (sy - cy) * sign_y;
        if du > 0.02 && dx > 0.005 {
            num_r += du * dx;
            den_r += dx * dx;
        } else if du < -0.02 && dx < -0.005 {
            num_l += (-du) * (-dx);
            den_l += dx * dx;
        }
        if dv < -0.02 && dy < -0.005 {
            num_u += (-dv) * (-dy);
            den_u += dy * dy;
        } else if dv > 0.02 && dy > 0.005 {
            num_d += dv * dy;
            den_d += dy * dy;
        }
    }

    let fallback_x = 0.488f32;
    let fallback_y = 0.355f32;
    let scale_left = if den_l > 1e-6 { num_l / den_l } else { fallback_x };
    let scale_right = if den_r > 1e-6 { num_r / den_r } else { fallback_x };
    let scale_up = if den_u > 1e-6 { num_u / den_u } else { fallback_y };
    let scale_down = if den_d > 1e-6 { num_d / den_d } else { fallback_y };

    Ok(SolvedCalibration {
        zero_x: (cx * 100000.0).round() / 100000.0,
        zero_y: (cy * 100000.0).round() / 100000.0,
        scale_left: (scale_left.clamp(0.15, 3.5) * 10000.0).round() / 10000.0,
        scale_right: (scale_right.clamp(0.15, 3.5) * 10000.0).round() / 10000.0,
        scale_up: (scale_up.clamp(0.15, 3.5) * 10000.0).round() / 10000.0,
        scale_down: (scale_down.clamp(0.15, 3.5) * 10000.0).round() / 10000.0,
        invert_x,
        invert_y,
    })
}

pub fn solve_five_point_calibration_with_points(
    samples: &[(f32, f32); 5],
    points: &[(&str, &str, f32, f32); 5],
) -> Result<SolvedCalibration, String> {
    let pts: Vec<(f32, f32)> = points.iter().map(|p| (p.2, p.3)).collect();
    solve_calibration_points(samples, &pts)
}

#[cfg(test)]
pub fn solve_five_point_calibration(samples: &[(f32, f32); 5]) -> Result<SolvedCalibration, String> {
    solve_five_point_calibration_with_points(samples, &CALIB_POINTS)
}

pub struct FivePointCalibrator {
    pub active: bool,
    pub menu_mode: bool,
    pub orbital_vr_mode: bool,
    pub awaiting_confirm: bool,
    pub step_idx: usize,
    intro_start_t: f64,
    in_intro: bool,
    transit_start_t: f64,
    in_transit: bool,
    step_start_t: f64,
    capture_beeped: bool,
    buf_x: Vec<f32>,
    buf_y: Vec<f32>,
    results: Vec<(f32, f32)>,
    orbital_htx: f32,
}

impl Default for FivePointCalibrator {
    fn default() -> Self {
        Self::new()
    }
}

pub enum CalibStepOutcome {
    Running {
        u: f32,
        v: f32,
        keepalive_px: i32,
        beep_hz: Option<(u32, u32)>,
        prompt: Option<String>,
    },
    Completed(SolvedCalibration),
    Failed(String),
}

impl FivePointCalibrator {
    const MENU_SETTLE_SEC: f64 = 1.35;
    const MENU_CAPTURE_SEC: f64 = 0.70;

    // PICO-inspired orbital rhythm (smooth, unhurried, ~12s total)
    const ORBITAL_INTRO_SEC: f64 = 1.85;
    const ORBITAL_TRANSIT_SEC: f64 = 0.42;
    const ORBITAL_SETTLE_SEC: f64 = 0.50;
    const ORBITAL_CAPTURE_SEC: f64 = 0.65;

    pub fn new() -> Self {
        Self {
            active: false,
            menu_mode: false,
            orbital_vr_mode: false,
            awaiting_confirm: false,
            step_idx: 0,
            intro_start_t: 0.0,
            in_intro: false,
            transit_start_t: 0.0,
            in_transit: false,
            step_start_t: 0.0,
            capture_beeped: false,
            buf_x: Vec::with_capacity(128),
            buf_y: Vec::with_capacity(128),
            results: Vec::with_capacity(7),
            orbital_htx: 1.303,
        }
    }

    fn active_points(&self) -> &'static [(&'static str, &'static str, f32, f32); 5] {
        if self.menu_mode {
            &MENU_CALIB_POINTS
        } else {
            &CALIB_POINTS
        }
    }

    pub fn start(
        &mut self,
        now: f64,
        menu_mode: bool,
        require_confirm: bool,
        orbital_vr_mode: bool,
    ) -> String {
        self.active = true;
        self.menu_mode = menu_mode;
        self.orbital_vr_mode = !menu_mode && orbital_vr_mode;
        self.awaiting_confirm = menu_mode && require_confirm;
        self.step_idx = 0;
        self.in_intro = self.orbital_vr_mode;
        self.intro_start_t = now;
        self.in_transit = false;
        self.transit_start_t = now;
        self.step_start_t = if self.in_intro {
            now + Self::ORBITAL_INTRO_SEC
        } else {
            now
        };
        self.capture_beeped = false;
        self.buf_x.clear();
        self.buf_y.clear();
        self.results.clear();

        let first = self.active_points()[0].1;
        if self.awaiting_confirm {
            "[MENU CALIB] 首次菜单校准说明已弹出，请按 [空格/回车/校准键] 或在桌面弹窗确认开始"
                .to_string()
        } else if self.orbital_vr_mode {
            "[CALIB] 注视圆点，直至消失（中心 + 六边形 6 顶点轨道校准）".to_string()
        } else if menu_mode {
            format!("[MENU CALIB 1/5] 请盯住 DCS 菜单白色圆点 -> {first}")
        } else {
            format!("[CALIB 1/5] 请盯住 1.5m VR 校准靶点 -> {first}")
        }
    }

    pub fn confirm_menu_start(&mut self, now: f64) -> String {
        self.awaiting_confirm = false;
        self.step_idx = 0;
        self.step_start_t = now;
        self.capture_beeped = false;
        self.buf_x.clear();
        self.buf_y.clear();
        self.results.clear();
        let first = self.active_points()[0].1;
        format!("[MENU CALIB 1/5] 已确认，请盯住 DCS 菜单白色圆点 -> {first}")
    }

    pub fn cancel(&mut self) {
        self.active = false;
        self.awaiting_confirm = false;
        self.in_intro = false;
        self.in_transit = false;
    }

    pub fn current_label(&self) -> String {
        if !self.active {
            return String::new();
        }
        if self.awaiting_confirm {
            return "菜单校准 · 等待确认开始".to_string();
        }
        if self.orbital_vr_mode {
            if self.in_intro {
                return "座舱校准 · 注视圆点直至消失".to_string();
            }
            let pos_name = match self.step_idx {
                0 => "中心",
                1 => "12 点位",
                2 => "2 点位",
                3 => "4 点位",
                4 => "6 点位",
                5 => "8 点位",
                6 => "10 点位",
                _ => "完成",
            };
            return format!("座舱轨道校准 {}/7 · {pos_name}", (self.step_idx + 1).min(7));
        }
        let pts = self.active_points();
        if self.step_idx >= pts.len() {
            return String::new();
        }
        format!(
            "{} {}/5 · 盯住 {}",
            if self.menu_mode { "菜单校准" } else { "校准" },
            self.step_idx + 1,
            pts[self.step_idx].1
        )
    }

    /// Computes the current PICO-style orbital visual phase for 60 Hz VR rendering.
    pub fn orbital_visual_phase(&self, now: f64) -> OrbitalVisualPhase {
        if self.in_intro {
            let e = (now - self.intro_start_t).max(0.0);
            let alpha = if e < 0.25 {
                (e / 0.25) as f32
            } else if e < Self::ORBITAL_INTRO_SEC - 0.35 {
                1.0
            } else {
                ((Self::ORBITAL_INTRO_SEC - e) / 0.35).clamp(0.0, 1.0) as f32
            };
            return OrbitalVisualPhase::Intro { alpha };
        }
        if self.in_transit {
            let t = ((now - self.transit_start_t) / Self::ORBITAL_TRANSIT_SEC).clamp(0.0, 1.0)
                as f32;
            if self.step_idx == 1 {
                return OrbitalVisualPhase::CenterToTop { t };
            }
            return OrbitalVisualPhase::ArcTransit {
                from_hex: self.step_idx.saturating_sub(2),
                t,
            };
        }
        let elapsed = (now - self.step_start_t).max(0.0);
        if elapsed < Self::ORBITAL_SETTLE_SEC {
            OrbitalVisualPhase::Point {
                step_idx: self.step_idx,
                appear: (elapsed / Self::ORBITAL_SETTLE_SEC).clamp(0.0, 1.0) as f32,
                capturing: false,
                shrink: 0.0,
            }
        } else {
            let shrink = ((elapsed - Self::ORBITAL_SETTLE_SEC) / Self::ORBITAL_CAPTURE_SEC)
                .clamp(0.0, 1.0) as f32;
            OrbitalVisualPhase::Point {
                step_idx: self.step_idx,
                appear: 1.0,
                capturing: true,
                shrink,
            }
        }
    }

    pub fn update_orbital(&mut self, now: f64, sample: &EyeSample, cfg: &AppConfig) -> CalibStepOutcome {
        if sample.half_tan_x > 0.2 && sample.half_tan_x.is_finite() {
            self.orbital_htx = sample.half_tan_x;
        }
        if self.in_intro {
            if now - self.intro_start_t >= Self::ORBITAL_INTRO_SEC {
                self.in_intro = false;
                self.step_idx = 0;
                self.step_start_t = now;
                self.capture_beeped = false;
                self.buf_x.clear();
                self.buf_y.clear();
            }
            return CalibStepOutcome::Running {
                u: 0.5,
                v: 0.5,
                keepalive_px: 0,
                beep_hz: None,
                prompt: None,
            };
        }

        if self.in_transit {
            if now - self.transit_start_t >= Self::ORBITAL_TRANSIT_SEC {
                self.in_transit = false;
                self.step_start_t = now;
                self.capture_beeped = false;
                self.buf_x.clear();
                self.buf_y.clear();
            }
            return CalibStepOutcome::Running {
                u: 0.5,
                v: 0.5,
                keepalive_px: 0,
                beep_hz: None,
                prompt: None,
            };
        }

        let elapsed = now - self.step_start_t;
        let mut beep_hz = None;

        if elapsed >= Self::ORBITAL_SETTLE_SEC {
            if !self.capture_beeped {
                self.capture_beeped = true;
                beep_hz = Some((880 + (self.step_idx as u32) * 55, 38));
            }
            if sample.blink_max < cfg.blink_close_threshold {
                self.buf_x.push(sample.raw_x);
                self.buf_y.push(sample.raw_y);
            }
        }

        if elapsed >= Self::ORBITAL_SETTLE_SEC + Self::ORBITAL_CAPTURE_SEC {
            if self.buf_x.len() < 5 {
                self.step_start_t = now - Self::ORBITAL_SETTLE_SEC;
                self.buf_x.clear();
                self.buf_y.clear();
                return CalibStepOutcome::Running {
                    u: 0.5,
                    v: 0.5,
                    keepalive_px: 0,
                    beep_hz,
                    prompt: None,
                };
            }
            let mx = median(&mut self.buf_x);
            let my = median(&mut self.buf_y);
            self.results.push((mx, my));
            self.step_idx += 1;
            self.buf_x.clear();
            self.buf_y.clear();

            if self.step_idx >= 7 {
                self.active = false;
                let pts_uv = hex_calib_points_uv(self.orbital_htx);
                return match solve_calibration_points(&self.results, &pts_uv) {
                    Ok(solved) => CalibStepOutcome::Completed(solved),
                    Err(e) => CalibStepOutcome::Failed(e),
                };
            }

            // Smooth orbital transition to the next point
            self.in_transit = true;
            self.transit_start_t = now;
            return CalibStepOutcome::Running {
                u: 0.5,
                v: 0.5,
                keepalive_px: 0,
                beep_hz: Some((1120, 42)),
                prompt: None,
            };
        }

        CalibStepOutcome::Running {
            u: 0.5,
            v: 0.5,
            keepalive_px: 0,
            beep_hz,
            prompt: None,
        }
    }

    pub fn update_xy(
        &mut self,
        now: f64,
        sample_x: f32,
        sample_y: f32,
        blink_max: f32,
        cfg: &AppConfig,
    ) -> CalibStepOutcome {
        let pts = *self.active_points();
        let (_, _, u, v) = pts[self.step_idx];
        if self.awaiting_confirm {
            return CalibStepOutcome::Running {
                u: 0.50,
                v: 0.50,
                keepalive_px: 0,
                beep_hz: None,
                prompt: None,
            };
        }
        let elapsed = now - self.step_start_t;
        let keepalive_px = if ((elapsed / 0.35) as i32) % 2 == 1 { 1 } else { 0 };
        let mut beep_hz = None;

        if elapsed >= Self::MENU_SETTLE_SEC {
            if !self.capture_beeped {
                self.capture_beeped = true;
                beep_hz = Some((980, 45));
            }
            if blink_max < cfg.blink_close_threshold {
                self.buf_x.push(sample_x);
                self.buf_y.push(sample_y);
            }
        }

        if elapsed >= Self::MENU_SETTLE_SEC + Self::MENU_CAPTURE_SEC {
            if self.buf_x.len() < 5 {
                self.step_start_t = now - Self::MENU_SETTLE_SEC;
                self.buf_x.clear();
                self.buf_y.clear();
                return CalibStepOutcome::Running {
                    u,
                    v,
                    keepalive_px,
                    beep_hz,
                    prompt: None,
                };
            }
            let mx = median(&mut self.buf_x);
            let my = median(&mut self.buf_y);
            self.results.push((mx, my));
            self.step_idx += 1;

            if self.step_idx >= pts.len() {
                self.active = false;
                let arr: [(f32, f32); 5] = [
                    self.results[0],
                    self.results[1],
                    self.results[2],
                    self.results[3],
                    self.results[4],
                ];
                return match solve_five_point_calibration_with_points(&arr, &pts) {
                    Ok(solved) => CalibStepOutcome::Completed(solved),
                    Err(e) => CalibStepOutcome::Failed(e),
                };
            }

            self.step_start_t = now;
            self.capture_beeped = false;
            self.buf_x.clear();
            self.buf_y.clear();
            let (_, next_label, nu, nv) = pts[self.step_idx];
            return CalibStepOutcome::Running {
                u: nu,
                v: nv,
                keepalive_px: 0,
                beep_hz: Some((660, 85)),
                prompt: Some(format!(
                    "[{} {}/5] 请盯住{} -> {next_label}",
                    if self.menu_mode { "MENU CALIB" } else { "CALIB" },
                    self.step_idx + 1,
                    if self.menu_mode { "白色圆点" } else { "校准靶点" }
                )),
            };
        }

        CalibStepOutcome::Running {
            u,
            v,
            keepalive_px,
            beep_hz,
            prompt: None,
        }
    }

    pub fn update(&mut self, now: f64, sample: &EyeSample, cfg: &AppConfig) -> CalibStepOutcome {
        if self.orbital_vr_mode {
            self.update_orbital(now, sample, cfg)
        } else {
            self.update_xy(now, sample.raw_x, sample.raw_y, sample.blink_max, cfg)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_point_calibration_exact() {
        let samples = [
            (0.02, -0.01),
            (-0.24, -0.01),
            (0.28, -0.01),
            (0.02, -0.23),
            (0.02, 0.21),
        ];
        let solved = solve_five_point_calibration(&samples).unwrap();
        assert!((solved.zero_x - 0.02).abs() < 1e-4);
        assert!((solved.scale_left - 0.5).abs() < 1e-3);
        assert!((solved.scale_right - 0.5).abs() < 1e-3);
        assert!((solved.scale_up - 0.5).abs() < 1e-3);
        assert!((solved.scale_down - 0.5).abs() < 1e-3);
    }

    #[test]
    fn seven_point_hexagonal_calibration_exact() {
        let htx = 1.303f32;
        let pts = hex_calib_points_uv(htx);
        let (zx, zy) = (-0.015f32, 0.012f32);
        let (sl, sr, su, sd) = (0.49f32, 0.51f32, 0.36f32, 0.34f32);
        let samples: Vec<(f32, f32)> = pts
            .iter()
            .map(|&(u, v)| {
                let du = u - 0.5;
                let dv = v - 0.5;
                let rx = zx + du / if du >= 0.0 { sr } else { sl };
                let ry = zy + dv / if dv >= 0.0 { sd } else { su };
                (rx, ry)
            })
            .collect();
        let solved = solve_calibration_points(&samples, &pts).unwrap();
        assert!((solved.zero_x - zx).abs() < 1e-4);
        assert!((solved.zero_y - zy).abs() < 1e-4);
        assert!((solved.scale_left - sl).abs() < 1e-3);
        assert!((solved.scale_right - sr).abs() < 1e-3);
        assert!((solved.scale_up - su).abs() < 1e-3);
        assert!((solved.scale_down - sd).abs() < 1e-3);
        assert!(!solved.invert_x && !solved.invert_y);
    }
}
