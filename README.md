# PICO DCS Gaze (`pico-dcs-gaze`)

将 **PICO Space Pro**（以及兼容标准 OpenXR 眼追扩展的 PCVR 头显）的原生 3D 眼动追踪映射为 **DCS World VR** 座舱鼠标光标的开源工具，配合 HOTAS 摇杆键进行左/右键与滚轮操作，实现低延迟、零漂移的“看哪点哪”。

> **零厂商 SDK 依赖**：底层基于纯标准 **OpenXR 1.0/1.1 ABI**（`XR_FB_eye_tracking_social` + `XR_VARJO_quad_views` 兜底），不依赖任何 PICO 私有 SDK，当前在 PICO Space Pro (`PicoStreaming-OpenXR`) 上完整实测通过。

*(English summary: Native OpenXR 3D eye-tracking cockpit cursor for DCS World VR — built with a thin C++ OpenXR API Layer, 3D cockpit switch snapping, 4-stage gaze stabilization, and a GPU-accelerated Rust `gpui-kit` desktop UI with dual keyboard/HOTAS hotkeys.)*

![PICO DCS Gaze 主界面](docs/ui-main.png)

---

## 核心特性

* **真 3D 原生眼追（零漂移、零厂商 SDK）**：通过极薄的 C++ OpenXR API Layer 在 `DCS.exe` 同一 OpenXR 焦点会话内读取 `XR_FB_eye_tracking_social`（并支持 `XR_VARJO_quad_views` 眼追中心兜底）、当帧精确 FOV 以及 `LOCAL` 空间头显 6DoF 姿态，以 90 Hz 通过本地 UDP（`127.0.0.1:29777`）转发给外部控制端。
* **原生 OpenXR VR Overlay（固定景深校准靶环 + 状态 HUD）**：在 `xrEndFrame` 通过 D3D11 `XrCompositionLayerQuad` 原生叠加高清晰透明图层（Rust 端通过无锁共享内存渲染，静态零拷贝）：
  * **1.50 m 固定景深五点校准靶环**：中心采用 DCS 标志性明黄色细线 `+` 配青色定位环与顺时针采集进度弧，彻底消除借用游戏光标时在 0.5 m 座舱框与无穷远天空之间来回跳变导致的双眼聚散误差；
  * **顶部轻量 VR 状态 HUD**：启停（`GAZE ACTIVE / PAUSED`）、单点归零（`CENTER ZEROED`）、3D 吸附开关（`3D SNAP ON/OFF`）与菜单校准步骤均有清晰浮窗反馈，无需只靠提示音盲猜。
