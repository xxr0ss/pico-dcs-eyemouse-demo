"""3D Cockpit Switch Snapping for DCS World.

Receives 1-frame-aligned ownship + camera poses from our lightweight DCS Lua hook
(UDP 127.0.0.1:29778), loads aircraft 3D control catalogs (`dcs-cockpit-controls/1` JSON),
projects visible switches into OpenXR VIEW space, and snaps gaze cleanly onto the
nearest switch with angular hysteresis.
"""

from __future__ import annotations

from dataclasses import dataclass, field
import json
import math
import os
from pathlib import Path
import socket
import time


Vec3 = tuple[float, float, float]


def _sub(a: Vec3, b: Vec3) -> Vec3:
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _dot(a: Vec3, b: Vec3) -> float:
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _cross(a: Vec3, b: Vec3) -> Vec3:
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def _norm(v: Vec3) -> Vec3 | None:
    length = math.sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2])
    if not math.isfinite(length) or length < 1e-6:
        return None
    inv = 1.0 / length
    return (v[0] * inv, v[1] * inv, v[2] * inv)


@dataclass(slots=True)
class CockpitSeat:
    seat_index: int        # 0-based DCS seat index (JSON `seat` is 1-based -> seat - 1)
    origin: Vec3           # cockpit_local_point [x_fwd, y_up, z_right]
    eye_point: Vec3        # default eye offset inside cockpit model
    lower: Vec3            # head_limits lower bound
    upper: Vec3            # head_limits upper bound


@dataclass(slots=True)
class CockpitControl:
    name: str
    hint: str
    position: Vec3         # [x_fwd, y_up, z_right] in cockpit model frame


@dataclass(slots=True)
class CockpitModel:
    aircraft: str
    unit_type: str
    seats: list[CockpitSeat]
    controls: list[CockpitControl]
    source_path: Path


@dataclass(slots=True)
class CockpitPosePacket:
    state: str             # "COCKPIT", "MENU", "PAUSED"
    seq: int
    paired: bool
    aircraft: str
    seat: int
    own_pos: Vec3
    own_att: Vec3          # (heading, pitch, bank) radians
    cam_pos: Vec3
    cam_fwd: Vec3
    cam_up: Vec3
    cam_right: Vec3
    received_at: float


@dataclass(slots=True)
class ProjectedControl:
    name: str
    hint: str
    tx: float              # right / fwd (+ = right)
    ty: float              # up / fwd (+ = up)
    ray: Vec3              # unit vector in OpenXR VIEW space (+X right, +Y up, -Z fwd)
    distance_m: float


@dataclass(slots=True)
class SnapResult:
    snapped: bool = False
    control_name: str = ""
    control_hint: str = ""
    snap_tx: float = 0.0
    snap_ty: float = 0.0
    angle_deg: float = 0.0
    aircraft: str = ""
    state: str = "IDLE"
    candidates: int = 0
    paired: bool = False
    projected: list[ProjectedControl] = field(default_factory=list)


def aircraft_basis(heading: float, pitch: float, bank: float) -> tuple[Vec3, Vec3, Vec3]:
    """Return (forward, up, right) unit axes of the aircraft in DCS world space."""
    ch, sh = math.cos(heading), math.sin(heading)
    cp, sp = math.cos(pitch), math.sin(pitch)
    cb, sb = math.cos(bank), math.sin(bank)
    fwd = (ch * cp, sp, sh * cp)
    up = (-ch * sp * cb - sh * sb, cp * cb, -sh * sp * cb + ch * sb)
    right = (ch * sp * sb - sh * cb, -cp * sb, sh * sp * sb + ch * cb)
    return fwd, up, right


def _in_basis(v: Vec3, fwd: Vec3, up: Vec3, right: Vec3) -> Vec3:
    return (_dot(v, fwd), _dot(v, up), _dot(v, right))


