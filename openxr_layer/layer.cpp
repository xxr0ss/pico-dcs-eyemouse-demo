// XR_APILAYER_PICO_dcs_gaze
// Ultra-thin OpenXR API Layer that runs inside DCS.exe's focused OpenXR session
// and streams true 3D eye-gaze rays (XR_FB_eye_tracking_social + Quad-Views fovea fallback)
// plus exact per-frame eye FOV to localhost UDP 127.0.0.1:29777.

#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <d3d11.h>

#include <atomic>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <string>
#include <vector>

#pragma comment(lib, "ws2_32.lib")

// =============================================================================
// Minimal OpenXR 1.0/1.1 ABI Definitions (Windows x64)
// =============================================================================

#define XRAPI_CALL __stdcall
#define XR_SUCCESS 0
#define XR_ERROR_INITIALIZATION_FAILED -2
#define XR_ERROR_FUNCTION_UNSUPPORTED -7
#define XR_NULL_HANDLE 0

typedef int32_t  XrResult;
typedef uint32_t XrBool32;
typedef uint64_t XrVersion;
typedef uint64_t XrFlags64;
typedef int64_t  XrTime;
typedef int64_t  XrDuration;
typedef uint64_t XrSystemId;
typedef uint64_t XrInstance;
typedef uint64_t XrSession;
typedef uint64_t XrSpace;
typedef uint64_t XrSwapchain;
typedef uint64_t XrEyeTrackerFB;
typedef int32_t  XrStructureType;

static constexpr XrDuration XR_INFINITE_DURATION = 0x7fffffffffffffffLL;

static constexpr XrVersion XR_MAKE_VER(uint16_t maj, uint16_t min, uint32_t pat) {
    return (static_cast<XrVersion>(maj) << 48) |
           (static_cast<XrVersion>(min) << 32) |
           static_cast<XrVersion>(pat);
}

enum XrLoaderInterfaceStructs : int32_t {
    XR_LOADER_INTERFACE_STRUCT_UNINTIALIZED          = 0,
    XR_LOADER_INTERFACE_STRUCT_LOADER_INFO           = 1,
    XR_LOADER_INTERFACE_STRUCT_API_LAYER_REQUEST     = 2,
    XR_LOADER_INTERFACE_STRUCT_RUNTIME_REQUEST       = 3,
    XR_LOADER_INTERFACE_STRUCT_API_LAYER_CREATE_INFO = 4,
    XR_LOADER_INTERFACE_STRUCT_API_LAYER_NEXT_INFO   = 5,
};

static constexpr uint32_t XR_CURRENT_LOADER_API_LAYER_VERSION = 1;
static constexpr uint32_t XR_API_LAYER_INFO_STRUCT_VERSION    = 1;
static constexpr size_t   XR_MAX_API_LAYER_NAME_SIZE          = 256;
static constexpr size_t   XR_API_LAYER_MAX_SETTINGS_PATH_SIZE = 512;

static constexpr XrStructureType XR_TYPE_INSTANCE_CREATE_INFO           = 3;
static constexpr XrStructureType XR_TYPE_VIEW_LOCATE_INFO               = 6;
static constexpr XrStructureType XR_TYPE_VIEW                           = 7;
static constexpr XrStructureType XR_TYPE_SESSION_CREATE_INFO            = 8;
static constexpr XrStructureType XR_TYPE_SWAPCHAIN_CREATE_INFO          = 9;
static constexpr XrStructureType XR_TYPE_VIEW_STATE                     = 11;
static constexpr XrStructureType XR_TYPE_FRAME_END_INFO                 = 12;
static constexpr XrStructureType XR_TYPE_COMPOSITION_LAYER_QUAD         = 36;
static constexpr XrStructureType XR_TYPE_REFERENCE_SPACE_CREATE_INFO    = 37;
static constexpr XrStructureType XR_TYPE_SPACE_LOCATION                 = 42;
static constexpr XrStructureType XR_TYPE_SWAPCHAIN_IMAGE_ACQUIRE_INFO   = 55;
static constexpr XrStructureType XR_TYPE_SWAPCHAIN_IMAGE_WAIT_INFO      = 56;
static constexpr XrStructureType XR_TYPE_SWAPCHAIN_IMAGE_RELEASE_INFO   = 57;
static constexpr XrStructureType XR_TYPE_GRAPHICS_BINDING_D3D11_KHR     = 1000027000;
static constexpr XrStructureType XR_TYPE_SWAPCHAIN_IMAGE_D3D11_KHR      = 1000027001;
static constexpr XrStructureType XR_TYPE_EYE_TRACKER_CREATE_INFO_FB     = 1000202001;
static constexpr XrStructureType XR_TYPE_EYE_GAZES_INFO_FB              = 1000202002;
static constexpr XrStructureType XR_TYPE_EYE_GAZES_FB                   = 1000202003;

static constexpr XrFlags64 XR_SWAPCHAIN_USAGE_COLOR_ATTACHMENT_BIT = 0x00000001ULL;
static constexpr XrFlags64 XR_SWAPCHAIN_USAGE_SAMPLED_BIT          = 0x00000020ULL;
static constexpr XrFlags64 XR_COMPOSITION_LAYER_BLEND_TEXTURE_SOURCE_ALPHA_BIT = 0x00000002ULL;
static constexpr XrFlags64 XR_COMPOSITION_LAYER_UNPREMULTIPLIED_ALPHA_BIT      = 0x00000004ULL;
static constexpr int32_t   XR_EYE_VISIBILITY_BOTH                  = 0;

static constexpr int32_t XR_VIEW_CONFIGURATION_TYPE_PRIMARY_STEREO     = 2;
static constexpr int32_t XR_VIEW_CONFIGURATION_TYPE_PRIMARY_QUAD_VARJO = 1000037000;
static constexpr int32_t XR_REFERENCE_SPACE_TYPE_VIEW                  = 1;
static constexpr int32_t XR_REFERENCE_SPACE_TYPE_LOCAL                 = 2;
static constexpr XrFlags64 XR_SPACE_LOCATION_ORIENTATION_VALID_BIT     = 0x00000001ULL;
static constexpr XrFlags64 XR_SPACE_LOCATION_POSITION_VALID_BIT        = 0x00000002ULL;

typedef void (XRAPI_CALL *PFN_xrVoidFunction)(void);
typedef XrResult (XRAPI_CALL *PFN_xrGetInstanceProcAddr)(XrInstance, const char*, PFN_xrVoidFunction*);

struct XrApplicationInfo {
    char      applicationName[128];
    uint32_t  applicationVersion;
    char      engineName[128];
    uint32_t  engineVersion;
    XrVersion apiVersion;
};

struct XrInstanceCreateInfo {
    XrStructureType          type;
    const void*              next;
    XrFlags64                createFlags;
    XrApplicationInfo        applicationInfo;
    uint32_t                 enabledApiLayerCount;
    const char* const*       enabledApiLayerNames;
    uint32_t                 enabledExtensionCount;
    const char* const*       enabledExtensionNames;
};

struct XrApiLayerCreateInfo;
typedef XrResult (XRAPI_CALL *PFN_xrCreateApiLayerInstance)(
    const XrInstanceCreateInfo*, const XrApiLayerCreateInfo*, XrInstance*);

