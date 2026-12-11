"""90 Hz UDP receiver and binary decoder for PICO Connect eye/face tracking packets."""

from __future__ import annotations

from dataclasses import dataclass
import math
import socket
import struct
import time

# Verified PICO BlendShapeIndex offsets inside float[72] starting at byte 24 of 912B UDP packet
IDX_EYE_LOOK_DOWN_L = 0
IDX_EYE_LOOK_IN_L = 2     # Left eye looking RIGHT
IDX_EYE_LOOK_IN_R = 11    # Right eye looking LEFT
IDX_EYE_LOOK_DOWN_R = 12
IDX_EYE_BLINK_L = 28
IDX_EYE_LOOK_UP_L = 31
IDX_EYE_LOOK_UP_R = 35
IDX_EYE_BLINK_R = 38
IDX_EYE_LOOK_OUT_L = 44   # Left eye looking LEFT
IDX_EYE_LOOK_OUT_R = 45   # Right eye looking RIGHT


@dataclass(slots=True)
class EyeSample:
    timestamp_s: float        # Local monotonic timestamp (seconds)
    packet_ts: int            # Raw uint64 timestamp from PICO packet
    raw_x: float              # [-1, +1], + = looking RIGHT, - = looking LEFT
    raw_y: float              # [-1, +1], + = looking DOWN,  - = looking UP (screen +Y)
    blink_l: float            # [0, 1]
    blink_r: float            # [0, 1]
    look_left: float
    look_right: float
    look_up: float
    look_down: float

    @property
    def blink_max(self) -> float:
        return self.blink_l if self.blink_l >= self.blink_r else self.blink_r


def decode_pico_packet(data: bytes, blendshape_offset: int = 24, now_s: float | None = None) -> EyeSample | None:
    """Decode a PICO Connect UDP packet (typically 912 bytes) into an EyeSample."""
    min_len = blendshape_offset + 52 * 4
    if len(data) < min_len:
        return None

    packet_ts = struct.unpack_from("<Q", data, 8)[0] if len(data) >= 16 else 0
    bs = struct.unpack_from("<52f", data, blendshape_offset)

    # Sanity-check eye indices are finite
    eye_vals = (
        bs[IDX_EYE_LOOK_DOWN_L],
        bs[IDX_EYE_LOOK_DOWN_R],
        bs[IDX_EYE_LOOK_UP_L],
        bs[IDX_EYE_LOOK_UP_R],
        bs[IDX_EYE_LOOK_IN_L],
        bs[IDX_EYE_LOOK_OUT_R],
        bs[IDX_EYE_LOOK_IN_R],
        bs[IDX_EYE_LOOK_OUT_L],
        bs[IDX_EYE_BLINK_L],
        bs[IDX_EYE_BLINK_R],
    )
    if not all(math.isfinite(v) for v in eye_vals):
        return None

    look_down = 0.5 * (bs[IDX_EYE_LOOK_DOWN_L] + bs[IDX_EYE_LOOK_DOWN_R])
    look_up = 0.5 * (bs[IDX_EYE_LOOK_UP_L] + bs[IDX_EYE_LOOK_UP_R])
    look_right = 0.5 * (bs[IDX_EYE_LOOK_IN_L] + bs[IDX_EYE_LOOK_OUT_R])
    look_left = 0.5 * (bs[IDX_EYE_LOOK_IN_R] + bs[IDX_EYE_LOOK_OUT_L])
    blink_l = max(0.0, min(1.0, bs[IDX_EYE_BLINK_L]))
    blink_r = max(0.0, min(1.0, bs[IDX_EYE_BLINK_R]))

    raw_x = look_right - look_left
    raw_y = look_down - look_up

    return EyeSample(
        timestamp_s=time.monotonic() if now_s is None else now_s,
        packet_ts=packet_ts,
        raw_x=raw_x,
        raw_y=raw_y,
        blink_l=blink_l,
        blink_r=blink_r,
        look_left=look_left,
        look_right=look_right,
        look_up=look_up,
        look_down=look_down,
    )


class PicoUdpReceiver:
    """Non-blocking/low-latency UDP receiver that always drains to the freshest packet."""

    def __init__(self, host: str = "0.0.0.0", port: int = 29765, blendshape_offset: int = 24) -> None:
        self.host = host
        self.port = port
        self.blendshape_offset = blendshape_offset
        self._sock: socket.socket | None = None
        self.total_packets = 0
        self._hz_window_start = time.monotonic()
        self._hz_window_count = 0
        self.current_hz = 0.0

    def open(self) -> None:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 65536)
        s.bind((self.host, self.port))
        s.settimeout(0.02)  # 20ms poll timeout so hotkeys stay responsive even if headset sleeps
        self._sock = s

    def close(self) -> None:
        if self._sock is not None:
            self._sock.close()
            self._sock = None

    def read_latest(self) -> EyeSample | None:
        """Wait up to 20ms for a packet, then drain any queued packets to return the freshest one."""
        if self._sock is None:
            raise RuntimeError("PicoUdpReceiver is not open")

        try:
            data, _ = self._sock.recvfrom(65535)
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
                    data, _ = self._sock.recvfrom(65535)
                    drained += 1
                except BlockingIOError:
                    break
        finally:
            self._sock.settimeout(0.02)

        self.total_packets += drained
        self._update_hz(drained)
        return decode_pico_packet(data, self.blendshape_offset)

    def _update_hz(self, count: int) -> None:
        now = time.monotonic()
        self._hz_window_count += count
        elapsed = now - self._hz_window_start
        if elapsed >= 0.5:
            self.current_hz = self._hz_window_count / elapsed
            self._hz_window_start = now
            self._hz_window_count = 0
