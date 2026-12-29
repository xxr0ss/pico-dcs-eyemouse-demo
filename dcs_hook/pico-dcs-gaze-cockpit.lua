-- PICO DCS Gaze — Lightweight DCS GameGUI Cockpit Pose UDP Bridge
-- Streams frame-aligned ownship + camera pose to 127.0.0.1:29778 for 3D cockpit switch snapping.
-- Standalone hook file: never modifies Export.lua or any other Scripts\Hooks\*.lua file.
-- Uninstall cleanly at any time via dcs_hook\uninstall_hook.ps1 or the UI "卸载" button.

do
if not DCS or type(DCS.setUserCallbacks) ~= "function" then
    return
end

local function log_info(msg)
    if log and type(log.write) == "function" then
        pcall(log.write, "PICO_DCS_GAZE", log.INFO or 2, msg)
    end
end

-- Load DCS built-in LuaSocket without mutating global paths if already reachable
local ok_sock, socket = pcall(require, "socket")
if not ok_sock or not socket or type(socket.udp) ~= "function" then
    local orig_path, orig_cpath = package.path, package.cpath
    if not orig_path:find("LuaSocket", 1, true) then
        package.path = orig_path .. ";.\\LuaSocket\\?.lua"
    end
    if not orig_cpath:find("LuaSocket", 1, true) then
        package.cpath = orig_cpath .. ";.\\LuaSocket\\?.dll"
    end
    ok_sock, socket = pcall(require, "socket")
    package.path, package.cpath = orig_path, orig_cpath
end
if not ok_sock or not socket or type(socket.udp) ~= "function" then
    log_info("LuaSocket unavailable; 3D cockpit pose bridge disabled.")
    return
end

local udp = socket.udp()
if not udp then
    log_info("Failed to create UDP socket.")
    return
end
udp:settimeout(0)
udp:setpeername("127.0.0.1", 29778)

local callbacks = {}
local in_cockpit = false
local seq = 0
local last_noexport_ping = -10.0

local prev_aircraft = nil
local prev_model_time = nil
local prev_pos = nil
local prev_att = nil

local function finite(v)
    return type(v) == "number" and v == v and math.abs(v) < math.huge
end

local function fmt_num(v)
    return (string.format("%.9g", v):gsub(",", "."))
end

local function reset_pair()
    prev_aircraft = nil
    prev_model_time = nil
    prev_pos = nil
    prev_att = nil
end

local function send_state(state_tag)
    seq = seq + 1
    pcall(udp.send, udp, "PXC1\t" .. state_tag .. "\t" .. tostring(seq))
end

local function read_seat()
    if Export and type(Export.LoGetPlayerSeat) == "function" then
        local ok, seat = pcall(Export.LoGetPlayerSeat)
        if ok and finite(seat) and seat >= 0 and seat == math.floor(seat) then
            return seat
        end
    end
    return -1
end

local function ownship_export_allowed()
    if not Export or type(Export.LoIsOwnshipExportAllowed) ~= "function" then
        return true
    end
    if type(DCS.isMultiplayer) == "function" then
        local ok, mp = pcall(DCS.isMultiplayer)
        if ok and mp == false then
            return true
        end
    end
    local ok, allowed = pcall(Export.LoIsOwnshipExportAllowed)
    return ok and allowed == true
end

local function maybe_ping_noexport()
    local now = (DCS and type(DCS.getRealTime) == "function") and DCS.getRealTime() or nil
    if not now or (now - last_noexport_ping) >= 0.45 then
        last_noexport_ping = now or (last_noexport_ping + 0.5)
        send_state("COCKPIT_NOEXPORT")
    end
end