struct XrNegotiateLoaderInfo {
    XrLoaderInterfaceStructs structType;
    uint32_t                 structVersion;
    size_t                   structSize;
    uint32_t                 minInterfaceVersion;
    uint32_t                 maxInterfaceVersion;
    XrVersion                minApiVersion;
    XrVersion                maxApiVersion;
};

struct XrNegotiateApiLayerRequest {
    XrLoaderInterfaceStructs     structType;
    uint32_t                     structVersion;
    size_t                       structSize;
    uint32_t                     layerInterfaceVersion;
    XrVersion                    layerApiVersion;
    PFN_xrGetInstanceProcAddr    getInstanceProcAddr;
    PFN_xrCreateApiLayerInstance createApiLayerInstance;
};

struct XrApiLayerNextInfo {
    XrLoaderInterfaceStructs     structType;
    uint32_t                     structVersion;
    size_t                       structSize;
    char                         layerName[XR_MAX_API_LAYER_NAME_SIZE];
    PFN_xrGetInstanceProcAddr    nextGetInstanceProcAddr;
    PFN_xrCreateApiLayerInstance nextCreateApiLayerInstance;
    XrApiLayerNextInfo*          next;
};

struct XrApiLayerCreateInfo {
    XrLoaderInterfaceStructs structType;
    uint32_t                 structVersion;
    size_t                   structSize;
    void*                    loaderInstance;
    char                     settings_file_location[XR_API_LAYER_MAX_SETTINGS_PATH_SIZE];
    XrApiLayerNextInfo*      nextInfo;
};

struct XrQuaternionf { float x, y, z, w; };
struct XrVector3f    { float x, y, z; };
struct XrPosef       { XrQuaternionf orientation; XrVector3f position; };
struct XrFovf        { float angleLeft, angleRight, angleUp, angleDown; };

struct XrView {
    XrStructureType type;
    void*           next;
    XrPosef         pose;
    XrFovf          fov;
};

struct XrViewLocateInfo {
    XrStructureType type;
    const void*     next;
    int32_t         viewConfigurationType;
    XrTime          displayTime;
    XrSpace         space;
};

struct XrViewState {
    XrStructureType type;
    void*           next;
    XrFlags64       viewStateFlags;
};

struct XrSessionCreateInfo {
    XrStructureType type;
    const void*     next;
    XrFlags64       createFlags;
    XrSystemId      systemId;
};

struct XrReferenceSpaceCreateInfo {
    XrStructureType type;
    const void*     next;
    int32_t         referenceSpaceType;
    XrPosef         poseInReferenceSpace;
};

struct XrSpaceLocation {
    XrStructureType type;
    void*           next;
    XrFlags64       locationFlags;
    XrPosef         pose;
};

struct XrEyeTrackerCreateInfoFB {
    XrStructureType type;
    const void*     next;
};

struct XrEyeGazesInfoFB {
    XrStructureType type;
    const void*     next;
    XrSpace         baseSpace;
    XrTime          time;
};

struct XrEyeGazeFB {
    XrBool32 isValid;
    XrPosef  gazePose;
    float    gazeConfidence;
};

struct XrEyeGazesFB {
    XrStructureType type;
    void*           next;
    XrEyeGazeFB     gaze[2];
    XrTime          time;
};

struct XrBaseInStructure {
    XrStructureType          type;
    const XrBaseInStructure* next;
};

struct XrGraphicsBindingD3D11KHR {
    XrStructureType type;
    const void*     next;
    ID3D11Device*   device;
};

struct XrOffset2Di { int32_t x, y; };
struct XrExtent2Di { int32_t width, height; };
struct XrRect2Di   { XrOffset2Di offset; XrExtent2Di extent; };
struct XrExtent2Df { float width, height; };

struct XrSwapchainCreateInfo {
    XrStructureType type;
    const void*     next;
    XrFlags64       createFlags;
    XrFlags64       usageFlags;
    int64_t         format;
    uint32_t        sampleCount;
    uint32_t        width;
    uint32_t        height;
    uint32_t        faceCount;
    uint32_t        arraySize;
    uint32_t        mipCount;
};

struct XrSwapchainImageBaseHeader {
    XrStructureType type;
    void*           next;
};

struct XrSwapchainImageD3D11KHR {
    XrStructureType  type;
    void*            next;
    ID3D11Texture2D* texture;
};

struct XrSwapchainImageAcquireInfo {
    XrStructureType type;
    const void*     next;
};

struct XrSwapchainImageWaitInfo {
    XrStructureType type;
    const void*     next;
    XrDuration      timeout;
};

struct XrSwapchainImageReleaseInfo {
    XrStructureType type;
    const void*     next;
};

struct XrSwapchainSubImage {
    XrSwapchain swapchain;
    XrRect2Di   imageRect;
    uint32_t    imageArrayIndex;
};

struct XrCompositionLayerBaseHeader {
    XrStructureType type;
    const void*     next;
    XrFlags64       layerFlags;
    XrSpace         space;
};

struct XrCompositionLayerQuad {
    XrStructureType     type;
    const void*         next;
    XrFlags64           layerFlags;
    XrSpace             space;
    int32_t             eyeVisibility;
    XrSwapchainSubImage subImage;
    XrPosef             pose;
    XrExtent2Df         size;
};

struct XrFrameEndInfo {
    XrStructureType                            type;
    const void*                                next;
    XrTime                                     displayTime;
    int32_t                                    environmentBlendMode;
    uint32_t                                   layerCount;
    const XrCompositionLayerBaseHeader* const* layers;
};

typedef XrResult (XRAPI_CALL *PFN_xrDestroyInstance)(XrInstance);
typedef XrResult (XRAPI_CALL *PFN_xrCreateSession)(XrInstance, const XrSessionCreateInfo*, XrSession*);
typedef XrResult (XRAPI_CALL *PFN_xrDestroySession)(XrSession);
typedef XrResult (XRAPI_CALL *PFN_xrCreateReferenceSpace)(XrSession, const XrReferenceSpaceCreateInfo*, XrSpace*);
typedef XrResult (XRAPI_CALL *PFN_xrDestroySpace)(XrSpace);
typedef XrResult (XRAPI_CALL *PFN_xrLocateSpace)(XrSpace, XrSpace, XrTime, XrSpaceLocation*);
typedef XrResult (XRAPI_CALL *PFN_xrLocateViews)(XrSession, const XrViewLocateInfo*, XrViewState*, uint32_t, uint32_t*, XrView*);
typedef XrResult (XRAPI_CALL *PFN_xrEndFrame)(XrSession, const XrFrameEndInfo*);
typedef XrResult (XRAPI_CALL *PFN_xrEnumerateSwapchainFormats)(XrSession, uint32_t, uint32_t*, int64_t*);
typedef XrResult (XRAPI_CALL *PFN_xrCreateSwapchain)(XrSession, const XrSwapchainCreateInfo*, XrSwapchain*);
typedef XrResult (XRAPI_CALL *PFN_xrDestroySwapchain)(XrSwapchain);
typedef XrResult (XRAPI_CALL *PFN_xrEnumerateSwapchainImages)(XrSwapchain, uint32_t, uint32_t*, XrSwapchainImageBaseHeader*);
typedef XrResult (XRAPI_CALL *PFN_xrAcquireSwapchainImage)(XrSwapchain, const XrSwapchainImageAcquireInfo*, uint32_t*);
typedef XrResult (XRAPI_CALL *PFN_xrWaitSwapchainImage)(XrSwapchain, const XrSwapchainImageWaitInfo*);
typedef XrResult (XRAPI_CALL *PFN_xrReleaseSwapchainImage)(XrSwapchain, const XrSwapchainImageReleaseInfo*);
typedef XrResult (XRAPI_CALL *PFN_xrCreateEyeTrackerFB)(XrSession, const XrEyeTrackerCreateInfoFB*, XrEyeTrackerFB*);
typedef XrResult (XRAPI_CALL *PFN_xrDestroyEyeTrackerFB)(XrEyeTrackerFB);
typedef XrResult (XRAPI_CALL *PFN_xrGetEyeGazesFB)(XrEyeTrackerFB, const XrEyeGazesInfoFB*, XrEyeGazesFB*);

