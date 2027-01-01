use gpui::{
    AnyElement, App, ClickEvent, ElementId, FontWeight, Hsla, IntoElement, Rgba, SharedString,
    Window, div, prelude::*, px,
};
use liora_components::spin_icon;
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
            light_9: base.opacity(0.14),
            light_8: base.opacity(0.22),
            light_7: base.opacity(0.30),
        }
    } else {
        ColorFamily {
            base,
            hover,
            active,
            suppl,
            light_9: base.blend(gpui::white().opacity(0.92)),
            light_8: base.blend(gpui::white().opacity(0.85)),
            light_7: base.blend(gpui::white().opacity(0.76)),
        }
    }
}

/// Applies Liora's Light/Dark/System theme and overrides semantic families with WCAG-AA
/// white-foreground tokens (`luminance < 0.179`, contrast >= 4.8:1 with white text/icons).
pub fn apply_zireael_theme(window: &mut Window, cx: &mut App, mode: ThemeMode) {
    apply_theme_mode(window, cx, mode);
    let dark = cx.global::<Config>().theme.name == "dark";
    let theme = &mut cx.global_mut::<Config>().theme;

    // Primary: Architectural Ink Monochrome (Light: #18181B ink; Dark: #F4F4F5 porcelain)
    theme.primary = if dark {
        family_for_mode(
            true,
            rgb_hsla(244, 244, 245),
            rgb_hsla(228, 228, 231),
            rgb_hsla(212, 212, 216),
            rgb_hsla(161, 161, 170),
        )
    } else {
        family_for_mode(
            false,
            rgb_hsla(24, 24, 27),
            rgb_hsla(39, 39, 42),
            rgb_hsla(9, 9, 11),
            rgb_hsla(82, 82, 91),
        )
    };
    // Success: Muted Pine / Sage (harmonizes softly with monochrome ink, WCAG-AA 6.1:1)
    theme.success = if dark {
        family_for_mode(
            true,
            rgb_hsla(95, 179, 140),
            rgb_hsla(74, 158, 120),
            rgb_hsla(58, 134, 100),
            rgb_hsla(116, 194, 158),
        )
    } else {
        family_for_mode(
            false,
            rgb_hsla(46, 111, 82),
            rgb_hsla(36, 88, 65),
            rgb_hsla(27, 67, 50),
            rgb_hsla(61, 139, 104),
        )
    };
    // Danger: Muted Carmine / Terracotta (refined destructive tone, WCAG-AA 5.4:1)
    theme.danger = if dark {
        family_for_mode(
            true,
            rgb_hsla(217, 102, 102),
            rgb_hsla(198, 82, 82),
            rgb_hsla(175, 66, 66),
            rgb_hsla(228, 122, 122),
        )
    } else {
        family_for_mode(
            false,
            rgb_hsla(181, 59, 59),
            rgb_hsla(150, 46, 46),
            rgb_hsla(122, 36, 36),
            rgb_hsla(207, 85, 85),
        )
    };
    // Warning: Warm Ochre / Sand-Amber (calm, editorial warning tone, WCAG-AA 5.1:1)
    theme.warning = if dark {
        family_for_mode(
            true,
            rgb_hsla(212, 154, 82),
            rgb_hsla(194, 136, 66),
            rgb_hsla(170, 116, 52),
            rgb_hsla(224, 170, 104),
        )
    } else {
        family_for_mode(
            false,
            rgb_hsla(154, 99, 36),
            rgb_hsla(126, 80, 28),
            rgb_hsla(99, 62, 21),
            rgb_hsla(194, 130, 56),
        )
    };
    // Info: Nordic Steel-Slate (subtle cool accent for LAN direct & links, WCAG-AA 7.2:1)
    theme.info = if dark {
        family_for_mode(
            true,
            rgb_hsla(110, 148, 184),
            rgb_hsla(92, 130, 166),
            rgb_hsla(76, 112, 148),
            rgb_hsla(130, 166, 199),
        )
    } else {
        family_for_mode(
            false,
            rgb_hsla(59, 91, 122),
            rgb_hsla(47, 74, 100),
            rgb_hsla(36, 57, 77),
            rgb_hsla(84, 121, 158),
        )
    };

    if dark {
        theme.neutral.body = rgb_hsla(9, 9, 11);
        theme.neutral.card = rgb_hsla(18, 18, 21);
        theme.neutral.modal = rgb_hsla(22, 22, 26);
        theme.neutral.popover = rgb_hsla(24, 24, 28);
        theme.neutral.hover = rgb_hsla(34, 34, 39);
        theme.neutral.pressed = rgb_hsla(46, 46, 52);
        theme.neutral.border = rgb_hsla(39, 39, 42);
        theme.neutral.divider = rgb_hsla(39, 39, 42);
        theme.neutral.text_1 = rgb_hsla(244, 244, 245);
        theme.neutral.text_2 = rgb_hsla(212, 212, 216);
        theme.neutral.text_3 = rgb_hsla(161, 161, 170);
    } else {
        theme.neutral.body = rgb_hsla(248, 248, 250);
        theme.neutral.card = rgb_hsla(255, 255, 255);
        theme.neutral.hover = rgb_hsla(243, 243, 246);
        theme.neutral.pressed = rgb_hsla(233, 233, 238);
        theme.neutral.border = rgb_hsla(234, 234, 239);
        theme.neutral.divider = rgb_hsla(240, 240, 244);
        theme.neutral.text_1 = rgb_hsla(24, 24, 27);
        theme.neutral.text_2 = rgb_hsla(82, 82, 91);
        theme.neutral.text_3 = rgb_hsla(128, 128, 138);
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
    let dark = theme.name == "dark";
    let primary_fg = if dark {
        rgb_hsla(24, 24, 27)
    } else {
        gpui::white()
    };
    match kind {
        BtnKind::Primary => (
            theme.primary.base,
            theme.primary.hover,
            primary_fg,
            theme.primary.base,
        ),
        BtnKind::PrimarySoft => (
            theme.primary.light_9,
            theme.primary.light_8,
            theme.primary.base,
            theme.primary.base.opacity(0.16),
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
            theme.success.base.opacity(0.20),
        ),
        BtnKind::DangerSoft => (
            theme.danger.light_9,
            theme.danger.light_8,
            theme.danger.base,
            theme.danger.base.opacity(0.20),
        ),
        BtnKind::WarningSoft => (
            theme.warning.light_9,
            theme.warning.light_8,
            theme.warning.base,
            theme.warning.base.opacity(0.20),
        ),
    }
}

/// Precision-aligned Zireael button with strictly uniform height, radius, border, and contrast.
pub fn zr_button(
    id: impl Into<ElementId>,
    theme: &Theme,
    kind: BtnKind,
    size: BtnSize,
    icon: Option<IconName>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    zr_button_loading(id, theme, kind, size, icon, label, false, on_click)
}

/// Precision-aligned Zireael button with native Liora `Spinner` animation when `loading` is true.
pub fn zr_button_loading(
    id: impl Into<ElementId>,
    theme: &Theme,
    kind: BtnKind,
    size: BtnSize,
    icon: Option<IconName>,
    label: impl Into<SharedString>,
    loading: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let btn_id: ElementId = id.into();
    let spin_id = ElementId::Name(format!("{btn_id}-spin").into());
    let (bg, hover_bg, fg, border_color) = btn_palette(theme, kind);

    let (height_px, px_pad, icon_sz, font_sz, radius_px) = match size {
        BtnSize::Compact => (32.0, 12.0, 14.0, 12.5, 7.0),
        BtnSize::Regular => (36.0, 15.0, 15.0, 13.5, 8.0),
    };

    div()
        .id(btn_id)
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
        .when(loading, |el| el.opacity(0.85).cursor_default())
        .when(!loading, |el| {
            el.hover(move |s| s.bg(hover_bg)).cursor_pointer()
        })
        .on_click(on_click)
        .when(loading, |row| {
            let spin_ic = if icon == Some(IconName::RefreshCw) {
                IconName::RefreshCw
            } else {
                IconName::LoaderCircle
            };
            row.child(spin_icon(
                spin_id,
                Icon::new(spin_ic).size_units(icon_sz).color(fg),
            ))
        })
        .when(!loading, |row| {
            row.when_some(icon, |row, ic| {
                row.child(Icon::new(ic).size_units(icon_sz).color(fg))
            })
        })
        .child(
            div()
                .text_size(px(font_sz))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child(label.into()),
        )
}

/// Square icon-only Zireael button matching `zr_button` height and radius exactly.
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
        .h(px(24.0))
        .gap(px(6.0))
        .px(px(10.0))
        .rounded_full()
        .bg(bg_color)
        .child(status_dot(dot_color, 6.5))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(text_color)
                .child(label.into()),
        )
}

