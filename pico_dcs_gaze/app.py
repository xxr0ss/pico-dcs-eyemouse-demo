"""Main 90 Hz PICO DCS Gaze application."""

from __future__ import annotations

import argparse
import math
from pathlib import Path
import statistics
import sys
import time

from .cockpit_snap import CockpitCatalog, CockpitSnapper, SnapResult, default_catalog_dirs
from .config import AppConfig
from .dcs_cursor import (
    HotkeyTracker,
    WindowRect,
    beep_async,
    enable_per_monitor_dpi_awareness,
    get_cursor_pos,
    get_dcs_foreground_rect,
    get_primary_monitor_rect,
    is_mouse_button_held,
    move_cursor,
)
from .gaze_filter import GazeStabilizer, solve_five_point_calibration
from .layer_udp import LayerUdpReceiver
from .pico_openxr import OpenXrEyeReceiver
from .pico_udp import EyeSample, PicoUdpReceiver

CALIB_POINTS: list[tuple[str, str, float, float]] = [
    ("center", "正中 Center", 0.50, 0.50),
    ("left",   "左侧 Left  ", 0.37, 0.50),
    ("right",  "右侧 Right ", 0.63, 0.50),
    ("up",     "上方 Up    ", 0.50, 0.39),
    ("down",   "下方 Down  ", 0.50, 0.61),
]


class FivePointCalibrator:
    """Hands-free 10s in-VR calibration using DCS's own '+' VR crosshair as the target."""

    SETTLE_SEC = 1.35
    CAPTURE_SEC = 0.70

    def __init__(self, audio_enabled: bool = True) -> None:
        self.audio_enabled = audio_enabled
        self.active = False
        self._step_idx = 0
        self._step_start_t = 0.0
        self._capture_beeped = False
        self._buf_x: list[float] = []
        self._buf_y: list[float] = []
        self._results: dict[str, tuple[float, float]] = {}

    def start(self, now: float) -> None:
        self.active = True
        self._step_idx = 0
        self._step_start_t = now
        self._capture_beeped = False
        self._buf_x.clear()
        self._buf_y.clear()
        self._results.clear()
        beep_async(660, 100, self.audio_enabled)
        _, label, u, v = CALIB_POINTS[0]
        print(f"\n[CALIB 1/5] 请盯住 DCS 里的 '+' 准星 -> {label} ({u:.2f}, {v:.2f}) ...")

    def cancel(self) -> None:
        if self.active:
            self.active = False
            beep_async(380, 140, self.audio_enabled)
            print("\n[CALIB] Cancelled.")

    def update(
        self,
        now: float,
        sample: EyeSample,
        cfg: AppConfig,
    ) -> tuple[float, float, int, dict[str, float | bool] | None, str | None]:
        """Advance calibration.

        Returns (target_u, target_v, keepalive_px_offset, solved_params_or_None, error_msg_or_None).
        """
        key, label, u, v = CALIB_POINTS[self._step_idx]
        elapsed = now - self._step_start_t
        # Gentle 1px toggle every 0.35s keeps DCS from auto-hiding its VR '+' cursor
        keepalive = 1 if (int(elapsed / 0.35) % 2 == 1) else 0

        if elapsed >= self.SETTLE_SEC:
            if not self._capture_beeped:
                self._capture_beeped = True
                beep_async(980, 45, self.audio_enabled)
            if sample.blink_max < cfg.blink_close_threshold:
                self._buf_x.append(sample.raw_x)
                self._buf_y.append(sample.raw_y)

        if elapsed >= self.SETTLE_SEC + self.CAPTURE_SEC:
            if len(self._buf_x) < 5:
                # User blinked through the whole capture window -> extend cleanly by 0.5s
                self._step_start_t = now - self.SETTLE_SEC
                self._buf_x.clear()
                self._buf_y.clear()
                return u, v, keepalive, None, None

            med_x = float(statistics.median(self._buf_x))
            med_y = float(statistics.median(self._buf_y))
            self._results[key] = (med_x, med_y)
            print(f"            captured {key:6s}: raw=({med_x:+.4f}, {med_y:+.4f}) [{len(self._buf_x)} frames]")

            self._step_idx += 1
            if self._step_idx >= len(CALIB_POINTS):
                self.active = False
                targets = {k: (tu, tv) for k, _, tu, tv in CALIB_POINTS}
                try:
                    solved = solve_five_point_calibration(self._results, targets)
                    beep_async(1100, 80, self.audio_enabled)
                    time.sleep(0.09)
                    beep_async(1480, 120, self.audio_enabled)
                    return 0.5, 0.5, 0, solved, None
                except ValueError as exc:
                    beep_async(320, 220, self.audio_enabled)
                    return 0.5, 0.5, 0, None, str(exc)

            self._step_start_t = now
            self._capture_beeped = False
            self._buf_x.clear()
            self._buf_y.clear()
            beep_async(660, 85, self.audio_enabled)
            _, next_label, nu, nv = CALIB_POINTS[self._step_idx]
            print(f"[CALIB {self._step_idx + 1}/5] 请盯住 DCS 里的 '+' 准星 -> {next_label} ({nu:.2f}, {nv:.2f}) ...")
            return nu, nv, 0, None, None

        return u, v, keepalive, None, None


