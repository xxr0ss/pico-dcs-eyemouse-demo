# PICO DCS EyeMouse Demo (`pico-dcs-eyemouse-demo`)

将 **PICO Space Pro** 的原生 3D OpenXR 眼动追踪映射为 **DCS World VR** 座舱鼠标光标的开源技术验证 Demo（配合 HOTAS 摇杆键进行左/右键与滚轮操作，实现“看哪点哪”）。

> **说明**：本项目定位为**技术验证与经验分享 Demo**，无高频维护迭代计划。代码结构清晰且无第三方依赖，欢迎直接 Fork、魔改或参考其中的 OpenXR API Layer 实现。

*(English summary: A lightweight, zero-dependency OpenXR API Layer + Python stabilizer demo that maps native 3D eye-gaze rays from PICO Space Pro via `PicoStreaming-OpenXR` onto the DCS World VR cockpit mouse cursor.)*

---

## 核心特性

* **真 3D 原生眼追（零漂移）**：通过极薄的 C++ OpenXR API Layer 在 `DCS.exe` 同一 OpenXR 焦点会话内读取 `XR_FB_eye_tracking_social`（并支持 `XR_VARJO_quad_views` 眼追中心兜底）以及当帧精确 FOV，以 90 Hz 通过本地 UDP（`127.0.0.1:29777`）转发给 Python 端。
* **解耦架构、零侵入**：C++ Layer 仅对 `DCS.exe` 生效（其他 VR 应用零开销透明直通），且无需重编译或重启 DCS 即可实时调整稳像与鼠标参数；可与 DCS 原生眼追 Quad-Views（动态注视点渲染）完美共存。
* **四级座舱稳像管线**：
  1. **眨眼前 45ms 回溯冻结**：防止眨眼瞬间眼睑遮挡导致光标下跳；
  2. **一欧元自适应低通滤波（One-Euro Filter）**：扫视跟手、凝视稳定；
  3. **凝视磁吸死区迟滞**：盯住密集小开关时彻底消除微抖；
  4. **智能物理鼠标让权与扫视接管**：挪动/点击物理鼠标时自动让权不拔河，停手后等视线转向新面板再自然接管。
* **座舱内 10 秒五点自动校准**：直接复用 DCS 自己的 VR `+` 准星作为标靶，全程语音提示音引导，无需摘头显。
* **纯标准库**：Python 端零外部 `pip` 依赖，C++ Layer 仅依赖系统 `ws2_32.lib`。

---

## 整体架构

```text
PICO Space Pro (PICO OS 6)
  │  PICO Connect (Native OpenXR Runtime: PicoStreaming-OpenXR)
  ▼
DCS.exe (OpenXR Focused Session + Native Quad-Views)
  │  Hooked by: XR_APILAYER_PICO_dcs_eye_mouse.dll (~300 lines C++)
  │  Reads: XR_FB_eye_tracking_social (3D Gaze) + xrLocateViews (Exact FOV)
  │  Sends: 76-byte UDP packet ("PXEY") -> 127.0.0.1:29777 @ 90 Hz
  ▼
Python Stabilizer & Cursor Driver (run.py)
  ├─ 3D Tangent-Plane Projection + 5-Point Sweet-Spot Calibration
  ├─ Pre-Blink Lookback Freeze + One-Euro Filter + Magnetic Fixation Lock
  ├─ Continuous Physical Mouse Yield & Saccade Reclaim
  └─ High-DPI / Multi-Monitor SendInput -> DCS Client Window
```

---

## 快速开始

### 1. 环境准备
* **系统**：Windows 10 / 11 x64
* **Python**：Python 3.10+（仅使用标准库，无需 `pip install`）
* **编译工具**（仅首次编译 DLL 需要）：Visual Studio 2019/2022（勾选“使用 C++ 的桌面开发”或 Build Tools）
* **串流软件**：PICO Connect（支持 PICO Space Pro 原生 OpenXR 运行时的版本）

### 2. 切换 PICO Connect 为原生 OpenXR 运行时
1. 头显端系统设置中开启 **眼动追踪** 并完成系统眼动校准。
2. 在 PC 端 **PICO Connect → 设置 → 实验室（Lab）** 中，将 **OpenXR 运行时** 切换为 **PICO 原生 OpenXR 运行时**（而非 SteamVR）。
   > 切换后玩 DCS 无需再启动 SteamVR，并且会自动解锁原生 3D 眼追与 `XR_VARJO_quad_views` 眼追注视点渲染。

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

### 5. 启动与座舱内校准
1. 启动 **DCS World VR** 并**进入任意飞机的座舱**（先按 `Num5` 将坐姿高度居中）。
2. 在 PowerShell 运行：
   ```powershell
   python run.py --calibrate
   ```
3. 切回 DCS 窗口，听到提示音后依次盯住 DCS 视野中央甜点区出现的 5 个 `+` 准星（正中 → 左 → 右 → 上 → 下），约 10 秒完成自动校准并保存至本地 `config.json`。之后每次启动直接运行 `python run.py` 即可。

---

## 座舱内全局热键