* **主菜单 6DoF 3D 平面防回弹模式（自动切换）**：结合 Lua Hook 自动识别主菜单 / 暂停菜单与座舱（含多人禁导出服防误判），在菜单内融合 `LOCAL` 空间头显 **6DoF 旋转 + 平移位置** 做严格透视射线-平面求交（不用 `atan2`），不仅转头看菜单角落时光标稳稳钉住绝不回缩，身体前后左右平移时也能按挂屏距离（默认 `2.0 m`，可在 UI 调节）自动补偿视差，并放开全幅面边缘、支持 `Num5` 自动回中与独立菜单 5 点校准（首次弹出 VR + 桌面中文确认窗，右上角静止 HUD 提示不遮挡 5 点）。
* **解耦架构、零侵入**：C++ Layer 仅对 `DCS.exe` 生效（其他 VR 应用零开销透明直通），无需重编译或重启 DCS 即可实时调节稳像与吸附参数；可与 DCS 原生眼追 Quad-Views（动态注视点渲染）完美共存。
* **现代化原生桌面 UI（`gpui-kit`）**：内置基于 [longbridge/gpui-kit](https://github.com/longbridge/gpui-kit)（Rust GPUI GPU 加速）的紧凑三标签页控制台（**总览与快捷键** / **3D 座舱吸附** / **稳像与高级**），支持自定义可拖动标题栏、明暗主题切换、Windows 单实例互斥锁（重复打开自动前置已有窗口）、一键安装/卸载 DCS Hook 与参数实时持久化。
* **键鼠 + HOTAS 外设独立双快捷键（启停 & 5 点校准，屏蔽常按拨片）**：
  * **一键启用/暂停**（键鼠默认 `Ctrl + Alt + V`）与 **5 点自动校准**（键鼠默认 `Ctrl + Shift + C`）均支持 **键鼠快捷键**（单键/组合键/鼠标中键或侧键）与 **DirectInput8 128 键摇杆/油门按键** 分别独立录制、同时生效。
  * 录制外设时采用 **150 ms 基线快照 + 上升沿检测（`false → true`）**，自动屏蔽油门/面板上持续处于闭合状态的物理拨片开关，避免录键时被常按开关刷屏干扰。
* **3D 座舱开关磁吸（消除高速飞行 1 帧滞后）**：通过独立单文件 DCS GameGUI Lua Hook（`127.0.0.1:29778`，零修改现有脚本，支持一键卸载）将**上一帧机位姿态与当前帧相机对齐**（消除高速飞行约 2 米的 1 帧错位），把座舱 3D 开关投影到头显 `VIEW` 空间，带角度迟滞自动吸附并直接复用五点直校映射，零额外手调参数。
* **四级座舱稳像管线**：
  1. **眨眼前 45 ms 回溯冻结**：防止眨眼瞬间眼睑遮挡导致光标下跳；
  2. **一欧元自适应低通滤波（One-Euro Filter）**：扫视跟手、凝视稳定；
  3. **凝视磁吸死区迟滞**：盯住密集小开关时彻底消除微抖；
  4. **智能物理鼠标让权与扫视接管**：挪动/点击物理鼠标时自动让权不拔河，停手后等视线转向新面板再自然接管。
* **座舱 / 菜单双模式五点自动校准**：座舱内自动弹出 1.50 m 固定景深 VR 靶环；主菜单内首次校准时弹出 VR + 桌面中文确认弹窗（确认一次后不再重复提示），校准中右上角静止 HUD 提示全程避开十字 5 点，端到端拟合菜单画布比例，全程无需摘头显。
* **双前端可选**：既可使用开箱即用的 Rust `gpui-kit` 原生桌面应用（`ui/`），也可直接运行零外部 `pip` 依赖的纯标准库 Python CLI（`run.py`）。

---

## 整体架构

```text
PICO Space Pro (PICO OS 6) / OpenXR Eye-Tracking Headset
  │  PICO Connect (Native OpenXR Runtime: PicoStreaming-OpenXR)
  ▼
DCS.exe (OpenXR Focused Session + Native Quad-Views)
  │  ├─ Hooked by: XR_APILAYER_PICO_dcs_gaze.dll (pure OpenXR ABI + D3D11 Quad Overlay)
  │  │    ├─ 108-byte UDP v2 ("PXEY") -> 127.0.0.1:29777 @ 90 Hz (3D Gaze + FOV + LOCAL Head Pose)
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

## 快速开始

> **免编译直接用（推荐）**：前往 [GitHub Releases](https://github.com/xxr0ss/pico-dcs-gaze/releases) 下载 `pico-dcs-gaze-v*-win64.zip` 便携包解压到固定目录（已预编译 `pico-dcs-gaze-ui.exe` 与 `XR_APILAYER_PICO_dcs_gaze.dll`，无需安装 Visual Studio / Rust / Python），只需执行一次 `openxr_layer\install_layer.ps1` 注册 Layer，然后双击运行 `pico-dcs-gaze-ui.exe` 即可。

### 1. 环境准备（仅源码编译需要）
* **系统**：Windows 10 / 11 x64
* **串流软件**：PICO Connect（支持 PICO Space Pro 原生 OpenXR 运行时的版本）
* **C++ 编译工具**（首次编译 OpenXR Layer DLL 需要）：Visual Studio 2019/2022（勾选“使用 C++ 的桌面开发”或 Build Tools）
* **运行前端二选一**：
  * **Rust 原生桌面 UI（推荐）**：Rust `stable-x86_64-pc-windows-msvc` 工具链（`rustc 1.91+`）
  * **Python 命令行**：Python 3.10+（纯标准库，无需 `pip install`）

### 2. 切换 PICO Connect 为原生 OpenXR 运行时
1. 头显端系统设置中开启 **眼动追踪** 并完成系统眼动校准。
2. 在 PC 端 **PICO Connect → 设置 → 实验室（Lab）** 中，将 **OpenXR 运行时** 切换为 **PICO 原生 OpenXR 运行时**（而非 SteamVR）。
   > 切换后玩 DCS 无需再启动 SteamVR，并自动解锁原生 3D 眼追与 `XR_VARJO_quad_views` 眼追注视点渲染。

### 3. 编译并注册 OpenXR API Layer（免管理员权限）
在项目根目录的 PowerShell 中执行：

```powershell
# 1. 编译 64 位 OpenXR API Layer DLL（自动通过 vswhere 查找 MSVC）
cmd /c "openxr_layer\build.bat"

# 2. 注册为当前用户（HKCU）隐式 OpenXR API Layer（无需管理员权限）
powershell -ExecutionPolicy Bypass -File openxr_layer\install_layer.ps1
```

> 如需卸载 Layer，随时执行：
> ```powershell
> powershell -ExecutionPolicy Bypass -File openxr_layer\uninstall_layer.ps1
> ```

### 4. 配置 DCS World VR 设置
1. **设置 → VR**：勾选 **`Use Mouse`（使用鼠标）**；建议勾选 `Quad-Views` 与 `Eye Gaze`。
2. **设置 → 系统**：勾选 **`Cursor Confined to Game Window`（将鼠标限制在游戏窗口内）**。
3. **控制 → UI Layer**：将摇杆/油门按键绑定到 **等同鼠标左键 / 右键 / 滚轮向前 / 滚轮向后**，以及 **重新居中 VR 头盔**（默认键盘 `Num5`）。

### 5. 安装 3D 座舱开关吸附 Hook（可选，推荐）
可以在 Rust 桌面 UI 的 **「3D 座舱吸附」** 标签页中一键安装/卸载，或在 PowerShell 执行：

```powershell
# 安装独立单文件 Hook 到 Saved Games\DCS\Scripts\Hooks\pico-dcs-gaze-cockpit.lua
powershell -ExecutionPolicy Bypass -File dcs_hook\install_hook.ps1

# 随时安全卸载（不影响 Tacview / SRS 等其他既有 Hook）
powershell -ExecutionPolicy Bypass -File dcs_hook\uninstall_hook.ps1
```

将 `dcs-cockpit-controls/1` 格式的机型开关 JSON 放入 `./cockpits/` 目录即可自动加载（程序同时兼容扫描 `%LOCALAPPDATA%\DcsEyes\cockpits-defaults`）。

### 6. 启动与座舱内校准

#### 方式 A：启动现代化 GPUI-Kit 原生桌面 UI（推荐）
```powershell
cd ui
cargo run --release
```
（编译产物位于 `ui\target\release\pico-dcs-gaze-ui.exe`。）
1. 在 **「总览与快捷键」** 中可为 **一键启用/暂停**（默认 `Ctrl+Alt+V`）和 **5 点自动校准**（默认 `Ctrl+Shift+C`）分别录制键鼠快捷键与摇杆/油门按键（自动屏蔽常按拨片开关）。
2. 启动 **DCS World VR** 并进入任意飞机座舱（先按 `Num5` 居中坐姿高度）。
3. 点击顶部 **「5 点校准」** 或直接在座舱内触发校准快捷键，听到提示音后依次注视 DCS 视野中央甜点区出现的 5 个 `+` 准星（正中 → 左 → 右 → 上 → 下），约 10 秒完成自动校准并自动保存至 `config.json`。

#### 方式 B：直接运行零依赖 Python 命令行
1. 启动 **DCS World VR** 并进入任意飞机座舱（先按 `Num5` 居中坐姿高度）。
2. 在 PowerShell 运行：
   ```powershell
   python run.py --calibrate
   ```
3. 切回 DCS 窗口完成 10 秒 5 点校准。之后每次启动直接运行 `python run.py` 即可。

---

## 座舱内快捷键与外设绑定

辅助功能热键统一采用 `Ctrl + Shift + 字母`，避开 DCS 默认 `F1–F12` 视角切换键：

| 快捷键 / 输入 | 功能 |
| :--- | :--- |
| **`Ctrl + Alt + V`** / **外设录制键**（UI 可自定义） | **一键启用 / 暂停眼追光标**（键鼠与 HOTAS 独立录制、同时生效） |
| **`Ctrl + Shift + C`** / **外设录制键**（UI 可自定义） | **启动 / 取消 10 秒五点自动校准**（需在座舱内执行；键鼠与 HOTAS 独立录制、同时生效） |
| `Ctrl + Shift + R` | 快速单点中心归零（头显佩戴略有偏移时使用） |
| `Ctrl + Shift + L` | 开关凝视磁吸死区 |
| `Ctrl + Shift + S` | 开关 3D 座舱开关吸附 |
| `Ctrl + Shift + M` | 切换鼠标注入方式（`sendinput` ↔ `setcursorpos`） |
| `Ctrl + Shift + E` | Python CLI (`run.py`) 下的暂停 / 恢复快捷键 |
| `Ctrl + C` | 在终端退出 Python CLI |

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
4. **DCS VR 主菜单与座舱的光标坐标系差异（及 3D 平面射线求交解法）**
   * 在**座舱**里，DCS 的 VR 光标中心 `(0.5, 0.5)` 随头部转动（`VIEW` 空间）；但在**主菜单 / 暂停菜单**里，UI 画布钉死在 3D 世界（`LOCAL` 空间）中不随头动，且比例接近 16:9 平面。
   * 如果菜单里只看眼球相对头部的偏角，转头看向右下角按钮时眼球会相对头部回正到 0°，光标反而会往菜单中心回缩；而用 `atan2 / FOV` 球面等距角映射又会在平面菜单边缘引入明显畸变。
   * [ui/src/menu_plane.rs](ui/src/menu_plane.rs) 在检测到 `MENU / PAUSED` 时，将校准后的 3D 眼追射线结合头显 `LOCAL` **6DoF 姿态与位置** 转入世界空间，再与竖直锚定的虚拟菜单平面（可调挂屏距离 `menu_distance_m`，默认 `2.0 m`）做严格透视射线-平面求交（`hit_x / D, hit_y / D`），同时放开菜单边缘范围并随 `Num5` 自动回中，做到转头、身体平移与动眼完全一致、边缘不畸变。
   * 座舱内直接借 DCS 的 `+` 校准时，光标会随座舱模型与天空在 0.5 m ↔ 无穷远之间跳变，引发双眼聚散误差；[ui/src/vr_overlay.rs](ui/src/vr_overlay.rs) 通过 OpenXR 原生 `XrCompositionLayerQuad` 自绘固定 **1.50 m** 景深的黄色 `+` 靶环彻底消除了这一问题。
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
│       ├── main.rs                              # GPUI-Kit 窗口入口（TitleBar 窗口选项与主题初始化）
│       ├── app_view.rs                          # 三标签页仪表盘 UI（总览与快捷键 / 3D座舱吸附 / 稳像与高级）
│       ├── engine.rs                            # 90 Hz 后台引擎线程（OpenXR UDP v2 + DCS 座舱 UDP + 状态机）
│       ├── vr_overlay.rs                        # 无锁共享内存 VR Quad Overlay 渲染器（1.5 m 靶环 + HUD 提示）
│       ├── menu_plane.rs                        # 主菜单 LOCAL 空间 3D 平面透视射线求交（转头防回弹）
│       ├── input_bind.rs                        # 键鼠与 DirectInput8 128 键外设独立录制（含常按拨片基线屏蔽）
│       ├── cockpit_snap.rs                      # 3D 座舱开关投影与角度迟滞吸附
│       ├── gaze_filter.rs                       # 四级稳像管线与座舱/菜单双五点直校求解器
│       ├── config.rs                            # 与 Python 共用的 config.json 读写与快捷键/菜单配置
│       └── win32.rs                             # Win32 高 DPI 光标注入、全局热键与 DCS Hook 安装/卸载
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