def parse_cockpit_packet(data: bytes, now_s: float | None = None) -> CockpitPosePacket | None:
    """Parse a tab-separated PXC1 UDP packet from pico-dcs-gaze-cockpit.lua."""
    try:
        text = data.decode("utf-8", errors="ignore").strip()
    except Exception:
        return None
    parts = text.split("\t")
    if len(parts) < 3 or parts[0] != "PXC1":
        return None
    now = time.monotonic() if now_s is None else now_s
    state = parts[1]
    try:
        seq = int(parts[2])
    except ValueError:
        return None

    if state != "COCKPIT":
        return CockpitPosePacket(
            state=state,
            seq=seq,
            paired=False,
            aircraft="",
            seat=-1,
            own_pos=(0.0, 0.0, 0.0),
            own_att=(0.0, 0.0, 0.0),
            cam_pos=(0.0, 0.0, 0.0),
            cam_fwd=(1.0, 0.0, 0.0),
            cam_up=(0.0, 1.0, 0.0),
            cam_right=(0.0, 0.0, 1.0),
            received_at=now,
        )

    if len(parts) < 24:
        return None
    try:
        paired = parts[3] == "1"
        aircraft = parts[4]
        seat = int(parts[5])
        nums = [float(parts[i]) for i in range(6, 24)]
    except ValueError:
        return None
    if not all(math.isfinite(x) for x in nums):
        return None

    return CockpitPosePacket(
        state="COCKPIT",
        seq=seq,
        paired=paired,
        aircraft=aircraft,
        seat=seat,
        own_pos=(nums[0], nums[1], nums[2]),
        own_att=(nums[3], nums[4], nums[5]),
        cam_pos=(nums[6], nums[7], nums[8]),
        cam_fwd=(nums[9], nums[10], nums[11]),
        cam_up=(nums[12], nums[13], nums[14]),
        cam_right=(nums[15], nums[16], nums[17]),
        received_at=now,
    )


def default_catalog_dirs(project_root: Path | None = None, custom_dir: str = "") -> list[Path]:
    """Return ordered list of directories to search for aircraft control JSONs."""
    dirs: list[Path] = []
    if custom_dir:
        p = Path(custom_dir)
        if p.exists():
            dirs.append(p)
    if project_root is not None:
        local_cockpits = project_root / "cockpits"
        if local_cockpits.exists():
            dirs.append(local_cockpits)
    local_app_data = os.environ.get("LOCALAPPDATA", "")
    if local_app_data:
        for sub in ("DcsEyes\\cockpits", "DcsEyes\\cockpits-defaults"):
            p = Path(local_app_data) / sub
            if p.exists():
                dirs.append(p)
    return dirs


def _normalize_aircraft_key(name: str) -> str:
    return "".join(ch.lower() for ch in name if ch.isalnum())


def load_cockpit_model(path: Path) -> CockpitModel | None:
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return None
    if raw.get("format") != "dcs-cockpit-controls/1":
        return None
    aircraft = str(raw.get("aircraft") or path.stem)
    unit_type = str(raw.get("unit_type") or aircraft)

    seats: list[CockpitSeat] = []
    for s in raw.get("seats", []):
        origin = s.get("cockpit_local_point")
        eye = s.get("eye_point")
        limits = s.get("head_limits") or {}
        if not (isinstance(origin, list) and len(origin) == 3 and isinstance(eye, list) and len(eye) == 3):
            continue
        lx = limits.get("x", [-0.35, 0.55])
        ly = limits.get("y", [-0.35, 0.35])
        lz = limits.get("z", [-0.35, 0.35])
        seat_num = int(s.get("seat", len(seats) + 1))
        seats.append(
            CockpitSeat(
                seat_index=max(0, seat_num - 1),
                origin=(float(origin[0]), float(origin[1]), float(origin[2])),
                eye_point=(float(eye[0]), float(eye[1]), float(eye[2])),
                lower=(float(lx[0]), float(ly[0]), float(lz[0])),
                upper=(float(lx[1]), float(ly[1]), float(lz[1])),
            )
        )
    if not seats:
        return None

    controls: list[CockpitControl] = []
    for c in raw.get("controls", []):
        pos = c.get("position")
        if not (isinstance(pos, list) and len(pos) == 3):
            continue
        px, py, pz = float(pos[0]), float(pos[1]), float(pos[2])
        if not (math.isfinite(px) and math.isfinite(py) and math.isfinite(pz)):
            continue
        controls.append(
            CockpitControl(
                name=str(c.get("name") or ""),
                hint=str(c.get("hint") or c.get("name") or ""),
                position=(px, py, pz),
            )
        )
    if not controls:
        return None

    return CockpitModel(
        aircraft=aircraft,
        unit_type=unit_type,
        seats=seats,
        controls=controls,
        source_path=path,
    )


