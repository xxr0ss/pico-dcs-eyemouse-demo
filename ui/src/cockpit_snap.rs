use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub type Vec3 = [f64; 3];

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm(v: Vec3) -> Option<Vec3> {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !len.is_finite() || len < 1e-6 {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}

#[derive(Debug, Clone)]
pub struct CockpitSeat {
    pub seat_index: i32,
    pub origin: Vec3,
    pub eye_point: Vec3,
    pub lower: Vec3,
    pub upper: Vec3,
}

#[derive(Debug, Clone)]
pub struct CockpitControl {
    pub name: String,
    pub hint: String,
    pub position: Vec3,
}

#[derive(Debug, Clone)]
pub struct CockpitModel {
    pub aircraft: String,
    pub unit_type: String,
    pub seats: Vec<CockpitSeat>,
    pub controls: Vec<CockpitControl>,
}

#[derive(Debug, Clone)]
pub struct CockpitPosePacket {
    pub state: String,
    pub paired: bool,
    pub aircraft: String,
    pub seat: i32,
    pub own_pos: Vec3,
    pub own_att: Vec3,
    pub cam_pos: Vec3,
    pub cam_fwd: Vec3,
    pub cam_up: Vec3,
    pub received_at: Instant,
}

#[derive(Debug, Clone)]
pub struct ProjectedControl {
    pub name: String,
    pub hint: String,
    pub tx: f32,
    pub ty: f32,
    pub ray: Vec3,
}

#[derive(Debug, Clone, Default)]
pub struct SnapResult {
    pub snapped: bool,
    pub control_hint: String,
    pub snap_tx: f32,
    pub snap_ty: f32,
    pub angle_deg: f32,
    pub aircraft: String,
    pub state: String,
    pub candidates: usize,
    pub paired: bool,
}

#[derive(Deserialize)]
struct RawControlsFile {
    format: Option<String>,
    aircraft: Option<String>,
    unit_type: Option<String>,
    seats: Option<Vec<RawSeat>>,
    controls: Option<Vec<RawControl>>,
}

#[derive(Deserialize)]
struct RawSeat {
    seat: Option<i32>,
    cockpit_local_point: Option<[f64; 3]>,
    eye_point: Option<[f64; 3]>,
    head_limits: Option<RawLimits>,
}

#[derive(Deserialize)]
struct RawLimits {
    x: Option<[f64; 2]>,
    y: Option<[f64; 2]>,
    z: Option<[f64; 2]>,
}

#[derive(Deserialize)]
struct RawControl {
    name: Option<String>,
    hint: Option<String>,
    position: Option<[f64; 3]>,
}

fn normalize_key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

pub fn default_catalog_dirs(project_root: &Path, custom_dir: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if !custom_dir.trim().is_empty() {
        let p = PathBuf::from(custom_dir.trim());
        if p.is_dir() {
            dirs.push(p);
        }
    }
    let local = project_root.join("cockpits");
    if local.is_dir() {
        dirs.push(local);
    }
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        for sub in ["DcsEyes\\cockpits", "DcsEyes\\cockpits-defaults"] {
            let p = PathBuf::from(&local_app_data).join(sub);
            if p.is_dir() {
                dirs.push(p);
            }
        }
    }
    dirs
}

