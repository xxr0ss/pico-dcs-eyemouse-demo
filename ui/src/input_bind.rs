use crate::config::HotkeyBinding;
use crate::win32::is_key_down;
use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows::Win32::Devices::HumanInterfaceDevice::{
    DI8DEVCLASS_GAMECTRL, DIDATAFORMAT, DIDEVICEINSTANCEW, DIDF_ABSAXIS, DIDFT_ANYINSTANCE,
    DIDFT_BUTTON, DIEDFL_ATTACHEDONLY, DIENUM_CONTINUE, DIOBJECTDATAFORMAT, DIRECTINPUT_VERSION,
    DISCL_BACKGROUND, DISCL_NONEXCLUSIVE, DirectInput8Create, GUID_Button, IDirectInput8W,
    IDirectInputDevice8W,
};
use windows::Win32::Foundation::{HINSTANCE, HWND};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::core::{BOOL, GUID, Interface};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_ESCAPE, VK_LBUTTON, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MBUTTON,
    VK_MENU, VK_RBUTTON, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_XBUTTON1,
    VK_XBUTTON2,
};

const MAX_JOY_BUTTONS: usize = 128;
const DIDFT_OPTIONAL: u32 = 0x8000_0000;

#[repr(C)]
struct JoyButtons128 {
    buttons: [u8; MAX_JOY_BUTTONS],
}

pub struct JoyDevice {
    pub guid: String,
    pub name: String,
    device: IDirectInputDevice8W,
    pub buttons: [bool; MAX_JOY_BUTTONS],
}

fn format_guid(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn shorten_device_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.chars().count() <= 20 {
        return trimmed.to_string();
    }
    let short: String = trimmed.chars().take(18).collect();
    format!("{}…", short.trim_end())
}

struct EnumCtx {
    found: Vec<(GUID, String)>,
}

unsafe extern "system" fn enum_game_ctrl_cb(
    inst: *mut DIDEVICEINSTANCEW,
    ctx_ptr: *mut c_void,
) -> BOOL {
    if inst.is_null() || ctx_ptr.is_null() {
        return BOOL(DIENUM_CONTINUE as i32);
    }
    unsafe {
        let info = &*inst;
        let ctx = &mut *(ctx_ptr as *mut EnumCtx);
        let name = wide_to_string(&info.tszInstanceName);
        ctx.found.push((info.guidInstance, name));
    }
    BOOL(DIENUM_CONTINUE as i32)
}

pub struct DirectInputManager {
    di: Option<IDirectInput8W>,
    pub devices: Vec<JoyDevice>,
    last_refresh: Instant,
}

impl DirectInputManager {
    pub fn new() -> Self {
        let di = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let mut raw: *mut c_void = std::ptr::null_mut();
            let res = DirectInput8Create(
                hinst,
                DIRECTINPUT_VERSION,
                &IDirectInput8W::IID,
                &mut raw,
                None,
            );
            if res.is_ok() && !raw.is_null() {
                Some(IDirectInput8W::from_raw(raw))
            } else {
                None
            }
        };

