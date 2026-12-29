"""Unit tests for PICO UDP decoder and 4-stage gaze stabilization pipeline."""

from __future__ import annotations

import struct
import unittest

from pico_dcs_gaze.config import AppConfig
from pico_dcs_gaze.gaze_filter import GazeStabilizer, solve_five_point_calibration
from pico_dcs_gaze.layer_udp import LAYER_PACKET_FMT, LAYER_PACKET_SIZE, decode_layer_packet
from pico_dcs_gaze.pico_openxr import HmdFovInfo, _XrQuaternionf, gaze_quat_to_tangent_norm
from pico_dcs_gaze.pico_udp import (
    IDX_EYE_BLINK_L,
    IDX_EYE_BLINK_R,
    IDX_EYE_LOOK_DOWN_L,
    IDX_EYE_LOOK_DOWN_R,
    IDX_EYE_LOOK_IN_L,
    IDX_EYE_LOOK_IN_R,
    IDX_EYE_LOOK_OUT_L,
    IDX_EYE_LOOK_OUT_R,
    IDX_EYE_LOOK_UP_L,
    IDX_EYE_LOOK_UP_R,
    EyeSample,
    decode_pico_packet,
)


def make_pico_packet(values: dict[int, float], ts: int = 123456789) -> bytes:
    header = bytes([0x00, 0x33, 0x02, 0x01, 0x00, 0x01, 0x01, 0x00])
    header += struct.pack("<QQ", ts, ts)
    bs = [0.0] * 72
    for idx, val in values.items():
        bs[idx] = val
    body = struct.pack("<72f", *bs)
    padding = bytes(912 - len(header) - len(body))
    return header + body + padding


