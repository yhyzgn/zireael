use std::time::{Duration, Instant};

use gpui::{
    Bounds, Context, Corners, FontWeight, KeyDownEvent, KeyUpEvent, ModifiersChangedEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollDelta, ScrollEvent,
    SharedString, canvas, div, point, prelude::*, px, size,
};
use ciri_media::{HostActionKind, MediaMode};
use liora_components::Divider;
use liora_core::Config;
use liora_icons::Icon;
use liora_icons_lucide::IconName;

use crate::engine::{EngineCommand, FrameCodec};
use crate::viewport::{
    FitMode, ModifierState, canvas_cursor_frac, compute_display_rect_with_pan, diff_modifiers,
    keystroke_to_x11_keysym,
};

use super::widgets::{
    BtnKind, BtnSize, inset_panel, zr_button, sr_icon_button, segmented_bar, status_pill,
};
use super::{ZireaelApp, QualityPreset};

const BTN_LEFT: i32 = 0x110;
const BTN_RIGHT: i32 = 0x111;
const BTN_MIDDLE: i32 = 0x112;

impl ZireaelApp {
    pub(super) fn render_viewer(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        // Keep a thin interactive focus root around Liora Stage topbar + GPU video surface.
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.neutral.body)
            .when_some(self.ui_font.clone(), |el, font| el.font_family(font))
            .track_focus(&self.focus_handle)
            .on_modifiers_changed(cx.listener(
                |this, ev: &ModifiersChangedEvent, _window, _cx| {
                    if !this.input_active() {
                        return;
                    }
                    let next = ModifierState {
                        control: ev.modifiers.control,
                        shift: ev.modifiers.shift,
                        alt: ev.modifiers.alt,
                        super_key: ev.modifiers.platform,
                    };
                    let diffs = diff_modifiers(this.mod_state, next);
                    this.mod_state = next;
                    if let Some(session) = &this.session {
                        for (ks, down) in diffs {
                            session.send(EngineCommand::KeySym { keysym: ks, down });
                        }
                    }
                },
            ))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "f11" {
                    window.toggle_fullscreen();
                    return;
                }
                if this.control_center_open && ev.keystroke.key == "escape" {
                    this.set_control_center_open(false, cx);
                    return;
                }
                let right_control = matches!(
                    ev.keystroke.key.to_ascii_lowercase().as_str(),
                    "rcontrol" | "rightcontrol" | "right_control" | "right ctrl"
                );
                if right_control && this.grab_requested {
                    this.right_ctrl_release_pending = true;
                    this.release_grab_to_local(
                        "已释放键鼠到本机（再次单按右 Ctrl 可重新独占）",
                        cx,
                    );
                    return;
                }
                if !this.input_active() {
                    return;
                }
                if (ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform)
                    && ev.keystroke.key.eq_ignore_ascii_case("v")
                {
                    if let Some(session) = &this.session {
                        session.send(EngineCommand::FlushPendingClipboardOffer);
                    }
                }
                if let Some(ks) = keystroke_to_x11_keysym(
                    &ev.keystroke.key,
                    ev.keystroke.key_char.as_deref(),
                ) {
                    if let Some(session) = &this.session {
                        session.send(EngineCommand::KeySym {
                            keysym: ks,
                            down: true,
                        });
                    }
                }
            }))
            .on_key_up(cx.listener(|this, ev: &KeyUpEvent, _window, _cx| {
                let right_control = matches!(
                    ev.keystroke.key.to_ascii_lowercase().as_str(),
                    "rcontrol" | "rightcontrol" | "right_control" | "right ctrl"
                );
                if right_control && this.right_ctrl_release_pending {
                    this.right_ctrl_release_pending = false;
                    return;
                }
                if !this.input_active() {
                    return;
                }
                if let Some(ks) = keystroke_to_x11_keysym(
                    &ev.keystroke.key,
                    ev.keystroke.key_char.as_deref(),
                ) {
                    if let Some(session) = &this.session {
                        session.send(EngineCommand::KeySym {
                            keysym: ks,
                            down: false,
                        });
                    }
                }
            }))
            .child(self.render_stage_topbar(cx))
            .child(self.render_video_stage(cx))
    }

    fn render_stage_topbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let streams = self.streams.clone();
        let active_idx = self.active_stream_index;
        let current_fit = self.fit_mode;
        let cc_open = self.control_center_open;

        let telemetry_text = if let Some(frame) = &self.current_frame {
            let codec_str = self.last_codec.map_or("...", FrameCodec::label);
            let kb = (self.last_wire_bytes as f64) / 1024.0;
            let state_tag = if !self.can_input {
                " · 仅观看"
            } else if self.input_muted {
                " · 输入已暂停"
            } else if self.grab_requested {
                if self.shortcuts_inhibited {
                    " · 独占中(右Ctrl释放)"
                } else {
                    " · 等待授权独占"
                }
            } else {
                ""
            };
            format!(
                "{codec_str} · {:.0}fps · {}ms · 解码{}ms · {}×{} · {:.1}KB{state_tag}",
                self.fps,
                self.last_e2e_ms,
                self.last_decode_ms,
                frame.coded_width,
                frame.coded_height,
                kb
            )
        } else {
            self.viewer_banner.clone()
        };

        let mut left_group = div().flex().items_center().gap(px(8.0)).child(zr_button(
            "stage-back-home",
            &theme,
            BtnKind::Secondary,
            BtnSize::Compact,
            Some(IconName::ArrowLeft),
            self.peer_label.clone(),
            cx.listener(|this, _ev, window, cx| {
                this.stop_viewer(window);
                cx.notify();
            }),
        ));

        if streams.len() > 1 {
            let weak_disp = cx.entity().downgrade();
            let disp_items: Vec<(u32, SharedString)> = streams
                .iter()
                .map(|s| {
                    (
                        s.index,
                        SharedString::from(format!("屏{} · {}", s.index + 1, s.mapping_id)),
                    )
                })
                .collect();
            left_group = left_group.child(segmented_bar(
                "stage-disp",
                &theme,
                disp_items,
                active_idx,
                move |idx, _w, cx| {
                    let _ = weak_disp.update(cx, |this, cx| {
                        this.active_stream_index = idx;
                        this.pan_x_frac = 0.5;
                        this.pan_y_frac = 0.5;
                        if let Some(session) = &this.session {
                            session.send(EngineCommand::SwitchStream(idx));
                        }
                        cx.notify();
                    });
                },
            ));
        }

        let telemetry_pill = if self.viewer_disconnected {
            status_pill(
                telemetry_text,
                theme.danger.base,
                theme.danger.light_9,
                theme.danger.base,
            )
        } else if !self.can_input || self.input_muted {
            status_pill(
                telemetry_text,
                theme.warning.suppl,
                theme.warning.light_9,
                theme.warning.base,
            )
        } else {
            status_pill(
                telemetry_text,
                theme.success.suppl,
                theme.success.light_9,
                theme.success.base,
            )
        };

        let weak_fit = cx.entity().downgrade();
        let scale_bar = segmented_bar(
            "stage-scale",
            &theme,
            vec![
                (FitMode::Fit, SharedString::from("适应")),
                (FitMode::Actual, SharedString::from("1:1")),
            ],
            current_fit,
            move |mode, _w, cx| {
                let _ = weak_fit.update(cx, |this, cx| {
                    this.fit_mode = mode;
                    this.pan_x_frac = 0.5;
                    this.pan_y_frac = 0.5;
                    let msg = match mode {
                        FitMode::Fit => "缩放：适应窗口",
                        FitMode::Actual => "缩放：1:1 原始像素（移动鼠标自动漫游）",
                    };
                    this.show_stage_toast(false, msg, cx);
                });
            },
        );

        let mut right_group = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(scale_bar)
            .child(sr_icon_button(
                "stage-fs",
                &theme,
                BtnKind::Secondary,
                BtnSize::Compact,
                IconName::Maximize2,
                cx.listener(|_this, _ev, window, _cx| {
                    window.toggle_fullscreen();
                }),
            ));

        if self.can_input {
            let grabbed = self.grab_requested;
            right_group = right_group.child(zr_button(
                "stage-grab-toggle",
                &theme,
                if grabbed {
                    BtnKind::SuccessSoft
                } else {
                    BtnKind::Secondary
                },
                BtnSize::Compact,
                Some(if grabbed {
                    IconName::Lock
                } else {
                    IconName::Keyboard
                }),
                if grabbed {
                    "释放键鼠 (右Ctrl)"
                } else {
                    "独占键鼠"
                },
                cx.listener(move |this, _ev, _w, cx| {
                    if grabbed {
                        this.release_grab_to_local(
                            "已释放键鼠到本机（再次单按右 Ctrl 可重新独占）",
                            cx,
                        );
                    } else {
                        this.enable_grab(cx);
                    }
                }),
            ));
        }

        right_group = right_group.child(zr_button(
            "stage-control-center",
            &theme,
            if cc_open {
                BtnKind::PrimarySoft
            } else {
                BtnKind::Primary
            },
            BtnSize::Compact,
            Some(IconName::SlidersHorizontal),
            if cc_open { "收起" } else { "控制中心" },
            cx.listener(|this, _ev, _window, cx| {
                this.set_control_center_open(!this.control_center_open, cx);
            }),
        ));

        div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(48.0))
            .px(px(14.0))
            .gap(px(12.0))
            .bg(theme.neutral.card)
            .border_b_1()
            .border_color(theme.neutral.border)
            .child(left_group)
            .child(telemetry_pill)
            .child(right_group)
    }

    fn render_control_center_popover(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let current_preset = self.quality_preset;
        let current_mode = self.media_mode;
        let current_fit = self.fit_mode;
        let can_input = self.can_input;
        let input_muted = self.input_muted;
        let active_idx = self.active_stream_index;
        let streams = self.streams.clone();
        let toast = self.active_stage_toast().map(|(e, t)| (e, t.to_owned()));

        let status_tag = if !can_input {
            status_pill(
                "仅观看",
                theme.primary.base,
                theme.primary.light_9,
                theme.primary.base,
            )
        } else if input_muted {
            status_pill(
                "输入已暂停",
                theme.warning.suppl,
                theme.warning.light_9,
                theme.warning.base,
            )
        } else if self.grab_requested && self.shortcuts_inhibited {
            status_pill(
                "独占捕获已激活",
                theme.success.suppl,
                theme.success.light_9,
                theme.success.base,
            )
        } else if self.grab_requested {
            status_pill(
                "独占等待授权",
                theme.warning.suppl,
                theme.warning.light_9,
                theme.warning.base,
            )
        } else {
            status_pill(
                "常规操控",
                theme.primary.base,
                theme.primary.light_9,
                theme.primary.base,
            )
        };

        let grabbed = self.grab_requested;
        let confine_wanted = self.pointer_confine_wanted;
        let grab_note = if !self.grab_caps.shortcuts_inhibit_supported {
            "当前桌面环境未提供快捷键抑制协议".to_owned()
        } else if grabbed {
            let kb = if self.shortcuts_inhibited {
                "快捷键独占已激活"
            } else {
                "等待桌面授权快捷键独占"
            };
            let ptr = if confine_wanted {
                if self.pointer_confined {
                    " · 鼠标已锁定"
                } else {
                    " · 收起面板后锁定鼠标"
                }
            } else {
                ""
            };
            format!("{kb}{ptr} · 单按右 Ctrl 立即释放")
        } else {
            "开启后 Alt+Tab / Super 等全部物理组合键直传 · 单按右 Ctrl 释放".to_owned()
        };

        let metrics_summary = if let Some(f) = &self.current_frame {
            let codec = self.last_codec.map_or("...", FrameCodec::label);
            let kb = (self.last_wire_bytes as f64) / 1024.0;
            format!(
                "{codec} · {}×{} (原 {}×{}) · {:.0}fps · {}ms · 解码 {}ms · {:.1}KB",
                f.coded_width,
                f.coded_height,
                f.orig_width,
                f.orig_height,
                self.fps,
                self.last_e2e_ms,
                self.last_decode_ms,
                kb
            )
        } else {
            self.viewer_banner.clone()
        };

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.neutral.text_1)
                            .child("控制中心"),
                    )
                    .child(status_tag),
            )
            .child(zr_button(
                "cc-close",
                &theme,
                BtnKind::Ghost,
                BtnSize::Compact,
                Some(IconName::X),
                "关闭",
                cx.listener(|this, _ev, _w, cx| {
                    this.set_control_center_open(false, cx);
                }),
            ));

        let mut body = div()
            .id("cc-popover-body")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap(px(10.0))
            .w_full()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.neutral.text_3)
                    .child(metrics_summary),
            );

        if let Some((is_err, text)) = toast {
            body = body.child(stage_toast_pill(&theme, is_err, text));
        }

        // Exclusive input grab section
        if can_input {
            let mut grab_header = div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .w_full()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.neutral.text_1)
                        .child("键鼠独占与释放（右 Ctrl）"),
                );
            if self.grab_caps.pointer_constraints_supported {
                grab_header = grab_header.child(zr_button(
                    "cc-confine-toggle",
                    &theme,
                    if confine_wanted {
                        BtnKind::PrimarySoft
                    } else {
                        BtnKind::Secondary
                    },
                    BtnSize::Compact,
                    Some(IconName::MousePointer),
                    if confine_wanted {
                        "锁鼠标：开"
                    } else {
                        "锁鼠标：关"
                    },
                    cx.listener(move |this, _ev, _w, cx| {
                        this.pointer_confine_wanted = !confine_wanted;
                        this.sync_grab_hardware();
                        this.show_stage_toast(
                            false,
                            if this.pointer_confine_wanted {
                                "已开启窗口锁鼠标"
                            } else {
                                "已关闭窗口锁鼠标"
                            },
                            cx,
                        );
                    }),
                ));
            }

            let grab_action_btn = zr_button(
                "cc-grab-main",
                &theme,
                if grabbed {
                    BtnKind::SuccessSoft
                } else {
                    BtnKind::Primary
                },
                BtnSize::Regular,
                Some(if grabbed {
                    IconName::Lock
                } else {
                    IconName::Keyboard
                }),
                if grabbed {
                    "释放键鼠到本机（或单按右 Ctrl）"
                } else {
                    "开启键鼠独占（全部物理组合键直传）"
                },
                cx.listener(move |this, _ev, _w, cx| {
                    if grabbed {
                        this.release_grab_to_local("已释放键鼠到本机", cx);
                    } else {
                        this.enable_grab(cx);
                    }
                }),
            );

            body = body.child(
                inset_panel(&theme)
                    .gap(px(10.0))
                    .child(grab_header)
                    .child(div().text_xs().text_color(theme.neutral.text_3).child(grab_note))
                    .child(grab_action_btn),
            );
        }

        // Display switcher (when multi-monitor)
        if streams.len() > 1 {
            let mut disp_row = div().flex().flex_wrap().items_center().gap(px(8.0));
            for s in streams {
                let is_active = s.index == active_idx;
                let idx = s.index;
                let label = format!("屏{} {} ({}×{})", idx + 1, s.mapping_id, s.width, s.height);
                disp_row = disp_row.child(zr_button(
                    ("cc-disp", idx),
                    &theme,
                    if is_active {
                        BtnKind::PrimarySoft
                    } else {
                        BtnKind::Secondary
                    },
                    BtnSize::Compact,
                    Some(IconName::Monitor),
                    label,
                    cx.listener(move |this, _ev, _w, cx| {
                        this.active_stream_index = idx;
                        this.pan_x_frac = 0.5;
                        this.pan_y_frac = 0.5;
                        if let Some(session) = &this.session {
                            session.send(EngineCommand::SwitchStream(idx));
                        }
                        this.show_stage_toast(false, format!("已切换到屏幕 {}", idx + 1), cx);
                    }),
                ));
            }
            body = body.child(cc_section(&theme, "远端显示器", disp_row));
        }

        // Quality preset segmented bar
        let weak_q = cx.entity().downgrade();
        let q_bar = segmented_bar(
            "cc-q",
            &theme,
            vec![
                (
                    QualityPreset::Fast720,
                    SharedString::from(QualityPreset::Fast720.label()),
                ),
                (
                    QualityPreset::Balanced900,
                    SharedString::from(QualityPreset::Balanced900.label()),
                ),
                (
                    QualityPreset::Sharp1080,
                    SharedString::from(QualityPreset::Sharp1080.label()),
                ),
                (
                    QualityPreset::Exact4K,
                    SharedString::from(QualityPreset::Exact4K.label()),
                ),
            ],
            current_preset,
            move |preset, _w, cx| {
                let _ = weak_q.update(cx, |this, cx| {
                    this.apply_quality_preset(preset, cx);
                });
            },
        );

        // Mode segmented bar
        let weak_m = cx.entity().downgrade();
        let m_bar = segmented_bar(
            "cc-m",
            &theme,
            vec![
                (MediaMode::Auto, SharedString::from("智能清晰")),
                (MediaMode::Motion, SharedString::from("极速流畅")),
                (MediaMode::Exact, SharedString::from("4K 无损")),
            ],
            current_mode,
            move |mode, _w, cx| {
                let _ = weak_m.update(cx, |this, cx| {
                    this.apply_media_mode(mode, cx);
                });
            },
        );

        // Scale segmented bar + view buttons
        let weak_cc_fit = cx.entity().downgrade();
        let fit_bar = segmented_bar(
            "cc-fit",
            &theme,
            vec![
                (FitMode::Fit, SharedString::from("适应窗口")),
                (FitMode::Actual, SharedString::from("1:1 原始像素")),
            ],
            current_fit,
            move |mode, _w, cx| {
                let _ = weak_cc_fit.update(cx, |this, cx| {
                    this.fit_mode = mode;
                    this.pan_x_frac = 0.5;
                    this.pan_y_frac = 0.5;
                    let msg = match mode {
                        FitMode::Fit => "缩放：适应窗口",
                        FitMode::Actual => "缩放：1:1 原始像素（移动鼠标自动漫游）",
                    };
                    this.show_stage_toast(false, msg, cx);
                });
            },
        );

        let view_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(fit_bar)
            .child(zr_button(
                "cc-fs",
                &theme,
                BtnKind::Secondary,
                BtnSize::Compact,
                Some(IconName::Maximize2),
                "全屏",
                cx.listener(|_this, _ev, window, _cx| {
                    window.toggle_fullscreen();
                }),
            ))
            .child(zr_button(
                "cc-refresh",
                &theme,
                BtnKind::Secondary,
                BtnSize::Compact,
                Some(IconName::RefreshCw),
                "刷新整帧",
                cx.listener(|this, _ev, _w, cx| {
                    if let Some(s) = &this.session {
                        s.send(EngineCommand::RequestRefresh);
                        this.show_stage_toast(false, "已请求刷新完整画面", cx);
                    }
                }),
            ));

        // Clipboard & Input tools
        let mut tools_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(zr_button(
                "cc-clip-push",
                &theme,
                BtnKind::Secondary,
                BtnSize::Compact,
                Some(IconName::Upload),
                "推送剪贴板",
                cx.listener(|this, _ev, _w, cx| {
                    let text = cx.read_from_clipboard().and_then(|item| item.text());
                    if let Some(t) = text {
                        if let Some(s) = &this.session {
                            s.send(EngineCommand::PushClipboard(t));
                            this.show_stage_toast(false, "已推送剪贴板到远端", cx);
                        }
                    } else {
                        this.show_stage_toast(true, "本机剪贴板为空", cx);
                    }
                }),
            ))
            .child(zr_button(
                "cc-clip-pull",
                &theme,
                BtnKind::Secondary,
                BtnSize::Compact,
                Some(IconName::Download),
                "拉取剪贴板",
                cx.listener(|this, _ev, _w, cx| {
                    if let Some(s) = &this.session {
                        s.send(EngineCommand::PullClipboard);
                        this.show_stage_toast(false, "正在拉取远端剪贴板...", cx);
                    }
                }),
            ));

        if can_input {
            tools_row = tools_row
                .child(zr_button(
                    "cc-input-mute",
                    &theme,
                    if input_muted {
                        BtnKind::WarningSoft
                    } else {
                        BtnKind::Secondary
                    },
                    BtnSize::Compact,
                    None,
                    if input_muted {
                        "恢复输入"
                    } else {
                        "暂停输入"
                    },
                    cx.listener(|this, _ev, _w, cx| {
                        this.input_muted = !this.input_muted;
                        if this.input_muted {
                            this.grab_requested = false;
                            this.release_remote_input();
                        }
                        this.sync_grab_hardware();
                        this.show_stage_toast(
                            false,
                            if this.input_muted {
                                "已暂停远端键鼠输入"
                            } else {
                                "已恢复远端键鼠输入"
                            },
                            cx,
                        );
                    }),
                ))
                .child(zr_button(
                    "cc-release-keys",
                    &theme,
                    BtnKind::Secondary,
                    BtnSize::Compact,
                    None,
                    "释放卡键",
                    cx.listener(|this, _ev, _w, cx| {
                        this.release_remote_input();
                        this.show_stage_toast(false, "已重置远端修饰键与按键状态", cx);
                    }),
                ));
        }

        let privacy_on = self.remote_privacy_active;
        let host_power_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(zr_button(
                "cc-privacy-toggle",
                &theme,
                if privacy_on {
                    BtnKind::PrimarySoft
                } else {
                    BtnKind::Secondary
                },
                BtnSize::Compact,
                Some(if privacy_on {
                    IconName::Eye
                } else {
                    IconName::EyeOff
                }),
                if privacy_on {
                    "关闭隐私黑屏"
                } else {
                    "隐私黑屏"
                },
                cx.listener(move |this, _ev, _w, cx| {
                    if let Some(s) = &this.session {
                        s.send(EngineCommand::HostAction(HostActionKind::SetPrivacyMode(
                            !privacy_on,
                        )));
                        this.show_stage_toast(
                            false,
                            if !privacy_on {
                                "正在请求远端开启隐私黑屏..."
                            } else {
                                "正在请求远端关闭隐私黑屏..."
                            },
                            cx,
                        );
                    }
                }),
            ))
            .child(zr_button(
                "cc-remote-lock",
                &theme,
                BtnKind::Secondary,
                BtnSize::Compact,
                Some(IconName::Lock),
                "远程锁屏",
                cx.listener(|this, _ev, _w, cx| {
                    if let Some(s) = &this.session {
                        s.send(EngineCommand::HostAction(HostActionKind::LockScreen));
                        this.show_stage_toast(false, "已发送远程锁屏指令", cx);
                    }
                }),
            ))
            .child(zr_button(
                "cc-remote-unlock",
                &theme,
                BtnKind::Secondary,
                BtnSize::Compact,
                Some(IconName::KeyRound),
                "远程解锁",
                cx.listener(|this, _ev, _w, cx| {
                    if let Some(s) = &this.session {
                        s.send(EngineCommand::HostAction(HostActionKind::UnlockScreen));
                        this.show_stage_toast(false, "已发送远程解锁指令", cx);
                    }
                }),
            ));

        let term_active = self.term_open;
        let mut term_box = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .w_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(zr_button(
                        "cc-term-toggle",
                        &theme,
                        if term_active {
                            BtnKind::PrimarySoft
                        } else {
                            BtnKind::Secondary
                        },
                        BtnSize::Compact,
                        Some(IconName::Terminal),
                        if term_active {
                            "关闭终端"
                        } else {
                            "开启零 SSH 终端"
                        },
                        cx.listener(move |this, _ev, _w, cx| {
                            this.toggle_remote_terminal(cx);
                        }),
                    ))
                    .when(!self.term_output.is_empty(), |row| {
                        row.child(zr_button(
                            "cc-term-clear",
                            &theme,
                            BtnKind::Ghost,
                            BtnSize::Compact,
                            None,
                            "清空",
                            cx.listener(|this, _ev, _w, cx| {
                                this.term_output.clear();
                                cx.notify();
                            }),
                        ))
                    }),
            );
        if term_active {
            term_box = term_box
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .w_full()
                        .child(div().flex_1().child(self.term_cmd_input.clone()))
                        .child(zr_button(
                            "cc-term-send",
                            &theme,
                            BtnKind::Primary,
                            BtnSize::Compact,
                            None,
                            "执行",
                            cx.listener(|this, _ev, _w, cx| {
                                this.send_terminal_command(cx);
                            }),
                        )),
                )
                .child(
                    div()
                        .id("cc-term-output")
                        .w_full()
                        .max_h(px(140.0))
                        .overflow_y_scroll()
                        .p(px(8.0))
                        .rounded(px(8.0))
                        .bg(theme.neutral.body)
                        .border_1()
                        .border_color(theme.neutral.border)
                        .font_family("monospace")
                        .text_xs()
                        .text_color(theme.neutral.text_1)
                        .child(if self.term_output.is_empty() {
                            "远程 Shell 已就绪，输入命令并回车...".to_owned()
                        } else {
                            self.term_output.clone()
                        }),
                );
        }

        let mut pf_box = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .w_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .w_full()
                    .child(div().flex_1().child(self.pf_local_input.clone()))
                    .child(div().flex_1().child(self.pf_remote_input.clone()))
                    .child(zr_button(
                        "cc-pf-add",
                        &theme,
                        BtnKind::Secondary,
                        BtnSize::Compact,
                        Some(IconName::ArrowLeftRight),
                        "转发",
                        cx.listener(|this, _ev, _w, cx| {
                            this.start_port_forward_from_inputs(cx);
                        }),
                    )),
            );
        if !self.active_forwards.is_empty() {
            let mut list = div().flex().flex_wrap().gap(px(6.0));
            for &(lp, rp) in &self.active_forwards {
                list = list.child(zr_button(
                    ("cc-pf-stop", u32::from(lp)),
                    &theme,
                    BtnKind::DangerSoft,
                    BtnSize::Compact,
                    Some(IconName::X),
                    format!("127.0.0.1:{lp} → :{rp}"),
                    cx.listener(move |this, _ev, _w, cx| {
                        this.stop_port_forward_rule(lp, cx);
                    }),
                ));
            }
            pf_box = pf_box.child(list);
        }

        body = body
            .child(cc_section(&theme, "清晰度", q_bar))
            .child(cc_section(&theme, "传输模式", m_bar))
            .child(cc_section(&theme, "画面与视图", view_row))
            .child(cc_section(&theme, "远端隐私与锁屏", host_power_row))
            .child(cc_section(&theme, "零 SSH 远程终端", term_box))
            .child(cc_section(&theme, "加密端口转发 (-L)", pf_box))
            .child(Divider::new())
            .child(tools_row);

        let footer = div()
            .flex()
            .items_center()
            .justify_end()
            .w_full()
            .child(zr_button(
                "cc-disconnect",
                &theme,
                BtnKind::DangerSoft,
                BtnSize::Compact,
                Some(IconName::PowerOff),
                "断开连接",
                cx.listener(|this, _ev, window, cx| {
                    this.stop_viewer(window);
                    cx.notify();
                }),
            ));

        let card = div()
            .id("cc-popover-card")
            .w(px(408.0))
            .max_h_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(16.0))
            .rounded(px(14.0))
            .bg(theme.neutral.card)
            .border_1()
            .border_color(theme.neutral.border)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_ev, _w, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_ev, _w, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_ev, _w, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_ev, _w, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Right, |_ev, _w, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Middle, |_ev, _w, cx| cx.stop_propagation())
            .on_mouse_move(|_ev, _w, cx| cx.stop_propagation())
            .on_scroll(|_ev, _w, cx| cx.stop_propagation())
            .child(header)
            .child(Divider::new())
            .child(body)
            .child(Divider::new())
            .child(footer);

        // Bounded absolute overlay anchor: guarantees popover never overflows window height.
        div()
            .id("cc-popover-anchor")
            .absolute()
            .top(px(12.0))
            .right(px(14.0))
            .bottom(px(12.0))
            .flex()
            .flex_col()
            .items_end()
            .justify_start()
            .child(card)
    }

    fn render_video_stage(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Config>().theme.clone();
        let frame_for_paint = self.current_frame.clone();
        let fit_mode = self.fit_mode;
        let pan_frac = (self.pan_x_frac, self.pan_y_frac);
        let bounds_cell = self.canvas_bounds.clone();
        let banner = self.viewer_banner.clone();
        let disconnected = self.viewer_disconnected;
        let has_frame = self.current_frame.is_some();
        let cc_open = self.control_center_open;
        let floating_toast = if cc_open {
            None
        } else {
            self.active_stage_toast().map(|(e, t)| (e, t.to_owned()))
        };

        // Low-level GPU video surface: canvas + paint_image is required for 60fps rendering.
        let mut stage = div()
            .id("video-stage")
            .relative()
            .flex_1()
            .w_full()
            .h_full()
            .bg(gpui::rgb(0x080C12))
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
                if this.fit_mode == FitMode::Actual && !this.control_center_open {
                    let b = this.canvas_bounds.get();
                    if let Some((fx, fy)) = canvas_cursor_frac(
                        f32::from(ev.position.x),
                        f32::from(ev.position.y),
                        f32::from(b.origin.x),
                        f32::from(b.origin.y),
                        f32::from(b.size.width),
                        f32::from(b.size.height),
                    ) {
                        if (fx - this.pan_x_frac).abs() > 0.002
                            || (fy - this.pan_y_frac).abs() > 0.002
                        {
                            this.pan_x_frac = fx;
                            this.pan_y_frac = fy;
                            cx.notify();
                        }
                    }
                }
                if this.last_pointer_sent.elapsed() >= Duration::from_millis(8) {
                    this.last_pointer_sent = Instant::now();
                    this.send_pointer_from_window(ev.position);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    if this.control_center_open {
                        this.set_control_center_open(false, cx);
                        this.focus_handle.focus(window, cx);
                        return;
                    }
                    this.focus_handle.focus(window, cx);
                    this.send_pointer_from_window(ev.position);
                    if this.input_active() {
                        if let Some(s) = &this.session {
                            s.send(EngineCommand::PointerButton {
                                button: BTN_LEFT,
                                down: true,
                            });
                        }
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _window, _cx| {
                    if this.input_active() {
                        if let Some(s) = &this.session {
                            s.send(EngineCommand::PointerButton {
                                button: BTN_LEFT,
                                down: false,
                            });
                        }
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _window, _cx| {
                    this.send_pointer_from_window(ev.position);
                    if this.input_active() {
                        if let Some(s) = &this.session {
                            s.send(EngineCommand::PointerButton {
                                button: BTN_RIGHT,
                                down: true,
                            });
                        }
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, _ev: &MouseUpEvent, _window, _cx| {
                    if this.input_active() {
                        if let Some(s) = &this.session {
                            s.send(EngineCommand::PointerButton {
                                button: BTN_RIGHT,
                                down: false,
                            });
                        }
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, ev: &MouseDownEvent, _window, _cx| {
                    this.send_pointer_from_window(ev.position);
                    if this.input_active() {
                        if let Some(s) = &this.session {
                            s.send(EngineCommand::PointerButton {
                                button: BTN_MIDDLE,
                                down: true,
                            });
                        }
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _ev: &MouseUpEvent, _window, _cx| {
                    if this.input_active() {
                        if let Some(s) = &this.session {
                            s.send(EngineCommand::PointerButton {
                                button: BTN_MIDDLE,
                                down: false,
                            });
                        }
                    }
                }),
            )
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _window, _cx| {
                if !this.input_active() {
                    return;
                }
                let (dx, dy) = match ev.delta {
                    ScrollDelta::Lines(p) => (f64::from(p.x) * 15.0, f64::from(p.y) * 15.0),
                    ScrollDelta::Pixels(p) => {
                        (f64::from(f32::from(p.x)), f64::from(f32::from(p.y)))
                    }
                };
                if let Some(s) = &this.session {
                    s.send(EngineCommand::PointerAxis { dx, dy });
                }
            }));

        if has_frame {
            stage = stage.child(
                canvas(
                    move |bounds, _window, _cx| {
                        bounds_cell.set(bounds);
                    },
                    move |bounds, (), window, _cx| {
                        if let Some(frame) = &frame_for_paint {
                            let dst = compute_display_rect_with_pan(
                                f32::from(bounds.size.width),
                                f32::from(bounds.size.height),
                                frame.orig_width,
                                frame.orig_height,
                                fit_mode,
                                pan_frac.0,
                                pan_frac.1,
                            );
                            let target = Bounds::new(
                                point(bounds.origin.x + px(dst.x), bounds.origin.y + px(dst.y)),
                                size(px(dst.w), px(dst.h)),
                            );
                            let _ = window.paint_image(
                                bounds,
                                target,
                                Corners::default(),
                                frame.image.clone(),
                                0,
                                false,
                            );
                        }
                    },
                )
                .size_full(),
            );
        } else {
            let mut center_col = div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .size_full()
                .gap(px(16.0))
                .child(
                    div()
                        .text_sm()
                        .text_color(gpui::white())
                        .child(banner),
                );
            if disconnected {
                center_col = center_col.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(zr_button(
                            "stage-reconnect",
                            &theme,
                            BtnKind::Primary,
                            BtnSize::Regular,
                            Some(IconName::RefreshCw),
                            "重新连接",
                            cx.listener(|this, _ev, window, cx| {
                                if let Some(target) = this.last_target.clone() {
                                    this.start_viewer(target, window, cx);
                                }
                            }),
                        ))
                        .child(zr_button(
                            "stage-disconnect-back",
                            &theme,
                            BtnKind::Secondary,
                            BtnSize::Regular,
                            Some(IconName::ArrowLeft),
                            "返回主页",
                            cx.listener(|this, _ev, window, cx| {
                                this.stop_viewer(window);
                                cx.notify();
                            }),
                        )),
                );
            }
            stage = stage.child(center_col);
        }

        if let Some((is_err, text)) = floating_toast {
            stage = stage.child(
                div()
                    .absolute()
                    .bottom(px(18.0))
                    .left(px(18.0))
                    .child(stage_toast_pill(&theme, is_err, text)),
            );
        }

        if cc_open {
            stage = stage.child(self.render_control_center_popover(cx));
        }

        stage
    }
}

fn cc_section(
    theme: &liora_theme::Theme,
    title: &'static str,
    content: impl IntoElement,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .w_full()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.neutral.text_3)
                .child(title),
        )
        .child(content)
}

fn stage_toast_pill(
    theme: &liora_theme::Theme,
    is_err: bool,
    text: String,
) -> impl IntoElement {
    let (bg, icon) = if is_err {
        (theme.danger.base, IconName::CircleX)
    } else {
        (theme.success.base, IconName::Check)
    };
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(12.0))
        .py(px(7.0))
        .rounded(px(8.0))
        .bg(bg)
        .shadow_md()
        .child(Icon::new(icon).size_units(14.0).color(gpui::white()))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(gpui::white())
                .child(text),
        )
}