fn load_model(path: &Path) -> Option<CockpitModel> {
    let text = fs::read_to_string(path).ok()?;
    let raw: RawControlsFile = serde_json::from_str(&text).ok()?;
    if raw.format.as_deref() != Some("dcs-cockpit-controls/1") {
        return None;
    }
    let stem = path.file_stem()?.to_string_lossy().to_string();
    let aircraft = raw.aircraft.unwrap_or_else(|| stem.clone());
    let unit_type = raw.unit_type.unwrap_or_else(|| aircraft.clone());

    let mut seats = Vec::new();
    for (i, s) in raw.seats.unwrap_or_default().into_iter().enumerate() {
        let origin = s.cockpit_local_point?;
        let eye_point = s.eye_point?;
        let lim = s.head_limits;
        let lx = lim.as_ref().and_then(|l| l.x).unwrap_or([-0.35, 0.55]);
        let ly = lim.as_ref().and_then(|l| l.y).unwrap_or([-0.35, 0.35]);
        let lz = lim.as_ref().and_then(|l| l.z).unwrap_or([-0.35, 0.35]);
        let seat_num = s.seat.unwrap_or((i + 1) as i32);
        seats.push(CockpitSeat {
            seat_index: (seat_num - 1).max(0),
            origin,
            eye_point,
            lower: [lx[0], ly[0], lz[0]],
            upper: [lx[1], ly[1], lz[1]],
        });
    }
    if seats.is_empty() {
        return None;
    }

    let mut controls = Vec::new();
    for c in raw.controls.unwrap_or_default() {
        let Some(pos) = c.position else { continue };
        if !pos.iter().all(|v| v.is_finite()) {
            continue;
        }
        let name = c.name.unwrap_or_default();
        let hint = c
            .hint
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| name.clone());
        controls.push(CockpitControl {
            name,
            hint,
            position: pos,
        });
    }
    if controls.is_empty() {
        return None;
    }

    Some(CockpitModel {
        aircraft,
        unit_type,
        seats,
        controls,
    })
}

pub struct CockpitCatalog {
    models: HashMap<String, CockpitModel>,
    pub loaded_aircraft: Vec<String>,
}

impl CockpitCatalog {
    pub fn load(dirs: &[PathBuf]) -> Self {
        let mut models = HashMap::new();
        let mut loaded = Vec::new();
        for dir in dirs {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
                .collect();
            paths.sort();
            for path in paths {
                let Some(model) = load_model(&path) else {
                    continue;
                };
                if !loaded.contains(&model.unit_type) {
                    loaded.push(model.unit_type.clone());
                }
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                for key in [&model.unit_type, &model.aircraft, &stem] {
                    let norm = normalize_key(key);
                    if !norm.is_empty() {
                        models.entry(norm).or_insert_with(|| model.clone());
                    }
                }
            }
        }
        loaded.sort();
        Self {
            models,
            loaded_aircraft: loaded,
        }
    }

    pub fn find(&self, aircraft_name: &str) -> Option<&CockpitModel> {
        let norm = normalize_key(aircraft_name);
        if norm.is_empty() {
            return None;
        }
        if let Some(m) = self.models.get(&norm) {
            return Some(m);
        }
        for (k, m) in &self.models {
            if norm.starts_with(k.as_str()) || k.starts_with(norm.as_str()) {
                return Some(m);
            }
        }
        None
    }
}

pub fn parse_cockpit_packet(data: &[u8]) -> Option<CockpitPosePacket> {
    let text = std::str::from_utf8(data).ok()?.trim();
    let parts: Vec<&str> = text.split('\t').collect();
    if parts.len() < 3 || parts[0] != "PXC1" {
        return None;
    }
    let state = parts[1].to_string();
    let now = Instant::now();
    if state != "COCKPIT" {
        return Some(CockpitPosePacket {
            state,
            paired: false,
            aircraft: String::new(),
            seat: -1,
            own_pos: [0.0; 3],
            own_att: [0.0; 3],
            cam_pos: [0.0; 3],
            cam_fwd: [1.0, 0.0, 0.0],
            cam_up: [0.0, 1.0, 0.0],
            received_at: now,
        });
    }
    if parts.len() < 24 {
        return None;
    }
    let paired = parts[3] == "1";
    let aircraft = parts[4].to_string();
    let seat: i32 = parts[5].parse().ok()?;
    let mut n = [0.0f64; 18];
    for i in 0..18 {
        let v: f64 = parts[6 + i].parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        n[i] = v;
    }
    Some(CockpitPosePacket {
        state,
        paired,
        aircraft,
        seat,
        own_pos: [n[0], n[1], n[2]],
        own_att: [n[3], n[4], n[5]],
        cam_pos: [n[6], n[7], n[8]],
        cam_fwd: [n[9], n[10], n[11]],
        cam_up: [n[12], n[13], n[14]],
        received_at: now,
    })
}