        let mut mgr = Self {
            di,
            devices: Vec::new(),
            last_refresh: Instant::now() - Duration::from_secs(10),
        };
        mgr.refresh_devices();
        mgr
    }

    pub fn refresh_devices(&mut self) {
        self.last_refresh = Instant::now();
        let Some(di) = &self.di else { return };

        let mut ctx = EnumCtx { found: Vec::new() };
        unsafe {
            let _ = di.EnumDevices(
                DI8DEVCLASS_GAMECTRL,
                Some(enum_game_ctrl_cb),
                (&mut ctx as *mut EnumCtx).cast(),
                DIEDFL_ATTACHEDONLY,
            );
        }

        let mut objects: Vec<DIOBJECTDATAFORMAT> = (0..MAX_JOY_BUTTONS)
            .map(|i| DIOBJECTDATAFORMAT {
                pguid: &GUID_Button as *const GUID,
                dwOfs: i as u32,
                dwType: DIDFT_BUTTON | DIDFT_ANYINSTANCE | DIDFT_OPTIONAL,
                dwFlags: 0,
            })
            .collect();
        let mut data_format = DIDATAFORMAT {
            dwSize: std::mem::size_of::<DIDATAFORMAT>() as u32,
            dwObjSize: std::mem::size_of::<DIOBJECTDATAFORMAT>() as u32,
            dwFlags: DIDF_ABSAXIS,
            dwDataSize: std::mem::size_of::<JoyButtons128>() as u32,
            dwNumObjs: objects.len() as u32,
            rgodf: objects.as_mut_ptr(),
        };

        // Keep already-opened devices intact so their state doesn't glitch; add any new ones
        let existing_guids: Vec<String> = self.devices.iter().map(|d| d.guid.clone()).collect();
        for (guid, name) in ctx.found {
            let guid_str = format_guid(&guid);
            if existing_guids.contains(&guid_str) {
                continue;
            }
            unsafe {
                let mut dev_opt: Option<IDirectInputDevice8W> = None;
                if di.CreateDevice(&guid, &mut dev_opt, None).is_err() {
                    continue;
                }
                let Some(dev) = dev_opt else { continue };
                if dev.SetDataFormat(&mut data_format).is_err() {
                    continue;
                }
                if dev
                    .SetCooperativeLevel(HWND::default(), DISCL_BACKGROUND | DISCL_NONEXCLUSIVE)
                    .is_err()
                {
                    continue;
                }
                let _ = dev.Acquire();
                self.devices.push(JoyDevice {
                    guid: guid_str,
                    name,
                    device: dev,
                    buttons: [false; MAX_JOY_BUTTONS],
                });
            }
        }
    }

    pub fn poll(&mut self) {
        if self.devices.is_empty() && self.last_refresh.elapsed() >= Duration::from_secs(4) {
            self.refresh_devices();
        }
        for dev in &mut self.devices {
            unsafe {
                let _ = dev.device.Poll();
                let mut state = JoyButtons128 {
                    buttons: [0u8; MAX_JOY_BUTTONS],
                };
                let mut ok = dev
                    .device
                    .GetDeviceState(
                        std::mem::size_of::<JoyButtons128>() as u32,
                        (&mut state as *mut JoyButtons128).cast(),
                    )
                    .is_ok();
                if !ok {
                    if dev.device.Acquire().is_ok() {
                        let _ = dev.device.Poll();
                        ok = dev
                            .device
                            .GetDeviceState(
                                std::mem::size_of::<JoyButtons128>() as u32,
                                (&mut state as *mut JoyButtons128).cast(),
                            )
                            .is_ok();
                    }
                }
                if ok {
                    for i in 0..MAX_JOY_BUTTONS {
                        dev.buttons[i] = (state.buttons[i] & 0x80) != 0;
                    }
                } else {
                    dev.buttons = [false; MAX_JOY_BUTTONS];
                }
            }
        }
    }

    pub fn device_names(&self) -> Vec<String> {
        self.devices.iter().map(|d| d.name.clone()).collect()
    }

    pub fn is_button_down(&self, guid: &str, button_1based: u16) -> bool {
        let idx = match button_1based.checked_sub(1) {
            Some(i) if (i as usize) < MAX_JOY_BUTTONS => i as usize,
            _ => return false,
        };
        self.devices
            .iter()
            .find(|d| d.guid.eq_ignore_ascii_case(guid))
            .map(|d| d.buttons[idx])
            .unwrap_or(false)
    }
}

pub fn vk_name(vk: u16) -> Option<String> {
    match vk {
        0x41..=0x5A => Some(((vk as u8) as char).to_string()),
        0x30..=0x39 => Some(((vk as u8) as char).to_string()),
        0x70..=0x87 => Some(format!("F{}", vk - 0x6F)),
        0x60..=0x69 => Some(format!("Num{}", vk - 0x60)),
        0x6A => Some("Num*".to_string()),
        0x6B => Some("Num+".to_string()),
        0x6D => Some("Num-".to_string()),
        0x6E => Some("Num.".to_string()),
        0x6F => Some("Num/".to_string()),
        0x04 => Some("MouseMiddle".to_string()),
        0x05 => Some("Mouse4".to_string()),
        0x06 => Some("Mouse5".to_string()),
        0x08 => Some("Backspace".to_string()),
        0x09 => Some("Tab".to_string()),
        0x0D => Some("Enter".to_string()),
        0x13 => Some("Pause".to_string()),
        0x14 => Some("CapsLock".to_string()),
        0x20 => Some("Space".to_string()),
        0x21 => Some("PageUp".to_string()),
        0x22 => Some("PageDown".to_string()),
        0x23 => Some("End".to_string()),
        0x24 => Some("Home".to_string()),
        0x25 => Some("Left".to_string()),
        0x26 => Some("Up".to_string()),
        0x27 => Some("Right".to_string()),
        0x28 => Some("Down".to_string()),
        0x2D => Some("Insert".to_string()),
        0x2E => Some("Delete".to_string()),
        0x90 => Some("NumLock".to_string()),
        0x91 => Some("ScrollLock".to_string()),
        0xBA => Some(";".to_string()),
        0xBB => Some("=".to_string()),
        0xBC => Some(",".to_string()),
        0xBD => Some("-".to_string()),
        0xBE => Some(".".to_string()),
        0xBF => Some("/".to_string()),
        0xC0 => Some("`".to_string()),
        0xDB => Some("[".to_string()),
        0xDC => Some("\\".to_string()),
        0xDD => Some("]".to_string()),
        0xDE => Some("'".to_string()),
        _ => None,
    }
}

