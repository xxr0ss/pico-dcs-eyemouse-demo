use crate::config::AppConfig;
use crate::engine::{EngineCommand, SharedState, TelemetrySnapshot};
use crate::input_bind::{BindAction, RecordSlot, RecordTarget};
use crate::win32::{install_dcs_hook, uninstall_dcs_hook};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::theme::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::component::{IconName, Sizable as _, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::Arc;
use std::time::Duration;

const APP_ICON_PNG: &[u8] = include_bytes!("../assets/app-icon.png");

pub struct PicoDcsGazeApp {
    shared: SharedState,
    snapshot: TelemetrySnapshot,
    config: AppConfig,
    active_tab: usize,
    app_icon: Arc<Image>,
}

impl PicoDcsGazeApp {
    pub fn new(shared: SharedState, cx: &mut Context<Self>) -> Self {
        let (snapshot, config) = {
            let g = shared.lock().unwrap();
            (g.snapshot.clone(), g.config.clone())
        };

        // Lightweight 10 Hz status refresh loop
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let keep_going = this
                .update(cx, |view, cx| {
                    let (snap, cfg) = {
                        let g = view.shared.lock().unwrap();
                        (g.snapshot.clone(), g.config.clone())
                    };
                    view.snapshot = snap;
                    view.config = cfg;
                    cx.notify();
                })
                .is_ok();
            if !keep_going {
                break;
            }
        })
        .detach();

        Self {
            shared,
            snapshot,
            config,
            active_tab: 0,
            app_icon: Arc::new(Image::from_bytes(ImageFormat::Png, APP_ICON_PNG.to_vec())),
        }
    }

    fn send_cmd(&self, cmd: EngineCommand) {
        if let Ok(mut g) = self.shared.lock() {
            g.send(cmd);
        }
    }

    fn update_cfg(&mut self, mutate: impl FnOnce(&mut AppConfig)) {
        let mut next = self.config.clone();
        mutate(&mut next);
        self.config = next.clone();
        self.send_cmd(EngineCommand::UpdateConfig(next));
    }

    fn status_badge(&self) -> impl IntoElement {
        let (bg, fg, label) = match self.snapshot.status.as_str() {
            "SNAP_3D" => (rgb(0x064e3b), rgb(0x34d399), "3D 开关吸附"),
            "MENU_3D" => (rgb(0x0c4a6e), rgb(0x38bdf8), "菜单 3D 平面"),
            "LOCKED" => (rgb(0x1e3a8a), rgb(0x60a5fa), "凝视锁定"),
            "RUN" => (rgb(0x065f46), rgb(0x6ee7b7), "运行中"),
            "CALIB" | "CALIB_WAIT" => (rgb(0x4c1d95), rgb(0xc4b5fd), "五点校准中"),
            "MOUSE_OWN" => (rgb(0x78350f), rgb(0xfcd34d), "物理鼠标接管"),
            "BLINK" => (rgb(0x312e81), rgb(0xa5b4fc), "眨眼冻结"),
            "BTN_HOLD" => (rgb(0x7c2d12), rgb(0xfdba74), "按键冻结"),
            "PAUSED" => (rgb(0x713f12), rgb(0xfde047), "已暂停"),
            "WAIT_DCS" => (rgb(0x27272a), rgb(0xa1a1aa), "等待 DCS 前台"),
            _ => (rgb(0x27272a), rgb(0xa1a1aa), "等待 OpenXR"),
        };

        h_flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_0p5()
            .rounded_full()
            .bg(bg)
            .text_color(fg)
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .child(div().size(px(6.0)).rounded_full().bg(fg))
            .child(label)
    }

    fn render_title_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_dark = cx.theme().mode.is_dark();

        TitleBar::new().child(
            h_flex()
                .w_full()
                .min_w_0()
                .pr_2()
                .gap_2()
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .min_w_0()
                        .overflow_hidden()
                        .items_center()
                        .gap_2()
                        .child(
                            img(self.app_icon.clone())
                                .size(px(18.0))
                                .flex_shrink_0(),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .child("PICO DCS Gaze"),
                        )
                        .child(self.status_badge()),
                )
                .child(
                    // Inside TitleBar's WindowControlArea::Drag on Windows, WM_NCLBUTTONDOWN
                    // only skips DefWindowProcW(HTCAPTION) when the GPUI event stops propagation.
                    div()
                        .flex_shrink_0()
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_mouse_up(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            Button::new("btn-theme")
                                .ghost()
                                .xsmall()
                                .icon(if is_dark {
                                    IconName::Sun
                                } else {
                                    IconName::Moon
                                })
                                .tooltip(if is_dark {
                                    "切换为浅色主题"
                                } else {
                                    "切换为深色主题"
                                })
                                .on_click(cx.listener(|view, _, _, cx| {
                                    let to_light = cx.theme().mode.is_dark();
                                    let next = if to_light {
                                        ThemeMode::Light
                                    } else {
                                        ThemeMode::Dark
                                    };
                                    Theme::change(next, None, cx);
                                    view.update_cfg(|c| {
                                        c.theme = if to_light { "light" } else { "dark" }.to_string();
                                    });
                                    cx.refresh_windows();
                                })),
                        ),
                ),
        )
    }

    fn render_tab_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let calibrating = self.snapshot.calibrating;
        let paused = self.snapshot.paused;

        h_flex()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .gap_2()
            .px_4()
            .pt_1()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                TabBar::new("main-tabs")
                    .underline()
                    .selected_index(self.active_tab)
                    .on_click(cx.listener(|view, ix: &usize, _, cx| {
                        view.active_tab = *ix;
                        cx.notify();
                    }))
                    .child(Tab::new().label("总览与快捷键"))
                    .child(Tab::new().label("3D 座舱吸附"))
                    .child(Tab::new().label("稳像与高级")),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1p5()
                    .pb_1()
                    .child(if calibrating {
                        Button::new("btn-calib-cancel")
                            .danger()
                            .xsmall()
                            .label("取消校准")
                            .on_click(cx.listener(|view, _, _, _| {
                                view.send_cmd(EngineCommand::CancelCalibrate);
                            }))
                    } else {
                        Button::new("btn-calib-start")
                            .primary()
                            .xsmall()
                            .label("5 点校准")
                            .on_click(cx.listener(|view, _, _, _| {
                                view.send_cmd(EngineCommand::StartCalibrate);
                            }))
                    })
                    .child(
                        Button::new("btn-recenter")
                            .outline()
                            .xsmall()
                            .label("归零")
                            .on_click(cx.listener(|view, _, _, _| {
                                view.send_cmd(EngineCommand::QuickRecenter);
                            })),
                    )
                    .child(
                        Button::new("btn-pause")
                            .outline()
                            .xsmall()
                            .label(if paused { "恢复" } else { "暂停" })
                            .on_click(cx.listener(|view, _, _, _| {
                                view.send_cmd(EngineCommand::TogglePause);
                            })),
                    ),
            )
    }

    // -------------------------------------------------------------------------
    // Tab 0: 总览与快捷键
    // -------------------------------------------------------------------------
    fn render_tab_overview(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_3p5()
            .child(self.render_status_strip(cx))
            .child(self.render_hotkey_bindings_card(cx))
            .child(self.render_calib_card(cx))
    }

    fn render_status_strip(&self, cx: &Context<Self>) -> impl IntoElement {
        let xr_val = if self.snapshot.hz > 1.0 {
            format!(
                "{} · {:.0} Hz ({:+.1}°, {:+.1}°)",
                self.snapshot.source_tag,
                self.snapshot.hz,
                self.snapshot.yaw_deg,
                self.snapshot.pitch_deg
            )
        } else {
            "等待 DCS OpenXR (:29777)".to_string()
        };

        let cockpit_val = if self.snapshot.calibrating {
            self.snapshot.calib_label.clone()
        } else if self.snapshot.status == "SNAP_3D" {
            format!(
                "{} · {}",
                self.snapshot.aircraft, self.snapshot.snap_control_hint
            )
        } else if !self.snapshot.aircraft.is_empty() {
            format!(
                "{} · {} ({} 开关{})",
                self.snapshot.aircraft,
                self.snapshot.snap_state,
                self.snapshot.snap_candidates,
                if self.snapshot.snap_paired { " · 帧同步" } else { "" }
            )
        } else {
            "待机 · 进座舱自动识别".to_string()
        };

        let win_val = if self.snapshot.target_size.0 > 0 {
            format!(
                "{} ({}×{})",
                self.snapshot.target_label,
                self.snapshot.target_size.0,
                self.snapshot.target_size.1
            )
        } else {
            self.snapshot.target_label.clone()
        };

        h_flex()
            .w_full()
            .gap_2p5()
            .child(self.stat_tile("OpenXR 眼追", xr_val, cx))
            .child(self.stat_tile("3D 座舱连接", cockpit_val, cx))
            .child(self.stat_tile("目标窗口", win_val, cx))
    }

    fn render_binding_row(
        &mut self,
        id_prefix: &'static str,
        slot: RecordSlot,
        kind_label: &'static str,
        binding_label: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_rec = self.snapshot.recording_slot == Some(slot);
        let rec_btn_label = match slot.target {
            RecordTarget::Keyboard => "录制键鼠",
            RecordTarget::Joystick => "录制外设",
        };

        v_flex()
            .w_full()
            .min_w_0()
            .px_3()
            .py_2()
            .gap_1()
            .rounded_lg()
            .bg(cx.theme().background)
            .border_1()
            .border_color(if is_rec {
                Hsla::from(rgb(0x38bdf8))
            } else {
                cx.theme().border
            })
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(kind_label),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .bg(cx.theme().secondary)
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(binding_label),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1p5()
                            .child(if is_rec {
                                Button::new((id_prefix, 0usize))
                                    .danger()
                                    .xsmall()
                                    .label("取消")
                                    .on_click(cx.listener(|view, _, _, _| {
                                        view.send_cmd(EngineCommand::CancelRecord);
                                    }))
                            } else {
                                Button::new((id_prefix, 1usize))
                                    .primary()
                                    .xsmall()
                                    .label(rec_btn_label)
                                    .on_click(cx.listener(move |view, _, _, _| {
                                        view.send_cmd(EngineCommand::StartRecord(slot));
                                    }))
                            })
                            .child(
                                Button::new((id_prefix, 2usize))
                                    .outline()
                                    .xsmall()
                                    .label("清除")
                                    .on_click(cx.listener(move |view, _, _, _| {
                                        view.send_cmd(EngineCommand::ClearBinding(slot));
                                    })),
                            ),
                    ),
            )
            .when(is_rec, |this| {
                this.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_xs()
                        .text_color(Hsla::from(rgb(0x38bdf8)))
                        .child(self.snapshot.recording_hint.clone()),
                )
            })
    }

    fn render_hotkey_bindings_card(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let toggle_key_label = self.config.toggle_key_binding.display_label();
        let toggle_joy_label = self.config.toggle_joy_binding.display_label();
        let calib_key_label = self.config.calib_key_binding.display_label();
        let calib_joy_label = self.config.calib_joy_binding.display_label();
        let joy_devices = if self.snapshot.joystick_names.is_empty() {
            "未检测到摇杆/油门设备".to_string()
        } else {
            self.snapshot.joystick_names.join("  ·  ")
        };

        v_flex()
            .w_full()
            .min_w_0()
            .p_3p5()
            .gap_2p5()
            .rounded_xl()
            .bg(cx.theme().secondary)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("快捷键与外设绑定"),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("键鼠与摇杆/油门独立录制、同时生效；录制外设自动屏蔽常按拨片开关。"),
                            ),
                    )
                    .child(
                        div().flex_shrink_0().child(
                            Button::new("btn-refresh-joy")
                                .ghost()
                                .xsmall()
                                .label("刷新外设")
                                .on_click(cx.listener(|view, _, _, _| {
                                    view.send_cmd(EngineCommand::RefreshJoysticks);
                                })),
                        ),
                    ),
            )
            // Group 1: Toggle ON/OFF
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("一键启用 / 暂停"),
                    )
                    .child(self.render_binding_row(
                        "bind-toggle-key",
                        RecordSlot {
                            action: BindAction::Toggle,
                            target: RecordTarget::Keyboard,
                        },
                        "键鼠",
                        toggle_key_label,
                        cx,
                    ))
                    .child(self.render_binding_row(
                        "bind-toggle-joy",
                        RecordSlot {
                            action: BindAction::Toggle,
                            target: RecordTarget::Joystick,
                        },
                        "外设",
                        toggle_joy_label,
                        cx,
                    )),
            )
            // Group 2: 5-Point Calibration
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("5 点自动校准"),
                    )
                    .child(self.render_binding_row(
                        "bind-calib-key",
                        RecordSlot {
                            action: BindAction::Calibrate,
                            target: RecordTarget::Keyboard,
                        },
                        "键鼠",
                        calib_key_label,
                        cx,
                    ))
                    .child(self.render_binding_row(
                        "bind-calib-joy",
                        RecordSlot {
                            action: BindAction::Calibrate,
                            target: RecordTarget::Joystick,
                        },
                        "外设",
                        calib_joy_label,
                        cx,
                    )),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("DirectInput 128 键已识别：{joy_devices}")),
            )
    }

    fn render_calib_card(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .min_w_0()
            .p_3p5()
            .gap_2()
            .rounded_xl()
            .bg(cx.theme().secondary)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("端到端五点直校（零手调 Offset / Scale）"),
                    )
                    .child(
                        div().flex_shrink_0().child(
                            Button::new("btn-reset-calib")
                                .ghost()
                                .xsmall()
                                .label("重置校准")
                                .on_click(cx.listener(|view, _, _, _| {
                                    view.send_cmd(EngineCommand::ResetCalibration);
                                })),
                        ),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("座舱校准：头显内自绘 1.5 m 固定景深黄色 '+' 靶环（消除座舱与天空景深跳变）。"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("菜单校准：跟随 DCS 菜单自带黄色 '+'（丈量 3D 大屏尺寸，转头时光标留原位属正常）。"),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .child(self.sub_tile(
                        "座舱零点 / 菜单零点",
                        format!(
                            "{:+.3},{:+.3}  |  {:+.3},{:+.3}",
                            self.config.zero_x,
                            self.config.zero_y,
                            self.config.menu_zero_x,
                            self.config.menu_zero_y
                        ),
                        cx,
                    ))
                    .child(self.sub_tile(
                        "座舱比例 L/R · U/D",
                        format!(
                            "{:.2}/{:.2} · {:.2}/{:.2}",
                            self.config.scale_left,
                            self.config.scale_right,
                            self.config.scale_up,
                            self.config.scale_down
                        ),
                        cx,
                    ))
                    .child(self.sub_tile(
                        "菜单 6DoF L/R · U/D",
                        format!(
                            "{:.2}/{:.2} · {:.2}/{:.2}",
                            self.config.menu_scale_left,
                            self.config.menu_scale_right,
                            self.config.menu_scale_up,
                            self.config.menu_scale_down
                        ),
                        cx,
                    )),
            )
    }

    // -------------------------------------------------------------------------
    // Tab 1: 3D 座舱吸附
    // -------------------------------------------------------------------------
    fn render_tab_cockpit_snap(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = self.config.cockpit_snap_enabled;
        let enter_deg = self.config.cockpit_snap_enter_deg;
        let exit_deg = self.config.cockpit_snap_exit_deg;
        let hook_ok = self.snapshot.hook_installed;
        let scanning = self.snapshot.scanning_dcs;
        let scan_status = self.snapshot.scan_status.clone();
        let aircraft_list = if self.snapshot.loaded_aircraft.is_empty() {
            "尚未载入机型 JSON（点击右上角「扫描本机机模」自动提取）".to_string()
        } else {
            self.snapshot.loaded_aircraft.join("  ·  ")
        };

        v_flex()
            .w_full()
            .gap_3p5()
            .child(
                v_flex()
                    .p_4()
                    .gap_3()
                    .rounded_xl()
                    .bg(cx.theme().secondary)
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_3()
                            .items_center()
                            .justify_between()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("3D 座舱开关磁吸"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child("上一帧机位对齐消除高速 2 米偏差，命中后直接走五点直校映射"),
                                    ),
                            )
                            .child(
                                div().flex_shrink_0().child(
                                    Switch::new("sw-snap-enable")
                                        .checked(enabled)
                                        .on_change(cx.listener(|view, checked, _, _| {
                                            let v = *checked;
                                            view.update_cfg(|c| c.cockpit_snap_enabled = v);
                                        })),
                                ),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .child(self.stepper_box(
                                "enter",
                                "进入吸附半径",
                                format!("{enter_deg:.1}°"),
                                cx.listener(|view, _, _, _| {
                                    view.update_cfg(|c| {
                                        c.cockpit_snap_enter_deg =
                                            ((c.cockpit_snap_enter_deg - 0.2).max(0.8) * 10.0)
                                                .round()
                                                / 10.0;
                                    });
                                }),
                                cx.listener(|view, _, _, _| {
                                    view.update_cfg(|c| {
                                        c.cockpit_snap_enter_deg =
                                            ((c.cockpit_snap_enter_deg + 0.2).min(5.0) * 10.0)
                                                .round()
                                                / 10.0;
                                        if c.cockpit_snap_exit_deg < c.cockpit_snap_enter_deg + 0.4
                                        {
                                            c.cockpit_snap_exit_deg =
                                                ((c.cockpit_snap_enter_deg + 0.6) * 10.0).round()
                                                    / 10.0;
                                        }
                                    });
                                }),
                                cx,
                            ))
                            .child(self.stepper_box(
                                "exit",
                                "脱离迟滞半径",
                                format!("{exit_deg:.1}°"),
                                cx.listener(|view, _, _, _| {
                                    view.update_cfg(|c| {
                                        let min_exit = c.cockpit_snap_enter_deg + 0.3;
                                        c.cockpit_snap_exit_deg =
                                            ((c.cockpit_snap_exit_deg - 0.2).max(min_exit) * 10.0)
                                                .round()
                                                / 10.0;
                                    });
                                }),
                                cx.listener(|view, _, _, _| {
                                    view.update_cfg(|c| {
                                        c.cockpit_snap_exit_deg =
                                            ((c.cockpit_snap_exit_deg + 0.2).min(6.5) * 10.0)
                                                .round()
                                                / 10.0;
                                    });
                                }),
                                cx,
                            )),
                    ),
            )
            .child(
                v_flex()
                    .p_4()
                    .gap_3()
                    .rounded_xl()
                    .bg(cx.theme().secondary)
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_3()
                            .items_center()
                            .justify_between()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("DCS Lua Hook 与机型数据"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child("独立单文件 Hook，零修改既有脚本，随时可一键卸载"),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap_1p5()
                                    .child(
                                        Button::new("btn-hook-install")
                                            .outline()
                                            .xsmall()
                                            .label(if hook_ok { "重装 Hook" } else { "安装 Hook" })
                                            .on_click(cx.listener(|view, _, _, _| {
                                                let root =
                                                    view.shared.lock().unwrap().project_root.clone();
                                                let msg = match install_dcs_hook(&root) {
                                                    Ok(m) => m,
                                                    Err(e) => format!("安装失败: {e}"),
                                                };
                                                view.send_cmd(EngineCommand::RefreshHookStatus);
                                                view.send_cmd(EngineCommand::PushLog(msg));
                                            })),
                                    )
                                    .child(
                                        Button::new("btn-hook-remove")
                                            .ghost()
                                            .xsmall()
                                            .label("卸载")
                                            .on_click(cx.listener(|view, _, _, _| {
                                                let msg = match uninstall_dcs_hook() {
                                                    Ok(m) => m,
                                                    Err(e) => format!("卸载失败: {e}"),
                                                };
                                                view.send_cmd(EngineCommand::RefreshHookStatus);
                                                view.send_cmd(EngineCommand::PushLog(msg));
                                            })),
                                    )
                                    .child(
                                        Button::new("btn-scan-dcs")
                                            .primary()
                                            .xsmall()
                                            .label(if scanning { "扫描中..." } else { "扫描本机机模" })
                                            .on_click(cx.listener(|view, _, _, _| {
                                                view.send_cmd(EngineCommand::ScanDcsModules);
                                            })),
                                    )
                                    .child(
                                        Button::new("btn-reload-cat")
                                            .ghost()
                                            .xsmall()
                                            .label("刷新")
                                            .on_click(cx.listener(|view, _, _, _| {
                                                view.send_cmd(EngineCommand::ReloadCatalog);
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .p_3()
                            .gap_1p5()
                            .rounded_lg()
                            .bg(cx.theme().background)
                            .border_1()
                            .border_color(cx.theme().border)
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(if hook_ok {
                                        "Hook 状态：已安装 (Saved Games\\DCS\\Scripts\\Hooks\\pico-dcs-gaze-cockpit.lua)"
                                    } else {
                                        "Hook 状态：未安装"
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!("已载入机型：{aircraft_list}")),
                            )
                            .when(!scan_status.is_empty(), |this| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(0x38bdf8))
                                        .child(scan_status),
                                )
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("自动定位官网稳定版 / 公测版 / Steam 版与 Saved Games 社区 Mod，仅提取全模拟可点击机模（作者仅拥有少数模组，其他机型不保证全部可用，遇异常欢迎提 Issue）。"),
                            ),
                    ),
            )
    }

    // -------------------------------------------------------------------------
    // Tab 2: 稳像与高级
    // -------------------------------------------------------------------------
    fn render_tab_advanced(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let lock_on = self.config.lock_enter_radius > 0.0;
        let freeze_btn = self.config.freeze_on_mouse_buttons;
        let audio_on = self.config.audio_feedback;
        let vr_overlay_on = self.config.vr_overlay_enabled;
        let vr_calib_target_on = self.config.vr_overlay_calib_target;
        let menu_plane_on = self.config.menu_plane_enabled;
        let desktop_test = self.snapshot.desktop_test;
        let sendinput = self.config.injection_mode != "setcursorpos";
        let yield_sec = self.config.physical_mouse_yield_sec;
        let min_cutoff = self.config.one_euro_min_cutoff;
        let menu_dist = self.config.menu_distance_m;

        let mut log_list = v_flex().gap_1();
        for line in self.snapshot.logs.iter().rev().take(8) {
            log_list = log_list.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(line.clone()),
            );
        }

        v_flex()
            .w_full()
            .gap_3p5()
            .child(
                v_flex()
                    .p_4()
                    .gap_3()
                    .rounded_xl()
                    .bg(cx.theme().secondary)
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("稳像防抖 & 鼠标共存"),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .child(self.stepper_box(
                                "cutoff",
                                "One-Euro 稳像 (越低越稳)",
                                format!("{min_cutoff:.1} Hz"),
                                cx.listener(|view, _, _, _| {
                                    view.update_cfg(|c| {
                                        c.one_euro_min_cutoff =
                                            ((c.one_euro_min_cutoff - 0.1).max(0.2) * 10.0).round()
                                                / 10.0;
                                    });
                                }),
                                cx.listener(|view, _, _, _| {
                                    view.update_cfg(|c| {
                                        c.one_euro_min_cutoff =
                                            ((c.one_euro_min_cutoff + 0.1).min(3.0) * 10.0).round()
                                                / 10.0;
                                    });
                                }),
                                cx,
                            ))
                            .child(self.stepper_box(
                                "yield",
                                "实体鼠标礼让时间",
                                format!("{yield_sec:.1} s"),
                                cx.listener(|view, _, _, _| {
                                    view.update_cfg(|c| {
                                        c.physical_mouse_yield_sec =
                                            ((c.physical_mouse_yield_sec - 0.5).max(0.5) * 10.0)
                                                .round()
                                                / 10.0;
                                    });
                                }),
                                cx.listener(|view, _, _, _| {
                                    view.update_cfg(|c| {
                                        c.physical_mouse_yield_sec =
                                            ((c.physical_mouse_yield_sec + 0.5).min(8.0) * 10.0)
                                                .round()
                                                / 10.0;
                                    });
                                }),
                                cx,
                            ))
                            .child(self.stepper_box(
                                "menu-dist",
                                "菜单 6DoF 挂屏距离",
                                format!("{menu_dist:.1} m"),
                                cx.listener(|view, _, _, _| {
                                    view.update_cfg(|c| {
                                        c.menu_distance_m =
                                            ((c.menu_distance_m - 0.2).max(0.8) * 10.0).round()
                                                / 10.0;
                                    });
                                }),
                                cx.listener(|view, _, _, _| {
                                    view.update_cfg(|c| {
                                        c.menu_distance_m =
                                            ((c.menu_distance_m + 0.2).min(4.0) * 10.0).round()
                                                / 10.0;
                                    });
                                }),
                                cx,
                            )),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .child(self.toggle_row(
                                "sw-lock",
                                "凝视磁吸防抖",
                                "注视小开关时微颤锁定在原像素",
                                lock_on,
                                cx.listener(|view, checked, _, _| {
                                    let on = *checked;
                                    view.update_cfg(|c| {
                                        c.lock_enter_radius = if on { 0.006 } else { 0.0 };
                                    });
                                }),
                                cx,
                            ))
                            .child(self.toggle_row(
                                "sw-btn-freeze",
                                "按下鼠标键时冻结眼追",
                                "拧座舱旋钮或长按拖拽时不跑偏",
                                freeze_btn,
                                cx.listener(|view, checked, _, _| {
                                    let on = *checked;
                                    view.update_cfg(|c| c.freeze_on_mouse_buttons = on);
                                }),
                                cx,
                            ))
                            .child(self.toggle_row(
                                "sw-menu-plane",
                                "主菜单 6DoF 3D 平面防回弹模式",
                                "菜单内融合头显旋转与 3D 平移做射线求交，转头/探身均不偏（Num5 自动回中）",
                                menu_plane_on,
                                cx.listener(|view, checked, _, _| {
                                    let on = *checked;
                                    view.update_cfg(|c| c.menu_plane_enabled = on);
                                }),
                                cx,
                            ))
                            .child(self.toggle_row(
                                "sw-vr-overlay",
                                "VR 内悬浮 HUD 提示",
                                "通过 OpenXR 合成层在头显内显示启停/校准状态提示",
                                vr_overlay_on,
                                cx.listener(|view, checked, _, _| {
                                    let on = *checked;
                                    view.update_cfg(|c| c.vr_overlay_enabled = on);
                                }),
                                cx,
                            ))
                            .child(self.toggle_row(
                                "sw-vr-calib",
                                "固定景深 VR 校准靶点 (1.5 m)",
                                "校准时自绘固定景深黄色 '+' 靶环，避免游戏光标忽远忽近",
                                vr_calib_target_on,
                                cx.listener(|view, checked, _, _| {
                                    let on = *checked;
                                    view.update_cfg(|c| c.vr_overlay_calib_target = on);
                                }),
                                cx,
                            ))
                            .child(self.toggle_row(
                                "sw-audio",
                                "VR 提示音",
                                "启停、校准切换点时播放蜂鸣提示",
                                audio_on,
                                cx.listener(|view, checked, _, _| {
                                    let on = *checked;
                                    view.update_cfg(|c| c.audio_feedback = on);
                                }),
                                cx,
                            ))
                            .child(self.toggle_row(
                                "sw-desktop",
                                "桌面测试模式",
                                "允许非 DCS 前台时控制主显示器光标",
                                desktop_test,
                                cx.listener(|view, checked, _, _| {
                                    view.send_cmd(EngineCommand::SetDesktopTest(*checked));
                                }),
                                cx,
                            )),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .pt_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("光标注入方式"),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .child(if sendinput {
                                        Button::new("btn-inj-sendinput")
                                            .xsmall()
                                            .primary()
                                            .label("SendInput (推荐)")
                                            .on_click(cx.listener(|view, _, _, _| {
                                                view.update_cfg(|c| {
                                                    c.injection_mode = "sendinput".to_string()
                                                });
                                            }))
                                    } else {
                                        Button::new("btn-inj-sendinput")
                                            .xsmall()
                                            .outline()
                                            .label("SendInput (推荐)")
                                            .on_click(cx.listener(|view, _, _, _| {
                                                view.update_cfg(|c| {
                                                    c.injection_mode = "sendinput".to_string()
                                                });
                                            }))
                                    })
                                    .child(if !sendinput {
                                        Button::new("btn-inj-setpos")
                                            .xsmall()
                                            .primary()
                                            .label("SetCursorPos")
                                            .on_click(cx.listener(|view, _, _, _| {
                                                view.update_cfg(|c| {
                                                    c.injection_mode = "setcursorpos".to_string()
                                                });
                                            }))
                                    } else {
                                        Button::new("btn-inj-setpos")
                                            .xsmall()
                                            .outline()
                                            .label("SetCursorPos")
                                            .on_click(cx.listener(|view, _, _, _| {
                                                view.update_cfg(|c| {
                                                    c.injection_mode = "setcursorpos".to_string()
                                                });
                                            }))
                                    }),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .p_4()
                    .gap_2()
                    .rounded_xl()
                    .bg(cx.theme().secondary)
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("运行日志"),
                    )
                    .child(
                        div()
                            .p_2p5()
                            .rounded_lg()
                            .bg(cx.theme().background)
                            .border_1()
                            .border_color(cx.theme().border)
                            .child(log_list),
                    ),
            )
    }

    fn render_footer(&self, cx: &Context<Self>) -> impl IntoElement {
        let latest = self
            .snapshot
            .logs
            .last()
            .cloned()
            .unwrap_or_else(|| "就绪".to_string());

        h_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .px_4()
            .py_2()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(latest),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Ctrl+Shift+R 归零 · L 防抖 · S 3D"),
            )
    }

    fn stat_tile(&self, title: &str, value: String, cx: &Context<Self>) -> impl IntoElement {
        v_flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .px_3()
            .py_2()
            .gap_0p5()
            .rounded_lg()
            .bg(cx.theme().secondary)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(title.to_string()),
            )
            .child(
                div()
                    .truncate()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(value),
            )
    }

    fn sub_tile(&self, title: &str, value: String, cx: &Context<Self>) -> impl IntoElement {
        v_flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .px_2p5()
            .py_2()
            .gap_0p5()
            .rounded_lg()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(title.to_string()),
            )
            .child(
                div()
                    .truncate()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(value),
            )
    }

    fn toggle_row(
        &self,
        id: &'static str,
        title: &'static str,
        desc: &'static str,
        checked: bool,
        on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        h_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .items_center()
            .justify_between()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_xs().font_weight(FontWeight::MEDIUM).child(title))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(desc),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .child(Switch::new(id).checked(checked).on_change(on_change)),
            )
    }

    fn stepper_box(
        &self,
        id_prefix: &'static str,
        label: &'static str,
        value: String,
        on_dec: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_inc: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        h_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .items_center()
            .justify_between()
            .px_2p5()
            .py_2()
            .rounded_lg()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(label),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(value),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .child(
                        Button::new((id_prefix, 0usize))
                            .outline()
                            .xsmall()
                            .label("-")
                            .on_click(on_dec),
                    )
                    .child(
                        Button::new((id_prefix, 1usize))
                            .outline()
                            .xsmall()
                            .label("+")
                            .on_click(on_inc),
                    ),
            )
    }
    fn render_menu_calib_confirm_modal(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x000000b8))
            .p_4()
            .child(
                v_flex()
                    .w(px(460.0))
                    .max_w_full()
                    .p_5()
                    .gap_3()
                    .rounded_2xl()
                    .bg(cx.theme().background)
                    .border_1()
                    .border_color(rgb(0xfbbf24))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xfde047))
                            .child("菜单校准提示"),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .text_xs()
                            .text_color(cx.theme().foreground)
                            .child("• 菜单校准会直接移动游戏里的黄色 '+' 光标。")
                            .child("• 转头时光标留在原位是正常的，自然盯着看就行。")
                            .child("• 坐姿保持稳定，确认后依次看 5 个点即可完成。")
                            .child(
                                div()
                                    .pt_1()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("在头显内按 [空格 / 回车 / 校准快捷键] 确认开始，按 [Backspace / ESC] 取消（仅首次弹出）。"),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .pt_1()
                            .gap_2()
                            .justify_end()
                            .child(
                                Button::new("btn-modal-calib-cancel")
                                    .outline()
                                    .small()
                                    .label("取消")
                                    .on_click(cx.listener(|view, _, _, _| {
                                        view.send_cmd(EngineCommand::CancelCalibrate);
                                    })),
                            )
                            .child(
                                Button::new("btn-modal-calib-confirm")
                                    .primary()
                                    .small()
                                    .label("确认开始校准")
                                    .on_click(cx.listener(|view, _, _, _| {
                                        view.send_cmd(EngineCommand::ConfirmCalibrate);
                                    })),
                            ),
                    ),
            )
    }
}

impl Render for PicoDcsGazeApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content: AnyElement = match self.active_tab {
            1 => self.render_tab_cockpit_snap(cx).into_any_element(),
            2 => self.render_tab_advanced(cx).into_any_element(),
            _ => self.render_tab_overview(cx).into_any_element(),
        };

        v_flex()
            .relative()
            .size_full()
            .min_w_0()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_title_bar(cx))
            .child(self.render_tab_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .w_full()
                    .overflow_y_scrollbar()
                    .child(div().w_full().min_w_0().px_4().py_3p5().child(content)),
            )
            .child(self.render_footer(cx))
            .when(self.snapshot.calib_awaiting_confirm, |this| {
                this.child(self.render_menu_calib_confirm_modal(cx))
            })
    }
}
