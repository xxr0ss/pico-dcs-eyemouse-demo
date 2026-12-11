"""Native 3D OpenXR Eye-Gaze Receiver (XR_EXT_eye_gaze_interaction + xrLocateViews FOV).

Connects directly to PICO's native PC OpenXR runtime (PicoStreaming-OpenXR) via
XR_MND_headless, reading physical 3D gaze direction (gx, gy, gz) in VIEW space
and projecting onto the tangent plane (tx = gx / -gz, ty = gy / -gz) normalized
by the exact HMD eye frustum tangents from xrLocateViews.
"""

from __future__ import annotations

import ctypes
from ctypes import (
    POINTER,
    Structure,
    byref,
    c_char,
    c_char_p,
    c_float,
    c_int32,
    c_int64,
    c_size_t,
    c_uint8,
    c_uint32,
    c_uint64,
    c_void_p,
    cast,
    sizeof,
)
from dataclasses import dataclass
import json
import math
import os
from pathlib import Path
import time
import winreg

from .pico_udp import EyeSample

DEFAULT_PICO_OPENXR_DLL = (
    r"C:\Program Files\PICO Streaming Service\openxr_runtime_pc\PicoStreamingXRRuntime\picostreaming-openxr.dll"
)

# OpenXR constants
XR_NULL_HANDLE = 0
XR_NULL_PATH = 0
XR_LOADER_INTERFACE_STRUCT_LOADER_INFO = 1
XR_LOADER_INTERFACE_STRUCT_RUNTIME_REQUEST = 3
XR_TYPE_INSTANCE_CREATE_INFO = 3
XR_TYPE_SYSTEM_GET_INFO = 4
XR_TYPE_SYSTEM_PROPERTIES = 5
XR_TYPE_VIEW_LOCATE_INFO = 6
XR_TYPE_VIEW = 7
XR_TYPE_SESSION_CREATE_INFO = 8
XR_TYPE_SESSION_BEGIN_INFO = 10
XR_TYPE_VIEW_STATE = 11
XR_TYPE_EVENT_DATA_BUFFER = 16
XR_TYPE_EVENT_DATA_SESSION_STATE_CHANGED = 18
XR_TYPE_ACTION_SET_CREATE_INFO = 28
XR_TYPE_ACTION_CREATE_INFO = 29
XR_TYPE_REFERENCE_SPACE_CREATE_INFO = 37
XR_TYPE_ACTION_SPACE_CREATE_INFO = 38
XR_TYPE_SPACE_LOCATION = 42
XR_TYPE_INTERACTION_PROFILE_SUGGESTED_BINDING = 51
XR_TYPE_SESSION_ACTION_SETS_ATTACH_INFO = 57
XR_TYPE_ACTIVE_ACTION_SET = 58
XR_TYPE_ACTIONS_SYNC_INFO = 59
XR_TYPE_SYSTEM_EYE_GAZE_INTERACTION_PROPERTIES_EXT = 1000030000
XR_TYPE_EYE_GAZE_SAMPLE_TIME_EXT = 1000030001

XR_FORM_FACTOR_HEAD_MOUNTED_DISPLAY = 1
XR_VIEW_CONFIGURATION_TYPE_PRIMARY_STEREO = 2
XR_REFERENCE_SPACE_TYPE_VIEW = 1
XR_ACTION_TYPE_POSE_INPUT = 4
XR_SPACE_LOCATION_ORIENTATION_VALID_BIT = 0x00000001
XR_SPACE_LOCATION_ORIENTATION_TRACKED_BIT = 0x00000004


def _xr_ver(major: int, minor: int, patch: int) -> int:
    return ((major & 0xFFFF) << 48) | ((minor & 0xFFFF) << 32) | (patch & 0xFFFFFFFF)


class _XrNegotiateLoaderInfo(Structure):
    _fields_ = [
        ("structType", c_int32),
        ("structVersion", c_uint32),
        ("structSize", c_size_t),
        ("minInterfaceVersion", c_uint32),
        ("maxInterfaceVersion", c_uint32),
        ("minApiVersion", c_uint64),
        ("maxApiVersion", c_uint64),
    ]


class _XrNegotiateRuntimeRequest(Structure):
    _fields_ = [
        ("structType", c_int32),
        ("structVersion", c_uint32),
        ("structSize", c_size_t),
        ("runtimeInterfaceVersion", c_uint32),
        ("runtimeApiVersion", c_uint64),
        ("getInstanceProcAddr", c_void_p),
    ]