fn is_modifier_or_excluded_vk(vk: u16) -> bool {
    matches!(
        vk,
        VK_LBUTTON
            | VK_RBUTTON
            | VK_SHIFT
            | VK_CONTROL
            | VK_MENU
            | VK_LSHIFT
            | VK_RSHIFT
            | VK_LCONTROL
            | VK_RCONTROL
            | VK_LMENU
            | VK_RMENU
            | VK_LWIN
            | VK_RWIN
    )
}

fn format_keyboard_label(vk: u16, ctrl: bool, alt: bool, shift: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    if ctrl {
        parts.push("Ctrl".to_string());
    }
    if alt {
        parts.push("Alt".to_string());
    }
    if shift {
        parts.push("Shift".to_string());
    }
    parts.push(vk_name(vk).unwrap_or_else(|| format!("VK_{vk:02X}")));
    parts.join("+")
}

fn snapshot_keyboard() -> [bool; 256] {
    let mut state = [false; 256];
    for vk in 1u16..=254u16 {
        if vk == VK_LBUTTON || vk == VK_RBUTTON {
            continue;
        }
        if vk == VK_ESCAPE || vk == VK_MBUTTON || vk == VK_XBUTTON1 || vk == VK_XBUTTON2 || vk_name(vk).is_some() {
            state[vk as usize] = is_key_down(vk);
        }
    }
    state
}