class CockpitCatalog:
    """Discovers and caches `dcs-cockpit-controls/1` aircraft JSON files."""

    def __init__(self, search_dirs: list[Path]) -> None:
        self._dirs = search_dirs
        self._models: dict[str, CockpitModel] = {}
        self.reload()

    def reload(self) -> None:
        self._models.clear()
        for directory in self._dirs:
            if not directory.is_dir():
                continue
            for json_file in sorted(directory.glob("*.json")):
                model = load_cockpit_model(json_file)
                if model is None:
                    continue
                for key in (model.unit_type, model.aircraft, json_file.stem):
                    norm = _normalize_aircraft_key(key)
                    if norm and norm not in self._models:
                        self._models[norm] = model

    def find(self, aircraft_name: str) -> CockpitModel | None:
        norm = _normalize_aircraft_key(aircraft_name)
        if not norm:
            return None
        if norm in self._models:
            return self._models[norm]
        # Prefix match fallback (e.g. "F-16C_50" <-> "F-16C")
        for key, model in self._models.items():
            if norm.startswith(key) or key.startswith(norm):
                return model
        return None

    @property
    def loaded_aircraft(self) -> list[str]:
        seen: set[str] = set()
        out: list[str] = []
        for m in self._models.values():
            if m.unit_type not in seen:
                seen.add(m.unit_type)
                out.append(m.unit_type)
        return sorted(out)


def project_controls_to_view(
    packet: CockpitPosePacket,
    model: CockpitModel,
    seat_allowance_m: float = 0.30,
) -> list[ProjectedControl] | None:
    """Project cockpit controls into OpenXR VIEW space for the current camera pose.

    Returns None if the camera is outside the mapped seat (e.g., F2 external view).
    """
    seat = None
    if packet.seat == -1 and len(model.seats) == 1:
        seat = model.seats[0]
    else:
        for s in model.seats:
            if s.seat_index == packet.seat:
                seat = s
                break
        if seat is None and model.seats:
            seat = model.seats[0]
    if seat is None:
        return None

    ac_fwd, ac_up, ac_right = aircraft_basis(*packet.own_att)
    cam_in_ac = _in_basis(_sub(packet.cam_pos, packet.own_pos), ac_fwd, ac_up, ac_right)
    eye_in_cockpit = _sub(cam_in_ac, seat.origin)
    offset = _sub(eye_in_cockpit, seat.eye_point)

    # Reject external cameras (F2/F3/F10)
    for axis in range(3):
        if offset[axis] < seat.lower[axis] - seat_allowance_m or offset[axis] > seat.upper[axis] + seat_allowance_m:
            return None

    f = _norm(_in_basis(packet.cam_fwd, ac_fwd, ac_up, ac_right))
    u_raw = _in_basis(packet.cam_up, ac_fwd, ac_up, ac_right)
    if f is None:
        return None
    r = _norm(_cross(f, u_raw))
    if r is None:
        return None
    u = _cross(r, f)

    projected: list[ProjectedControl] = []
    for ctrl in model.controls:
        rel = _sub(ctrl.position, eye_in_cockpit)
        fwd = _dot(rel, f)
        if fwd <= 0.08 or fwd > 3.5:
            continue
        right = _dot(rel, r)
        up = _dot(rel, u)
        tx = right / fwd
        ty = up / fwd
        # Keep only controls reasonably within VR FOV (~±65 deg)
        if abs(tx) > 2.2 or abs(ty) > 1.8:
            continue
        ray = _norm((right, up, -fwd))
        if ray is None:
            continue
        dist = math.sqrt(right * right + up * up + fwd * fwd)
        projected.append(
            ProjectedControl(
                name=ctrl.name,
                hint=ctrl.hint,
                tx=tx,
                ty=ty,
                ray=ray,
                distance_m=dist,
            )
        )
    return projected


