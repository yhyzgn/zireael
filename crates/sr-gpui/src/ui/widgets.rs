use gpui::{
    AnyElement, App, ClickEvent, ElementId, FontWeight, Hsla, IntoElement, Rgba, SharedString,
    Window, div, prelude::*, px,
};
use liora_core::{Config, ThemeMode, apply_theme_mode};
use liora_icons::Icon;
use liora_icons_lucide::IconName;
use liora_theme::{ColorFamily, Theme};

fn rgb_hsla(r: u8, g: u8, b: u8) -> Hsla {
    Rgba {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
    .into()
}

fn family_for_mode(
    dark: bool,
    base: Hsla,
    hover: Hsla,
    active: Hsla,
    suppl: Hsla,
) -> ColorFamily {
    if dark {
        ColorFamily {
            base,
            hover,
            active,
            suppl,
            light_9: base.opacity(0.18),
            light_8: base.opacity(0.26),
            light_7: base.opacity(0.34),
        }
    } else {
        ColorFamily {
            base,
            hover,
            active,
            suppl,
            light_9: base.blend(gpui::white().opacity(0.89)),
            light_8: base.blend(gpui::white().opacity(0.80)),
            light_7: base.blend(gpui::white().opacity(0.70)),
        }
    }
}

/// Applies Liora's Light/Dark/System theme and overrides semantic families with WCAG-AA
/// white-foreground tokens (`luminance < 0.179`, contrast >= 4.8:1 with white text/icons).
pub fn apply_starrift_theme(window: &mut Window, cx: &mut App, mode: ThemeMode) {
    apply_theme_mode(window, cx, mode);
    let dark = cx.global::<Config>().theme.name == "dark";
    let theme = &mut cx.global_mut::<Config>().theme;

    // Primary: StarRift Royal Blue (#2563EB, L=0.153 -> 5.17:1 white)
    theme.primary = family_for_mode(
        dark,
        rgb_hsla(37, 99, 235),
        rgb_hsla(29, 78, 216),
        rgb_hsla(30, 64, 175),
        rgb_hsla(59, 130, 246),
    );
    // Success: Rich Emerald Green (#15803D, L=0.159 -> 5.02:1 white)
    theme.success = family_for_mode(
        dark,
        rgb_hsla(21, 128, 61),
        rgb_hsla(22, 101, 52),
        rgb_hsla(20, 83, 45),
        rgb_hsla(22, 163, 74),
    );
    // Danger: Crisp Crimson Red (#DC2626, L=0.167 -> 4.83:1 white)
    theme.danger = family_for_mode(
        dark,
        rgb_hsla(220, 38, 38),
        rgb_hsla(185, 28, 28),
        rgb_hsla(153, 27, 27),
        rgb_hsla(239, 68, 68),
    );
    // Warning: Deep Amber (#B45309, L=0.159 -> 5.02:1 white)
    theme.warning = family_for_mode(
        dark,
        rgb_hsla(180, 83, 9),
        rgb_hsla(146, 64, 14),
        rgb_hsla(120, 53, 15),
        rgb_hsla(217, 119, 6),
    );
    // Info: Deep Sky Blue (#0369A1, L=0.127 -> 5.93:1 white)
    theme.info = family_for_mode(
        dark,
        rgb_hsla(3, 105, 161),
        rgb_hsla(7, 89, 133),
        rgb_hsla(12, 74, 110),
        rgb_hsla(2, 132, 199),
    );

    if dark {
        theme.neutral.body = rgb_hsla(11, 15, 25);
        theme.neutral.card = rgb_hsla(18, 24, 38);
        theme.neutral.modal = rgb_hsla(20, 27, 42);
        theme.neutral.popover = rgb_hsla(22, 30, 46);
        theme.neutral.hover = rgb_hsla(28, 38, 56);
        theme.neutral.pressed = rgb_hsla(36, 48, 70);
        theme.neutral.border = rgb_hsla(38, 50, 72);
        theme.neutral.divider = rgb_hsla(34, 45, 65);
        theme.neutral.text_1 = rgb_hsla(241, 245, 249);
        theme.neutral.text_2 = rgb_hsla(203, 213, 225);
        theme.neutral.text_3 = rgb_hsla(148, 163, 184);
    } else {
        theme.neutral.body = rgb_hsla(246, 248, 252);
        theme.neutral.card = rgb_hsla(255, 255, 255);
        theme.neutral.hover = rgb_hsla(241, 245, 249);
        theme.neutral.pressed = rgb_hsla(226, 232, 240);
        theme.neutral.border = rgb_hsla(226, 232, 240);
        theme.neutral.divider = rgb_hsla(226, 232, 240);
        theme.neutral.text_1 = rgb_hsla(15, 23, 42);
        theme.neutral.text_2 = rgb_hsla(51, 65, 85);
        theme.neutral.text_3 = rgb_hsla(100, 116, 139);
    }

    cx.refresh_windows();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BtnKind {
    Primary,
    PrimarySoft,
    Secondary,
    Ghost,
    SuccessSoft,
    Danger,
    DangerSoft,
    WarningSoft,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BtnSize {
    /// 30px height — uniform for all row actions, toolbar buttons, and inline controls.
    Compact,
    /// 36px height — uniform for primary card CTAs (e.g. 开启允许连接 / 远程控制 / 保存配置).
    Regular,
}

fn btn_palette(theme: &Theme, kind: BtnKind) -> (Hsla, Hsla, Hsla, Hsla) {
    match kind {
        BtnKind::Primary => (
            theme.primary.base,
            theme.primary.hover,
            gpui::white(),
            theme.primary.base,
        ),
        BtnKind::PrimarySoft => (
            theme.primary.light_9,
            theme.primary.light_8,
            theme.primary.base,
            theme.primary.base.opacity(0.32),
        ),
        BtnKind::Secondary => (
            theme.neutral.card,
            theme.neutral.hover,
            theme.neutral.text_1,
            theme.neutral.border,
        ),
        BtnKind::Ghost => (
            gpui::transparent_black(),
            theme.neutral.hover,
            theme.neutral.text_2,
            gpui::transparent_black(),
        ),
        BtnKind::SuccessSoft => (
            theme.success.light_9,
            theme.success.light_8,
            theme.success.base,
            theme.success.base.opacity(0.32),
        ),
        BtnKind::Danger => (
            theme.danger.base,
            theme.danger.hover,
            gpui::white(),
            theme.danger.base,
        ),
        BtnKind::DangerSoft => (
            theme.danger.light_9,
            theme.danger.light_8,
            theme.danger.base,
            theme.danger.base.opacity(0.28),
        ),
        BtnKind::WarningSoft => (
            theme.warning.light_9,
            theme.warning.light_8,
            theme.warning.base,
            theme.warning.base.opacity(0.28),
        ),
    }
}

/// Precision-aligned StarRift button with strictly uniform height, radius, border, and contrast.
pub fn sr_button(
    id: impl Into<ElementId>,
    theme: &Theme,
    kind: BtnKind,
    size: BtnSize,
    icon: Option<IconName>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let (bg, hover_bg, fg, border_color) = btn_palette(theme, kind);

    let (height_px, px_pad, icon_sz, font_sz, radius_px) = match size {
        BtnSize::Compact => (30.0, 11.0, 13.5, 12.0, 7.0),
        BtnSize::Regular => (36.0, 15.0, 15.0, 13.0, 8.0),
    };

    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .gap(px(6.0))
        .h(px(height_px))
        .px(px(px_pad))
        .rounded(px(radius_px))
        .bg(bg)
        .border_1()
        .border_color(border_color)
        .hover(move |s| s.bg(hover_bg))
        .cursor_pointer()
        .on_click(on_click)
        .when_some(icon, |row, ic| {
            row.child(Icon::new(ic).size_units(icon_sz).color(fg))
        })
        .child(
            div()
                .text_size(px(font_sz))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child(label.into()),
        )
}

/// Square icon-only StarRift button matching `sr_button` height and radius exactly.
pub fn sr_icon_button(
    id: impl Into<ElementId>,
    theme: &Theme,
    kind: BtnKind,
    size: BtnSize,
    icon: IconName,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let (bg, hover_bg, fg, border_color) = btn_palette(theme, kind);
    let (dim_px, icon_sz, radius_px) = match size {
        BtnSize::Compact => (30.0, 14.5, 7.0),
        BtnSize::Regular => (36.0, 16.0, 8.0),
    };

    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .w(px(dim_px))
        .h(px(dim_px))
        .rounded(px(radius_px))
        .bg(bg)
        .border_1()
        .border_color(border_color)
        .hover(move |s| s.bg(hover_bg))
        .cursor_pointer()
        .on_click(on_click)
        .child(Icon::new(icon).size_units(icon_sz).color(fg))
}

/// Crisp colored presence dot (online / offline / direct / paused).
pub fn status_dot(color: Hsla, size_px: f32) -> impl IntoElement {
    div()
        .w(px(size_px))
        .h(px(size_px))
        .rounded_full()
        .flex_none()
        .bg(color)
}

/// Uniform 22px pill badge with colored dot + readable label.
pub fn status_pill(
    label: impl Into<SharedString>,
    dot_color: Hsla,
    bg_color: Hsla,
    text_color: Hsla,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .flex_none()
        .h(px(22.0))
        .gap(px(6.0))
        .px(px(9.0))
        .rounded_full()
        .bg(bg_color)
        .child(status_dot(dot_color, 6.5))
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(text_color)
                .child(label.into()),
        )
}

/// Uniform 22px metadata pill (matches `status_pill` height & radius exactly!).
pub fn meta_pill(
    label: impl Into<SharedString>,
    bg_color: Hsla,
    text_color: Hsla,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .flex_none()
        .h(px(22.0))
        .px(px(9.0))
        .rounded_full()
        .bg(bg_color)
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(text_color)
                .child(label.into()),
        )
}

/// Uniform 32px segmented tab control matching compact 30px toolbar buttons cleanly.
pub fn segmented_bar<T, F>(
    id_prefix: &'static str,
    theme: &Theme,
    items: Vec<(T, SharedString)>,
    active: T,
    on_select: F,
) -> impl IntoElement
where
    T: Copy + PartialEq + 'static,
    F: Fn(T, &mut Window, &mut App) + Clone + 'static,
{
    let track_bg = theme.neutral.hover;
    let active_bg = theme.neutral.card;
    let active_fg = theme.neutral.text_1;
    let inactive_fg = theme.neutral.text_3;
    let border = theme.neutral.border;

    let mut row = div()
        .flex()
        .items_center()
        .flex_none()
        .h(px(32.0))
        .p(px(3.0))
        .gap(px(2.0))
        .rounded(px(8.0))
        .bg(track_bg)
        .border_1()
        .border_color(border.opacity(0.75));

    for (idx, (val, label)) in items.into_iter().enumerate() {
        let is_active = val == active;
        let cb = on_select.clone();
        row = row.child(
            div()
                .id((id_prefix, idx))
                .flex()
                .items_center()
                .justify_center()
                .h_full()
                .px(px(12.0))
                .rounded(px(6.0))
                .bg(if is_active {
                    active_bg
                } else {
                    gpui::transparent_black()
                })
                .when(is_active, |el| el.shadow_xs())
                .cursor_pointer()
                .on_click(move |_ev, window, cx| cb(val, window, cx))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(if is_active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_active { active_fg } else { inactive_fg })
                        .child(label),
                ),
        );
    }

    row
}