class _XrApplicationInfo(Structure):
    _fields_ = [
        ("applicationName", c_char * 128),
        ("applicationVersion", c_uint32),
        ("engineName", c_char * 128),
        ("engineVersion", c_uint32),
        ("apiVersion", c_uint64),
    ]


class _XrInstanceCreateInfo(Structure):
    _fields_ = [
        ("type", c_int32),
        ("next", c_void_p),
        ("createFlags", c_uint64),
        ("applicationInfo", _XrApplicationInfo),
        ("enabledApiLayerCount", c_uint32),
        ("enabledApiLayerNames", POINTER(c_char_p)),
        ("enabledExtensionCount", c_uint32),
        ("enabledExtensionNames", POINTER(c_char_p)),
    ]


class _XrSystemGetInfo(Structure):
    _fields_ = [("type", c_int32), ("next", c_void_p), ("formFactor", c_int32)]


class _XrSystemEyeGazeInteractionPropertiesEXT(Structure):
    _fields_ = [("type", c_int32), ("next", c_void_p), ("supportsEyeGazeInteraction", c_uint32)]


class _XrSystemGraphicsProperties(Structure):
    _fields_ = [("h", c_uint32), ("w", c_uint32), ("layers", c_uint32)]


class _XrSystemTrackingProperties(Structure):
    _fields_ = [("ori", c_uint32), ("pos", c_uint32)]


class _XrSystemProperties(Structure):
    _fields_ = [
        ("type", c_int32),
        ("next", c_void_p),
        ("systemId", c_uint64),
        ("vendorId", c_uint32),
        ("systemName", c_char * 256),
        ("graphicsProperties", _XrSystemGraphicsProperties),
        ("trackingProperties", _XrSystemTrackingProperties),
    ]


class _XrQuaternionf(Structure):
    _fields_ = [("x", c_float), ("y", c_float), ("z", c_float), ("w", c_float)]


class _XrVector3f(Structure):
    _fields_ = [("x", c_float), ("y", c_float), ("z", c_float)]


class _XrPosef(Structure):
    _fields_ = [("orientation", _XrQuaternionf), ("position", _XrVector3f)]


class _XrFovf(Structure):
    _fields_ = [("angleLeft", c_float), ("angleRight", c_float), ("angleUp", c_float), ("angleDown", c_float)]


class _XrView(Structure):
    _fields_ = [("type", c_int32), ("next", c_void_p), ("pose", _XrPosef), ("fov", _XrFovf)]


class _XrViewLocateInfo(Structure):
    _fields_ = [
        ("type", c_int32),
        ("next", c_void_p),
        ("viewConfigurationType", c_int32),
        ("displayTime", c_int64),
        ("space", c_uint64),
    ]


class _XrViewState(Structure):
    _fields_ = [("type", c_int32), ("next", c_void_p), ("viewStateFlags", c_uint64)]


class _XrSessionCreateInfo(Structure):
    _fields_ = [("type", c_int32), ("next", c_void_p), ("createFlags", c_uint64), ("systemId", c_uint64)]


class _XrSessionBeginInfo(Structure):
    _fields_ = [("type", c_int32), ("next", c_void_p), ("primaryViewConfigurationType", c_int32)]


class _XrActionSetCreateInfo(Structure):
    _fields_ = [
        ("type", c_int32),
        ("next", c_void_p),
        ("actionSetName", c_char * 64),
        ("localizedActionSetName", c_char * 128),
        ("priority", c_uint32),
    ]


class _XrActionCreateInfo(Structure):
    _fields_ = [
        ("type", c_int32),
        ("next", c_void_p),
        ("actionName", c_char * 64),
        ("actionType", c_int32),
        ("countSubactionPaths", c_uint32),
        ("subactionPaths", POINTER(c_uint64)),
        ("localizedActionName", c_char * 128),
    ]


class _XrActionSuggestedBinding(Structure):
    _fields_ = [("action", c_uint64), ("binding", c_uint64)]


class _XrInteractionProfileSuggestedBinding(Structure):
    _fields_ = [
        ("type", c_int32),
        ("next", c_void_p),
        ("interactionProfile", c_uint64),
        ("countSuggestedBindings", c_uint32),
        ("suggestedBindings", POINTER(_XrActionSuggestedBinding)),
    ]