def print_banner(
    cfg: AppConfig,
    cfg_path: Path,
    desktop_test: bool,
    source_info: str,
    loaded_aircraft: list[str],
) -> None:
    mode_desc = "DESKTOP TEST (controls primary monitor)" if desktop_test else "DCS VR MODE (active when DCS.exe is focused)"
    snap_desc = (
        f"ON (enter={cfg.cockpit_snap_enter_deg:.1f}°, exit={cfg.cockpit_snap_exit_deg:.1f}°, "
        f"catalog={', '.join(loaded_aircraft) if loaded_aircraft else 'none'})"
        if cfg.cockpit_snap_enabled
        else "OFF"
    )
    print("=" * 80)
    print("  PICO DCS Gaze")
    print("=" * 80)
    print(f"  Mode       : {mode_desc}")
    print(f"  Eye Source : {source_info}")
    print(f"  3D Snap    : {snap_desc}")
    print(f"  Config     : {cfg_path}")
    print(
        f"  Calibration: zero=({cfg.zero_x:+.3f},{cfg.zero_y:+.3f})  "
        f"L={cfg.scale_left:.2f} R={cfg.scale_right:.2f} U={cfg.scale_up:.2f} D={cfg.scale_down:.2f}"
    )
    print(f"  Inject Mode: {cfg.injection_mode}  |  Lock Radius: enter={cfg.lock_enter_radius:.3f}, exit={cfg.lock_exit_radius:.3f}")
    print("-" * 80)
    print("  DCS-Safe In-VR Hotkeys (Ctrl+Shift+<Key>, zero conflict with DCS F-keys):")
    print("    Ctrl + Shift + C : 启动/取消 10秒五点自动校准 (跟着 DCS 的 '+' 准星看 5 个点即可!)")
    print("    Ctrl + Shift + R : 快速单点中心归零 (盯正中按一次)")
    print("    Ctrl + Shift + E : 暂停 / 恢复眼追光标")
    print("    Ctrl + Shift + L : 开关凝视磁吸稳像")
    print("    Ctrl + Shift + S : 开关 3D 座舱开关吸附")
    print("    Ctrl + Shift + M : 切换光标注入模式 (sendinput <-> setcursorpos)")
    print("    Ctrl + C         : 退出程序")
    print("=" * 80)


