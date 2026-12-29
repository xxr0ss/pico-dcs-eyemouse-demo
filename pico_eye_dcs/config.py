"""Configuration management for PICO Space Pro -> DCS Eye Mouse."""

from __future__ import annotations

from dataclasses import asdict, dataclass
import json
from pathlib import Path


@dataclass
class AppConfig:
    # Input source:
    #   "layer"  = C++ OpenXR API Layer inside DCS.exe (127.0.0.1:29777, RECOMMENDED: true 3D gaze + exact FOV!)
    #   "openxr" = Standalone headless OpenXR (only works when DCS is not holding focus)
    #   "udp"    = Legacy PICO Connect UDP 29765 ARKit blendshapes
    source: str = "layer"
    layer_port: int = 29777
    udp_host: str = "0.0.0.0"
    udp_port: int = 29765
    blendshape_offset: int = 24  # Verified byte offset in 912-byte PICO Connect packet

    # Gaze -> DCS viewport calibration (for OpenXR, raw_x/raw_y are exact FOV-normalized 3D tangents in [-1, +1])
    zero_x: float = 0.0
    zero_y: float = 0.0
    scale_left: float = 0.35
    scale_right: float = 0.35
    scale_up: float = 0.35
    scale_down: float = 0.35
    gamma: float = 1.0  # >1.0 expands edges slightly (e.g. 1.15); 1.0 = linear
    invert_x: bool = False
    invert_y: bool = False
    edge_margin: float = 0.14  # Keep cursor inside visible DCS VR FOV (not off-lens dead area)

    # Stage 1: Blink freeze & pre-blink lookback (prevents Bell's phenomenon downward jump)
    blink_close_threshold: float = 0.42
    blink_open_threshold: float = 0.25
    blink_lookback_ms: float = 45.0
    blink_post_hold_ms: float = 80.0

    # Stage 2: One-Euro Filter (adaptive low-pass)
    one_euro_min_cutoff: float = 0.8   # Hz (lower = steadier fixation, higher = snappier)
    one_euro_beta: float = 12.0        # Speed responsiveness (higher = faster saccade catch-up)
    one_euro_d_cutoff: float = 1.0     # Derivative cutoff Hz

    # Stage 3: Fixation magnetic lock (deadzone with hysteresis, scaled to DCS ~50% visible window span)
    lock_enter_radius: float = 0.006   # Enter lock if gaze stays within ~1.2% of visible VR FOV
    lock_enter_time_ms: float = 110.0  # Dwell duration before engaging magnetic lock
    lock_exit_radius: float = 0.011    # Breakout radius (~2.2% of visible VR FOV)

    # Stage 4: 3D Cockpit Switch Snapping (via DCS Lua hook UDP 29778)
    cockpit_snap_enabled: bool = True
    cockpit_snap_port: int = 29778
    cockpit_snap_enter_deg: float = 2.2
    cockpit_snap_exit_deg: float = 3.2
    cockpit_catalog_dir: str = ""          # Optional custom dir for aircraft control JSONs

    # Stage 5: Cockpit ergonomics & smart physical mouse coexistence
    freeze_on_mouse_buttons: bool = True         # Freeze gaze while LMB/RMB is held (dragging dials)
    physical_mouse_yield_sec: float = 2.5        # Min idle time after mouse fully stops before saccade reclaim
    physical_mouse_force_reclaim_sec: float = 6.0  # Full idle time to reclaim even without looking away
    mouse_reclaim_saccade_radius: float = 0.055  # Eye shift (~6-7 deg) needed to reclaim after yield_sec
    physical_mouse_threshold_px: int = 6         # Tiny mouse nudge immediately hands control to mouse
    injection_mode: str = "sendinput"      # "sendinput" or "setcursorpos"
    only_when_dcs_focused: bool = True     # Safety guard so desktop isn't hijacked outside DCS
    audio_feedback: bool = True            # Subtle beep on calibration/pause/resume in VR

    @classmethod
    def load(cls, path: Path) -> "AppConfig":
        if not path.exists():
            cfg = cls()
            cfg.save(path)
            return cfg
        raw = json.loads(path.read_text(encoding="utf-8"))
        # Migrate legacy symmetric scale_x/scale_y if present
        if "scale_x" in raw and "scale_left" not in raw:
            raw["scale_left"] = raw["scale_x"]
            raw["scale_right"] = raw["scale_x"]
        if "scale_y" in raw and "scale_up" not in raw:
            raw["scale_up"] = raw["scale_y"]
            raw["scale_down"] = raw["scale_y"]
        valid_fields = {f.name for f in cls.__dataclass_fields__.values()}
        filtered = {k: v for k, v in raw.items() if k in valid_fields}
        return cls(**filtered)

    def save(self, path: Path) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(asdict(self), indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
