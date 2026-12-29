//! 3D flat-plane ray-plane intersection for DCS World VR Menus (Main Menu & Pause Menu).
//!
//! Why DCS Menus need a different projection from the Cockpit:
//! - In the Cockpit, DCS's VR cursor center (0.5, 0.5) follows the headset (`VIEW` space).
//! - In the Main Menu / Pause Menu, DCS anchors the flat UI canvas in `LOCAL` world space.
//!   If we only project eye angles in `VIEW` space, turning your head toward a corner brings
//!   the eyes back to 0 deg relative to the head and snaps the cursor back to menu center!
//!
//! Solution:
//!   1. Rotate the calibrated `VIEW`-space 3D eye ray by `head_in_local` into `LOCAL` space.
//!   2. Project onto a gravity-aligned vertical flat plane anchored at `menu_heading` using
//!      exact perspective ray-plane tangents (`mx / mf`, `my / mf`) — zero `atan2` edge barrel
//!      distortion, and 100% invariant to head yaw/pitch turns while fixating a menu button!

use crate::config::AppConfig;

#[derive(Debug, Clone, Copy)]
pub struct MenuProjection {
    pub u: f32,
    pub v: f32,
    /// Tangent-space coordinates on the flat menu plane (+right, +down) for 5-point menu calib
    pub menu_tx: f32,
    pub menu_ty: f32,
}

#[derive(Default)]
pub struct MenuPlaneTracker {
    heading_rad: Option<f32>,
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
    }

    /// Re-anchors the vertical menu plane to the user's current horizontal head facing.
    #[cfg(test)]
    pub fn recenter(&mut self, head_quat: [f32; 4]) -> bool {
        if let Some(h) = horizontal_heading_from_quat(head_quat) {
            self.heading_rad = Some(h);
            true
        } else {
            false
        }
    }

    /// Computes exact ray-plane intersection coordinates `(menu_tx, menu_ty)` (+right, +down)
    /// on the anchored vertical flat menu plane, then maps to DCS client UV `(u, v)`.
    pub fn project(
        &mut self,
        gaze_tx_view: f32,
        gaze_ty_view: f32,
        head_quat: [f32; 4],
        cfg: &AppConfig,
    ) -> Option<MenuProjection> {
        let heading = match self.heading_rad {
            Some(h) => h,
            None => {
                let h = horizontal_heading_from_quat(head_quat)?;
                self.heading_rad = Some(h);
                h
            }
        };

        // 1. Unit gaze ray in VIEW space (+X right, +Y up, -Z forward)
        let norm = (gaze_tx_view * gaze_tx_view + gaze_ty_view * gaze_ty_view + 1.0).sqrt();
        if !norm.is_finite() || norm < 1e-4 {
            return None;
        }
        let dir_view = [gaze_tx_view / norm, gaze_ty_view / norm, -1.0 / norm];

        // 2. Transform into LOCAL world space using live head orientation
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

        // Exact flat-plane perspective tangents (+right, +down)
        let menu_tx = mx / mf;
        let menu_ty = -my / mf;

        // 4. Asymmetric 4-way linear mapping on the flat plane -> DCS client UV [0..1]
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
        // Right-handed OpenXR: yaw right = negative rotation around +Y; pitch up = positive around +X
        let hy = (-yaw_right_deg.to_radians()) * 0.5;
        let hp = pitch_up_deg.to_radians() * 0.5;
        let (sy, cy) = hy.sin_cos();
        let (sp, cp) = hp.sin_cos();
        // q = q_yaw * q_pitch
        [cy * sp, sy * cp, -sy * sp, cy * cp]
    }

    #[test]
    fn menu_ray_plane_is_invariant_to_head_turn_and_pitch() {
        let cfg = AppConfig::default();
        let mut tracker = MenuPlaneTracker::default();

        // Anchor menu facing straight ahead (0 deg)
        assert!(tracker.recenter([0.0, 0.0, 0.0, 1.0]));

        // Fixate a button in the bottom-right corner of the menu:
        // World ray in LOCAL space = normalize(+0.50, -0.30, -1.0)
        let target_tx = 0.50f32;
        let target_ty = -0.30f32; // +Y up => -0.30 is down

        // Case 1: Head straight ahead (0, 0), eyes look at bottom-right corner
        let p1 = tracker
            .project(target_tx, target_ty, [0.0, 0.0, 0.0, 1.0], &cfg)
            .unwrap();

        // Case 2: User turns head +20 deg RIGHT and tilts -12 deg DOWN while staring at the EXACT same button!
        let q_head = quat_from_yaw_pitch(20.0, -12.0);
        // Compute what VIEW-space eye ray points at the exact same world direction:
        let q_inv = [-q_head[0], -q_head[1], -q_head[2], q_head[3]];
        let world_dir = {
            let n = (target_tx * target_tx + target_ty * target_ty + 1.0).sqrt();
            [target_tx / n, target_ty / n, -1.0 / n]
        };
        let eye_in_view = rotate_vec_by_quat(q_inv, world_dir).unwrap();
        let eye_tx = eye_in_view[0] / -eye_in_view[2];
        let eye_ty = eye_in_view[1] / -eye_in_view[2];

        let p2 = tracker.project(eye_tx, eye_ty, q_head, &cfg).unwrap();

        // Cursor UV MUST stay rock-solid locked to the exact same pixel (no snap-back toward center!)
        assert!((p1.menu_tx - p2.menu_tx).abs() < 1e-4, "tx drift: {} vs {}", p1.menu_tx, p2.menu_tx);
        assert!((p1.menu_ty - p2.menu_ty).abs() < 1e-4, "ty drift: {} vs {}", p1.menu_ty, p2.menu_ty);
        assert!((p1.u - p2.u).abs() < 1e-4, "u drift: {} vs {}", p1.u, p2.u);
        assert!((p1.v - p2.v).abs() < 1e-4, "v drift: {} vs {}", p1.v, p2.v);
        assert!(p1.u > 0.75 && p1.v > 0.70, "should reach bottom-right: ({}, {})", p1.u, p1.v);
    }
}