class CockpitSnapper:
    """UDP receiver + hysteresis angular snapper for DCS 3D cockpit controls."""

    def __init__(
        self,
        catalog: CockpitCatalog,
        host: str = "127.0.0.1",
        port: int = 29778,
        enter_deg: float = 2.2,
        exit_deg: float = 3.2,
        stale_sec: float = 0.35,
    ) -> None:
        self.catalog = catalog
        self.host = host
        self.port = port
        self.enter_deg = enter_deg
        self.exit_deg = exit_deg
        self.stale_sec = stale_sec
        self._sock: socket.socket | None = None
        self._latest_packet: CockpitPosePacket | None = None
        self._locked_control: str | None = None

    def open(self) -> None:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 65536)
        s.bind((self.host, self.port))
        s.setblocking(False)
        self._sock = s

    def close(self) -> None:
        if self._sock is not None:
            self._sock.close()
            self._sock = None

    def poll_udp(self) -> None:
        if self._sock is None:
            return
        last_data: bytes | None = None
        while True:
            try:
                data, _ = self._sock.recvfrom(4096)
                last_data = data
            except BlockingIOError:
                break
            except OSError:
                break
        if last_data is not None:
            pkt = parse_cockpit_packet(last_data)
            if pkt is not None:
                self._latest_packet = pkt
                if pkt.state != "COCKPIT":
                    self._locked_control = None

    def evaluate(
        self,
        gaze_tx: float,
        gaze_ty: float,
        enabled: bool = True,
        now_s: float | None = None,
    ) -> SnapResult:
        now = time.monotonic() if now_s is None else now_s
        pkt = self._latest_packet
        if pkt is None or (now - pkt.received_at) > self.stale_sec:
            self._locked_control = None
            return SnapResult(state="IDLE")
        if pkt.state != "COCKPIT":
            self._locked_control = None
            return SnapResult(state=pkt.state)

        model = self.catalog.find(pkt.aircraft)
        if model is None:
            self._locked_control = None
            return SnapResult(aircraft=pkt.aircraft, state="NO_MAP", paired=pkt.paired)

        projected = project_controls_to_view(pkt, model)
        if projected is None:
            self._locked_control = None
            return SnapResult(aircraft=pkt.aircraft, state="EXT_VIEW", paired=pkt.paired)

        if not enabled or not projected:
            self._locked_control = None
            return SnapResult(
                aircraft=pkt.aircraft,
                state="READY" if enabled else "OFF",
                candidates=len(projected),
                paired=pkt.paired,
                projected=projected,
            )

        eye_ray = _norm((gaze_tx, gaze_ty, -1.0))
        if eye_ray is None:
            return SnapResult(
                aircraft=pkt.aircraft,
                state="READY",
                candidates=len(projected),
                paired=pkt.paired,
                projected=projected,
            )

        best_ctrl: ProjectedControl | None = None
        best_deg = 180.0
        locked_ctrl: ProjectedControl | None = None
        locked_deg = 180.0

        for ctrl in projected:
            cos_ang = max(-1.0, min(1.0, _dot(eye_ray, ctrl.ray)))
            deg = math.degrees(math.acos(cos_ang))
            if deg < best_deg:
                best_deg = deg
                best_ctrl = ctrl
            if self._locked_control is not None and ctrl.name == self._locked_control:
                locked_ctrl = ctrl
                locked_deg = deg

        chosen: ProjectedControl | None = None
        chosen_deg = 180.0

        if locked_ctrl is not None and locked_deg <= max(self.enter_deg, self.exit_deg):
            # Stay magnetically locked unless another switch is decisively closer inside enter radius
            if best_ctrl is not None and best_ctrl.name != locked_ctrl.name and best_deg <= self.enter_deg and (best_deg + 0.55) < locked_deg:
                chosen = best_ctrl
                chosen_deg = best_deg
            else:
                chosen = locked_ctrl
                chosen_deg = locked_deg
        elif best_ctrl is not None and best_deg <= self.enter_deg:
            chosen = best_ctrl
            chosen_deg = best_deg

        if chosen is None:
            self._locked_control = None
            return SnapResult(
                aircraft=pkt.aircraft,
                state="READY",
                candidates=len(projected),
                paired=pkt.paired,
                projected=projected,
            )

        self._locked_control = chosen.name
        return SnapResult(
            snapped=True,
            control_name=chosen.name,
            control_hint=chosen.hint,
            snap_tx=chosen.tx,
            snap_ty=chosen.ty,
            angle_deg=chosen_deg,
            aircraft=pkt.aircraft,
            state="SNAP",
            candidates=len(projected),
            paired=pkt.paired,
            projected=projected,
        )
