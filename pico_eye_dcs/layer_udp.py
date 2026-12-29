"""Receiver for 76-byte native 3D eye-gaze packets streamed by XR_APILAYER_PICO_dcs_eye_mouse."""

from __future__ import annotations

import math
import socket
import struct
import time

from .pico_udp import EyeSample

LAYER_MAGIC = b"PXEY"
LAYER_PACKET_FMT = "<4sIIIq13f"
LAYER_PACKET_SIZE = struct.calcsize(LAYER_PACKET_FMT)  # 76 bytes

FLAG_VALID = 0x1
FLAG_FB_SOCIAL = 0x2
FLAG_QUAD_VIEWS = 0x4


def decode_layer_packet(
    data: bytes,
    last_valid_xy: tuple[float, float] = (0.0, 0.0),
    now_s: float | None = None,
) -> tuple[EyeSample | None, dict[str, float | str | bool]]:
    """Decode a 76-byte PXEY packet from our C++ OpenXR API Layer."""
    meta: dict[str, float | str | bool] = {}
    if len(data) < LAYER_PACKET_SIZE:
        return None, meta

    (
        magic,
        ver,
        flags,
        seq,
        display_time,
        gaze_tx,
        gaze_ty,
        yaw_deg,
        pitch_deg,
        conf,
        fov_l,
        fov_r,
        fov_u,
        fov_d,
        _lf_l,
        _lf_r,
        _lf_u,
        _lf_d,
    ) = struct.unpack_from(LAYER_PACKET_FMT, data, 0)

    if magic != LAYER_MAGIC or ver != 1:
        return None, meta

    now = time.monotonic() if now_s is None else now_s
    tan_l = math.tan(fov_l) if abs(fov_l) > 0.05 else -math.tan(math.radians(52.5))
    tan_r = math.tan(fov_r) if abs(fov_r) > 0.05 else math.tan(math.radians(52.5))
    tan_u = math.tan(fov_u) if abs(fov_u) > 0.05 else math.tan(math.radians(43.11))
    tan_d = math.tan(fov_d) if abs(fov_d) > 0.05 else -math.tan(math.radians(43.11))

    half_tan_x = max(0.2, 0.5 * (tan_r - tan_l))
    half_tan_y = max(0.2, 0.5 * (tan_u - tan_d))

    valid = bool(flags & FLAG_VALID)
    if flags & FLAG_FB_SOCIAL:
        src_tag = "FB_3D"
    elif flags & FLAG_QUAD_VIEWS:
        src_tag = "QV_3D"
    else:
        src_tag = "BLINK"

    meta = {
        "valid": valid,
        "source": src_tag,
        "seq": float(seq),
        "yaw_deg": yaw_deg,
        "pitch_deg": pitch_deg,
        "confidence": conf,
        "half_tan_x": half_tan_x,
        "half_tan_y": half_tan_y,
    }

    if valid and math.isfinite(gaze_tx) and math.isfinite(gaze_ty):
        raw_x = gaze_tx / half_tan_x
        raw_y = -gaze_ty / half_tan_y  # Screen +Y is downward
        return (
            EyeSample(
                timestamp_s=now,
                packet_ts=display_time,
                raw_x=raw_x,
                raw_y=raw_y,
                blink_l=0.0,
                blink_r=0.0,
                look_left=max(0.0, -raw_x),
                look_right=max(0.0, raw_x),
                look_up=max(0.0, -raw_y),
                look_down=max(0.0, raw_y),
            ),
            meta,
        )

    # Not valid (e.g. eye blink) -> signal blink=1.0 while holding last valid gaze
    return (
        EyeSample(
            timestamp_s=now,
            packet_ts=display_time,
            raw_x=last_valid_xy[0],
            raw_y=last_valid_xy[1],
            blink_l=1.0,
            blink_r=1.0,
            look_left=0.0,
            look_right=0.0,
            look_up=0.0,
            look_down=0.0,
        ),
        meta,
    )


class LayerUdpReceiver:
    """Low-latency listener on 127.0.0.1:29777 for XR_APILAYER_PICO_dcs_eye_mouse."""

    def __init__(self, host: str = "127.0.0.1", port: int = 29777) -> None:
        self.host = host
        self.port = port
        self._sock: socket.socket | None = None
        self.total_packets = 0
        self.current_hz = 0.0
        self.last_yaw_deg = 0.0
        self.last_pitch_deg = 0.0
        self.last_half_tan_x = math.tan(math.radians(52.5))
        self.last_half_tan_y = math.tan(math.radians(43.11))
        self.last_source_tag = "WAIT"
        self._last_valid_xy = (0.0, 0.0)
        self._ever_valid = False
        self._hz_win_start = time.monotonic()
        self._hz_win_count = 0

    def open(self) -> None:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 65536)
        s.bind((self.host, self.port))
        s.settimeout(0.02)
        self._sock = s

    def close(self) -> None:
        if self._sock is not None:
            self._sock.close()
            self._sock = None

    def read_latest(self) -> EyeSample | None:
        if self._sock is None:
            raise RuntimeError("LayerUdpReceiver is not open")

        try:
            data, _ = self._sock.recvfrom(2048)
        except TimeoutError:
            self._update_hz(0)
            return None
        except OSError:
            return None

        drained = 1
        self._sock.setblocking(False)
        try:
            while True:
                try:
                    data, _ = self._sock.recvfrom(2048)
                    drained += 1
                except BlockingIOError:
                    break
        finally:
            self._sock.settimeout(0.02)

        self.total_packets += drained
        self._update_hz(drained)

        sample, meta = decode_layer_packet(data, self._last_valid_xy)
        if sample is None:
            return None
        if meta.get("valid"):
            self._ever_valid = True
            self._last_valid_xy = (sample.raw_x, sample.raw_y)
            self.last_yaw_deg = float(meta["yaw_deg"])
            self.last_pitch_deg = float(meta["pitch_deg"])
            self.last_half_tan_x = float(meta["half_tan_x"])
            self.last_half_tan_y = float(meta["half_tan_y"])
            self.last_source_tag = str(meta["source"])
            return sample

        # If we have already seen valid gaze, propagate blink sample; otherwise keep waiting
        if self._ever_valid:
            self.last_source_tag = "BLINK"
            return sample
        self.last_source_tag = "NO_GAZE"
        return None

    def _update_hz(self, count: int) -> None:
        now = time.monotonic()
        self._hz_win_count += count
        elapsed = now - self._hz_win_start
        if elapsed >= 0.5:
            self.current_hz = self._hz_win_count / elapsed
            self._hz_win_start = now
            self._hz_win_count = 0
