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

/// Primary Gravix crimson accent (buttons, icons, selection).
pub const ACCENT_PRIMARY: Color32 = Color32::from_rgb(225, 29, 72); // #E11D48
pub const ACCENT_DARK: Color32 = Color32::from_rgb(251, 113, 133); // #FB7185
pub const ACCENT_HC: Color32 = Color32::from_rgb(250, 204, 21);

pub const LIGHT_CANVAS: Color32 = Color32::from_rgb(250, 250, 250); // #FAFAFA
pub const LIGHT_SURFACE: Color32 = Color32::WHITE;
pub const LIGHT_BORDER: Color32 = Color32::from_rgb(234, 234, 236); // #EAEAEC
pub const LIGHT_PILL_BG: Color32 = Color32::from_rgb(255, 228, 233); // #FFE4E9
pub const LIGHT_ROW_SEL: Color32 = Color32::from_rgb(255, 241, 243); // #FFF1F3
pub const LIGHT_TEXT: Color32 = Color32::from_rgb(24, 18, 27); // #18121B
/// Soft tint behind red icons (file-type boxes).
pub const ICON_TINT: Color32 = Color32::from_rgb(255, 236, 240); // #FFECF0
pub const LIGHT_MUTED: Color32 = Color32::from_rgb(107, 114, 128); // #6B7280
pub const SUCCESS_TEXT: Color32 = Color32::from_rgb(21, 128, 61); // #15803D
/// Chunk cells: not started yet / next in line.
pub const CHUNK_WAITING: Color32 = Color32::from_rgb(229, 231, 235); // #E5E7EB
pub const CHUNK_QUEUED_BORDER: Color32 = Color32::from_rgb(251, 207, 216); // #FBCFD8

pub const WARN_BG: Color32 = Color32::from_rgb(254, 243, 199); // #FEF3C7
pub const WARN_TEXT: Color32 = Color32::from_rgb(146, 64, 14); // #92400E

/// Distinct color palette for network cards & segmented chunk pills.
pub const ADAPTER_PALETTE: &[Color32] = &[
    Color32::from_rgb(225, 29, 72),  // Crimson (brand; first network)
    Color32::from_rgb(212, 160, 0),  // Deep Yellow
    Color32::from_rgb(234, 108, 0),  // Orange
    Color32::from_rgb(21, 128, 61),  // Dark Green
    Color32::from_rgb(37, 99, 235),  // Blue
    Color32::from_rgb(124, 58, 237), // Violet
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
            v.faint_bg_color = Color32::from_rgb(253, 242, 245);
            v.extreme_bg_color = LIGHT_SURFACE;
            v.override_text_color = Some(LIGHT_TEXT);
            v.selection.bg_fill = LIGHT_PILL_BG;
            v.selection.stroke = Stroke::new(1.0_f32, ACCENT_PRIMARY);
            v.widgets.noninteractive.bg_fill = LIGHT_SURFACE;
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, LIGHT_BORDER);
            v.widgets.inactive.bg_fill = LIGHT_SURFACE;
            v.widgets.inactive.weak_bg_fill = LIGHT_SURFACE;
            v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, LIGHT_BORDER);
            v.widgets.inactive.corner_radius = CornerRadius::same(10);
            v.widgets.hovered.bg_fill = LIGHT_ROW_SEL;
            v.widgets.hovered.weak_bg_fill = LIGHT_ROW_SEL;
            v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_PRIMARY);
            v.widgets.hovered.corner_radius = CornerRadius::same(10);
            v.widgets.active.bg_fill = LIGHT_PILL_BG;
            v.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_PRIMARY);
            v.widgets.active.corner_radius = CornerRadius::same(10);
            v
        }
        ThemeMode::Dark => {
            let mut v = Visuals::dark();
            v.panel_fill = Color32::from_rgb(18, 14, 18);
            v.window_fill = Color32::from_rgb(28, 22, 28);
            v.faint_bg_color = Color32::from_rgb(40, 30, 38);
            v.selection.bg_fill = ACCENT_DARK.linear_multiply(0.24);
            v.selection.stroke = Stroke::new(1.0_f32, ACCENT_DARK);
            v.widgets.noninteractive.bg_stroke =
                Stroke::new(1.0_f32, Color32::from_rgb(56, 42, 52));
            v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(72, 54, 66));
            v.widgets.inactive.corner_radius = CornerRadius::same(10);
            v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_DARK);
            v.widgets.hovered.corner_radius = CornerRadius::same(10);
            v.widgets.active.corner_radius = CornerRadius::same(10);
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
            v.widgets.inactive.corner_radius = CornerRadius::same(10);
            v.widgets.hovered.bg_stroke = Stroke::new(2.0_f32, ACCENT_HC);
            v.widgets.active.bg_stroke = Stroke::new(2.0_f32, ACCENT_HC);
            v
        }
    };

    visuals.window_corner_radius = CornerRadius::same(14);
    visuals.menu_corner_radius = CornerRadius::same(10);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.window_margin = Margin::same(14);
    ctx.set_style(style);
}