/// Pure-logic rising-edge detector for joystick buttons.
/// Any button already `true` in `prev` (e.g., permanently-held toggle switches on HOTAS panels)
/// will NEVER trigger — only a fresh `false -> true` transition is accepted.
fn detect_joystick_rising_edge(
    prev_states: &mut [[bool; MAX_JOY_BUTTONS]],
    curr_states: &[[bool; MAX_JOY_BUTTONS]],
) -> Option<(usize, usize)> {
    let mut hit = None;
    for (dev_i, curr) in curr_states.iter().enumerate() {
        if dev_i >= prev_states.len() {
            continue;
        }
        let prev = &mut prev_states[dev_i];
        for btn_i in 0..MAX_JOY_BUTTONS {
            let was = prev[btn_i];
            let now = curr[btn_i];
            prev[btn_i] = now;
            if !was && now && hit.is_none() {
                hit = Some((dev_i, btn_i));
            }
        }
    }
    hit
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindAction {
    Toggle,
    Calibrate,
}

impl BindAction {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Toggle => "启停",
            Self::Calibrate => "校准",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordTarget {
    Keyboard,
    Joystick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordSlot {
    pub action: BindAction,
    pub target: RecordTarget,
}

enum RecordPhase {
    Settling {
        slot: RecordSlot,
        started_at: Instant,
    },
    Listening {
        slot: RecordSlot,
        started_at: Instant,
        prev_kb: [bool; 256],
        prev_joy: Vec<[bool; MAX_JOY_BUTTONS]>,
        masked_switches: usize,
    },
}

pub enum RecordOutcome {
    Pending(String),
    Captured(RecordSlot, HotkeyBinding),
    Cancelled(&'static str),
}

#[derive(Default)]
struct PairEdgeState {
    prev_key_down: bool,
    prev_joy_down: bool,
}

impl PairEdgeState {
    fn poll(
        &mut self,
        key_binding: &HotkeyBinding,
        joy_binding: &HotkeyBinding,
        dinput: &DirectInputManager,
        suppressed: bool,
    ) -> Option<String> {
        let key_down = match key_binding {
            HotkeyBinding::Keyboard {
                vk,
                ctrl,
                alt,
                shift,
                ..
            } => {
                is_key_down(*vk)
                    && is_key_down(VK_CONTROL) == *ctrl
                    && is_key_down(VK_MENU) == *alt
                    && is_key_down(VK_SHIFT) == *shift
            }
            _ => false,
        };
        let joy_down = match joy_binding {
            HotkeyBinding::Joystick {
                device_guid,
                button,
                ..
            } => dinput.is_button_down(device_guid, *button),
            _ => false,
        };

        let key_edge = !self.prev_key_down && key_down;
        let joy_edge = !self.prev_joy_down && joy_down;
        self.prev_key_down = key_down;
        self.prev_joy_down = joy_down;

        if suppressed {
            return None;
        }
        if key_edge {
            Some(key_binding.display_label())
        } else if joy_edge {
            Some(joy_binding.display_label())
        } else {
            None
        }
    }
}

pub struct BindingTriggers {
    pub toggle: Option<String>,
    pub calibrate: Option<String>,
}

#[derive(Default)]
pub struct BindingController {
    toggle_edge: PairEdgeState,
    calib_edge: PairEdgeState,
    suppress_until: Option<Instant>,
    recording: Option<RecordPhase>,
}

impl BindingController {
    pub fn recording_slot(&self) -> Option<RecordSlot> {
        match &self.recording {
            Some(RecordPhase::Settling { slot, .. })
            | Some(RecordPhase::Listening { slot, .. }) => Some(*slot),
            None => None,
        }
    }

    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    pub fn start_recording(&mut self, slot: RecordSlot, dinput: &mut DirectInputManager) {
        if slot.target == RecordTarget::Joystick {
            dinput.refresh_devices();
            dinput.poll();
        }
        self.recording = Some(RecordPhase::Settling {
            slot,
            started_at: Instant::now(),
        });
    }

    pub fn cancel_recording(&mut self) {
        self.recording = None;
    }

    fn mark_captured_edge(&mut self, slot: RecordSlot) {
        let pair = match slot.action {
            BindAction::Toggle => &mut self.toggle_edge,
            BindAction::Calibrate => &mut self.calib_edge,
        };
        match slot.target {
            RecordTarget::Keyboard => pair.prev_key_down = true,
            RecordTarget::Joystick => pair.prev_joy_down = true,
        }
        self.suppress_until = Some(Instant::now() + Duration::from_millis(350));
    }

    pub fn poll_recording(&mut self, dinput: &DirectInputManager) -> Option<RecordOutcome> {
        let phase = self.recording.as_mut()?;
        match phase {
            RecordPhase::Settling { slot, started_at } => {
                let slot = *slot;
                if started_at.elapsed() < Duration::from_millis(150) {
                    return Some(RecordOutcome::Pending("正在准备录制...".to_string()));
                }
                let prev_kb = snapshot_keyboard();
                let mut prev_joy = Vec::with_capacity(dinput.devices.len());
                let mut masked_switches = 0usize;
                if slot.target == RecordTarget::Joystick {
                    for dev in &dinput.devices {
                        masked_switches += dev.buttons.iter().filter(|&&b| b).count();
                        prev_joy.push(dev.buttons);
                    }
                }
                let hint = match slot.target {
                    RecordTarget::Keyboard => {
                        "请按下键盘单键、组合键或鼠标中/侧键（Esc 取消）".to_string()
                    }
                    RecordTarget::Joystick => {
                        if dinput.devices.is_empty() {
                            "未检测到摇杆/油门设备，请插入后点击刷新外设（Esc 取消）".to_string()
                        } else if masked_switches > 0 {
                            format!(
                                "请按下摇杆/油门按键（已自动屏蔽 {masked_switches} 个常按开关 · Esc 取消）"
                            )
                        } else {
                            "请按下摇杆/油门按键（Esc 取消）".to_string()
                        }
                    }
                };
                self.recording = Some(RecordPhase::Listening {
                    slot,
                    started_at: Instant::now(),
                    prev_kb,
                    prev_joy,
                    masked_switches,
                });
                Some(RecordOutcome::Pending(hint))
            }
            RecordPhase::Listening {
                slot,
                started_at,
                prev_kb,
                prev_joy,
                masked_switches,
            } => {
                let slot = *slot;
                if started_at.elapsed() >= Duration::from_secs(10) {
                    self.recording = None;
                    return Some(RecordOutcome::Cancelled("录制超时，已取消"));
                }

                // Esc always cancels either keyboard or joystick recording
                let curr_kb = snapshot_keyboard();
                let esc_edge = !prev_kb[VK_ESCAPE as usize] && curr_kb[VK_ESCAPE as usize];
                if esc_edge {
                    self.recording = None;
                    return Some(RecordOutcome::Cancelled("已按 Esc 取消录制"));
                }

                match slot.target {
                    RecordTarget::Keyboard => {
                        let mut kb_hit: Option<u16> = None;
                        for vk in 1u16..=254u16 {
                            let was = prev_kb[vk as usize];
                            let now = curr_kb[vk as usize];
                            prev_kb[vk as usize] = now;
                            if !was
                                && now
                                && !is_modifier_or_excluded_vk(vk)
                                && vk != VK_ESCAPE
                                && kb_hit.is_none()
                            {
                                kb_hit = Some(vk);
                            }
                        }
                        if let Some(vk) = kb_hit {
                            let ctrl = is_key_down(VK_CONTROL);
                            let alt = is_key_down(VK_MENU);
                            let shift = is_key_down(VK_SHIFT);
                            let label = format_keyboard_label(vk, ctrl, alt, shift);
                            self.recording = None;
                            self.mark_captured_edge(slot);
                            return Some(RecordOutcome::Captured(
                                slot,
                                HotkeyBinding::Keyboard {
                                    vk,
                                    ctrl,
                                    alt,
                                    shift,
                                    label,
                                },
                            ));
                        }
                        let remain = 10u64.saturating_sub(started_at.elapsed().as_secs());
                        Some(RecordOutcome::Pending(format!(
                            "请按下键盘单键/组合键或鼠标侧键（剩余 {remain}s · Esc 取消）"
                        )))
                    }
                    RecordTarget::Joystick => {
                        prev_kb[VK_ESCAPE as usize] = curr_kb[VK_ESCAPE as usize];
                        let curr_joy: Vec<[bool; MAX_JOY_BUTTONS]> =
                            dinput.devices.iter().map(|d| d.buttons).collect();
                        if let Some((dev_i, btn_i)) =
                            detect_joystick_rising_edge(prev_joy, &curr_joy)
                        {
                            if let Some(dev) = dinput.devices.get(dev_i) {
                                let button = (btn_i + 1) as u16;
                                let label =
                                    format!("{} #{}", shorten_device_name(&dev.name), button);
                                let binding = HotkeyBinding::Joystick {
                                    device_guid: dev.guid.clone(),
                                    device_name: dev.name.clone(),
                                    button,
                                    label,
                                };
                                self.recording = None;
                                self.mark_captured_edge(slot);
                                return Some(RecordOutcome::Captured(slot, binding));
                            }
                        }
                        let remain = 10u64.saturating_sub(started_at.elapsed().as_secs());
                        let hint = if dinput.devices.is_empty() {
                            format!("未检测到摇杆设备（剩余 {remain}s · Esc 取消）")
                        } else if *masked_switches > 0 {
                            format!(
                                "请按下摇杆/油门键（已屏蔽 {} 个常按开关 · 剩余 {remain}s · Esc 取消）",
                                *masked_switches
                            )
                        } else {
                            format!("请按下摇杆/油门键（剩余 {remain}s · Esc 取消）")
                        };
                        Some(RecordOutcome::Pending(hint))
                    }
                }
            }
        }
    }

    /// Polls both Toggle and Calibrate bindings (keyboard/mouse + HOTAS) for rising edges.
    pub fn poll_bindings(
        &mut self,
        toggle_key: &HotkeyBinding,
        toggle_joy: &HotkeyBinding,
        calib_key: &HotkeyBinding,
        calib_joy: &HotkeyBinding,
        dinput: &DirectInputManager,
    ) -> BindingTriggers {
        if self.recording.is_some() {
            return BindingTriggers {
                toggle: None,
                calibrate: None,
            };
        }

        let suppressed = match self.suppress_until {
            Some(until) if Instant::now() < until => true,
            Some(_) => {
                self.suppress_until = None;
                false
            }
            None => false,
        };

        BindingTriggers {
            toggle: self
                .toggle_edge
                .poll(toggle_key, toggle_joy, dinput, suppressed),
            calibrate: self
                .calib_edge
                .poll(calib_key, calib_joy, dinput, suppressed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stuck_toggle_switch_never_triggers_recording() {
        // Simulate a HOTAS throttle where physical toggle switches #5 and #31 are permanently ON
        let mut baseline = [[false; MAX_JOY_BUTTONS]; 1];
        baseline[0][4] = true;
        baseline[0][30] = true;

        let mut prev = baseline;

        // Frame 1: user hasn't pressed anything yet, stuck switches stay ON -> must return None!
        assert_eq!(detect_joystick_rising_edge(&mut prev, &baseline), None);

        // Frame 2: stuck switch #5 happens to be flipped OFF -> release edge must NOT trigger!
        let mut f2 = baseline;
        f2[0][4] = false;
        assert_eq!(detect_joystick_rising_edge(&mut prev, &f2), None);

        // Frame 3: user presses momentary button #24 (index 23) -> cleanly captures (0, 23)!
        let mut f3 = f2;
        f3[0][23] = true;
        assert_eq!(detect_joystick_rising_edge(&mut prev, &f3), Some((0, 23)));
    }
}