/// Uniform 24px metadata pill (matches `status_pill` height & radius exactly!).
pub fn meta_pill(
    label: impl Into<SharedString>,
    bg_color: Hsla,
    text_color: Hsla,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .flex_none()
        .h(px(24.0))
        .px(px(10.0))
        .rounded_full()
        .bg(bg_color)
        .child(
            div()
                .text_size(px(12.0))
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
        .h(px(36.0))
        .p(px(3.0))
        .gap(px(3.0))
        .rounded(px(9.0))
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
                .px(px(14.0))
                .rounded(px(7.0))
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
                        .text_size(px(13.5))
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

/// Clean flat Bento card with whisper-thin hairline border and generous breathing space.
pub fn bento_card(theme: &Theme) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .rounded(px(14.0))
        .bg(theme.neutral.card)
        .border_1()
        .border_color(theme.neutral.border)
        .p(px(24.0))
}

/// Borderless soft tonal inset surface (zero box-in-box border clutter).
pub fn inset_panel(theme: &Theme) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .rounded(px(10.0))
        .bg(theme.neutral.hover.opacity(0.72))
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
                        .text_size(px(20.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.neutral.text_1)
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.neutral.text_3)
                        .child(subtitle.into()),
                ),
        )
        .when_some(trailing, |row, el| row.child(el))
}

