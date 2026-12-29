"""Aviation-grade gaze stabilization pipeline:
  Stage 1: Blink Freeze with Pre-Blink Lookback Ring Buffer (eliminates downward blink jump)
  Stage 2: Adaptive One-Euro Filter (rock-steady fixation + fast saccade response)
  Stage 3: Magnetic Fixation Lock with Hysteresis Deadzone (zero micro-jitter on tiny switches)
"""

from __future__ import annotations

from collections import deque
from dataclasses import dataclass
import math

from .config import AppConfig
from .pico_udp import EyeSample


class _LowPassFilter:
    __slots__ = ("_y", "_initialized")

    def __init__(self) -> None:
        self._y = 0.0
        self._initialized = False

    def reset(self, value: float = 0.0, initialized: bool = False) -> None:
        self._y = value
        self._initialized = initialized

    def filter(self, x: float, alpha: float) -> float:
        if not self._initialized:
            self._y = x
            self._initialized = True
        else:
            self._y = alpha * x + (1.0 - alpha) * self._y
        return self._y

    @property
    def last(self) -> float:
        return self._y


class OneEuroFilter1D:
    """Casiez et al. (2012) One-Euro Filter."""

    __slots__ = ("_x_filt", "_dx_filt", "_last_t")

    def __init__(self) -> None:
        self._x_filt = _LowPassFilter()
        self._dx_filt = _LowPassFilter()
        self._last_t: float | None = None

    @staticmethod
    def _alpha(cutoff_hz: float, dt: float) -> float:
        cutoff = max(0.01, cutoff_hz)
        tau = 1.0 / (2.0 * math.pi * cutoff)
        return 1.0 / (1.0 + tau / dt)

    def reset(self, value: float = 0.0, t: float | None = None) -> None:
        if t is None:
            self._x_filt.reset(0.0, initialized=False)
            self._dx_filt.reset(0.0, initialized=False)
            self._last_t = None
        else:
            self._x_filt.reset(value, initialized=True)
            self._dx_filt.reset(0.0, initialized=True)
            self._last_t = t

    def filter(self, x: float, t: float, min_cutoff: float, beta: float, d_cutoff: float) -> float:
        if self._last_t is None:
            self._last_t = t
            self._dx_filt.reset(0.0, initialized=True)
            return self._x_filt.filter(x, 1.0)

        dt = t - self._last_t
        if dt <= 1e-5:
            return self._x_filt.last
        dt = min(dt, 0.25)  # Clamp huge gaps after pause/sleep
        self._last_t = t

        dx = (x - self._x_filt.last) / dt
        edx = self._dx_filt.filter(dx, self._alpha(d_cutoff, dt))
        cutoff = min_cutoff + beta * abs(edx)
        return self._x_filt.filter(x, self._alpha(cutoff, dt))


@dataclass(slots=True)
class StabilizedGaze:
    u: float                # Normalized cursor X in [edge_margin, 1 - edge_margin]
    v: float                # Normalized cursor Y in [edge_margin, 1 - edge_margin]
    mapped_u: float         # Pre-filter calibrated U
    mapped_v: float         # Pre-filter calibrated V
    blink_frozen: bool      # True while frozen due to blink/post-blink hold
    fixation_locked: bool   # True while magnetically locked onto a cockpit switch
    button_frozen: bool     # True while frozen due to held mouse button


