# PICO DCS Gaze (`pico-dcs-gaze`)

将 **PICO Space Pro**（以及兼容标准 OpenXR 眼追扩展的 PCVR 头显）的原生 3D 眼动追踪映射为 **DCS World VR** 座舱与菜单鼠标光标的开源工具，配合 HOTAS 摇杆键操作左/右键与滚轮，实现低延迟、零漂移的“看哪点哪”。

*(English: Native OpenXR 3D eye-tracking cursor for DCS World VR — zero vendor SDK, native VR HUD & 1.5 m calibration target, 6DoF menu plane, 3D cockpit switch snapping, and a GPU-accelerated Rust `gpui-kit` desktop UI.)*

## 核心特性

* **指哪打哪、零漂移**：看哪个座舱开关光标就落在哪，兼容 DCS 动态注视点渲染（Quad-Views），调参无需重启游戏。
* **免手调参数，12 秒自动校准**：座舱内采用仿 PICO 原生极简风格的 7 点六边形柔光轨道引导（战术翡翠绿圆点收缩采集，全程零文字干扰），主菜单支持独立 5 点校准。
* **座舱开关磁吸 + 防抖防眨眼跳**：盯住密集小开关自动吸附不微抖，眨眼不跳光标，按下摇杆左键点击时纹丝不动。
* **主菜单转头、动身同样精准**：在 DCS 主菜单与暂停菜单里转头看角落或平移坐姿，光标稳稳跟在按钮上不会往中间回缩。
* **与物理鼠标自然共存**：挪动或点击物理鼠标时自动让权不拔河，停手后视线转向新面板再自动接管。
* **键鼠 + HOTAS 独立双快捷键**：一键启停与 5 点校准均支持分别录制键鼠和摇杆/油门按键，自动屏蔽油门上的常按拨片开关。
* **开箱即用的现代桌面 UI**：下载便携包免编译直接运行，支持明暗主题、单实例防多开与一键安装/卸载 DCS 联动脚本。

![PICO DCS Gaze 主界面](docs/ui-main.png)

---

## 快速开始