// =============================================================================
// Shared Memory VR Quad Overlay Protocol (Local\PicoDcsGazeOverlayV1)
// =============================================================================

static constexpr uint32_t kOverlayMagic   = 0x564F4750u; // "PGOV"
static constexpr uint32_t kOverlayVersion = 1u;
static constexpr uint32_t kOverlayMaxDim  = 512u;
static constexpr size_t   kOverlayPixBytes = kOverlayMaxDim * kOverlayMaxDim * 4u;

#pragma pack(push, 1)
struct OverlayShmHeader {
    uint32_t magic;
    uint32_t version;
    uint32_t seq;           // Seqlock: odd = writer busy, even = stable ready frame
    uint32_t visible;       // 0 = hidden, 1 = visible
    uint32_t width;         // Active subimage width (1..512)
    uint32_t height;        // Active subimage height (1..512)
    float    pos_x;         // VIEW space X (meters, +right)
    float    pos_y;         // VIEW space Y (meters, +up)
    float    pos_z;         // VIEW space Z (meters, negative = forward)
    float    quad_w;        // Physical width in meters
    float    quad_h;        // Physical height in meters
    uint32_t flags;         // Reserved (0)
    uint64_t heartbeat_ms;  // GetTickCount64() from writer
    uint32_t reserved[2];
};
#pragma pack(pop)

static_assert(sizeof(OverlayShmHeader) == 64, "OverlayShmHeader must be 64 bytes");
static constexpr size_t kOverlayShmSize = sizeof(OverlayShmHeader) + kOverlayPixBytes;

// =============================================================================
// UDP Packet Sent to Local Python Stabilizer (127.0.0.1:29777)
// =============================================================================

#pragma pack(push, 1)
struct PicoLayerGazePacket {
    char     magic[4];      // "PXEY"
    uint32_t version;       // 2 (bytes 0..76 identical to v1!)
    uint32_t flags;         // bit0=valid, bit1=from_fb_social, bit2=from_quadviews, bit3=head_pose_valid
    uint32_t seq;           // monotonic frame counter
    int64_t  display_time;  // XrTime
    float    gaze_tx;       // gx / (-gz) in VIEW space (+ = RIGHT)
    float    gaze_ty;       // gy / (-gz) in VIEW space (+ = UP)
    float    yaw_deg;       // degrees (+ = RIGHT)
    float    pitch_deg;     // degrees (+ = UP)
    float    confidence;    // [0..1]
    float    fov_left;      // combined binocular radians (negative)
    float    fov_right;     // combined binocular radians (positive)
    float    fov_up;        // combined binocular radians (positive)
    float    fov_down;      // combined binocular radians (negative)
    float    left_fov_l;    // Eye 0 exact radians
    float    left_fov_r;
    float    left_fov_u;
    float    left_fov_d;
    // v2 extension (bytes 76..108): Head pose in LOCAL space for 3D flat-plane menu projection
    float    head_qx;
    float    head_qy;
    float    head_qz;
    float    head_qw;
    float    head_px;
    float    head_py;
    float    head_pz;
    uint32_t head_flags;    // XrSpaceLocationFlags low 32 bits
};
#pragma pack(pop)

static_assert(sizeof(PicoLayerGazePacket) == 108, "PicoLayerGazePacket v2 must be 108 bytes");

// =============================================================================
// Layer State
// =============================================================================

namespace {

constexpr const char* kLayerName = "XR_APILAYER_PICO_dcs_gaze";
constexpr uint16_t    kUdpPort   = 29777;

struct LayerState {
    std::mutex mu;
    bool active_for_process = false;
    bool fb_eye_enabled     = false;

    XrInstance instance     = XR_NULL_HANDLE;
    XrSession  session      = XR_NULL_HANDLE;
    XrSpace    view_space   = XR_NULL_HANDLE;
    XrSpace    local_space  = XR_NULL_HANDLE;
    XrEyeTrackerFB tracker  = XR_NULL_HANDLE;

    PFN_xrGetInstanceProcAddr     next_gipa          = nullptr;
    PFN_xrDestroyInstance         next_destroy_inst  = nullptr;
    PFN_xrCreateSession           next_create_sess   = nullptr;
    PFN_xrDestroySession          next_destroy_sess  = nullptr;
    PFN_xrCreateReferenceSpace    next_create_ref    = nullptr;
    PFN_xrDestroySpace            next_destroy_space = nullptr;
    PFN_xrLocateSpace             fn_locate_space    = nullptr;
    PFN_xrLocateViews             next_locate_views  = nullptr;
    PFN_xrEndFrame                next_end_frame     = nullptr;
    PFN_xrEnumerateSwapchainFormats fn_enum_formats  = nullptr;
    PFN_xrCreateSwapchain         fn_create_sc       = nullptr;
    PFN_xrDestroySwapchain        fn_destroy_sc      = nullptr;
    PFN_xrEnumerateSwapchainImages fn_enum_sc_imgs   = nullptr;
    PFN_xrAcquireSwapchainImage   fn_acquire_sc      = nullptr;
    PFN_xrWaitSwapchainImage      fn_wait_sc         = nullptr;
    PFN_xrReleaseSwapchainImage   fn_release_sc      = nullptr;
    PFN_xrCreateEyeTrackerFB      fn_create_tracker  = nullptr;
    PFN_xrDestroyEyeTrackerFB     fn_destroy_tracker = nullptr;
    PFN_xrGetEyeGazesFB           fn_get_gazes       = nullptr;

    // D3D11 VR Overlay Swapchain + Shared Memory state
    ID3D11Device*        d3d_device         = nullptr;
    ID3D11DeviceContext* d3d_ctx            = nullptr;
    XrSwapchain          overlay_sc         = XR_NULL_HANDLE;
    bool                 overlay_bgra       = false;
    bool                 overlay_disabled   = false;
    bool                 overlay_has_frame  = false;
    uint32_t             overlay_uploaded_seq = 0;
    std::vector<XrSwapchainImageD3D11KHR> overlay_images;
    std::vector<uint8_t> overlay_scratch;

    HANDLE               shm_handle         = nullptr;
    const uint8_t*       shm_view           = nullptr;
    uint64_t             shm_last_probe_ms  = 0;