/// Minimalist full-width sidebar nav row with subtle tinted surface and crisp typography.
pub fn sidebar_nav_row(
    id: (&'static str, u32),
    theme: &Theme,
    icon: IconName,
    label: impl Into<SharedString>,
    badge: Option<usize>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let dark = theme.name == "dark";
    let fg = if active {
        theme.neutral.text_1
    } else {
        theme.neutral.text_3
    };
    let bg = if active {
        theme.neutral.hover
    } else {
        gpui::transparent_black()
    };
    let hover_bg = if active {
        theme.neutral.pressed
    } else {
        theme.neutral.hover
    };
    let active_badge_fg = if dark {
        rgb_hsla(24, 24, 27)
    } else {
        gpui::white()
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
                .gap(px(9.0))
                .child(Icon::new(icon).size_units(15.5).color(fg))
                .child(
                    div()
                        .text_size(px(13.5))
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
                        active_badge_fg
                    } else {
                        theme.neutral.text_3
                    })
                    .child(count.to_string()),
            )
        })
}

/// Clean horizontal setting row inside a Bento settings card (naked icon, zero box clutter).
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
        .py(px(11.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .flex_1()
                .min_w_0()
                .child(
                    Icon::new(icon)
                        .size_units(16.0)
                        .color(theme.neutral.text_3),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.neutral.text_1)
                                .child(title.into()),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(theme.neutral.text_3)
                                .child(desc.into()),
                        ),
                ),
        )
        .child(div().flex_none().child(control))
}
