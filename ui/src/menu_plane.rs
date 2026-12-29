//! 6DoF 3D flat-plane ray-plane intersection for DCS World VR Menus (Main Menu & Pause Menu).
//!
//! Why DCS Menus need a different projection from the Cockpit:
//! - In the Cockpit, DCS's VR cursor center (0.5, 0.5) follows the headset (`VIEW` space).
//! - In the Main Menu / Pause Menu, DCS anchors the flat UI canvas in `LOCAL` world space.
//!   If we only project eye angles in `VIEW` space, turning your head toward a corner brings
//!   the eyes back to 0 deg relative to the head and snaps the cursor back to menu center;
//!   if we only compensate rotation without head translation, leaning sideways or forward
//!   introduces parallax drift.
//!
//! Solution (Full 6DoF Ray-Plane Intersection):
//!   1. Anchor `menu_heading` (horizontal yaw) and `anchor_pos` (3D head position in LOCAL)
//!      when entering the menu, pressing `Num5` (DCS VR recenter), or recentering.
//!   2. Rotate the calibrated `VIEW`-space 3D eye ray by `head_quat` into `LOCAL` space,
//!      and transform both ray direction and head offset `dp = head_pos - anchor_pos` into
//!      the gravity-aligned menu frame (`R`, `U`, `F`).
//!   3. Intersect the 6DoF ray `O + t * dir` with the vertical menu plane `F = D` (`menu_distance_m`):
//!        `t = (D - of) / mf`, `menu_tx = (ox + t * mx) / D`, `menu_ty = -(oy + t * my) / D`.
//!      This is 100% invariant to BOTH head rotation (yaw/pitch/roll) AND 3D body translation
//!      (left/right/up/down/forward/back), with zero `atan2` barrel distortion at the edges.

use crate::config::AppConfig;

#[derive(Debug, Clone, Copy)]
pub struct MenuProjection {
    pub u: f32,
    pub v: f32,
    /// Normalized flat-plane coordinates (+right, +down) for 5-point menu calibration
    pub menu_tx: f32,
    pub menu_ty: f32,
}

#[derive(Default)]
pub struct MenuPlaneTracker {
    heading_rad: Option<f32>,
    anchor_pos: Option<[f32; 3]>,
}

/// Rotates 3D vector `v` by unit quaternion `q = [x, y, z, w]`.
pub fn rotate_vec_by_quat(q: [f32; 4], v: [f32; 3]) -> Option<[f32; 3]> {
    let [qx, qy, qz, qw] = q;
    let len2 = qx * qx + qy * qy + qz * qz + qw * qw;
    if !len2.is_finite() || len2 < 0.01 {
        return None;
    }
    let inv = 2.0 / len2;
    let tx = (qy * v[2] - qz * v[1]) * inv;
    let ty = (qz * v[0] - qx * v[2]) * inv;
    let tz = (qx * v[1] - qy * v[0]) * inv;
    Some([
        v[0] + qw * tx + (qy * tz - qz * ty),
        v[1] + qw * ty + (qz * tx - qx * tz),
        v[2] + qw * tz + (qx * ty - qy * tx),
    ])
}

/// Extracts horizontal heading (+rightward from -Z) of the headset forward direction in LOCAL space.
pub fn horizontal_heading_from_quat(head_quat: [f32; 4]) -> Option<f32> {
    let fwd = rotate_vec_by_quat(head_quat, [0.0, 0.0, -1.0])?;
    let horiz = fwd[0].hypot(fwd[2]);
    if !horiz.is_finite() || horiz < 0.15 {
        return None;
    }
    Some(fwd[0].atan2(-fwd[2]))
}

impl MenuPlaneTracker {
    pub fn reset_heading(&mut self) {
        self.heading_rad = None;
        self.anchor_pos = None;
    }

    #[cfg(test)]
    pub fn recenter(&mut self, head_quat: [f32; 4], head_pos: Option<[f32; 3]>) -> bool {
        if let Some(h) = horizontal_heading_from_quat(head_quat) {
            self.heading_rad = Some(h);
            self.anchor_pos = head_pos;
            true
        } else {
            false
        }
    }