class _XrSessionActionSetsAttachInfo(Structure):
    _fields_ = [
        ("type", c_int32),
        ("next", c_void_p),
        ("countActionSets", c_uint32),
        ("actionSets", POINTER(c_uint64)),
    ]


class _XrActionSpaceCreateInfo(Structure):
    _fields_ = [
        ("type", c_int32),
        ("next", c_void_p),
        ("action", c_uint64),
        ("subactionPath", c_uint64),
        ("poseInActionSpace", _XrPosef),
    ]


class _XrReferenceSpaceCreateInfo(Structure):
    _fields_ = [
        ("type", c_int32),
        ("next", c_void_p),
        ("referenceSpaceType", c_int32),
        ("poseInReferenceSpace", _XrPosef),
    ]


class _XrEyeGazeSampleTimeEXT(Structure):
    _fields_ = [("type", c_int32), ("next", c_void_p), ("time", c_int64)]


class _XrSpaceLocation(Structure):
    _fields_ = [
        ("type", c_int32),
        ("next", c_void_p),
        ("locationFlags", c_uint64),
        ("pose", _XrPosef),
    ]


class _XrActiveActionSet(Structure):
    _fields_ = [("actionSet", c_uint64), ("subactionPath", c_uint64)]


class _XrActionsSyncInfo(Structure):
    _fields_ = [
        ("type", c_int32),
        ("next", c_void_p),
        ("countActiveActionSets", c_uint32),
        ("activeActionSets", POINTER(_XrActiveActionSet)),
    ]


class _XrEventDataBuffer(Structure):
    _fields_ = [("type", c_int32), ("next", c_void_p), ("varying", c_uint8 * 4000)]


class _XrEventDataSessionStateChanged(Structure):
    _fields_ = [
        ("type", c_int32),
        ("next", c_void_p),
        ("session", c_uint64),
        ("state", c_int32),
        ("time", c_int64),
    ]


@dataclass(slots=True)
class HmdFovInfo:
    tan_left: float     # negative (e.g. -tan(52.5°))
    tan_right: float    # positive (e.g. +tan(52.5°))
    tan_up: float       # positive (e.g. +tan(43.1°))
    tan_down: float     # negative (e.g. -tan(43.1°))

    @property
    def half_tan_x(self) -> float:
        return 0.5 * (self.tan_right - self.tan_left)

    @property
    def half_tan_y(self) -> float:
        return 0.5 * (self.tan_up - self.tan_down)


def resolve_openxr_runtime_dll() -> str:
    """Resolve active OpenXR runtime DLL from registry, falling back to PicoStreamingXRRuntime."""
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Khronos\OpenXR\1") as k:
            manifest_path, _ = winreg.QueryValueEx(k, "ActiveRuntime")
        if manifest_path and os.path.isfile(manifest_path):
            manifest = json.loads(Path(manifest_path).read_text(encoding="utf-8"))
            lib = manifest.get("runtime", {}).get("library_path")
            if lib:
                if not os.path.isabs(lib):
                    lib = str((Path(manifest_path).parent / lib).resolve())
                if os.path.isfile(lib):
                    return lib
    except OSError:
        pass
    return DEFAULT_PICO_OPENXR_DLL


def gaze_quat_to_tangent_norm(q: _XrQuaternionf, fov: HmdFovInfo) -> tuple[float, float, float, float]:
    """Convert OpenXR gaze quaternion in VIEW space to FOV-normalized coordinates.

    Returns (raw_x, raw_y, yaw_deg, pitch_deg) where:
      - raw_x in [-1, +1] spans [tan_left, tan_right] (+ = looking RIGHT)
      - raw_y in [-1, +1] spans [tan_up, tan_down] (+ = looking DOWN, matching screen +Y)
    """
    gx = -2.0 * (q.x * q.z + q.w * q.y)
    gy = 2.0 * (q.w * q.x - q.y * q.z)
    gz = -(1.0 - 2.0 * (q.x * q.x + q.y * q.y))
    neg_gz = max(0.15, -gz)
    tx = gx / neg_gz
    ty = gy / neg_gz

    raw_x = tx / max(0.2, fov.half_tan_x)
    raw_y = -ty / max(0.2, fov.half_tan_y)  # screen +Y is downward
    yaw_deg = math.degrees(math.atan2(gx, neg_gz))
    pitch_deg = math.degrees(math.atan2(gy, neg_gz))
    return raw_x, raw_y, yaw_deg, pitch_deg