    bool        wsa_ok = false;
    SOCKET      sock   = INVALID_SOCKET;
    sockaddr_in dest   = {};

    std::atomic<uint32_t> seq{0};
    std::atomic<bool>     fb_ever_valid{false};
    int64_t last_sent_time = 0;
};

LayerState g_state;

bool should_activate_for_current_process() {
    char env_buf[16] = {};
    if (GetEnvironmentVariableA("PICO_EYE_LAYER_ENABLE", env_buf, sizeof(env_buf)) > 0 && env_buf[0] == '1') {
        return true;
    }
    char path[MAX_PATH] = {};
    DWORD len = GetModuleFileNameA(nullptr, path, MAX_PATH);
    if (len == 0) return false;
    const char* exe = std::strrchr(path, '\\');
    exe = exe ? (exe + 1) : path;
    return _stricmp(exe, "DCS.exe") == 0;
}

void init_udp_locked() {
    if (g_state.sock != INVALID_SOCKET) return;
    WSADATA wsa{};
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) return;
    g_state.wsa_ok = true;
    g_state.sock = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    if (g_state.sock == INVALID_SOCKET) return;
    u_long nonblock = 1;
    ioctlsocket(g_state.sock, FIONBIO, &nonblock);
    g_state.dest.sin_family = AF_INET;
    g_state.dest.sin_port = htons(kUdpPort);
    inet_pton(AF_INET, "127.0.0.1", &g_state.dest.sin_addr);
}

void close_udp_locked() {
    if (g_state.sock != INVALID_SOCKET) {
        closesocket(g_state.sock);
        g_state.sock = INVALID_SOCKET;
    }
    if (g_state.wsa_ok) {
        WSACleanup();
        g_state.wsa_ok = false;
    }
}

void quat_to_forward(const XrQuaternionf& q, float& gx, float& gy, float& gz) {
    gx = -2.0f * (q.x * q.z + q.w * q.y);
    gy =  2.0f * (q.w * q.x - q.y * q.z);
    gz = -(1.0f - 2.0f * (q.x * q.x + q.y * q.y));
}

void cleanup_overlay_locked() {
    if (g_state.overlay_sc != XR_NULL_HANDLE && g_state.fn_destroy_sc) {
        g_state.fn_destroy_sc(g_state.overlay_sc);
        g_state.overlay_sc = XR_NULL_HANDLE;
    }
    g_state.overlay_images.clear();
    g_state.overlay_has_frame = false;
    g_state.overlay_uploaded_seq = 0;
    g_state.overlay_disabled = false;
    if (g_state.d3d_ctx) {
        g_state.d3d_ctx->Release();
        g_state.d3d_ctx = nullptr;
    }
    if (g_state.d3d_device) {
        g_state.d3d_device->Release();
        g_state.d3d_device = nullptr;
    }
    if (g_state.shm_view) {
        UnmapViewOfFile(g_state.shm_view);
        g_state.shm_view = nullptr;
    }
    if (g_state.shm_handle) {
        CloseHandle(g_state.shm_handle);
        g_state.shm_handle = nullptr;
    }
}

void cleanup_session_locked() {
    cleanup_overlay_locked();
    if (g_state.tracker != XR_NULL_HANDLE && g_state.fn_destroy_tracker) {
        g_state.fn_destroy_tracker(g_state.tracker);
        g_state.tracker = XR_NULL_HANDLE;
    }
    if (g_state.local_space != XR_NULL_HANDLE && g_state.next_destroy_space) {
        g_state.next_destroy_space(g_state.local_space);
        g_state.local_space = XR_NULL_HANDLE;
    }
    if (g_state.view_space != XR_NULL_HANDLE && g_state.next_destroy_space) {
        g_state.next_destroy_space(g_state.view_space);
        g_state.view_space = XR_NULL_HANDLE;
    }
    g_state.session = XR_NULL_HANDLE;
}

bool ensure_overlay_shm_locked(uint64_t now_ms) {
    if (g_state.shm_view) return true;
    if (now_ms - g_state.shm_last_probe_ms < 500) return false;
    g_state.shm_last_probe_ms = now_ms;
    HANDLE h = OpenFileMappingW(FILE_MAP_READ, FALSE, L"Local\\PicoDcsGazeOverlayV1");
    if (!h) return false;
    void* view = MapViewOfFile(h, FILE_MAP_READ, 0, 0, kOverlayShmSize);
    if (!view) {
        CloseHandle(h);
        return false;
    }
    g_state.shm_handle = h;
    g_state.shm_view = static_cast<const uint8_t*>(view);
    return true;
}

bool ensure_overlay_swapchain_locked() {
    if (g_state.overlay_sc != XR_NULL_HANDLE) return true;
    if (g_state.overlay_disabled || !g_state.d3d_device || !g_state.d3d_ctx ||
        !g_state.fn_enum_formats || !g_state.fn_create_sc || !g_state.fn_enum_sc_imgs ||
        !g_state.fn_acquire_sc || !g_state.fn_wait_sc || !g_state.fn_release_sc) {
        g_state.overlay_disabled = true;
        return false;
    }

    uint32_t fmt_count = 0;
    if (g_state.fn_enum_formats(g_state.session, 0, &fmt_count, nullptr) != XR_SUCCESS || fmt_count == 0) {
        g_state.overlay_disabled = true;
        return false;
    }
    std::vector<int64_t> fmts(fmt_count);
    if (g_state.fn_enum_formats(g_state.session, fmt_count, &fmt_count, fmts.data()) != XR_SUCCESS) {
        g_state.overlay_disabled = true;
        return false;
    }

    // Prefer RGBA8_SRGB -> RGBA8_UNORM -> BGRA8_SRGB -> BGRA8_UNORM
    const int64_t preferred[] = {
        static_cast<int64_t>(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB),
        static_cast<int64_t>(DXGI_FORMAT_R8G8B8A8_UNORM),
        static_cast<int64_t>(DXGI_FORMAT_B8G8R8A8_UNORM_SRGB),
        static_cast<int64_t>(DXGI_FORMAT_B8G8R8A8_UNORM),
    };
    int64_t chosen = 0;
    for (int64_t cand : preferred) {
        for (int64_t f : fmts) {
            if (f == cand) {
                chosen = cand;
                break;
            }
        }
        if (chosen != 0) break;
    }
    if (chosen == 0) {
        g_state.overlay_disabled = true;
        return false;
    }

    XrSwapchainCreateInfo sci{};
    sci.type = XR_TYPE_SWAPCHAIN_CREATE_INFO;
    sci.usageFlags = XR_SWAPCHAIN_USAGE_COLOR_ATTACHMENT_BIT | XR_SWAPCHAIN_USAGE_SAMPLED_BIT;
    sci.format = chosen;
    sci.sampleCount = 1;
    sci.width = kOverlayMaxDim;
    sci.height = kOverlayMaxDim;
    sci.faceCount = 1;
    sci.arraySize = 1;
    sci.mipCount = 1;

    XrSwapchain sc = XR_NULL_HANDLE;
    if (g_state.fn_create_sc(g_state.session, &sci, &sc) != XR_SUCCESS || sc == XR_NULL_HANDLE) {
        g_state.overlay_disabled = true;
        return false;
    }

    uint32_t img_count = 0;
    if (g_state.fn_enum_sc_imgs(sc, 0, &img_count, nullptr) != XR_SUCCESS || img_count == 0) {
        if (g_state.fn_destroy_sc) g_state.fn_destroy_sc(sc);
        g_state.overlay_disabled = true;
        return false;
    }
    std::vector<XrSwapchainImageD3D11KHR> imgs(img_count);
    for (auto& img : imgs) {
        img.type = XR_TYPE_SWAPCHAIN_IMAGE_D3D11_KHR;
        img.next = nullptr;
        img.texture = nullptr;
    }
    if (g_state.fn_enum_sc_imgs(
            sc,
            img_count,
            &img_count,
            reinterpret_cast<XrSwapchainImageBaseHeader*>(imgs.data())) != XR_SUCCESS) {
        if (g_state.fn_destroy_sc) g_state.fn_destroy_sc(sc);
        g_state.overlay_disabled = true;
        return false;
    }

    g_state.overlay_sc = sc;
    g_state.overlay_bgra = (chosen == static_cast<int64_t>(DXGI_FORMAT_B8G8R8A8_UNORM_SRGB) ||
                            chosen == static_cast<int64_t>(DXGI_FORMAT_B8G8R8A8_UNORM));
    g_state.overlay_images = std::move(imgs);
    g_state.overlay_scratch.resize(kOverlayPixBytes);
    return true;
}