def run_app(
    cfg_path: Path,
    desktop_test: bool = False,
    dry_run: bool = False,
    auto_calibrate: bool = False,
    source_override: str | None = None,
) -> int:
    enable_per_monitor_dpi_awareness()
    cfg = AppConfig.load(cfg_path)
    source = (source_override or cfg.source).lower()
    stabilizer = GazeStabilizer(cfg)
    calibrator = FivePointCalibrator(audio_enabled=cfg.audio_feedback)
    hotkeys = HotkeyTracker()

    receiver: LayerUdpReceiver | OpenXrEyeReceiver | PicoUdpReceiver
    if source == "layer":
        receiver = LayerUdpReceiver(host="127.0.0.1", port=cfg.layer_port)
        try:
            receiver.open()
        except OSError as exc:
            print(f"[ERROR] Failed to bind Layer UDP port {cfg.layer_port}: {exc}")
            return 1
        source_info = f"OpenXR API Layer inside DCS.exe (127.0.0.1:{cfg.layer_port}, true 3D gaze + exact FOV)"
    elif source == "openxr":
        receiver = OpenXrEyeReceiver()
        try:
            receiver.open()
        except Exception as exc:
            print(f"[ERROR] Failed to open standalone OpenXR eye tracking: {exc}")
            print("        Ensure PICO Connect is using the native OpenXR runtime and no other VR app holds focus.")
            return 1
        source_info = f"OpenXR 3D Gaze ({receiver.system_name}, XR_EXT_eye_gaze_interaction)"
    else:
        receiver = PicoUdpReceiver(cfg.udp_host, cfg.udp_port, cfg.blendshape_offset)
        try:
            receiver.open()
        except OSError as exc:
            print(f"[ERROR] Failed to bind UDP port {cfg.udp_port}: {exc}")
            print("        Make sure no other tracking application is exclusively holding this UDP port.")
            return 1
        source_info = f"UDP {cfg.udp_host}:{cfg.udp_port} (offset +{cfg.blendshape_offset}B, legacy blendshapes)"

    project_root = Path(__file__).resolve().parent.parent
    catalog = CockpitCatalog(default_catalog_dirs(project_root, cfg.cockpit_catalog_dir))
    snapper = CockpitSnapper(
        catalog=catalog,
        port=cfg.cockpit_snap_port,
        enter_deg=cfg.cockpit_snap_enter_deg,
        exit_deg=cfg.cockpit_snap_exit_deg,
    )
    try:
        snapper.open()
    except OSError as exc:
        print(f"[WARN] 3D cockpit snap UDP port {cfg.cockpit_snap_port} unavailable: {exc}")

    print_banner(cfg, cfg_path, desktop_test, source_info, catalog.loaded_aircraft)
    if auto_calibrate:
        print("[INFO] --calibrate armed: calibration will start automatically once DCS (or Desktop) is focused!")

    paused = False
    pending_auto_calib = auto_calibrate
    saved_lock_enter = cfg.lock_enter_radius if cfg.lock_enter_radius > 0 else 0.006
    last_injected_px: tuple[int, int] | None = None
    last_final_uv = (0.5, 0.5)
    last_snap_res = SnapResult()
    mouse_owned = False
    mouse_last_active_t = 0.0
    mouse_last_pos = (0, 0)
    mouse_yield_gaze_uv = (0.5, 0.5)
    recenter_samples: list[tuple[float, float]] = []
    recenter_until = 0.0
    last_hud_t = 0.0

    try:
        while True:
            snapper.poll_udp()
            sample = receiver.read_latest()
            now = time.monotonic()

            # 1. Process DCS-safe global hotkeys
            for ev in hotkeys.poll():
                if ev == "toggle_pause":
                    if calibrator.active:
                        calibrator.cancel()
                    paused = not paused
                    last_injected_px = None
                    mouse_owned = False
                    beep_async(520 if paused else 880, 90, cfg.audio_feedback)
                    print(f"\n[HOTKEY] Eye cursor {'PAUSED' if paused else 'RESUMED'}")
                elif ev == "start_calibrate":
                    if calibrator.active:
                        calibrator.cancel()
                    else:
                        paused = False
                        pending_auto_calib = False
                        calibrator.start(now)
                elif ev == "recenter":
                    if calibrator.active:
                        calibrator.cancel()
                    recenter_samples.clear()
                    recenter_until = now + 0.25
                    beep_async(1040, 80, cfg.audio_feedback)
                    print("\n[HOTKEY] Quick recentering... look dead-center for 0.25s")
                elif ev == "toggle_lock":
                    if cfg.lock_enter_radius > 0:
                        saved_lock_enter = cfg.lock_enter_radius
                        cfg.lock_enter_radius = 0.0
                        state = "OFF"
                    else:
                        cfg.lock_enter_radius = saved_lock_enter
                        state = f"ON ({cfg.lock_enter_radius:.3f})"
                    cfg.save(cfg_path)
                    beep_async(700, 70, cfg.audio_feedback)
                    print(f"\n[HOTKEY] Magnetic Fixation Lock -> {state}")
                elif ev == "toggle_snap":
                    cfg.cockpit_snap_enabled = not cfg.cockpit_snap_enabled
                    cfg.save(cfg_path)
                    beep_async(900 if cfg.cockpit_snap_enabled else 460, 75, cfg.audio_feedback)
                    print(f"\n[HOTKEY] 3D Cockpit Switch Snapping -> {'ON' if cfg.cockpit_snap_enabled else 'OFF'}")
                elif ev == "toggle_inject_mode":
                    cfg.injection_mode = "setcursorpos" if cfg.injection_mode == "sendinput" else "sendinput"
                    cfg.save(cfg_path)
                    beep_async(780, 70, cfg.audio_feedback)
                    print(f"\n[HOTKEY] Cursor injection mode -> {cfg.injection_mode}")

            # 2. Quick single-point recenter
            if recenter_until > 0.0:
                if sample is not None and sample.blink_max < cfg.blink_close_threshold:
                    recenter_samples.append((sample.raw_x, sample.raw_y))
                if now >= recenter_until:
                    recenter_until = 0.0
                    if recenter_samples:
                        cfg.zero_x = round(float(statistics.median(x for x, _ in recenter_samples)), 5)
                        cfg.zero_y = round(float(statistics.median(y for _, y in recenter_samples)), 5)
                        cfg.save(cfg_path)
                        stabilizer.reset(0.5, 0.5)
                        beep_async(1320, 110, cfg.audio_feedback)
                        print(f"[CALIB] Center saved: zero=({cfg.zero_x:+.4f}, {cfg.zero_y:+.4f}) [{len(recenter_samples)} frames]")
                    else:
                        print("[CALIB] Quick recenter skipped (no valid non-blink samples).")

            if sample is None:
                if now - last_hud_t >= 1.0:
                    last_hud_t = now
                    if isinstance(receiver, LayerUdpReceiver):
                        print(
                            f"\r[WAIT] Listening for DCS OpenXR API Layer on 127.0.0.1:{cfg.layer_port} "
                            f"({receiver.current_hz:4.1f}Hz, {receiver.last_source_tag}) — launch DCS VR!   ",
                            end="",
                            flush=True,
                        )
                    else:
                        print(f"\r[WAIT] Waiting for eye tracking ({source})... (wear headset & connect PICO Connect)   ", end="", flush=True)
                continue

            # 3. Determine active target viewport
            target_rect: WindowRect | None
            if desktop_test or not cfg.only_when_dcs_focused:
                target_rect = get_dcs_foreground_rect() or get_primary_monitor_rect()
            else:
                target_rect = get_dcs_foreground_rect()

            # Auto-start 5-point calibration when armed & target viewport is active
            if pending_auto_calib and target_rect is not None and not calibrator.active:
                pending_auto_calib = False
                calibrator.start(now)

            # 4. If 5-point calibration is running, drive DCS's '+' crosshair to each target point
            if calibrator.active:
                if target_rect is None:
                    if now - last_hud_t >= 0.5:
                        last_hud_t = now
                        print("\r[CALIB_WAIT] Switch focus to DCS.exe window to run 5-point calibration...        ", end="", flush=True)
                    continue
                tu, tv, keepalive, solved, err = calibrator.update(now, sample, cfg)
                px = target_rect.left + int(round(tu * (target_rect.width - 1))) + keepalive
                py = target_rect.top + int(round(tv * (target_rect.height - 1)))
                if not dry_run:
                    move_cursor(px, py, mode=cfg.injection_mode)
                    last_injected_px = (px, py)
                if solved is not None:
                    cfg.zero_x = float(solved["zero_x"])
                    cfg.zero_y = float(solved["zero_y"])
                    cfg.scale_left = float(solved["scale_left"])
                    cfg.scale_right = float(solved["scale_right"])
                    cfg.scale_up = float(solved["scale_up"])
                    cfg.scale_down = float(solved["scale_down"])
                    cfg.invert_x = bool(solved["invert_x"])
                    cfg.invert_y = bool(solved["invert_y"])
                    cfg.save(cfg_path)
                    stabilizer.reset(0.5, 0.5)
                    print(
                        f"\n[CALIB DONE] Saved! zero=({cfg.zero_x:+.4f},{cfg.zero_y:+.4f}) "
                        f"L={cfg.scale_left:.2f} R={cfg.scale_right:.2f} U={cfg.scale_up:.2f} D={cfg.scale_down:.2f} "
                        f"inv=({cfg.invert_x},{cfg.invert_y})"
                    )
                elif err is not None:
                    print(f"\n[CALIB FAILED] {err}")
                continue

            # 5. Run 4-stage stabilization pipeline + optional 3D Cockpit Switch Snapping
            btn_held = cfg.freeze_on_mouse_buttons and is_mouse_button_held()
            stab = stabilizer.update(sample, external_freeze=btn_held)

            if stab.button_frozen:
                stab.u, stab.v = last_final_uv
                snap_res = last_snap_res
            elif stab.blink_frozen:
                if last_snap_res.snapped:
                    stab.u, stab.v = last_final_uv
                snap_res = last_snap_res
            else:
                snap_res = SnapResult()
                if isinstance(receiver, LayerUdpReceiver):
                    half_tx = receiver.last_half_tan_x
                    half_ty = receiver.last_half_tan_y
                    gaze_tx = (sample.raw_x - cfg.zero_x) * half_tx
                    gaze_ty = -(sample.raw_y - cfg.zero_y) * half_ty
                    snap_res = snapper.evaluate(gaze_tx, gaze_ty, enabled=cfg.cockpit_snap_enabled, now_s=now)
                    if snap_res.snapped:
                        snap_raw_x = (snap_res.snap_tx / half_tx) + cfg.zero_x
                        snap_raw_y = (-snap_res.snap_ty / half_ty) + cfg.zero_y
                        su, sv = stabilizer.map_raw_to_uv(snap_raw_x, snap_raw_y)
                        stab.u, stab.v = su, sv
            last_final_uv = (stab.u, stab.v)
            last_snap_res = snap_res

            # 6. Smart physical mouse coexistence (continuous activity tracking + saccade reclaim)
            if not paused and target_rect is not None:
                cur_pos = get_cursor_pos()
                if not mouse_owned:
                    if last_injected_px is not None:
                        if math.hypot(cur_pos[0] - last_injected_px[0], cur_pos[1] - last_injected_px[1]) >= cfg.physical_mouse_threshold_px:
                            mouse_owned = True
                            mouse_last_active_t = now
                            mouse_last_pos = cur_pos
                            mouse_yield_gaze_uv = (stab.u, stab.v)
                            last_injected_px = None
                else:
                    moved = math.hypot(cur_pos[0] - mouse_last_pos[0], cur_pos[1] - mouse_last_pos[1]) >= 2.0
                    if moved or btn_held:
                        mouse_last_active_t = now
                        mouse_last_pos = cur_pos
                        mouse_yield_gaze_uv = (stab.u, stab.v)
                    else:
                        idle_sec = now - mouse_last_active_t
                        gaze_shift = math.hypot(stab.u - mouse_yield_gaze_uv[0], stab.v - mouse_yield_gaze_uv[1])
                        can_saccade_reclaim = (
                            idle_sec >= cfg.physical_mouse_yield_sec
                            and gaze_shift >= cfg.mouse_reclaim_saccade_radius
                            and not stab.blink_frozen
                        )
                        force_reclaim = idle_sec >= cfg.physical_mouse_force_reclaim_sec and not stab.blink_frozen
                        if can_saccade_reclaim or force_reclaim:
                            mouse_owned = False
            else:
                mouse_owned = False

            # 7. Inject cursor into DCS / desktop viewport
            px, py = -1, -1
            status_tag = "RUN"
            if paused:
                status_tag = "PAUSED"
            elif target_rect is None:
                status_tag = "WAIT_DCS"
                last_injected_px = None
            elif mouse_owned:
                status_tag = "MOUSE_OWN"
            else:
                px = target_rect.left + int(round(stab.u * (target_rect.width - 1)))
                py = target_rect.top + int(round(stab.v * (target_rect.height - 1)))
                if stab.button_frozen:
                    status_tag = "BTN_HOLD"
                elif stab.blink_frozen:
                    status_tag = "BLINK_HOLD"
                elif snap_res.snapped:
                    status_tag = "SNAP_3D"
                elif stab.fixation_locked:
                    status_tag = "LOCKED"

                if not dry_run and not stab.button_frozen:
                    move_cursor(px, py, mode=cfg.injection_mode)
                    last_injected_px = (px, py)

            # 8. Compact live terminal HUD (~10 Hz)
            if now - last_hud_t >= 0.10:
                last_hud_t = now
                rect_info = f"{target_rect.label}({target_rect.width}x{target_rect.height})" if target_rect else "NoDCSFocus"
                if isinstance(receiver, LayerUdpReceiver):
                    gaze_txt = f"{receiver.last_source_tag:5s} ang=({receiver.last_yaw_deg:+5.1f}°,{receiver.last_pitch_deg:+5.1f}°)"
                elif isinstance(receiver, OpenXrEyeReceiver):
                    gaze_txt = f"ang=({receiver.last_yaw_deg:+5.1f}°,{receiver.last_pitch_deg:+5.1f}°)"
                else:
                    gaze_txt = f"raw=({sample.raw_x:+.3f},{sample.raw_y:+.3f})"
                snap_txt = f" | SNAP:{snap_res.control_hint[:20]}" if snap_res.snapped else ""
                print(
                    f"\r[{status_tag:11s}] {receiver.current_hz:5.1f}Hz | "
                    f"{gaze_txt} blk={sample.blink_max:.1f} | "
                    f"uv=({stab.u:.3f},{stab.v:.3f}) px=({px:4d},{py:4d}) | {rect_info:18s}{snap_txt}   ",
                    end="",
                    flush=True,
                )
    except KeyboardInterrupt:
        print("\n[EXIT] Stopped cleanly.")
    finally:
        snapper.close()
        receiver.close()
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="PICO DCS Gaze")
    parser.add_argument(
        "--config",
        type=Path,
        default=Path(__file__).resolve().parent.parent / "config.json",
        help="Path to JSON config file (default: ./config.json)",
    )
    parser.add_argument(
        "--source",
        choices=["layer", "openxr", "udp"],
        default=None,
        help="Eye-tracking source: 'layer' (DCS OpenXR API Layer, default), 'openxr' (headless), or 'udp' (legacy)",
    )
    parser.add_argument(
        "--desktop-test",
        action="store_true",
        help="Control primary desktop monitor even when DCS.exe is not focused (for quick testing)",
    )
    parser.add_argument(
        "--calibrate",
        action="store_true",
        help="Automatically launch 10-second 5-point crosshair calibration as soon as DCS is focused",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Read and stabilize eye gaze without moving the Windows mouse cursor",
    )
    args = parser.parse_args(argv)
    return run_app(
        cfg_path=args.config,
        desktop_test=args.desktop_test,
        dry_run=args.dry_run,
        auto_calibrate=args.calibrate,
        source_override=args.source,
    )