class GazeStabilizer:
    """Transforms raw PICO EyeSample -> rock-steady DCS normalized cursor (u, v)."""

    def __init__(self, cfg: AppConfig) -> None:
        self.cfg = cfg
        self._fx = OneEuroFilter1D()
        self._fy = OneEuroFilter1D()

        # Pre-blink ring buffer of (timestamp_s, mapped_u, mapped_v)
        self._history: deque[tuple[float, float, float]] = deque(maxlen=32)

        # Blink state machine
        self._blinking = False
        self._blink_hold_until = 0.0
        self._frozen_uv: tuple[float, float] = (0.5, 0.5)

        # Fixation magnetic lock state
        self._locked = False
        self._lock_uv: tuple[float, float] = (0.5, 0.5)
        self._dwell_anchor: tuple[float, float] = (0.5, 0.5)
        self._dwell_start_t: float | None = None

        self._last_out_uv: tuple[float, float] = (0.5, 0.5)

    def reset(self, u: float = 0.5, v: float = 0.5) -> None:
        self._fx.reset()
        self._fy.reset()
        self._history.clear()
        self._blinking = False
        self._blink_hold_until = 0.0
        self._frozen_uv = (u, v)
        self._locked = False
        self._lock_uv = (u, v)
        self._dwell_anchor = (u, v)
        self._dwell_start_t = None
        self._last_out_uv = (u, v)

    def map_raw_to_uv(self, raw_x: float, raw_y: float) -> tuple[float, float]:
        cfg = self.cfg
        dx = raw_x - cfg.zero_x
        dy = raw_y - cfg.zero_y
        if cfg.invert_x:
            dx = -dx
        if cfg.invert_y:
            dy = -dy

        if abs(cfg.gamma - 1.0) > 1e-4:
            dx = math.copysign(abs(dx) ** cfg.gamma, dx)
            dy = math.copysign(abs(dy) ** cfg.gamma, dy)

        sx = cfg.scale_right if dx >= 0.0 else cfg.scale_left
        sy = cfg.scale_down if dy >= 0.0 else cfg.scale_up
        u = 0.5 + dx * sx
        v = 0.5 + dy * sy
        m = max(0.0, min(0.2, cfg.edge_margin))
        u = max(m, min(1.0 - m, u))
        v = max(m, min(1.0 - m, v))
        return u, v

    def _lookup_pre_blink_uv(self, now_s: float) -> tuple[float, float]:
        target_t = now_s - (self.cfg.blink_lookback_ms / 1000.0)
        chosen = self._last_out_uv
        for ts, u, v in self._history:
            if ts <= target_t:
                chosen = (u, v)
            else:
                break
        return chosen

    def update(self, sample: EyeSample, external_freeze: bool = False) -> StabilizedGaze:
        cfg = self.cfg
        t = sample.timestamp_s
        mapped_u, mapped_v = self.map_raw_to_uv(sample.raw_x, sample.raw_y)

        # External freeze (e.g., user holding LMB/RMB to turn a DCS rotary knob)
        if external_freeze:
            return StabilizedGaze(
                u=self._last_out_uv[0],
                v=self._last_out_uv[1],
                mapped_u=mapped_u,
                mapped_v=mapped_v,
                blink_frozen=False,
                fixation_locked=self._locked,
                button_frozen=True,
            )

        # Stage 1: Blink detection with hysteresis + pre-blink lookback
        blink_val = sample.blink_max
        if not self._blinking:
            if blink_val >= cfg.blink_close_threshold:
                self._blinking = True
                self._frozen_uv = self._lookup_pre_blink_uv(t)
                # Re-anchor One-Euro filter to the clean pre-blink position
                self._fx.reset(self._frozen_uv[0], t)
                self._fy.reset(self._frozen_uv[1], t)
                self._last_out_uv = self._frozen_uv
        else:
            if blink_val <= cfg.blink_open_threshold:
                self._blinking = False
                self._blink_hold_until = t + (cfg.blink_post_hold_ms / 1000.0)

        if self._blinking or t < self._blink_hold_until:
            return StabilizedGaze(
                u=self._frozen_uv[0],
                v=self._frozen_uv[1],
                mapped_u=mapped_u,
                mapped_v=mapped_v,
                blink_frozen=True,
                fixation_locked=self._locked,
                button_frozen=False,
            )

        # Record clean (non-blinking) samples in ring buffer
        self._history.append((t, self._last_out_uv[0], self._last_out_uv[1]))

        # Stage 2: Adaptive One-Euro Filter
        fu = self._fx.filter(mapped_u, t, cfg.one_euro_min_cutoff, cfg.one_euro_beta, cfg.one_euro_d_cutoff)
        fv = self._fy.filter(mapped_v, t, cfg.one_euro_min_cutoff, cfg.one_euro_beta, cfg.one_euro_d_cutoff)

        # Stage 3: Fixation Magnetic Lock (Deadzone + Hysteresis)
        if cfg.lock_enter_radius > 0.0 and cfg.lock_exit_radius >= cfg.lock_enter_radius:
            if self._locked:
                dist = math.hypot(fu - self._lock_uv[0], fv - self._lock_uv[1])
                if dist > cfg.lock_exit_radius:
                    self._locked = False
                    self._dwell_anchor = (fu, fv)
                    self._dwell_start_t = t
                    out_u, out_v = fu, fv
                else:
                    out_u, out_v = self._lock_uv
            else:
                if self._dwell_start_t is None:
                    self._dwell_anchor = (fu, fv)
                    self._dwell_start_t = t
                else:
                    dist_anchor = math.hypot(fu - self._dwell_anchor[0], fv - self._dwell_anchor[1])
                    if dist_anchor <= cfg.lock_enter_radius:
                        if (t - self._dwell_start_t) * 1000.0 >= cfg.lock_enter_time_ms:
                            self._locked = True
                            self._lock_uv = (fu, fv)
                    else:
                        self._dwell_anchor = (fu, fv)
                        self._dwell_start_t = t
                out_u, out_v = self._lock_uv if self._locked else (fu, fv)
        else:
            self._locked = False
            out_u, out_v = fu, fv

        m = max(0.0, min(0.2, cfg.edge_margin))
        out_u = max(m, min(1.0 - m, out_u))
        out_v = max(m, min(1.0 - m, out_v))
        self._last_out_uv = (out_u, out_v)

        return StabilizedGaze(
            u=out_u,
            v=out_v,
            mapped_u=mapped_u,
            mapped_v=mapped_v,
            blink_frozen=False,
            fixation_locked=self._locked,
            button_frozen=False,
        )