/// Elevated StarRift Bento card with crisp 1px border, subtle shadow, and generous padding.
pub fn bento_card(theme: &Theme) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .rounded(px(12.0))
        .bg(theme.neutral.card)
        .border_1()
        .border_color(theme.neutral.border)
        .shadow_xs()
        .p(px(20.0))
}

/// Recessed inset surface (used for Device ID, Temp Password, subtle info strips).
pub fn inset_panel(theme: &Theme) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .rounded(px(10.0))
        .bg(theme.neutral.hover)
        .border_1()
        .border_color(theme.neutral.border.opacity(0.65))
        .px(px(16.0))
        .py(px(14.0))
}

/// Integrated canvas page header (replaces the removed global top title bar).
pub fn page_header(
    theme: &Theme,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    trailing: Option<AnyElement>,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .w_full()
        .pb(px(2.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.neutral.text_1)
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.neutral.text_3)
                        .child(subtitle.into()),
                ),
        )
        .when_some(trailing, |row, el| row.child(el))
}

/// Full-width modern sidebar nav row with active accent bar, icon, label, and optional count badge.
pub fn sidebar_nav_row(
    id: (&'static str, u32),
    theme: &Theme,
    icon: IconName,
    label: impl Into<SharedString>,
    badge: Option<usize>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let fg = if active {
        theme.primary.base
    } else {
        theme.neutral.text_2
    };
    let bg = if active {
        theme.primary.light_9
    } else {
        gpui::transparent_black()
    };
    let hover_bg = if active {
        theme.primary.light_8
    } else {
        theme.neutral.hover
    };

    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .w_full()
        .h(px(36.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .bg(bg)
        .hover(move |s| s.bg(hover_bg))
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(3.0))
                        .h(px(16.0))
                        .rounded_full()
                        .bg(if active {
                            theme.primary.base
                        } else {
                            gpui::transparent_black()
                        }),
                )
                .child(Icon::new(icon).size_units(15.5).color(fg))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if active {
                            theme.neutral.text_1
                        } else {
                            theme.neutral.text_2
                        })
                        .child(label.into()),
                ),
        )
        .when_some(badge, |row, count| {
            row.child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(18.0))
                    .min_w(px(18.0))
                    .px(px(6.0))
                    .rounded_full()
                    .bg(if active {
                        theme.primary.base
                    } else {
                        theme.neutral.hover
                    })
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if active {
                        gpui::white()
                    } else {
                        theme.neutral.text_3
                    })
                    .child(count.to_string()),
            )
        })
}

/// Clean icon badge (rounded tinted square with centered Lucide icon).
pub fn icon_badge(icon: IconName, bg: Hsla, fg: Hsla, size_px: f32) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .w(px(size_px))
        .h(px(size_px))
        .rounded(px(8.0))
        .bg(bg)
        .child(Icon::new(icon).size_units(size_px * 0.5).color(fg))
}

/// Clean horizontal setting row inside a Bento settings card.
pub fn setting_row(
    theme: &Theme,
    icon: IconName,
    title: impl Into<SharedString>,
    desc: impl Into<SharedString>,
    control: impl IntoElement,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .w_full()
        .py(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .flex_1()
                .min_w_0()
                .child(icon_badge(
                    icon,
                    theme.neutral.hover,
                    theme.neutral.text_2,
                    32.0,
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.neutral.text_1)
                                .child(title.into()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.neutral.text_3)
                                .child(desc.into()),
                        ),
                ),
        )
        .child(div().flex_none().child(control))
}