class OpenXrEyeReceiver:
    """90 Hz physical 3D OpenXR eye-gaze receiver using XR_MND_headless."""

    def __init__(self, runtime_dll: str | None = None, target_hz: float = 90.0) -> None:
        self.runtime_dll = runtime_dll or resolve_openxr_runtime_dll()
        self.target_period = 1.0 / max(30.0, target_hz)
        self.fov = HmdFovInfo(
            tan_left=-math.tan(math.radians(52.5)),
            tan_right=math.tan(math.radians(52.5)),
            tan_up=math.tan(math.radians(43.11)),
            tan_down=-math.tan(math.radians(43.11)),
        )
        self.system_name = ""
        self.supports_eye_gaze = False
        self.session_state = 0
        self.current_hz = 0.0
        self.total_packets = 0
        self.last_yaw_deg = 0.0
        self.last_pitch_deg = 0.0

        self._rt_dll = None
        self._instance = 0
        self._session = 0
        self._action_set = 0
        self._gaze_space = 0
        self._view_space = 0
        self._running = False
        self._fov_queried = False
        self._fns: dict[str, object] = {}
        self._kernel32 = ctypes.WinDLL("kernel32")
        self._last_poll_t = 0.0
        self._last_valid_xy = (0.0, 0.0)
        self._hz_win_start = time.monotonic()
        self._hz_win_count = 0

    def open(self) -> None:
        if not os.path.isfile(self.runtime_dll):
            raise FileNotFoundError(f"OpenXR runtime DLL not found: {self.runtime_dll}")

        os.add_dll_directory(os.path.dirname(self.runtime_dll))
        self._rt_dll = ctypes.WinDLL(self.runtime_dll)
        neg = self._rt_dll.xrNegotiateLoaderRuntimeInterface
        neg.argtypes = [POINTER(_XrNegotiateLoaderInfo), POINTER(_XrNegotiateRuntimeRequest)]
        neg.restype = c_int32

        li = _XrNegotiateLoaderInfo(
            structType=XR_LOADER_INTERFACE_STRUCT_LOADER_INFO,
            structVersion=1,
            structSize=sizeof(_XrNegotiateLoaderInfo),
            minInterfaceVersion=1,
            maxInterfaceVersion=1,
            minApiVersion=_xr_ver(1, 0, 0),
            maxApiVersion=_xr_ver(1, 1, 0xFFFFFFFF),
        )
        rr = _XrNegotiateRuntimeRequest(
            structType=XR_LOADER_INTERFACE_STRUCT_RUNTIME_REQUEST,
            structVersion=1,
            structSize=sizeof(_XrNegotiateRuntimeRequest),
        )
        res = neg(byref(li), byref(rr))
        if res != 0 or not rr.getInstanceProcAddr:
            raise RuntimeError(f"xrNegotiateLoaderRuntimeInterface failed: {res}")

        get_proc = ctypes.WINFUNCTYPE(c_int32, c_uint64, c_char_p, POINTER(c_void_p))(rr.getInstanceProcAddr)

        def fn(inst: int, name: str, restype, *argtypes):
            fp = c_void_p()
            r = get_proc(inst, name.encode("ascii"), byref(fp))
            if r != 0 or not fp.value:
                raise RuntimeError(f"Could not resolve OpenXR function {name} (r={r})")
            return ctypes.WINFUNCTYPE(restype, *argtypes)(fp.value)

        exts = (c_char_p * 3)(
            b"XR_EXT_eye_gaze_interaction",
            b"XR_MND_headless",
            b"XR_KHR_win32_convert_performance_counter_time",
        )
        ci = _XrInstanceCreateInfo(
            type=XR_TYPE_INSTANCE_CREATE_INFO,
            next=None,
            createFlags=0,
            applicationInfo=_XrApplicationInfo(
                applicationName=b"PicoDcsEyeMouse",
                applicationVersion=1,
                engineName=b"PicoDcsEyeMouse",
                engineVersion=1,
                apiVersion=_xr_ver(1, 0, 0),
            ),
            enabledApiLayerCount=0,
            enabledApiLayerNames=None,
            enabledExtensionCount=3,
            enabledExtensionNames=exts,
        )
        inst = c_uint64(0)
        r = fn(XR_NULL_HANDLE, "xrCreateInstance", c_int32, POINTER(_XrInstanceCreateInfo), POINTER(c_uint64))(
            byref(ci), byref(inst)
        )
        if r != 0:
            raise RuntimeError(f"xrCreateInstance failed: XrResult={r}")
        self._instance = inst.value

        sys_id = c_uint64(0)
        r = fn(self._instance, "xrGetSystem", c_int32, c_uint64, POINTER(_XrSystemGetInfo), POINTER(c_uint64))(
            self._instance,
            byref(_XrSystemGetInfo(XR_TYPE_SYSTEM_GET_INFO, None, XR_FORM_FACTOR_HEAD_MOUNTED_DISPLAY)),
            byref(sys_id),
        )
        if r != 0:
            self.close()
            raise RuntimeError(f"xrGetSystem(HMD) failed: XrResult={r}")

        eye_props = _XrSystemEyeGazeInteractionPropertiesEXT(XR_TYPE_SYSTEM_EYE_GAZE_INTERACTION_PROPERTIES_EXT, None, 0)
        sys_props = _XrSystemProperties(type=XR_TYPE_SYSTEM_PROPERTIES, next=ctypes.addressof(eye_props))
        fn(self._instance, "xrGetSystemProperties", c_int32, c_uint64, c_uint64, POINTER(_XrSystemProperties))(
            self._instance, sys_id.value, byref(sys_props)
        )
        self.system_name = sys_props.systemName.decode("utf-8", errors="replace")
        self.supports_eye_gaze = bool(eye_props.supportsEyeGazeInteraction)
        if not self.supports_eye_gaze:
            self.close()
            raise RuntimeError(
                f"Active OpenXR runtime ({self.system_name}) reports supportsEyeGazeInteraction=False. "
                "Switch PICO Connect to its native OpenXR runtime."
            )

        sess = c_uint64(0)
        r = fn(self._instance, "xrCreateSession", c_int32, c_uint64, POINTER(_XrSessionCreateInfo), POINTER(c_uint64))(
            self._instance,
            byref(_XrSessionCreateInfo(XR_TYPE_SESSION_CREATE_INFO, None, 0, sys_id.value)),
            byref(sess),
        )
        if r != 0:
            self.close()
            raise RuntimeError(f"xrCreateSession(headless) failed: XrResult={r}")
        self._session = sess.value

        str_to_path = fn(self._instance, "xrStringToPath", c_int32, c_uint64, c_char_p, POINTER(c_uint64))
        create_as = fn(self._instance, "xrCreateActionSet", c_int32, c_uint64, POINTER(_XrActionSetCreateInfo), POINTER(c_uint64))
        create_act = fn(self._instance, "xrCreateAction", c_int32, c_uint64, POINTER(_XrActionCreateInfo), POINTER(c_uint64))
        suggest = fn(self._instance, "xrSuggestInteractionProfileBindings", c_int32, c_uint64, POINTER(_XrInteractionProfileSuggestedBinding))
        attach = fn(self._instance, "xrAttachSessionActionSets", c_int32, c_uint64, POINTER(_XrSessionActionSetsAttachInfo))
        create_act_space = fn(self._instance, "xrCreateActionSpace", c_int32, c_uint64, POINTER(_XrActionSpaceCreateInfo), POINTER(c_uint64))
        create_ref_space = fn(self._instance, "xrCreateReferenceSpace", c_int32, c_uint64, POINTER(_XrReferenceSpaceCreateInfo), POINTER(c_uint64))

        action_set = c_uint64(0)
        create_as(
            self._instance,
            byref(_XrActionSetCreateInfo(XR_TYPE_ACTION_SET_CREATE_INFO, None, b"dcs_eye", b"DCS Eye", 0)),
            byref(action_set),
        )
        self._action_set = action_set.value

        gaze_act = c_uint64(0)
        create_act(
            self._action_set,
            byref(_XrActionCreateInfo(XR_TYPE_ACTION_CREATE_INFO, None, b"gaze", XR_ACTION_TYPE_POSE_INPUT, 0, None, b"Gaze")),
            byref(gaze_act),
        )

        prof = c_uint64(0)
        gpath = c_uint64(0)
        str_to_path(self._instance, b"/interaction_profiles/ext/eye_gaze_interaction", byref(prof))
        str_to_path(self._instance, b"/user/eyes_ext/input/gaze_ext/pose", byref(gpath))
        bind = _XrActionSuggestedBinding(gaze_act.value, gpath.value)
        suggest(
            self._instance,
            byref(_XrInteractionProfileSuggestedBinding(
                XR_TYPE_INTERACTION_PROFILE_SUGGESTED_BINDING, None, prof.value, 1, ctypes.pointer(bind)
            )),
        )
        attach(
            self._session,
            byref(_XrSessionActionSetsAttachInfo(
                XR_TYPE_SESSION_ACTION_SETS_ATTACH_INFO, None, 1, ctypes.pointer(action_set)
            )),
        )

        ident = _XrPosef(_XrQuaternionf(0, 0, 0, 1), _XrVector3f(0, 0, 0))
        gs = c_uint64(0)
        vs = c_uint64(0)
        create_act_space(
            self._session,
            byref(_XrActionSpaceCreateInfo(XR_TYPE_ACTION_SPACE_CREATE_INFO, None, gaze_act.value, XR_NULL_PATH, ident)),
            byref(gs),
        )
        create_ref_space(
            self._session,
            byref(_XrReferenceSpaceCreateInfo(XR_TYPE_REFERENCE_SPACE_CREATE_INFO, None, XR_REFERENCE_SPACE_TYPE_VIEW, ident)),
            byref(vs),
        )
        self._gaze_space = gs.value
        self._view_space = vs.value

        self._fns = {
            "poll_event": fn(self._instance, "xrPollEvent", c_int32, c_uint64, POINTER(_XrEventDataBuffer)),
            "begin_sess": fn(self._instance, "xrBeginSession", c_int32, c_uint64, POINTER(_XrSessionBeginInfo)),
            "sync_acts": fn(self._instance, "xrSyncActions", c_int32, c_uint64, POINTER(_XrActionsSyncInfo)),
            "locate_space": fn(self._instance, "xrLocateSpace", c_int32, c_uint64, c_uint64, c_int64, POINTER(_XrSpaceLocation)),
            "locate_views": fn(self._instance, "xrLocateViews", c_int32, c_uint64, POINTER(_XrViewLocateInfo), POINTER(_XrViewState), c_uint32, POINTER(c_uint32), POINTER(_XrView)),
            "qpc_to_xr": fn(self._instance, "xrConvertWin32PerformanceCounterToTimeKHR", c_int32, c_uint64, POINTER(c_int64), POINTER(c_int64)),
            "destroy_sess": fn(self._instance, "xrDestroySession", c_int32, c_uint64),
            "destroy_inst": fn(self._instance, "xrDestroyInstance", c_int32, c_uint64),
        }

    def close(self) -> None:
        if self._session and "destroy_sess" in self._fns:
            try:
                self._fns["destroy_sess"](self._session)
            except Exception:
                pass
        self._session = 0
        if self._instance and "destroy_inst" in self._fns:
            try:
                self._fns["destroy_inst"](self._instance)
            except Exception:
                pass
        self._instance = 0
        self._running = False

    def _now_xr_time(self) -> int:
        qpc = c_int64(0)
        xrt = c_int64(0)
        self._kernel32.QueryPerformanceCounter(byref(qpc))
        self._fns["qpc_to_xr"](self._instance, byref(qpc), byref(xrt))
        return xrt.value

    def _try_query_fov(self, xrt: int) -> None:
        if self._fov_queried:
            return
        vstate = _XrViewState(type=XR_TYPE_VIEW_STATE)
        views = (_XrView * 2)()
        views[0].type = XR_TYPE_VIEW
        views[1].type = XR_TYPE_VIEW
        cnt = c_uint32(0)
        r = self._fns["locate_views"](
            self._session,
            byref(_XrViewLocateInfo(XR_TYPE_VIEW_LOCATE_INFO, None, XR_VIEW_CONFIGURATION_TYPE_PRIMARY_STEREO, xrt, self._view_space)),
            byref(vstate),
            2,
            byref(cnt),
            views,
        )
        if r == 0 and cnt.value == 2:
            # Combined symmetric binocular FOV frustum
            l_ang = min(views[0].fov.angleLeft, views[1].fov.angleLeft)
            r_ang = max(views[0].fov.angleRight, views[1].fov.angleRight)
            u_ang = max(views[0].fov.angleUp, views[1].fov.angleUp)
            d_ang = min(views[0].fov.angleDown, views[1].fov.angleDown)
            if (r_ang - l_ang) > 0.2 and (u_ang - d_ang) > 0.2:
                self.fov = HmdFovInfo(
                    tan_left=math.tan(l_ang),
                    tan_right=math.tan(r_ang),
                    tan_up=math.tan(u_ang),
                    tan_down=math.tan(d_ang),
                )
                self._fov_queried = True

    def read_latest(self) -> EyeSample | None:
        """Poll OpenXR events + 3D gaze pose paced to ~90 Hz."""
        now = time.monotonic()
        wait = self.target_period - (now - self._last_poll_t)
        if wait > 0.001:
            time.sleep(wait)
        now = time.monotonic()
        self._last_poll_t = now

        # Pump OpenXR session events
        ev = _XrEventDataBuffer(type=XR_TYPE_EVENT_DATA_BUFFER)
        while self._fns["poll_event"](self._instance, byref(ev)) == 0:
            if ev.type == XR_TYPE_EVENT_DATA_SESSION_STATE_CHANGED:
                sc = cast(byref(ev), POINTER(_XrEventDataSessionStateChanged)).contents
                self.session_state = sc.state
                if sc.state == 2 and not self._running:
                    rb = self._fns["begin_sess"](
                        self._session,
                        byref(_XrSessionBeginInfo(XR_TYPE_SESSION_BEGIN_INFO, None, XR_VIEW_CONFIGURATION_TYPE_PRIMARY_STEREO)),
                    )
                    self._running = (rb == 0)
            ev.type = XR_TYPE_EVENT_DATA_BUFFER

        if not self._running:
            return None

        xrt = self._now_xr_time()
        self._try_query_fov(xrt)

        aas = _XrActiveActionSet(self._action_set, XR_NULL_PATH)
        self._fns["sync_acts"](
            self._session,
            byref(_XrActionsSyncInfo(XR_TYPE_ACTIONS_SYNC_INFO, None, 1, ctypes.pointer(aas))),
        )

        st = _XrEyeGazeSampleTimeEXT(XR_TYPE_EYE_GAZE_SAMPLE_TIME_EXT, None, 0)
        loc = _XrSpaceLocation(type=XR_TYPE_SPACE_LOCATION, next=ctypes.addressof(st))
        self._fns["locate_space"](self._gaze_space, self._view_space, xrt, byref(loc))

        ori_valid = bool(loc.locationFlags & XR_SPACE_LOCATION_ORIENTATION_VALID_BIT)
        ori_tracked = bool(loc.locationFlags & XR_SPACE_LOCATION_ORIENTATION_TRACKED_BIT)

        self._hz_win_count += 1
        elapsed = now - self._hz_win_start
        if elapsed >= 0.5:
            self.current_hz = self._hz_win_count / elapsed
            self._hz_win_start = now
            self._hz_win_count = 0

        if ori_valid and ori_tracked:
            raw_x, raw_y, yaw_deg, pitch_deg = gaze_quat_to_tangent_norm(loc.pose.orientation, self.fov)
            self._last_valid_xy = (raw_x, raw_y)
            self.last_yaw_deg = yaw_deg
            self.last_pitch_deg = pitch_deg
            self.total_packets += 1
            return EyeSample(
                timestamp_s=now,
                packet_ts=st.time,
                raw_x=raw_x,
                raw_y=raw_y,
                blink_l=0.0,
                blink_r=0.0,
                look_left=max(0.0, -raw_x),
                look_right=max(0.0, raw_x),
                look_up=max(0.0, -raw_y),
                look_down=max(0.0, raw_y),
            )

        # When eyes close / blink, OpenXR gaze loses tracked/valid bit -> trigger blink-freeze cleanly!
        if self.total_packets > 0:
            return EyeSample(
                timestamp_s=now,
                packet_ts=st.time,
                raw_x=self._last_valid_xy[0],
                raw_y=self._last_valid_xy[1],
                blink_l=1.0,
                blink_r=1.0,
                look_left=0.0,
                look_right=0.0,
                look_up=0.0,
                look_down=0.0,
            )
        return None