    /// Computes exact 6DoF ray-plane intersection coordinates `(menu_tx, menu_ty)` (+right, +down)
    /// on the anchored vertical flat menu plane, then maps to DCS client UV `(u, v)`.
    pub fn project(
        &mut self,
        gaze_tx_view: f32,
        gaze_ty_view: f32,
        head_quat: [f32; 4],
        head_pos: Option<[f32; 3]>,
        cfg: &AppConfig,
    ) -> Option<MenuProjection> {
        let heading = match self.heading_rad {
            Some(h) => h,
            None => {
                let h = horizontal_heading_from_quat(head_quat)?;
                self.heading_rad = Some(h);
                self.anchor_pos = head_pos;
                h
            }
        };
        if self.anchor_pos.is_none() && head_pos.is_some() {
            self.anchor_pos = head_pos;
        }

        // 1. Unit gaze ray in VIEW space (+X right, +Y up, -Z forward)
        let norm = (gaze_tx_view * gaze_tx_view + gaze_ty_view * gaze_ty_view + 1.0).sqrt();
        if !norm.is_finite() || norm < 1e-4 {
            return None;
        }
        let dir_view = [gaze_tx_view / norm, gaze_ty_view / norm, -1.0 / norm];

        // 2. Transform gaze direction into LOCAL world space using live head orientation
        let dir_local = rotate_vec_by_quat(head_quat, dir_view)?;

        // 3. Project onto gravity-upright vertical menu plane anchored at `heading`:
        //    Menu Forward F = ( sin(h), 0, -cos(h))
        //    Menu Right   R = ( cos(h), 0,  sin(h))
        //    Menu Up      U = ( 0,      1,  0     )
        let (s, c) = heading.sin_cos();
        let mx = c * dir_local[0] + s * dir_local[2];
        let my = dir_local[1];
        let mf = s * dir_local[0] - c * dir_local[2];

        // Must be looking generally toward the menu plane (within ~75 deg cone)
        if !mf.is_finite() || mf < 0.25 {
            return None;
        }

        // 4. Full 6DoF ray-plane intersection with F = D when position tracking is available
        let (menu_tx, menu_ty) = if cfg.menu_distance_m >= 0.4 {
            if let (Some(ap), Some(hp)) = (self.anchor_pos, head_pos) {
                let d = cfg.menu_distance_m;
                let dp = [hp[0] - ap[0], hp[1] - ap[1], hp[2] - ap[2]];
                let ox = c * dp[0] + s * dp[2];
                let oy = dp[1];
                let of = (s * dp[0] - c * dp[2]).clamp(-1.5, d - 0.25);
                let t = (d - of) / mf;
                ((ox + t * mx) / d, -(oy + t * my) / d)
            } else {
                (mx / mf, -my / mf)
            }
        } else {
            (mx / mf, -my / mf)
        };

        // 5. Asymmetric 4-way linear mapping on the flat plane -> DCS client UV [0..1]
        let dx = menu_tx - cfg.menu_zero_x;
        let dy = menu_ty - cfg.menu_zero_y;
        let sx = if dx < 0.0 {
            cfg.menu_scale_left
        } else {
            cfg.menu_scale_right
        };
        let sy = if dy < 0.0 {
            cfg.menu_scale_up
        } else {
            cfg.menu_scale_down
        };

        let u = (0.5 + dx * sx).clamp(0.01, 0.99);
        let v = (0.5 + dy * sy).clamp(0.01, 0.99);
        Some(MenuProjection {
            u,
            v,
            menu_tx,
            menu_ty,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quat_from_yaw_pitch(yaw_right_deg: f32, pitch_up_deg: f32) -> [f32; 4] {
        let hy = (-yaw_right_deg.to_radians()) * 0.5;
        let hp = pitch_up_deg.to_radians() * 0.5;
        let (sy, cy) = hy.sin_cos();
        let (sp, cp) = hp.sin_cos();
        [cy * sp, sy * cp, -sy * sp, cy * cp]
    }

    #[test]
    fn menu_ray_plane_is_invariant_to_6dof_head_rotation_and_translation() {
        let mut cfg = AppConfig::default();
        cfg.menu_distance_m = 2.0;
        let mut tracker = MenuPlaneTracker::default();

        // Anchor menu facing straight ahead (0 deg) from origin (0, 0, 0)
        assert!(tracker.recenter([0.0, 0.0, 0.0, 1.0], Some([0.0, 0.0, 0.0])));

        // Physical 3D button sitting on the virtual menu screen at Z = -2.0 m:
        // X = +1.0 m (right), Y = -0.6 m (down), Z = -2.0 m
        let btn_world = [1.0f32, -0.6f32, -2.0f32];

        // Case 1: Head at origin, facing straight ahead, eyes look at button
        let eye_tx1 = btn_world[0] / -btn_world[2];
        let eye_ty1 = btn_world[1] / -btn_world[2];
        let p1 = tracker
            .project(eye_tx1, eye_ty1, [0.0, 0.0, 0.0, 1.0], Some([0.0, 0.0, 0.0]), &cfg)
            .unwrap();

        // Case 2: User leans +25 cm RIGHT, +15 cm UP, +30 cm FORWARD (Z = -0.30)
        //         AND simultaneously turns head +20 deg RIGHT and tilts -12 deg DOWN!
        let head_pos2 = [0.25f32, 0.15f32, -0.30f32];
        let q_head2 = quat_from_yaw_pitch(20.0, -12.0);
        let q_inv2 = [-q_head2[0], -q_head2[1], -q_head2[2], q_head2[3]];

        // True 3D ray from new eye position to exact same button in LOCAL space
        let to_btn = [
            btn_world[0] - head_pos2[0],
            btn_world[1] - head_pos2[1],
            btn_world[2] - head_pos2[2],
        ];
        let n = (to_btn[0] * to_btn[0] + to_btn[1] * to_btn[1] + to_btn[2] * to_btn[2]).sqrt();
        let world_dir = [to_btn[0] / n, to_btn[1] / n, to_btn[2] / n];
        let eye_in_view = rotate_vec_by_quat(q_inv2, world_dir).unwrap();
        let eye_tx2 = eye_in_view[0] / -eye_in_view[2];
        let eye_ty2 = eye_in_view[1] / -eye_in_view[2];

        let p2 = tracker
            .project(eye_tx2, eye_ty2, q_head2, Some(head_pos2), &cfg)
            .unwrap();

        // Full 6DoF ray-plane intersection MUST keep cursor nailed to the exact same UV!
        assert!((p1.menu_tx - p2.menu_tx).abs() < 1e-4, "tx drift: {} vs {}", p1.menu_tx, p2.menu_tx);
        assert!((p1.menu_ty - p2.menu_ty).abs() < 1e-4, "ty drift: {} vs {}", p1.menu_ty, p2.menu_ty);
        assert!((p1.u - p2.u).abs() < 1e-4, "u drift: {} vs {}", p1.u, p2.u);
        assert!((p1.v - p2.v).abs() < 1e-4, "v drift: {} vs {}", p1.v, p2.v);
        assert!(p1.u > 0.75 && p1.v > 0.70, "should reach bottom-right: ({}, {})", p1.u, p1.v);
    }
}