function callbacks.onSimulationFrame()
    if not in_cockpit then
        return
    end
    if not Export or type(Export.LoGetSelfData) ~= "function" or type(Export.LoGetCameraPosition) ~= "function" then
        maybe_ping_noexport()
        return
    end
    if not ownship_export_allowed() then
        maybe_ping_noexport()
        return
    end

    local ok_own, ownship = pcall(Export.LoGetSelfData)
    if not ok_own or type(ownship) ~= "table" or type(ownship.Name) ~= "string" or #ownship.Name == 0 then
        reset_pair()
        maybe_ping_noexport()
        return
    end
    local ok_cam, cam = pcall(Export.LoGetCameraPosition)
    if not ok_cam or type(cam) ~= "table" or type(cam.p) ~= "table" or
       type(cam.x) ~= "table" or type(cam.y) ~= "table" or type(cam.z) ~= "table" then
        return
    end

    local pos = ownship.Position
    if type(pos) ~= "table" or not (finite(pos.x) and finite(pos.y) and finite(pos.z)) then
        reset_pair()
        return
    end
    if not (finite(ownship.Heading) and finite(ownship.Pitch) and finite(ownship.Bank)) then
        reset_pair()
        return
    end
    if not (finite(cam.p.x) and finite(cam.p.y) and finite(cam.p.z) and
            finite(cam.x.x) and finite(cam.x.y) and finite(cam.x.z) and
            finite(cam.y.x) and finite(cam.y.y) and finite(cam.y.z) and
            finite(cam.z.x) and finite(cam.z.y) and finite(cam.z.z)) then
        return
    end

    local model_time = nil
    if type(Export.LoGetModelTime) == "function" then
        local ok_t, mt = pcall(Export.LoGetModelTime)
        if ok_t and finite(mt) then
            model_time = mt
        end
    end

    -- DCS's LoGetCameraPosition() lags LoGetSelfData() by 1 simulation frame (~10 ms).
    -- Pairing current camera pose with previous frame's ownship pose eliminates the 2 m offset at 200+ m/s!
    local use_pos = pos
    local use_att = { ownship.Heading, ownship.Pitch, ownship.Bank }
    local paired = 0
    if prev_aircraft == ownship.Name and prev_pos and prev_att and model_time and prev_model_time then
        local dt = model_time - prev_model_time
        if dt > 0.0 and dt < 0.1 then
            use_pos = prev_pos
            use_att = prev_att
            paired = 1
        end
    end

    prev_aircraft = ownship.Name
    prev_model_time = model_time
    prev_pos = { x = pos.x, y = pos.y, z = pos.z }
    prev_att = { ownship.Heading, ownship.Pitch, ownship.Bank }

    seq = seq + 1
    local seat = read_seat()
    -- Format: PXC1 \t COCKPIT \t seq \t paired \t aircraft \t seat \t
    --         own_x own_y own_z hdg pitch bank \t
    --         cam_px cam_py cam_pz  cam_fx cam_fy cam_fz  cam_ux cam_uy cam_uz  cam_rx cam_ry cam_rz
    local payload = table.concat({
        "PXC1", "COCKPIT", tostring(seq), tostring(paired), ownship.Name, tostring(seat),
        fmt_num(use_pos.x), fmt_num(use_pos.y), fmt_num(use_pos.z),
        fmt_num(use_att[1]), fmt_num(use_att[2]), fmt_num(use_att[3]),
        fmt_num(cam.p.x), fmt_num(cam.p.y), fmt_num(cam.p.z),
        fmt_num(cam.x.x), fmt_num(cam.x.y), fmt_num(cam.x.z),
        fmt_num(cam.y.x), fmt_num(cam.y.y), fmt_num(cam.y.z),
        fmt_num(cam.z.x), fmt_num(cam.z.y), fmt_num(cam.z.z),
    }, "\t")
    pcall(udp.send, udp, payload)
end

function callbacks.onMissionLoadBegin()
    in_cockpit = false
    reset_pair()
    send_state("MENU")
end

function callbacks.onSimulationStart()
    reset_pair()
    if type(DCS.getPause) == "function" then
        local ok, paused = pcall(DCS.getPause)
        if ok and paused then
            in_cockpit = false
            send_state("PAUSED")
            return
        end
    end
    in_cockpit = true
    send_state("COCKPIT")
end

function callbacks.onSimulationPause()
    in_cockpit = false
    reset_pair()
    send_state("PAUSED")
end

function callbacks.onSimulationResume()
    reset_pair()
    in_cockpit = true
    send_state("COCKPIT")
end

function callbacks.onSimulationStop()
    in_cockpit = false
    reset_pair()
    send_state("MENU")
end

if pcall(DCS.setUserCallbacks, callbacks) then
    log_info("Loaded pico-dcs-gaze-cockpit.lua (UDP 127.0.0.1:29778)")
    send_state("MENU")
end
end