class TestPicoDcsGaze(unittest.TestCase):
    def test_decode_directions_and_blink(self) -> None:
        pkt = make_pico_packet({
            IDX_EYE_LOOK_IN_L: 0.6,
            IDX_EYE_LOOK_OUT_R: 0.6,
            IDX_EYE_LOOK_IN_R: 0.1,
            IDX_EYE_LOOK_OUT_L: 0.1,
            IDX_EYE_LOOK_DOWN_L: 0.4,
            IDX_EYE_LOOK_DOWN_R: 0.4,
            IDX_EYE_LOOK_UP_L: 0.1,
            IDX_EYE_LOOK_UP_R: 0.1,
            IDX_EYE_BLINK_L: 0.2,
            IDX_EYE_BLINK_R: 0.7,
        })
        self.assertEqual(len(pkt), 912)
        s = decode_pico_packet(pkt, blendshape_offset=24, now_s=1.0)
        self.assertIsNotNone(s)
        assert s is not None
        self.assertAlmostEqual(s.raw_x, 0.5, places=5)   # right (+0.6 - 0.1)
        self.assertAlmostEqual(s.raw_y, 0.3, places=5)   # down  (+0.4 - 0.1)
        self.assertAlmostEqual(s.blink_max, 0.7, places=5)

    def test_blink_freeze_pre_blink_lookback(self) -> None:
        cfg = AppConfig(
            scale_left=0.5,
            scale_right=0.5,
            scale_up=0.5,
            scale_down=0.5,
            blink_close_threshold=0.42,
            blink_open_threshold=0.25,
            blink_lookback_ms=45.0,
            blink_post_hold_ms=80.0,
            lock_enter_radius=0.0,  # Disable magnetic lock to isolate blink test
        )
        stab = GazeStabilizer(cfg)

        # Steady gaze at center (0.5, 0.5) for 200ms at 90Hz
        t = 0.0
        for _ in range(18):
            s = EyeSample(t, 0, 0.0, 0.0, 0.05, 0.05, 0, 0, 0, 0)
            out = stab.update(s)
            t += 1.0 / 90.0
        self.assertAlmostEqual(out.v, 0.5, delta=0.005)

        # Simulate pre-blink downward eyelid spike for 2 frames (~22ms) right before blink crosses threshold
        for _ in range(2):
            s = EyeSample(t, 0, 0.0, 0.8, 0.30, 0.30, 0, 0, 0, 0.8)
            stab.update(s)
            t += 1.0 / 90.0

        # Blink closes! Lookback should snap back to ~45ms ago (clean center ~0.5, NOT jumped down!)
        s_blink = EyeSample(t, 0, 0.0, 0.9, 0.85, 0.85, 0, 0, 0, 0.9)
        out_blink = stab.update(s_blink)
        self.assertTrue(out_blink.blink_frozen)
        self.assertAlmostEqual(out_blink.v, 0.5, delta=0.015)

        # Eye reopens; should still hold for blink_post_hold_ms (80ms)
        t += 0.02
        out_reopen = stab.update(EyeSample(t, 0, 0.0, 0.5, 0.1, 0.1, 0, 0, 0, 0.5))
        self.assertTrue(out_reopen.blink_frozen)
        self.assertAlmostEqual(out_reopen.v, out_blink.v, delta=1e-6)

        # After hold window expires, tracking resumes
        t += 0.10
        out_resumed = stab.update(EyeSample(t, 0, 0.0, 0.0, 0.05, 0.05, 0, 0, 0, 0))
        self.assertFalse(out_resumed.blink_frozen)

    def test_magnetic_fixation_lock_and_breakout(self) -> None:
        cfg = AppConfig(
            scale_left=0.5,
            scale_right=0.5,
            scale_up=0.5,
            scale_down=0.5,
            lock_enter_radius=0.015,
            lock_enter_time_ms=100.0,
            lock_exit_radius=0.030,
        )
        stab = GazeStabilizer(cfg)

        # Dwell near center with tiny micro-jitter for 200ms -> should enter magnetic lock
        t = 0.0
        for i in range(20):
            jitter = 0.005 if (i % 2 == 0) else -0.005
            out = stab.update(EyeSample(t, 0, jitter, -jitter, 0.05, 0.05, 0, 0, 0, 0))
            t += 1.0 / 90.0
        self.assertTrue(out.fixation_locked)
        locked_u, locked_v = out.u, out.v

        # Micro-tremor inside lock stays frozen at exact pixel
        out_jitter = stab.update(EyeSample(t, 0, 0.01, -0.01, 0.05, 0.05, 0, 0, 0, 0))
        self.assertTrue(out_jitter.fixation_locked)
        self.assertEqual((out_jitter.u, out_jitter.v), (locked_u, locked_v))

        # Saccade far right -> breaks magnetic lock rapidly (~33ms)
        for _ in range(3):
            t += 1.0 / 90.0
            out_saccade = stab.update(EyeSample(t, 0, 0.6, 0.0, 0.05, 0.05, 0, 0.6, 0, 0))
        self.assertFalse(out_saccade.fixation_locked)
        self.assertGreater(out_saccade.u, 0.65)

        # Dwelling on the new switch for >120ms re-engages magnetic lock at the new target
        for _ in range(15):
            t += 1.0 / 90.0
            out_relock = stab.update(EyeSample(t, 0, 0.6, 0.0, 0.05, 0.05, 0, 0.6, 0, 0))
        self.assertTrue(out_relock.fixation_locked)
        self.assertGreater(out_relock.u, 0.78)

    def test_five_point_asymmetric_calibration(self) -> None:
        targets = {
            "center": (0.50, 0.50),
            "left": (0.25, 0.50),
            "right": (0.75, 0.50),
            "up": (0.50, 0.28),
            "down": (0.50, 0.72),
        }
        # Simulate asymmetric PICO eye blendshapes (e.g. looking down produces bigger weight than up)
        samples = {
            "center": (0.04, 0.10),
            "left": (-0.16, 0.10),   # delta = 0.20 -> scale_left = 0.25/0.20 = 1.25
            "right": (0.29, 0.10),   # delta = 0.25 -> scale_right = 0.25/0.25 = 1.00
            "up": (0.04, -0.01),     # delta = 0.11 -> scale_up = 0.22/0.11 = 2.00
            "down": (0.04, 0.32),    # delta = 0.22 -> scale_down = 0.22/0.22 = 1.00
        }
        solved = solve_five_point_calibration(samples, targets)
        self.assertAlmostEqual(float(solved["zero_x"]), 0.04, places=4)
        self.assertAlmostEqual(float(solved["zero_y"]), 0.10, places=4)
        self.assertAlmostEqual(float(solved["scale_left"]), 1.25, places=3)
        self.assertAlmostEqual(float(solved["scale_right"]), 1.00, places=3)
        self.assertAlmostEqual(float(solved["scale_up"]), 2.00, places=3)
        self.assertAlmostEqual(float(solved["scale_down"]), 1.00, places=3)
        self.assertFalse(bool(solved["invert_x"]))
        self.assertFalse(bool(solved["invert_y"]))

        cfg = AppConfig(**solved)
        stab = GazeStabilizer(cfg)
        for key, (raw_x, raw_y) in samples.items():
            u, v = stab.map_raw_to_uv(raw_x, raw_y)
            tu, tv = targets[key]
            self.assertAlmostEqual(u, tu, places=3)
            self.assertAlmostEqual(v, tv, places=3)

    def test_openxr_3d_gaze_tangent_projection(self) -> None:
        import math
        fov = HmdFovInfo(
            tan_left=-math.tan(math.radians(52.5)),
            tan_right=math.tan(math.radians(52.5)),
            tan_up=math.tan(math.radians(43.11)),
            tan_down=-math.tan(math.radians(43.11)),
        )
        # Straight ahead -> (0, 0)
        rx, ry, yaw, pitch = gaze_quat_to_tangent_norm(_XrQuaternionf(0, 0, 0, 1), fov)
        self.assertAlmostEqual(rx, 0.0, places=5)
        self.assertAlmostEqual(ry, 0.0, places=5)
        self.assertAlmostEqual(yaw, 0.0, places=4)
        self.assertAlmostEqual(pitch, 0.0, places=4)

        # Look 20 deg RIGHT (CW around +Y => qy = -sin(10°), qw = cos(10°))
        a = math.radians(-20.0) / 2.0
        rx, ry, yaw, pitch = gaze_quat_to_tangent_norm(_XrQuaternionf(0, math.sin(a), 0, math.cos(a)), fov)
        self.assertAlmostEqual(yaw, 20.0, places=3)
        self.assertAlmostEqual(rx, math.tan(math.radians(20.0)) / math.tan(math.radians(52.5)), places=4)

        # Look 15 deg UP (CCW around +X => qx = +sin(7.5°), qw = cos(7.5°)) -> screen +Y is down, so ry < 0
        b = math.radians(15.0) / 2.0
        rx, ry, yaw, pitch = gaze_quat_to_tangent_norm(_XrQuaternionf(math.sin(b), 0, 0, math.cos(b)), fov)
        self.assertAlmostEqual(pitch, 15.0, places=3)
        self.assertAlmostEqual(ry, -math.tan(math.radians(15.0)) / math.tan(math.radians(43.11)), places=4)

    def test_layer_udp_packet_decode(self) -> None:
        import math
        self.assertEqual(LAYER_PACKET_SIZE, 76)
        fov_l = math.radians(-52.5)
        fov_r = math.radians(52.5)
        fov_u = math.radians(43.11)
        fov_d = math.radians(-43.11)
        tx = math.tan(math.radians(20.0))
        ty = math.tan(math.radians(10.0))
        pkt = struct.pack(
            LAYER_PACKET_FMT,
            b"PXEY", 1, 0x3, 42, 999999,
            tx, ty, 20.0, 10.0, 0.95,
            fov_l, fov_r, fov_u, fov_d,
            fov_l, math.radians(42.5), fov_u, fov_d,
        )
        sample, meta = decode_layer_packet(pkt, now_s=2.0)
        self.assertIsNotNone(sample)
        assert sample is not None
        self.assertTrue(meta["valid"])
        self.assertEqual(meta["source"], "FB_3D")
        self.assertAlmostEqual(sample.raw_x, tx / math.tan(fov_r), places=4)
        self.assertAlmostEqual(sample.raw_y, -ty / math.tan(fov_u), places=4)
        self.assertEqual(sample.blink_max, 0.0)


    def test_cockpit_3d_snapping_and_hysteresis(self) -> None:
        import math
        from pathlib import Path
        from pico_dcs_gaze.cockpit_snap import (
            CockpitCatalog,
            CockpitControl,
            CockpitModel,
            CockpitSeat,
            CockpitSnapper,
            parse_cockpit_packet,
            project_controls_to_view,
        )

        # Synthetic aircraft at world (1000, 3000, 5000), heading=0, pitch=0, bank=0
        # Seat origin=(4.62, 0.67, 0.0), eye_point=(0.06, 0.12, 0.0) -> camera at (1004.68, 3000.79, 5000.0)
        payload = (
            "PXC1\tCOCKPIT\t10\t1\tJF-17\t0\t"
            "1000\t3000\t5000\t0\t0\t0\t"
            "1004.68\t3000.79\t5000\t"
            "1\t0\t0\t0\t1\t0\t0\t0\t1"
        ).encode("utf-8")
        pkt = parse_cockpit_packet(payload, now_s=10.0)
        self.assertIsNotNone(pkt)
        assert pkt is not None
        self.assertTrue(pkt.paired)
        self.assertEqual(pkt.aircraft, "JF-17")

        # Put a switch 1.0m directly ahead of eye: cockpit pos = (0.06 + 1.0, 0.12, 0.0)
        # Put a second switch 10 deg to the right: z = tan(10°) * 1.0
        model = CockpitModel(
            aircraft="JF-17",
            unit_type="JF-17",
            seats=[CockpitSeat(0, (4.62, 0.67, 0.0), (0.06, 0.12, 0.0), (-0.3, -0.3, -0.3), (0.5, 0.3, 0.3))],
            controls=[
                CockpitControl("SW_CENTER", "Master Arm", (1.06, 0.12, 0.0)),
                CockpitControl("SW_RIGHT", "UFCP ENT", (1.06, 0.12, math.tan(math.radians(10.0)))),
            ],
            source_path=Path("synthetic.json"),
        )
        proj = project_controls_to_view(pkt, model)
        self.assertIsNotNone(proj)
        assert proj is not None
        self.assertEqual(len(proj), 2)
        self.assertAlmostEqual(proj[0].tx, 0.0, places=5)
        self.assertAlmostEqual(proj[0].ty, 0.0, places=5)
        self.assertAlmostEqual(proj[1].tx, math.tan(math.radians(10.0)), places=4)

        cat = CockpitCatalog([])
        cat._models["jf17"] = model
        snapper = CockpitSnapper(cat, enter_deg=2.2, exit_deg=3.2)
        snapper._latest_packet = pkt

        # Looking 1.5° off center -> snaps to Master Arm
        res1 = snapper.evaluate(math.tan(math.radians(1.5)), 0.0, enabled=True, now_s=10.05)
        self.assertTrue(res1.snapped)
        self.assertEqual(res1.control_name, "SW_CENTER")
        self.assertAlmostEqual(res1.snap_tx, 0.0, places=5)

        # Drift to 2.8° (between enter 2.2° and exit 3.2°) -> hysteresis keeps lock!
        res2 = snapper.evaluate(math.tan(math.radians(2.8)), 0.0, enabled=True, now_s=10.06)
        self.assertTrue(res2.snapped)
        self.assertEqual(res2.control_name, "SW_CENTER")

        # Drift to 4.0° (> exit 3.2°) -> releases cleanly
        res3 = snapper.evaluate(math.tan(math.radians(4.0)), 0.0, enabled=True, now_s=10.07)
        self.assertFalse(res3.snapped)


if __name__ == "__main__":
    unittest.main()