所有热键均采用 `Ctrl + Shift + 字母`，避开 DCS 默认 `F1–F12` 视角切换键：

| 热键 | 功能 |
| :--- | :--- |
| `Ctrl + Shift + C` | 启动 / 取消 10 秒五点自动校准（需在座舱内执行） |
| `Ctrl + Shift + R` | 快速单点中心归零（头显佩戴略有偏移时使用） |
| `Ctrl + Shift + E` | 暂停 / 恢复眼追光标 |
| `Ctrl + Shift + L` | 开关凝视磁吸死区 |
| `Ctrl + Shift + M` | 切换鼠标注入方式（`sendinput` ↔ `setcursorpos`） |
| `Ctrl + C` | 在终端退出程序 |

---

## 关键技术经验与避坑笔记

如果你打算基于本项目二次开发，或适配其他支持 OpenXR 眼追的 PCVR 头显，以下几个实测结论可以帮你省掉大量排查时间：

1. **为什么不用 SteamVR 路径或 PICO Connect 的 UDP 表情权重（端口 `29765`）？**
   * PICO Connect 走 SteamVR OpenVR 驱动时，目前不会将原生 3D 眼追透传给 SteamVR 的 `XR_EXT_eye_gaze_interaction`；而其本地 UDP `29765` 广播的是 52 维 ARKit 面部表情权重（BlendShapes），用于虚拟形象动画。表情权重存在明显的眼睑串扰、向上看饱和以及回中漂移，不适合 DCS 座舱小拨片的亚度级重复定位。
   * 切换到 PICO 原生 PC OpenXR 运行时（`PicoStreaming-OpenXR`）即可拿到真正的 3D 物理视线射线和精确 FOV。
2. **为什么必须用 OpenXR API Layer，而不是独立进程开 `XR_MND_headless` 会话？**
   * OpenXR 规范规定只有处于 `FOCUSED` 状态的单个会话才能获得眼动输入。独立进程在 DCS 未运行时可以读到眼追，但 DCS 一启动就会独占焦点会话。
   * 将 C++ OpenXR API Layer 挂载到 DCS 同会话内，并用 **`XR_FB_eye_tracking_social`**（不占用 `XrActionSet`，不会与 DCS 自身的 `xrAttachSessionActionSets` 冲突）读取 3D 视线，再通过本地 UDP 转发给外部进程，既稳定又便于快速迭代交互逻辑。
3. **`PicoStreaming-OpenXR` 中 `xrGetEyeGazesFB` 的 `+Z` 轴翻转坑**
   * 实测在 `PicoStreaming-OpenXR` 运行时下，`xrGetEyeGazesFB` 返回的视线姿态在标准 `-Z` 前向四元数旋转下指向 `+Z`（Z 轴反了 180°），而 `+X`（右）与 `+Y`（上）符号保持正确。
   * 在 [openxr_layer/layer.cpp](openxr_layer/layer.cpp) 中通过 `std::fabs(gz)` 取前向分量，可以同时兼容标准 `-Z` 和 `+Z` 两类 OpenXR 运行时。
4. **DCS VR 主菜单与座舱的光标坐标系差异**
   * DCS **主菜单（机库界面）** 的菜单面板是固定在三维世界里的，不随头部转动，因此主菜单无法作为眼追校准基准；必须进入**飞机座舱**并按 `Num5` 复位坐姿高度后再做校准。
   * DCS VR 的可视视野大约只覆盖其桌面窗口中部的 50% 左右，因此校准靶点需放在甜点区（如 `0.37~0.63`）并相应缩小磁吸死区半径，避免靶点贴边导致眼动畸变。

---

## 目录结构

```text
pico-dcs-eyemouse-demo/
├── openxr_layer/
│   ├── layer.cpp                                # 极薄 C++ OpenXR API Layer（仅对 DCS.exe 激活）
│   ├── XR_APILAYER_PICO_dcs_eye_mouse.json      # OpenXR 隐式 API Layer 清单
│   ├── build.bat                                # 自动查找 MSVC 编译 64 位 DLL
│   ├── install_layer.ps1                        # 注册到 HKCU（免管理员）
│   └── uninstall_layer.ps1                      # 一键卸载注册表项
├── pico_eye_dcs/
│   ├── app.py                                   # 主循环、热键、智能鼠标让权与五点校准状态机
│   ├── config.py                                # 配置模型与读写
│   ├── dcs_cursor.py                            # 高 DPI / 多屏 Win32 光标注入与 DCS 窗口定位
│   ├── gaze_filter.py                           # 眨眼前向回溯 + One-Euro + 凝视磁吸稳像
│   ├── layer_udp.py                             # 76B "PXEY" 3D 眼追数据包解码器
│   ├── pico_openxr.py                           # 独立无头 OpenXR 读取器（调试/参考用）
│   └── pico_udp.py                              # 旧版 UDP 29765 BlendShape 解码器（参考用）
├── run.py                                       # 命令行入口
├── test_pipeline.py                             # 单元测试（python -m unittest test_pipeline.py -v）
├── config.example.json                          # 示例配置文件
└── LICENSE                                      # MIT License
```

## License

[MIT](LICENSE)
