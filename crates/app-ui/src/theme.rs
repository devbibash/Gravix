use egui::{Color32, CornerRadius, Margin, Stroke, Visuals};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    Dark,
    HighContrast,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutDir {
    Ltr,
    Rtl,
}

/// Primary Gravix indigo-violet accent.
pub const ACCENT_PRIMARY: Color32 = Color32::from_rgb(91, 76, 230); // #5B4CE6
pub const ACCENT_DARK: Color32 = Color32::from_rgb(124, 111, 247); // #7C6FF7
pub const ACCENT_HC: Color32 = Color32::from_rgb(250, 204, 21);

pub const LIGHT_CANVAS: Color32 = Color32::from_rgb(246, 247, 251); // #F6F7FB
pub const LIGHT_SURFACE: Color32 = Color32::WHITE;
pub const LIGHT_BORDER: Color32 = Color32::from_rgb(229, 231, 235); // #E5E7EB
pub const LIGHT_PILL_BG: Color32 = Color32::from_rgb(238, 236, 252); // #EEECFC
pub const LIGHT_ROW_SEL: Color32 = Color32::from_rgb(244, 243, 254); // #F4F3FE
pub const LIGHT_TEXT: Color32 = Color32::from_rgb(17, 24, 39); // #111827
pub const LIGHT_MUTED: Color32 = Color32::from_rgb(107, 114, 128); // #6B7280

pub const WARN_BG: Color32 = Color32::from_rgb(254, 243, 199); // #FEF3C7
pub const WARN_TEXT: Color32 = Color32::from_rgb(146, 64, 14); // #92400E

/// Distinct color palette for network cards & segmented chunk pills.
pub const ADAPTER_PALETTE: &[Color32] = &[
    Color32::from_rgb(15, 157, 138), // Teal
    Color32::from_rgb(200, 138, 30), // Warm Amber
    Color32::from_rgb(220, 76, 76),  // Coral Red
    Color32::from_rgb(59, 130, 246), // Sky Blue
    Color32::from_rgb(124, 58, 237), // Violet
    Color32::from_rgb(16, 185, 129), // Emerald
];

pub fn palette_color(index: usize) -> Color32 {
    ADAPTER_PALETTE[index % ADAPTER_PALETTE.len()]
}

pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    let mut visuals = match mode {
        ThemeMode::Light => {
            let mut v = Visuals::light();
            v.panel_fill = LIGHT_CANVAS;
            v.window_fill = LIGHT_SURFACE;
            v.faint_bg_color = Color32::from_rgb(241, 243, 249);
            v.extreme_bg_color = LIGHT_SURFACE;
            v.override_text_color = Some(LIGHT_TEXT);
            v.selection.bg_fill = LIGHT_PILL_BG;
            v.selection.stroke = Stroke::new(1.0_f32, ACCENT_PRIMARY);
            v.widgets.noninteractive.bg_fill = LIGHT_SURFACE;
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, LIGHT_BORDER);
            v.widgets.inactive.bg_fill = LIGHT_SURFACE;
            v.widgets.inactive.weak_bg_fill = LIGHT_SURFACE;
            v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, LIGHT_BORDER);
            v.widgets.inactive.corner_radius = CornerRadius::same(8);
            v.widgets.hovered.bg_fill = Color32::from_rgb(243, 244, 246);
            v.widgets.hovered.weak_bg_fill = Color32::from_rgb(243, 244, 246);
            v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_PRIMARY);
            v.widgets.hovered.corner_radius = CornerRadius::same(8);
            v.widgets.active.bg_fill = LIGHT_PILL_BG;
            v.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_PRIMARY);
            v.widgets.active.corner_radius = CornerRadius::same(8);
            v
        }
        ThemeMode::Dark => {
            let mut v = Visuals::dark();
            v.panel_fill = Color32::from_rgb(15, 18, 28);
            v.window_fill = Color32::from_rgb(22, 26, 39);
            v.faint_bg_color = Color32::from_rgb(31, 37, 54);
            v.selection.bg_fill = ACCENT_DARK.linear_multiply(0.24);
            v.selection.stroke = Stroke::new(1.0_f32, ACCENT_DARK);
            v.widgets.noninteractive.bg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(45, 53, 74));
            v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(56, 66, 92));
            v.widgets.inactive.corner_radius = CornerRadius::same(8);
            v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_DARK);
            v.widgets.hovered.corner_radius = CornerRadius::same(8);
            v.widgets.active.corner_radius = CornerRadius::same(8);
            v
        }
        ThemeMode::HighContrast => {
            let mut v = Visuals::dark();
            v.panel_fill = Color32::BLACK;
            v.window_fill = Color32::BLACK;
            v.faint_bg_color = Color32::from_rgb(20, 20, 20);
            v.override_text_color = Some(Color32::WHITE);
            v.selection.bg_fill = Color32::from_rgb(0, 70, 140);
            v.selection.stroke = Stroke::new(2.0_f32, ACCENT_HC);
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
            v.widgets.inactive.bg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
            v.widgets.inactive.corner_radius = CornerRadius::same(8);
            v.widgets.hovered.bg_stroke = Stroke::new(2.0_f32, ACCENT_HC);
            v.widgets.active.bg_stroke = Stroke::new(2.0_f32, ACCENT_HC);
            v
        }
    };

    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.spacing.window_margin = Margin::same(14);
    ctx.set_style(style);
}