fn aircraft_basis(att: Vec3) -> (Vec3, Vec3, Vec3) {
    let (h, p, b) = (att[0], att[1], att[2]);
    let (ch, sh) = (h.cos(), h.sin());
    let (cp, sp) = (p.cos(), p.sin());
    let (cb, sb) = (b.cos(), b.sin());
    let fwd = [ch * cp, sp, sh * cp];
    let up = [-ch * sp * cb - sh * sb, cp * cb, -sh * sp * cb + ch * sb];
    let right = [ch * sp * sb - sh * cb, -cp * sb, sh * sp * sb + ch * cb];
    (fwd, up, right)
}

fn in_basis(v: Vec3, fwd: Vec3, up: Vec3, right: Vec3) -> Vec3 {
    [dot(v, fwd), dot(v, up), dot(v, right)]
}

fn project_controls(pkt: &CockpitPosePacket, model: &CockpitModel) -> Option<Vec<ProjectedControl>> {
    let seat = if pkt.seat == -1 && model.seats.len() == 1 {
        model.seats.first()?
    } else {
        model
            .seats
            .iter()
            .find(|s| s.seat_index == pkt.seat)
            .or_else(|| model.seats.first())?
    };

    let (ac_fwd, ac_up, ac_right) = aircraft_basis(pkt.own_att);
    let cam_in_ac = in_basis(sub(pkt.cam_pos, pkt.own_pos), ac_fwd, ac_up, ac_right);
    let eye = sub(cam_in_ac, seat.origin);
    let offset = sub(eye, seat.eye_point);
    const ALLOW: f64 = 0.30;
    for a in 0..3 {
        if offset[a] < seat.lower[a] - ALLOW || offset[a] > seat.upper[a] + ALLOW {
            return None;
        }
    }

    let f = norm(in_basis(pkt.cam_fwd, ac_fwd, ac_up, ac_right))?;
    let u_raw = in_basis(pkt.cam_up, ac_fwd, ac_up, ac_right);
    let r = norm(cross(f, u_raw))?;
    let u = cross(r, f);

    let mut out = Vec::with_capacity(model.controls.len());
    for ctrl in &model.controls {
        let rel = sub(ctrl.position, eye);
        let fwd = dot(rel, f);
        if fwd <= 0.08 || fwd > 3.5 {
            continue;
        }
        let right = dot(rel, r);
        let up = dot(rel, u);
        let tx = (right / fwd) as f32;
        let ty = (up / fwd) as f32;
        if tx.abs() > 2.2 || ty.abs() > 1.8 {
            continue;
        }
        let Some(ray) = norm([right, up, -fwd]) else {
            continue;
        };
        out.push(ProjectedControl {
            name: ctrl.name.clone(),
            hint: ctrl.hint.clone(),
            tx,
            ty,
            ray,
        });
    }
    Some(out)
}

pub struct CockpitSnapper {
    pub catalog: CockpitCatalog,
    sock: Option<UdpSocket>,
    latest_packet: Option<CockpitPosePacket>,
    locked_control: Option<String>,
}

impl CockpitSnapper {
    pub fn new(catalog: CockpitCatalog, port: u16) -> Self {
        let sock = UdpSocket::bind(("127.0.0.1", port)).ok();
        if let Some(s) = &sock {
            let _ = s.set_nonblocking(true);
        }
        Self {
            catalog,
            sock,
            latest_packet: None,
            locked_control: None,
        }
    }

    pub fn poll_udp(&mut self) {
        let Some(sock) = &self.sock else { return };
        let mut buf = [0u8; 4096];
        let mut latest_len = None;
        loop {
            match sock.recv(&mut buf) {
                Ok(n) if n > 0 => latest_len = Some(n),
                _ => break,
            }
        }
        if let Some(n) = latest_len {
            if let Some(pkt) = parse_cockpit_packet(&buf[..n]) {
                if pkt.state != "COCKPIT" {
                    self.locked_control = None;
                }
                self.latest_packet = Some(pkt);
            }
        }
    }

    /// Returns true when DCS is confirmed to be in the Main Menu or Pause Menu
    /// (never misclassifies active multiplayer no-export cockpits).
    pub fn is_menu_active(&self, hook_installed: bool) -> bool {
        match &self.latest_packet {
            Some(pkt) => match pkt.state.as_str() {
                "MENU" | "PAUSED" => true,
                "COCKPIT" | "COCKPIT_NOEXPORT" => pkt.received_at.elapsed().as_secs_f32() > 1.2,
                _ => false,
            },
            // If hook is installed and no simulation frame has arrived yet, DCS is on the Main Menu.
            None => hook_installed,
        }
    }