def solve_five_point_calibration(
    samples: dict[str, tuple[float, float]],
    targets: dict[str, tuple[float, float]],
) -> dict[str, float | bool]:
    """Solve zero offset + 4-direction asymmetric gains + auto axis polarity from 5 points.

    Required keys in samples & targets: 'center', 'left', 'right', 'up', 'down'.
    """
    cx, cy = samples["center"]
    lx, _ = samples["left"]
    rx, _ = samples["right"]
    _, uy = samples["up"]
    _, dy_pt = samples["down"]

    cu, cv = targets["center"]
    lu, _ = targets["left"]
    ru, _ = targets["right"]
    _, uv = targets["up"]
    _, dv = targets["down"]

    span_x = rx - lx
    span_y = dy_pt - uy
    if abs(span_x) < 0.025 or abs(span_y) < 0.025:
        raise ValueError(
            f"Eye movement span too small during calibration (dx={span_x:+.3f}, dy={span_y:+.3f}). "
            "Make sure you looked directly at the '+' crosshair at each step."
        )

    invert_x = span_x < 0.0
    invert_y = span_y < 0.0

    dlx = (cx - lx) if not invert_x else (lx - cx)
    drx = (rx - cx) if not invert_x else (cx - rx)
    duy = (cy - uy) if not invert_y else (uy - cy)
    ddy = (dy_pt - cy) if not invert_y else (cy - dy_pt)

    min_dx = max(0.015, 0.25 * abs(span_x) * 0.5)
    min_dy = max(0.015, 0.25 * abs(span_y) * 0.5)

    scale_left = abs(cu - lu) / max(min_dx, dlx)
    scale_right = abs(ru - cu) / max(min_dx, drx)
    scale_up = abs(cv - uv) / max(min_dy, duy)
    scale_down = abs(dv - cv) / max(min_dy, ddy)

    return {
        "zero_x": round(cx, 5),
        "zero_y": round(cy, 5),
        "scale_left": round(max(0.2, min(6.0, scale_left)), 4),
        "scale_right": round(max(0.2, min(6.0, scale_right)), 4),
        "scale_up": round(max(0.2, min(6.0, scale_up)), 4),
        "scale_down": round(max(0.2, min(6.0, scale_down)), 4),
        "invert_x": invert_x,
        "invert_y": invert_y,
    }