// =============================================================================
// Hooked OpenXR Functions
// =============================================================================

XrResult XRAPI_CALL hook_xrCreateSession(
    XrInstance instance,
    const XrSessionCreateInfo* createInfo,
    XrSession* session) {
    PFN_xrCreateSession next_fn = nullptr;
    {
        std::lock_guard<std::mutex> lock(g_state.mu);
        next_fn = g_state.next_create_sess;
    }
    if (!next_fn) return XR_ERROR_FUNCTION_UNSUPPORTED;

    XrResult res = next_fn(instance, createInfo, session);
    if (res != XR_SUCCESS || !session || *session == XR_NULL_HANDLE) {
        return res;
    }

    std::lock_guard<std::mutex> lock(g_state.mu);
    if (!g_state.active_for_process) return res;

    cleanup_session_locked();
    g_state.session = *session;
    init_udp_locked();

    // Capture DCS's D3D11 device from XrGraphicsBindingD3D11KHR for native VR Quad overlay
    if (createInfo) {
        const XrBaseInStructure* node = reinterpret_cast<const XrBaseInStructure*>(createInfo->next);
        while (node) {
            if (node->type == XR_TYPE_GRAPHICS_BINDING_D3D11_KHR) {
                const auto* binding = reinterpret_cast<const XrGraphicsBindingD3D11KHR*>(node);
                if (binding->device) {
                    g_state.d3d_device = binding->device;
                    g_state.d3d_device->AddRef();
                    g_state.d3d_device->GetImmediateContext(&g_state.d3d_ctx);
                }
                break;
            }
            node = node->next;
        }
    }

    // Create private VIEW & LOCAL reference spaces (VIEW for eye gaze + overlay, LOCAL for head pose in menus)
    if (g_state.next_create_ref) {
        XrReferenceSpaceCreateInfo rsci{};
        rsci.type = XR_TYPE_REFERENCE_SPACE_CREATE_INFO;
        rsci.referenceSpaceType = XR_REFERENCE_SPACE_TYPE_VIEW;
        rsci.poseInReferenceSpace.orientation = {0.0f, 0.0f, 0.0f, 1.0f};
        rsci.poseInReferenceSpace.position = {0.0f, 0.0f, 0.0f};
        g_state.next_create_ref(g_state.session, &rsci, &g_state.view_space);

        rsci.referenceSpaceType = XR_REFERENCE_SPACE_TYPE_LOCAL;
        g_state.next_create_ref(g_state.session, &rsci, &g_state.local_space);
    }

    // Create private FB eye tracker (zero conflict with DCS action sets or Quad-Views!)
    if (g_state.fb_eye_enabled && g_state.fn_create_tracker) {
        XrEyeTrackerCreateInfoFB etci{};
        etci.type = XR_TYPE_EYE_TRACKER_CREATE_INFO_FB;
        XrEyeTrackerFB tr = XR_NULL_HANDLE;
        if (g_state.fn_create_tracker(g_state.session, &etci, &tr) == XR_SUCCESS) {
            g_state.tracker = tr;
        }
    }

    return res;
}

XrResult XRAPI_CALL hook_xrDestroySession(XrSession session) {
    PFN_xrDestroySession next_fn = nullptr;
    {
        std::lock_guard<std::mutex> lock(g_state.mu);
        if (session == g_state.session) {
            cleanup_session_locked();
        }
        next_fn = g_state.next_destroy_sess;
    }
    return next_fn ? next_fn(session) : XR_ERROR_FUNCTION_UNSUPPORTED;
}

XrResult XRAPI_CALL hook_xrDestroyInstance(XrInstance instance) {
    PFN_xrDestroyInstance next_fn = nullptr;
    {
        std::lock_guard<std::mutex> lock(g_state.mu);
        cleanup_session_locked();
        close_udp_locked();
        next_fn = g_state.next_destroy_inst;
        g_state.instance = XR_NULL_HANDLE;
    }
    return next_fn ? next_fn(instance) : XR_ERROR_FUNCTION_UNSUPPORTED;
}