    pub fn evaluate(
        &mut self,
        gaze_tx: f32,
        gaze_ty: f32,
        enabled: bool,
        enter_deg: f32,
        exit_deg: f32,
    ) -> SnapResult {
        let Some(pkt) = &self.latest_packet else {
            self.locked_control = None;
            return SnapResult {
                state: "IDLE".to_string(),
                ..Default::default()
            };
        };
        if pkt.received_at.elapsed().as_secs_f32() > 0.35 {
            self.locked_control = None;
            return SnapResult {
                state: "IDLE".to_string(),
                ..Default::default()
            };
        }
        if pkt.state != "COCKPIT" {
            self.locked_control = None;
            return SnapResult {
                state: pkt.state.clone(),
                ..Default::default()
            };
        }

        let Some(model) = self.catalog.find(&pkt.aircraft) else {
            self.locked_control = None;
            return SnapResult {
                aircraft: pkt.aircraft.clone(),
                state: "NO_MAP".to_string(),
                paired: pkt.paired,
                ..Default::default()
            };
        };

        let Some(projected) = project_controls(pkt, model) else {
            self.locked_control = None;
            return SnapResult {
                aircraft: pkt.aircraft.clone(),
                state: "EXT_VIEW".to_string(),
                paired: pkt.paired,
                ..Default::default()
            };
        };

        let candidates = projected.len();
        if !enabled || projected.is_empty() {
            self.locked_control = None;
            return SnapResult {
                aircraft: pkt.aircraft.clone(),
                state: if enabled { "READY" } else { "OFF" }.to_string(),
                candidates,
                paired: pkt.paired,
                ..Default::default()
            };
        }

        let Some(eye_ray) = norm([gaze_tx as f64, gaze_ty as f64, -1.0]) else {
            return SnapResult {
                aircraft: pkt.aircraft.clone(),
                state: "READY".to_string(),
                candidates,
                paired: pkt.paired,
                ..Default::default()
            };
        };

        let mut best_idx: Option<usize> = None;
        let mut best_deg = 180.0f32;
        let mut locked_idx: Option<usize> = None;
        let mut locked_deg = 180.0f32;

        for (i, ctrl) in projected.iter().enumerate() {
            let cos_a = dot(eye_ray, ctrl.ray).clamp(-1.0, 1.0);
            let deg = cos_a.acos().to_degrees() as f32;
            if deg < best_deg {
                best_deg = deg;
                best_idx = Some(i);
            }
            if self.locked_control.as_deref() == Some(ctrl.name.as_str()) {
                locked_idx = Some(i);
                locked_deg = deg;
            }
        }

        let chosen = if let Some(li) = locked_idx.filter(|_| locked_deg <= enter_deg.max(exit_deg)) {
            if let Some(bi) = best_idx {
                if bi != li && best_deg <= enter_deg && (best_deg + 0.55) < locked_deg {
                    Some((bi, best_deg))
                } else {
                    Some((li, locked_deg))
                }
            } else {
                Some((li, locked_deg))
            }
        } else if let Some(bi) = best_idx.filter(|_| best_deg <= enter_deg) {
            Some((bi, best_deg))
        } else {
            None
        };

        let Some((idx, deg)) = chosen else {
            self.locked_control = None;
            return SnapResult {
                aircraft: pkt.aircraft.clone(),
                state: "READY".to_string(),
                candidates,
                paired: pkt.paired,
                ..Default::default()
            };
        };

        let ctrl = &projected[idx];
        self.locked_control = Some(ctrl.name.clone());
        SnapResult {
            snapped: true,
            control_hint: ctrl.hint.clone(),
            snap_tx: ctrl.tx,
            snap_ty: ctrl.ty,
            angle_deg: deg,
            aircraft: pkt.aircraft.clone(),
            state: "SNAP".to_string(),
            candidates,
            paired: pkt.paired,
        }
    }
}