> **免编译直接用（推荐）**：前往 [GitHub Releases](https://github.com/xxr0ss/pico-dcs-gaze/releases) 下载 `pico-dcs-gaze-v*-win64.zip` 便携包解压到固定目录（已预编译 `pico-dcs-gaze-ui.exe` 与 `XR_APILAYER_PICO_dcs_gaze.dll`，无需安装 Visual Studio / Rust / Python），执行一次 `openxr_layer\install_layer.ps1` 注册 Layer，然后双击运行 `pico-dcs-gaze-ui.exe` 即可。

### 1. 切换 PICO Connect 为原生 OpenXR 运行时
1. 头显端系统设置中开启 **眼动追踪** 并完成系统眼动校准。
2. PC 端打开 **PICO Connect → 设置 → 实验室（Lab）**，将 **OpenXR 运行时** 切换为 **PICO 原生 OpenXR 运行时**（而非 SteamVR）。
   > 切换后玩 DCS 无需再启动 SteamVR，并自动解锁原生 3D 眼追与 `XR_VARJO_quad_views` 动态注视点渲染。

### 2. 注册 OpenXR API Layer（免管理员权限）
在项目根目录的 PowerShell 中执行：

```powershell
# 便携包用户跳过此步；仅源码编译需要（自动通过 vswhere 查找 MSVC）：
cmd /c "openxr_layer\build.bat"

# 注册为当前用户（HKCU）隐式 OpenXR API Layer（无需管理员权限）
powershell -ExecutionPolicy Bypass -File openxr_layer\install_layer.ps1
```

> 如需卸载 Layer，随时执行：`powershell -ExecutionPolicy Bypass -File openxr_layer\uninstall_layer.ps1`

### 3. 配置 DCS World VR 设置
1. **设置 → VR**：勾选 **`Use Mouse`（使用鼠标）**；建议勾选 `Quad-Views` 与 `Eye Gaze`。
2. **设置 → 系统**：勾选 **`Cursor Confined to Game Window`（将鼠标限制在游戏窗口内）**。
3. **控制 → UI Layer**：将摇杆/油门按键绑定到 **等同鼠标左键 / 右键 / 滚轮向前 / 滚轮向后**，以及 **重新居中 VR 头盔**（默认键盘 `Num5`）。

### 4. 安装 DCS 同步 Hook（强烈推荐，用于 3D 吸附与菜单自动识别）
在桌面 UI 的 **「3D 座舱吸附」** 标签页中一键安装/卸载，或执行：

```powershell
# 安装独立单文件 Hook 到 Saved Games\DCS\Scripts\Hooks\pico-dcs-gaze-cockpit.lua
powershell -ExecutionPolicy Bypass -File dcs_hook\install_hook.ps1

# 随时安全卸载（不影响 Tacview / SRS 等其他既有 Hook）
powershell -ExecutionPolicy Bypass -File dcs_hook\uninstall_hook.ps1
```

将 `dcs-cockpit-controls/1` 格式的机型开关 JSON 放入 `./cockpits/` 目录即可自动加载；更推荐使用桌面 UI **「3D 座舱吸附」→「扫描本机机模」** 一键自动扫描你的本地 DCS 安装目录（支持官网稳定版、公测版、Steam 版及 `Saved Games` 社区全模拟 Mod，自动跳过非全模拟/不可点击飞机，并生成到 `./cockpits/`；如未自动识别自定义安装路径，可在 `config.json` 中手动指定 `dcs_install_dir`）。

> **兼容性说明**：作者本人仅拥有少数 DCS 飞行模组，因此本机自动扫描功能**不保证对所有官方或第三方模组都 100% 可用**（例如部分特殊目录结构或加密的第三方模组）。即使某架飞机未扫描出吸附数据，核心眼追光标与稳像功能仍可正常使用；如果你在某款全模拟机模上遇到扫描失败或吸附异常，欢迎在 [GitHub Issues](https://github.com/xxr0ss/pico-dcs-gaze/issues) 反馈！

### 5. 启动与自动校准

* **桌面 UI（推荐）**：直接运行便携包里的 `pico-dcs-gaze-ui.exe`（源码编译可在 `ui/` 目录执行 `cargo run --release`，需 `rustc 1.91+`）。
  1. 在 **「总览与快捷键」** 为 **一键启停**（默认 `Ctrl+Alt+V`）与 **校准**（默认 `Ctrl+Shift+C`）分别录制键鼠或 HOTAS 按键。
  2. 进入 **DCS 座舱**（先按 `Num5` 居中坐姿），触发校准后跟着头显内 1.5 m 战术绿 7 点六边形轨道圆点依次注视即可完成。
  3. 在 **DCS 主菜单** 中也可触发一次独立的菜单 5 点校准（跟随游戏自带白色圆点，首次会弹出中文确认提示）。
* **零依赖 Python CLI（可选）**：需 Python 3.10+（纯标准库、无需 `pip install`）：
  ```powershell
  python run.py --calibrate   # 首次校准
  python run.py               # 日常运行
  ```

---

## 快捷键与外设绑定

辅助热键统一采用 `Ctrl + Shift + 字母`，避开 DCS 默认 `F1–F12` 视角切换键：

| 快捷键 / 输入 | 功能 |
| :--- | :--- |
| **`Ctrl + Alt + V`** / **外设录制键**（UI 可自定义） | **一键启用 / 暂停眼追光标**（键鼠与 HOTAS 独立录制、同时生效） |
| **`Ctrl + Shift + C`** / **外设录制键**（UI 可自定义） | **启动 / 取消自动校准**（座舱 7 点轨道 / 菜单 5 点白点自动分模式；键鼠与 HOTAS 独立录制） |
| `Ctrl + Shift + R` | 快速单点中心归零（头显佩戴略有偏移时使用） |
| `Ctrl + Shift + L` | 开关凝视磁吸死区 |
| `Ctrl + Shift + S` | 开关 3D 座舱开关吸附 |
| `Ctrl + Shift + M` | 切换鼠标注入方式（`sendinput` ↔ `setcursorpos`） |
| `Ctrl + Shift + E` | Python CLI (`run.py`) 下的暂停 / 恢复快捷键 |
| `Ctrl + C` | 在终端退出 Python CLI |

---

## 实现原理与技术细节

* **原生 OpenXR 3D 眼追（零漂移、零厂商 SDK）**
  * 通过极薄的 C++ OpenXR API Layer 在 `DCS.exe` 同会话内读取 `XR_FB_eye_tracking_social`（并支持 `XR_VARJO_quad_views` 眼追中心兜底）、当帧精确 FOV 与 `LOCAL` 头显 6DoF 姿态，以 90 Hz 通过本地 UDP（`127.0.0.1:29777`）转发给控制端。
  * 仅对 `DCS.exe` 激活（其他 VR 应用透明直通零开销），与 DCS 原生 Quad-Views 动态注视点渲染完美共存，调参无需重启 DCS。
* **原生 OpenXR VR Overlay（7 点六边形战术绿轨道校准 + 轻量 HUD）**
  * 在 `xrEndFrame` 通过 D3D11 `XrCompositionLayerQuad` 与无锁共享内存 60 Hz 叠加透明图层。
  * **座舱 7 点六边形轨道校准**：1.50 m 固定景深居中浮现「注视圆点，直至消失」自动淡出后，依次引导注视中心 + 六边形 6 顶点（战术翡翠绿柔光圆点向纯白中心核收缩消失，配圆弧端盖连续光轨牵引视线与闭环 `✓ 校准完成`），既消除座舱/天空景深跳变，又通过最小二乘拟合进一步提升精度。
  * **状态 HUD**：启停、单点归零、3D 吸附开关及首次菜单校准确认均有头显内即时浮窗反馈。
* **主菜单 6DoF 3D 平面防回弹模式（自动切换）**
  * 配合 Lua Hook 自动区分主菜单 / 暂停菜单与座舱（含多人禁导出服防误判）。
  * 在菜单内融合 `LOCAL` 空间头显 **6DoF 旋转 + 平移位置** 做严格透视射线-平面求交（不用 `atan2`），转头与身体平移均能自动补偿视差（默认挂屏距离 `2.0 m` 可调）、放开边缘范围并随 `Num5` 自动回中。
  * 首次菜单校准弹出 VR + 桌面中文确认窗（确认一次后不再重复提示），开始采集后自动隐藏所有叠加气泡避免分散注意力。
* **3D 座舱开关磁吸（消除高速飞行 1 帧滞后 & 本机机模扫描）**
  * 独立单文件 DCS GameGUI Lua Hook（`127.0.0.1:29778`，一键安装/卸载、零侵入现有脚本）缓存上一帧机位姿态并与当前帧相机对齐，消除高速飞行约 2 m 的 1 帧位置滞后。
  * 内置纯 Rust 本机 DCS 机模提取器（[ui/src/dcs_scanner.rs](ui/src/dcs_scanner.rs)）：自动定位官网稳定版 / OpenBeta / Steam 版（解析 `libraryfolders.vdf` 与 `appmanifest_223750.acf`）及 `Saved Games` 社区 Mod，解析 `Views.lua`、`clickabledata.lua` 与座舱 `.EDM` v10 挂点坐标生成 `./cockpits/*.json`（仅处理全模拟可点击机模；因作者仅拥有少量模组，其他机型不保证全部可用，欢迎提 Issue 反馈）。
  * 带角度迟滞自动吸附座舱 3D 开关，按住鼠标键或眨眼时保持吸附锁定不回弹，直接复用五点直校映射。
* **四级座舱稳像 & 物理鼠标智能让权**
  * **眨眼前 45 ms 回溯冻结** → **One-Euro 自适应低通滤波** → **凝视磁吸死区迟滞** → **物理鼠标让权与扫视接管**（挪动/点击物理鼠标立刻让权不拔河，停手后视线转向新面板再自然接管）。
* **现代化原生桌面 UI & 外设录键防误触**
  * 基于 [longbridge/gpui-kit](https://github.com/longbridge/gpui-kit)（Rust GPUI GPU 加速），紧凑三标签页布局，支持明暗主题切换、Windows 单实例互斥锁（重复打开自动前置已有窗口）。
  * 启停与校准均支持 **键鼠** + **DirectInput8 128 键外设** 独立双录制；外设录键采用 **150 ms 基线快照 + 上升沿捕获**，自动屏蔽油门/面板上的常按物理拨片开关。

---

## 整体架构

```text
PICO Space Pro (PICO OS 6) / OpenXR Eye-Tracking Headset
  │  PICO Connect (Native OpenXR Runtime: PicoStreaming-OpenXR)
  ▼
DCS.exe (OpenXR Focused Session + Native Quad-Views)
  │  ├─ Hooked by: XR_APILAYER_PICO_dcs_gaze.dll (pure OpenXR ABI + D3D11 Quad Overlay)
  │  │    ├─ 108-byte UDP v2 ("PXEY") -> 127.0.0.1:29777 @ 90 Hz (3D Gaze + FOV + LOCAL 6DoF Head Pose)
  │  │    └─ Shared Memory ("Local\PicoDcsGazeOverlayV1") <- Rust VR HUD & 1.5 m Calibration Target
  │  └─ DCS GameGUI Lua Hook: pico-dcs-gaze-cockpit.lua (MENU / PAUSED / COCKPIT + 1-frame pose)
  │       └─ Tab-separated UDP ("PXC1") -> 127.0.0.1:29778
  ▼
GPUI-Kit Native Desktop UI + 90 Hz Rust Engine (ui/)   OR   Python CLI (run.py)
  ├─ Dual Hotkeys (Toggle + Calibrate): Keyboard/Mouse + DirectInput8 128-Button HOTAS
  ├─ Cockpit Mode (VIEW tangent projection + 1.5 m VR Target Calibration + 3D Switch Snapping)
  ├─ Menu Mode (LOCAL 6DoF 3D flat-plane ray-plane intersection + Num5 recenter + 5-Point Menu Calib)
  ├─ Pre-Blink Lookback Freeze + One-Euro Filter + Magnetic Fixation Lock
  ├─ Continuous Physical Mouse Yield & Saccade Reclaim
  └─ High-DPI / Multi-Monitor SendInput -> DCS Client Window
```

---

## 关键技术经验与避坑笔记

如果你打算基于本项目二次开发，或适配其他支持 OpenXR 眼追的 PCVR 头显，以下几个实测结论可以省掉大量排查时间：

1. **为什么不用 SteamVR 路径或 PICO Connect 的 UDP 表情权重（端口 `29765`）？**
   * PICO Connect 走 SteamVR OpenVR 驱动时，目前不会将原生 3D 眼追透传给 SteamVR 的 `XR_EXT_eye_gaze_interaction`；而其本地 UDP `29765` 广播的是 52 维 ARKit 面部表情权重（BlendShapes），用于虚拟形象动画。表情权重存在明显的眼睑串扰、向上看饱和以及回中漂移，不适合 DCS 座舱小拨片的亚度级重复定位。
   * 切换到 PICO 原生 PC OpenXR 运行时（`PicoStreaming-OpenXR`）即可拿到真正的 3D 物理视线射线和精确 FOV。
2. **为什么必须用 OpenXR API Layer，而不是独立进程开 `XR_MND_headless` 会话？**
   * OpenXR 规范规定只有处于 `FOCUSED` 状态的单个会话才能获得眼动输入。独立进程在 DCS 未运行时可以读到眼追，但 DCS 一启动就会独占焦点会话。
   * 将 C++ OpenXR API Layer 挂载到 DCS 同会话内，并用 **`XR_FB_eye_tracking_social`**（不占用 `XrActionSet`，不会与 DCS 自身的 `xrAttachSessionActionSets` 冲突）读取 3D 视线，再通过本地 UDP 转发给外部进程，既稳定又便于快速迭代交互逻辑。
3. **`PicoStreaming-OpenXR` 中 `xrGetEyeGazesFB` 的 `+Z` 轴翻转坑**
   * 实测在 `PicoStreaming-OpenXR` 运行时下，`xrGetEyeGazesFB` 返回的视线姿态在标准 `-Z` 前向四元数旋转下指向 `+Z`（Z 轴反了 180°），而 `+X`（右）与 `+Y`（上）符号保持正确。
   * 在 [openxr_layer/layer.cpp](openxr_layer/layer.cpp) 中通过 `std::fabs(gz)` 取前向分量，可以同时兼容标准 `-Z` 和 `+Z` 两类 OpenXR 运行时。
4. **DCS VR 主菜单与座舱的光标坐标系差异（及 6DoF 平面射线求交解法）**
   * 在**座舱**里，DCS 的 VR 光标中心 `(0.5, 0.5)` 随头部转动（`VIEW` 空间）；但在**主菜单 / 暂停菜单**里，UI 画布钉死在 3D 世界（`LOCAL` 空间）中不随头动，且比例接近 16:9 平面。
   * 如果菜单里只看眼球相对头部的偏角，转头看向右下角按钮时眼球会相对头部回正到 0°，光标反而会往菜单中心回缩；而用 `atan2 / FOV` 球面等距角映射又会在平面菜单边缘引入明显畸变。
   * [ui/src/menu_plane.rs](ui/src/menu_plane.rs) 在检测到 `MENU / PAUSED` 时，将校准后的 3D 眼追射线结合头显 `LOCAL` **6DoF 姿态与位置** 转入世界空间，再与竖直锚定的虚拟菜单平面（可调挂屏距离 `menu_distance_m`，默认 `2.0 m`）做严格透视射线-平面求交（`hit_x / D, hit_y / D`），同时放开菜单边缘范围并随 `Num5` 自动回中，做到转头、身体平移与动眼完全一致、边缘不畸变。
   * 座舱内直接借 DCS 的 `+` 校准时，光标会随座舱模型与天空在 0.5 m ↔ 无穷远之间跳变，引发双眼聚散误差；[ui/src/vr_overlay.rs](ui/src/vr_overlay.rs) 通过 OpenXR 原生 `XrCompositionLayerQuad` 自绘固定 **1.50 m** 景深的 7 点六边形战术绿轨道圆点彻底消除了这一问题。
5. **3D 座舱开关吸附的高速飞行 1 帧位置滞后（`prev_pos/prev_att` 对齐）**
   * 在 DCS 的 `onSimulationFrame` 回调中，`Export.LoGetSelfData()`（飞机世界坐标/姿态）往往领先于 `Export.LoGetCameraPosition()`（当帧渲染相机）约 1 帧。在 200 m/s（~720 km/h）巡航时，1 帧（~11 ms）就会产生约 2 米的世界坐标差，直接拿同帧数据投影会导致座舱开关全部偏出视野。
   * [dcs_hook/pico-dcs-gaze-cockpit.lua](dcs_hook/pico-dcs-gaze-cockpit.lua) 缓存上一帧飞机姿态并自动与当前帧相机配对（通过相机到座舱原点的距离验证配对是否生效），从而在任意飞行速度下保持 3D 座舱开关精准贴合。
   * 同时，脚本全程封装在局部 `do ... end` 闭包内并在加载 `socket` 后还原 `package.path`/`package.cpath`，确保不会污染或破坏用户的其他 DCS Hook。
6. **HOTAS 物理常按拨片开关导致录制热键误触发的基线屏蔽**
   * 许多飞行油门与面板（如 Winwing、VKB S-TECS 等）带有两段/三段物理保持拨片开关，在未触碰时会持续向 DirectInput 上报 `pressed = true`。如果录键逻辑直接扫“当前哪个键被按下”，会立刻被常按开关抢占，用户根本无法录到想绑的按键。
   * [ui/src/input_bind.rs](ui/src/input_bind.rs) 在进入外设录制状态后等待 150 ms，先对所有已连接 DirectInput 控制器的全部 128 个按钮拍一张基线快照，随后仅捕获 **从 `false` 跃迁到 `true` 的新上升沿**（且后台监听使用 `DISCL_BACKGROUND | DISCL_NONEXCLUSIVE`，不抢占 DCS 的摇杆输入）。
7. **Windows 自定义无边框标题栏中交互按钮的点击拦截**
   * 在 Windows 平台上，`gpui-component` 的 `TitleBar` 为支持窗口拖动会对标题栏区域标记 `WindowControlArea::Drag`（对应 `WM_NCHITTEST → HTCAPTION`）。如果标题栏内嵌按钮仅调用 `window.prevent_default()` 而不调用 `cx.stop_propagation()`，`WM_NCLBUTTONDOWN` 仍会落入 `DefWindowProcW(HTCAPTION)` 触发系统拖动循环并吞掉 `WM_NCLBUTTONUP`。
   * 在 [ui/src/app_view.rs](ui/src/app_view.rs) 中为标题栏内的主题切换按钮外包一层拦截容器，在 `on_mouse_down` / `on_mouse_up` 中显式调用 `cx.stop_propagation()`，即可在保留整条标题栏原生拖动与双击最大化的同时，让标题栏按钮正常响应点击。

---

## 目录结构

```text
pico-dcs-gaze/
├── .github/
│   └── workflows/
│       └── release.yml                          # GitHub Actions 自动构建 Windows x64 便携包并发布 Release
├── docs/
│   └── ui-main.png                              # 桌面 UI 主界面截图
├── ui/                                          # 基于 longbridge/gpui-kit 的原生桌面 UI + 90 Hz Rust 引擎
│   ├── Cargo.toml
│   ├── Cargo.lock
│   ├── build.rs                                 # Windows 图标资源（整数 ID 1）与版本信息嵌入
│   ├── assets/                                  # 多分辨率 app.ico 与标题栏图标 app-icon.png
│   └── src/
│       ├── main.rs                              # GPUI-Kit 窗口入口（单实例互斥锁 + TitleBar 初始化）
│       ├── app_view.rs                          # 三标签页仪表盘 UI（总览与快捷键 / 3D座舱吸附 / 稳像与高级）
│       ├── engine.rs                            # 90 Hz 后台引擎线程（OpenXR UDP v2 + DCS 座舱 UDP + 状态机）
│       ├── vr_overlay.rs                        # 无锁共享内存 VR Quad Overlay（1.5 m 靶环 + 中文确认窗 + HUD）
│       ├── menu_plane.rs                        # 主菜单 LOCAL 空间 6DoF 3D 平面透视射线求交（防回弹 + 平移补偿）
│       ├── input_bind.rs                        # 键鼠与 DirectInput8 128 键外设独立录制（含常按拨片基线屏蔽）
│       ├── cockpit_snap.rs                      # 3D 座舱开关投影与角度迟滞吸附
│       ├── dcs_scanner.rs                       # 本机 DCS 全模拟机模扫描器（Steam/官网/OpenBeta + EDM v10/Lua 提取）
│       ├── gaze_filter.rs                       # 四级稳像管线与座舱/菜单双五点直校求解器
│       ├── config.rs                            # 与 Python 共用的 config.json 读写与快捷键/菜单配置
│       └── win32.rs                             # Win32 单实例互斥锁、高 DPI 光标注入、热键与 Hook 安装/卸载
├── dcs_hook/
│   ├── pico-dcs-gaze-cockpit.lua                # 独立 DCS GameGUI Hook（1 帧对齐机位/相机 UDP 29778）
│   ├── install_hook.ps1                         # 一键安装到 Saved Games\DCS\Scripts\Hooks
│   └── uninstall_hook.ps1                       # 一键安全卸载
├── openxr_layer/
│   ├── layer.cpp                                # 极薄 C++ OpenXR API Layer（仅对 DCS.exe 激活，零厂商 SDK）
│   ├── XR_APILAYER_PICO_dcs_gaze.json           # OpenXR 隐式 API Layer 清单
│   ├── build.bat                                # 自动查找 MSVC 编译 64 位 DLL
│   ├── install_layer.ps1                        # 注册到 HKCU（免管理员）
│   └── uninstall_layer.ps1                      # 一键卸载注册表项
├── pico_dcs_gaze/
│   ├── app.py                                   # Python 主循环、热键、智能鼠标让权与五点校准状态机
│   ├── cockpit_snap.py                          # Python 版 3D 座舱开关投影与迟滞吸附
│   ├── config.py                                # 配置模型与读写
│   ├── dcs_cursor.py                            # 高 DPI / 多屏 Win32 光标注入与 DCS 窗口定位
│   ├── gaze_filter.py                           # 眨眼前向回溯 + One-Euro + 凝视磁吸稳像
│   ├── layer_udp.py                             # 76B "PXEY" 3D 眼追数据包解码器
│   ├── pico_openxr.py                           # 独立无头 OpenXR 读取器（调试/参考用）
│   └── pico_udp.py                              # 旧版 UDP 29765 BlendShape 解码器（参考用）
├── run.py                                       # Python 命令行入口
├── test_pipeline.py                             # 单元测试（python -m unittest test_pipeline.py -v）
├── config.example.json                          # 示例配置文件
└── LICENSE                                      # MIT License
```

## License

[MIT](LICENSE)