XrResult XRAPI_CALL hook_xrLocateViews(
    XrSession session,
    const XrViewLocateInfo* viewLocateInfo,
    XrViewState* viewState,
    uint32_t viewCapacityInput,
    uint32_t* viewCountOutput,
    XrView* views) {
    PFN_xrLocateViews next_fn = nullptr;
    {
        std::lock_guard<std::mutex> lock(g_state.mu);
        next_fn = g_state.next_locate_views;
    }
    if (!next_fn) return XR_ERROR_FUNCTION_UNSUPPORTED;

    XrResult res = next_fn(session, viewLocateInfo, viewState, viewCapacityInput, viewCountOutput, views);
    if (res != XR_SUCCESS || !viewLocateInfo || !viewCountOutput || !views || *viewCountOutput < 2) {
        return res;
    }

    // Only emit on actual stereo or quad-view render calls (and deduplicate same displayTime)
    const int32_t cfg_type = viewLocateInfo->viewConfigurationType;
    if (cfg_type != XR_VIEW_CONFIGURATION_TYPE_PRIMARY_STEREO &&
        cfg_type != XR_VIEW_CONFIGURATION_TYPE_PRIMARY_QUAD_VARJO) {
        return res;
    }

    XrEyeTrackerFB tracker = XR_NULL_HANDLE;
    XrSpace view_space = XR_NULL_HANDLE;
    XrSpace local_space = XR_NULL_HANDLE;
    PFN_xrGetEyeGazesFB fn_gazes = nullptr;
    PFN_xrLocateSpace fn_locate_space = nullptr;
    SOCKET sock = INVALID_SOCKET;
    sockaddr_in dest{};
    {
        std::lock_guard<std::mutex> lock(g_state.mu);
        if (!g_state.active_for_process || session != g_state.session) return res;
        if (viewLocateInfo->displayTime == g_state.last_sent_time) return res;
        g_state.last_sent_time = viewLocateInfo->displayTime;
        tracker = g_state.tracker;
        view_space = g_state.view_space;
        local_space = g_state.local_space;
        fn_gazes = g_state.fn_get_gazes;
        fn_locate_space = g_state.fn_locate_space;
        sock = g_state.sock;
        dest = g_state.dest;
    }
    if (sock == INVALID_SOCKET) return res;

    PicoLayerGazePacket pkt{};
    std::memcpy(pkt.magic, "PXEY", 4);
    pkt.version = 2;
    pkt.seq = ++g_state.seq;
    pkt.display_time = viewLocateInfo->displayTime;
    pkt.head_qw = 1.0f;

    // Sample head pose in LOCAL space so DCS VR Menus can do true 3D ray-plane intersection
    if (view_space != XR_NULL_HANDLE && local_space != XR_NULL_HANDLE && fn_locate_space) {
        XrSpaceLocation head_loc{};
        head_loc.type = XR_TYPE_SPACE_LOCATION;
        if (fn_locate_space(view_space, local_space, viewLocateInfo->displayTime, &head_loc) == XR_SUCCESS &&
            (head_loc.locationFlags & XR_SPACE_LOCATION_ORIENTATION_VALID_BIT) != 0) {
            pkt.head_qx = head_loc.pose.orientation.x;
            pkt.head_qy = head_loc.pose.orientation.y;
            pkt.head_qz = head_loc.pose.orientation.z;
            pkt.head_qw = head_loc.pose.orientation.w;
            pkt.head_px = head_loc.pose.position.x;
            pkt.head_py = head_loc.pose.position.y;
            pkt.head_pz = head_loc.pose.position.z;
            pkt.head_flags = static_cast<uint32_t>(head_loc.locationFlags & 0xFFFFFFFFu);
            pkt.flags |= 0x8u; // head_pose_valid
        }
    }

    // Exact per-frame eye FOV from DCS's own xrLocateViews
    const XrFovf& f0 = views[0].fov;
    const XrFovf& f1 = views[1].fov;
    pkt.left_fov_l = f0.angleLeft;
    pkt.left_fov_r = f0.angleRight;
    pkt.left_fov_u = f0.angleUp;
    pkt.left_fov_d = f0.angleDown;
    pkt.fov_left   = (f0.angleLeft  < f1.angleLeft)  ? f0.angleLeft  : f1.angleLeft;
    pkt.fov_right  = (f0.angleRight > f1.angleRight) ? f0.angleRight : f1.angleRight;
    pkt.fov_up     = (f0.angleUp    > f1.angleUp)    ? f0.angleUp    : f1.angleUp;
    pkt.fov_down   = (f0.angleDown  < f1.angleDown)  ? f0.angleDown  : f1.angleDown;

    bool got_gaze = false;

    // Priority 1: XR_FB_eye_tracking_social (true 3D binocular gaze + exact valid/blink flag)
    if (tracker != XR_NULL_HANDLE && view_space != XR_NULL_HANDLE && fn_gazes) {
        XrEyeGazesInfoFB info{};
        info.type = XR_TYPE_EYE_GAZES_INFO_FB;
        info.baseSpace = view_space;
        info.time = viewLocateInfo->displayTime;

        XrEyeGazesFB gazes{};
        gazes.type = XR_TYPE_EYE_GAZES_FB;
        if (fn_gazes(tracker, &info, &gazes) == XR_SUCCESS) {
            const bool v0 = (gazes.gaze[0].isValid != 0);
            const bool v1 = (gazes.gaze[1].isValid != 0);
            if (v0 || v1) {
                float sx = 0.0f, sy = 0.0f, sz = 0.0f, conf = 0.0f;
                int cnt = 0;
                if (v0) {
                    float gx, gy, gz;
                    quat_to_forward(gazes.gaze[0].gazePose.orientation, gx, gy, gz);
                    sx += gx; sy += gy; sz += gz;
                    conf += gazes.gaze[0].gazeConfidence;
                    cnt++;
                }
                if (v1) {
                    float gx, gy, gz;
                    quat_to_forward(gazes.gaze[1].gazePose.orientation, gx, gy, gz);
                    sx += gx; sy += gy; sz += gz;
                    conf += gazes.gaze[1].gazeConfidence;
                    cnt++;
                }
                const float inv = 1.0f / static_cast<float>(cnt);
                const float gx = sx * inv;
                const float gy = sy * inv;
                const float gz = sz * inv;
                // PicoStreaming-OpenXR xrGetEyeGazesFB outputs +Z forward (180 deg Z flip) while
                // preserving +X right and +Y up; using fabs(gz) handles both -Z and +Z runtimes cleanly.
                const float fwd_z = (std::fabs(gz) > 0.15f) ? std::fabs(gz) : 0.15f;
                pkt.gaze_tx = gx / fwd_z;
                pkt.gaze_ty = gy / fwd_z;
                constexpr float kRadToDeg = 57.2957795f;
                pkt.yaw_deg   = std::atan2(gx, fwd_z) * kRadToDeg;
                pkt.pitch_deg = std::atan2(gy, fwd_z) * kRadToDeg;
                pkt.confidence = conf * inv;
                pkt.flags |= (0x1u | 0x2u);  // valid | from_fb_social
                g_state.fb_ever_valid.store(true, std::memory_order_relaxed);
                got_gaze = true;
            }
        }
    }

    // Priority 2: XR_VARJO_quad_views foveal frustum center (only if FB social eye tracker never produced data,
    // so blinks on FB social cleanly report flags=0 for pre-blink lookback freeze!)
    if (!got_gaze && !g_state.fb_ever_valid.load(std::memory_order_relaxed) &&
        cfg_type == XR_VIEW_CONFIGURATION_TYPE_PRIMARY_QUAD_VARJO && *viewCountOutput >= 4) {
        const XrFovf& q2 = views[2].fov;
        const XrFovf& q3 = views[3].fov;
        const float tx2 = 0.5f * (std::tan(q2.angleLeft) + std::tan(q2.angleRight));
        const float ty2 = 0.5f * (std::tan(q2.angleUp)   + std::tan(q2.angleDown));
        const float tx3 = 0.5f * (std::tan(q3.angleLeft) + std::tan(q3.angleRight));
        const float ty3 = 0.5f * (std::tan(q3.angleUp)   + std::tan(q3.angleDown));
        pkt.gaze_tx = 0.5f * (tx2 + tx3);
        pkt.gaze_ty = 0.5f * (ty2 + ty3);
        constexpr float kRadToDeg = 57.2957795f;
        pkt.yaw_deg   = std::atan(pkt.gaze_tx) * kRadToDeg;
        pkt.pitch_deg = std::atan(pkt.gaze_ty) * kRadToDeg;
        pkt.confidence = 1.0f;
        pkt.flags |= (0x1u | 0x4u);  // valid | from_quadviews
    }

    sendto(
        sock,
        reinterpret_cast<const char*>(&pkt),
        static_cast<int>(sizeof(pkt)),
        0,
        reinterpret_cast<const sockaddr*>(&dest),
        static_cast<int>(sizeof(dest)));

    return res;
}

XrResult XRAPI_CALL hook_xrEndFrame(
    XrSession session,
    const XrFrameEndInfo* frameEndInfo) {
    PFN_xrEndFrame next_fn = nullptr;
    bool submit_quad = false;
    XrCompositionLayerQuad quad{};

    {
        std::lock_guard<std::mutex> lock(g_state.mu);
        next_fn = g_state.next_end_frame;
        if (next_fn && frameEndInfo && g_state.active_for_process &&
            session == g_state.session && g_state.view_space != XR_NULL_HANDLE &&
            !g_state.overlay_disabled && g_state.d3d_device && g_state.d3d_ctx &&
            frameEndInfo->layerCount > 0 && frameEndInfo->layerCount < 15) {
            const uint64_t now_ms = GetTickCount64();
            if (ensure_overlay_shm_locked(now_ms) && g_state.shm_view) {
                OverlayShmHeader hdr{};
                std::memcpy(&hdr, g_state.shm_view, sizeof(hdr));
                const bool fresh = (hdr.heartbeat_ms <= now_ms + 250) &&
                                   (now_ms <= hdr.heartbeat_ms + 1800);
                if (hdr.magic == kOverlayMagic && hdr.version == kOverlayVersion &&
                    hdr.visible != 0 && fresh &&
                    hdr.width >= 16 && hdr.width <= kOverlayMaxDim &&
                    hdr.height >= 16 && hdr.height <= kOverlayMaxDim &&
                    std::isfinite(hdr.pos_x) && std::isfinite(hdr.pos_y) &&
                    std::isfinite(hdr.pos_z) && hdr.pos_z < -0.15f &&
                    std::isfinite(hdr.quad_w) && hdr.quad_w > 0.01f &&
                    std::isfinite(hdr.quad_h) && hdr.quad_h > 0.01f) {
                    if (ensure_overlay_swapchain_locked()) {
                        // Upload pixels only when seqlock is even and changed
                        const uint32_t seq1 = hdr.seq;
                        if ((seq1 & 1u) == 0u && seq1 != g_state.overlay_uploaded_seq) {
                            const size_t copy_bytes = static_cast<size_t>(hdr.height) * kOverlayMaxDim * 4u;
                            std::memcpy(
                                g_state.overlay_scratch.data(),
                                g_state.shm_view + sizeof(OverlayShmHeader),
                                copy_bytes);
                            MemoryBarrier();
                            uint32_t seq2 = 0;
                            std::memcpy(&seq2, g_state.shm_view + offsetof(OverlayShmHeader, seq), sizeof(seq2));
                            if (seq2 == seq1) {
                                if (g_state.overlay_bgra) {
                                    uint8_t* p = g_state.overlay_scratch.data();
                                    for (size_t i = 0; i < copy_bytes; i += 4) {
                                        const uint8_t r = p[i];
                                        p[i] = p[i + 2];
                                        p[i + 2] = r;
                                    }
                                }
                                XrSwapchainImageAcquireInfo acq{XR_TYPE_SWAPCHAIN_IMAGE_ACQUIRE_INFO, nullptr};
                                uint32_t img_idx = 0;
                                if (g_state.fn_acquire_sc(g_state.overlay_sc, &acq, &img_idx) == XR_SUCCESS &&
                                    img_idx < g_state.overlay_images.size()) {
                                    XrSwapchainImageWaitInfo wait_info{
                                        XR_TYPE_SWAPCHAIN_IMAGE_WAIT_INFO, nullptr, 100000000LL};
                                    if (g_state.fn_wait_sc(g_state.overlay_sc, &wait_info) == XR_SUCCESS) {
                                        ID3D11Texture2D* tex = g_state.overlay_images[img_idx].texture;
                                        if (tex) {
                                            D3D11_BOX box{};
                                            box.left = 0;
                                            box.top = 0;
                                            box.front = 0;
                                            box.right = kOverlayMaxDim;
                                            box.bottom = hdr.height;
                                            box.back = 1;
                                            g_state.d3d_ctx->UpdateSubresource(
                                                tex,
                                                0,
                                                &box,
                                                g_state.overlay_scratch.data(),
                                                kOverlayMaxDim * 4u,
                                                0);
                                            g_state.overlay_uploaded_seq = seq1;
                                            g_state.overlay_has_frame = true;
                                        }
                                    }
                                    XrSwapchainImageReleaseInfo rel{XR_TYPE_SWAPCHAIN_IMAGE_RELEASE_INFO, nullptr};
                                    g_state.fn_release_sc(g_state.overlay_sc, &rel);
                                }
                            }
                        }

                        if (g_state.overlay_has_frame) {
                            quad.type = XR_TYPE_COMPOSITION_LAYER_QUAD;
                            quad.next = nullptr;
                            quad.layerFlags = XR_COMPOSITION_LAYER_BLEND_TEXTURE_SOURCE_ALPHA_BIT |
                                              XR_COMPOSITION_LAYER_UNPREMULTIPLIED_ALPHA_BIT;
                            quad.space = g_state.view_space;
                            quad.eyeVisibility = XR_EYE_VISIBILITY_BOTH;
                            quad.subImage.swapchain = g_state.overlay_sc;
                            quad.subImage.imageRect.offset = {0, 0};
                            quad.subImage.imageRect.extent = {
                                static_cast<int32_t>(hdr.width),
                                static_cast<int32_t>(hdr.height)};
                            quad.subImage.imageArrayIndex = 0;
                            quad.pose.orientation = {0.0f, 0.0f, 0.0f, 1.0f};
                            quad.pose.position = {hdr.pos_x, hdr.pos_y, hdr.pos_z};
                            quad.size = {hdr.quad_w, hdr.quad_h};
                            submit_quad = true;
                        }
                    }
                }
            }
        }
    }

    if (!next_fn) return XR_ERROR_FUNCTION_UNSUPPORTED;
    if (!submit_quad) {
        return next_fn(session, frameEndInfo);
    }

    const XrCompositionLayerBaseHeader* layers[16] = {};
    const uint32_t orig_count = frameEndInfo->layerCount;
    for (uint32_t i = 0; i < orig_count; ++i) {
        layers[i] = frameEndInfo->layers[i];
    }
    layers[orig_count] = reinterpret_cast<const XrCompositionLayerBaseHeader*>(&quad);

    XrFrameEndInfo mod_info = *frameEndInfo;
    mod_info.layerCount = orig_count + 1;
    mod_info.layers = layers;

    XrResult res = next_fn(session, &mod_info);
    if (res != XR_SUCCESS) {
        // Never break DCS rendering if a runtime rejects our extra Quad layer
        {
            std::lock_guard<std::mutex> lock(g_state.mu);
            g_state.overlay_disabled = true;
        }
        return next_fn(session, frameEndInfo);
    }
    return res;
}

XrResult XRAPI_CALL layer_xrGetInstanceProcAddr(
    XrInstance instance,
    const char* name,
    PFN_xrVoidFunction* function) {
    if (!name || !function) return XR_ERROR_FUNCTION_UNSUPPORTED;

    if (std::strcmp(name, "xrCreateSession") == 0) {
        *function = reinterpret_cast<PFN_xrVoidFunction>(&hook_xrCreateSession);
        return XR_SUCCESS;
    }
    if (std::strcmp(name, "xrDestroySession") == 0) {
        *function = reinterpret_cast<PFN_xrVoidFunction>(&hook_xrDestroySession);
        return XR_SUCCESS;
    }
    if (std::strcmp(name, "xrDestroyInstance") == 0) {
        *function = reinterpret_cast<PFN_xrVoidFunction>(&hook_xrDestroyInstance);
        return XR_SUCCESS;
    }
    if (std::strcmp(name, "xrLocateViews") == 0) {
        *function = reinterpret_cast<PFN_xrVoidFunction>(&hook_xrLocateViews);
        return XR_SUCCESS;
    }
    if (std::strcmp(name, "xrEndFrame") == 0) {
        *function = reinterpret_cast<PFN_xrVoidFunction>(&hook_xrEndFrame);
        return XR_SUCCESS;
    }

    PFN_xrGetInstanceProcAddr next_gipa = nullptr;
    {
        std::lock_guard<std::mutex> lock(g_state.mu);
        next_gipa = g_state.next_gipa;
    }
    if (!next_gipa) return XR_ERROR_FUNCTION_UNSUPPORTED;
    return next_gipa(instance, name, function);
}

XrResult XRAPI_CALL layer_xrCreateApiLayerInstance(
    const XrInstanceCreateInfo* info,
    const XrApiLayerCreateInfo* layerInfo,
    XrInstance* instance) {
    if (!info || !layerInfo || !layerInfo->nextInfo || !instance) {
        return XR_ERROR_INITIALIZATION_FAILED;
    }

    XrApiLayerNextInfo* next_info = layerInfo->nextInfo;
    PFN_xrCreateApiLayerInstance next_create = next_info->nextCreateApiLayerInstance;
    PFN_xrGetInstanceProcAddr next_gipa = next_info->nextGetInstanceProcAddr;

    XrApiLayerCreateInfo chain_info = *layerInfo;
    chain_info.nextInfo = next_info->next;

    const bool activate = should_activate_for_current_process();

    // Try adding XR_FB_eye_tracking_social if active for DCS (fallback cleanly to original list if rejected)
    XrResult res = XR_ERROR_INITIALIZATION_FAILED;
    bool fb_added = false;
    if (activate) {
        std::vector<const char*> exts;
        exts.reserve(info->enabledExtensionCount + 1);
        bool has_fb = false;
        for (uint32_t i = 0; i < info->enabledExtensionCount; ++i) {
            exts.push_back(info->enabledExtensionNames[i]);
            if (std::strcmp(info->enabledExtensionNames[i], "XR_FB_eye_tracking_social") == 0) {
                has_fb = true;
            }
        }
        if (!has_fb) {
            exts.push_back("XR_FB_eye_tracking_social");
        }
        XrInstanceCreateInfo mod_info = *info;
        mod_info.enabledExtensionCount = static_cast<uint32_t>(exts.size());
        mod_info.enabledExtensionNames = exts.data();

        res = next_create(&mod_info, &chain_info, instance);
        if (res == XR_SUCCESS) {
            fb_added = true;
        } else {
            // Runtime didn't accept XR_FB_eye_tracking_social -> fall back to DCS's exact original createInfo
            res = next_create(info, &chain_info, instance);
            fb_added = has_fb && (res == XR_SUCCESS);
        }
    } else {
        res = next_create(info, &chain_info, instance);
    }

    if (res != XR_SUCCESS) return res;

    std::lock_guard<std::mutex> lock(g_state.mu);
    g_state.active_for_process = activate;
    g_state.fb_eye_enabled = fb_added;
    g_state.instance = *instance;
    g_state.next_gipa = next_gipa;

    auto resolve = [&](const char* fn_name, auto& out_ptr) {
        PFN_xrVoidFunction p = nullptr;
        if (next_gipa(*instance, fn_name, &p) == XR_SUCCESS && p) {
            out_ptr = reinterpret_cast<decltype(out_ptr)>(p);
        } else {
            out_ptr = nullptr;
        }
    };

    resolve("xrDestroyInstance",         g_state.next_destroy_inst);
    resolve("xrCreateSession",           g_state.next_create_sess);
    resolve("xrDestroySession",          g_state.next_destroy_sess);
    resolve("xrCreateReferenceSpace",    g_state.next_create_ref);
    resolve("xrDestroySpace",            g_state.next_destroy_space);
    resolve("xrLocateSpace",             g_state.fn_locate_space);
    resolve("xrLocateViews",             g_state.next_locate_views);
    resolve("xrEndFrame",                g_state.next_end_frame);
    resolve("xrEnumerateSwapchainFormats", g_state.fn_enum_formats);
    resolve("xrCreateSwapchain",         g_state.fn_create_sc);
    resolve("xrDestroySwapchain",        g_state.fn_destroy_sc);
    resolve("xrEnumerateSwapchainImages", g_state.fn_enum_sc_imgs);
    resolve("xrAcquireSwapchainImage",   g_state.fn_acquire_sc);
    resolve("xrWaitSwapchainImage",      g_state.fn_wait_sc);
    resolve("xrReleaseSwapchainImage",   g_state.fn_release_sc);
    if (fb_added) {
        resolve("xrCreateEyeTrackerFB",  g_state.fn_create_tracker);
        resolve("xrDestroyEyeTrackerFB", g_state.fn_destroy_tracker);
        resolve("xrGetEyeGazesFB",       g_state.fn_get_gazes);
    }
    return XR_SUCCESS;
}

} // namespace

// =============================================================================
// Exported OpenXR Loader Negotiation Entry Point
// =============================================================================

extern "C" __declspec(dllexport) XrResult XRAPI_CALL xrNegotiateLoaderApiLayerInterface(
    const XrNegotiateLoaderInfo* loaderInfo,
    const char* apiLayerName,
    XrNegotiateApiLayerRequest* apiLayerRequest) {
    if (!loaderInfo || !apiLayerRequest) return XR_ERROR_INITIALIZATION_FAILED;
    if (apiLayerName && std::strcmp(apiLayerName, kLayerName) != 0) {
        return XR_ERROR_INITIALIZATION_FAILED;
    }
    if (loaderInfo->structType != XR_LOADER_INTERFACE_STRUCT_LOADER_INFO ||
        loaderInfo->structSize < sizeof(XrNegotiateLoaderInfo)) {
        return XR_ERROR_INITIALIZATION_FAILED;
    }
    if (apiLayerRequest->structType != XR_LOADER_INTERFACE_STRUCT_API_LAYER_REQUEST ||
        apiLayerRequest->structSize < sizeof(XrNegotiateApiLayerRequest)) {
        return XR_ERROR_INITIALIZATION_FAILED;
    }

    apiLayerRequest->layerInterfaceVersion = XR_CURRENT_LOADER_API_LAYER_VERSION;
    apiLayerRequest->layerApiVersion = XR_MAKE_VER(1, 0, 0);
    apiLayerRequest->getInstanceProcAddr = &layer_xrGetInstanceProcAddr;
    apiLayerRequest->createApiLayerInstance = &layer_xrCreateApiLayerInstance;
    return XR_SUCCESS;
}
