use crate::fonts::semibold_text;
use crate::format::{format_speed_parts, FileCategory};
use crate::icons::{paint_icon, IconKind};
use crate::theme::{ACCENT_PRIMARY, ADAPTER_PALETTE, ICON_TINT, LIGHT_MUTED};
use egui::{
    pos2, vec2, Align, Color32, CornerRadius, Layout, Pos2, Rect, Response, RichText, Sense,
    Stroke, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType,
};
use gravix_net_bind::AdapterHealth;

pub struct ProgressSegment {
    pub adapter_name: String,
    pub color: Color32,
    pub fraction: f32,
}

/// Brand mark: the Gravix mascot logo, decoded once and cached as a texture.
pub fn gravix_logo_mark(ui: &mut Ui) {
    let size = vec2(28.0, 28.0);
    let id = egui::Id::new("gravix_logo_mark");
    let ctx = ui.ctx().clone();
    let tex = ctx
        .data(|d| d.get_temp::<egui::TextureHandle>(id))
        .or_else(|| {
            let (rgba, w, h) =
                crate::decode_png_rgba(include_bytes!("../../../assets/app-logo-ui.png"))?;
            let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            let t = ctx.load_texture("gravix_logo_mark", img, egui::TextureOptions::LINEAR);
            ctx.data_mut(|d| d.insert_temp(id, t.clone()));
            Some(t)
        });
    match tex {
        Some(t) => {
            ui.add(egui::Image::from_texture(&t).fit_to_exact_size(size));
        }
        None => {
            ui.allocate_exact_size(size, Sense::hover());
        }
    }
}

/// Custom-painted iOS/modern pill toggle switch.
pub fn pill_toggle(ui: &mut Ui, on: &mut bool, accessible_label: &str) -> Response {
    let desired = vec2(36.0, 20.0);
    let (rect, mut response) = ui.allocate_exact_size(desired, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Checkbox,
            ui.is_enabled(),
            *on,
            accessible_label.to_string(),
        )
    });

    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
        let mut bg = if *on {
            ACCENT_PRIMARY
        } else {
            Color32::from_rgb(203, 213, 225)
        };
        if !ui.is_enabled() {
            // Locked toggle: faded so it doesn't look clickable.
            bg = bg.gamma_multiply(0.45);
        }
        let radius = rect.height() * 0.5;
        ui.painter()
            .rect_filled(rect, CornerRadius::same(radius as u8), bg);
        let circle_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let center = pos2(circle_x, rect.center().y);
        ui.painter()
            .circle_filled(center, radius - 2.5_f32, Color32::WHITE);
    }
    response
}

/// Live throughput sparkline painted in the adapter's accent color.
pub fn sparkline(ui: &mut Ui, history: &[u64], color: Color32, size: Vec2) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter();
    let max_val = history.iter().copied().max().unwrap_or(0);
    if history.len() < 2 || max_val == 0 {
        let y = rect.bottom() - 3.0;
        p.line_segment(
            [pos2(rect.left(), y), pos2(rect.right(), y)],
            Stroke::new(1.5_f32, color.linear_multiply(0.5)),
        );
        return;
    }

    let step = rect.width() / (history.len() - 1) as f32;
    let pts: Vec<Pos2> = history
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let x = rect.left() + i as f32 * step;
            let norm = (v as f32 / max_val as f32).clamp(0.0, 1.0);
            let y = rect.bottom() - 3.0 - norm * (rect.height() - 6.0);
            pos2(x, y)
        })
        .collect();
    p.add(egui::Shape::line(pts, Stroke::new(1.7_f32, color)));
}

/// Chunk progress drawn as rows of red triangle tiles; in-flight tiles are pale red,
/// remaining ones grey. Hover lists each network's share.
pub fn pill_tick_progress_bar(
    ui: &mut Ui,
    total_fraction: f32,
    segments: &[ProgressSegment],
    is_active: bool,
    accessible_label: &str,
) -> Response {
    // Chunks are drawn as small "three-triangle" tiles in ROWS rows, filled row by row.
    const ROWS: usize = 3;
    let tri_w = 10.0_f32;
    let tri_h = 8.7_f32;
    let gap = 3.0_f32;
    let avail_w = ui.available_width().max(120.0);
    let height = ROWS as f32 * tri_h + (ROWS - 1) as f32 * gap;
    let (rect, response) = ui.allocate_exact_size(vec2(avail_w, height), Sense::hover());

    response.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::ProgressIndicator,
            true,
            format!("{accessible_label}: {:.0}%", total_fraction * 100.0),
        )
    });

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let per_row = ((rect.width() + gap) / (tri_w + gap)).floor().max(10.0) as usize;
        let count = per_row * ROWS;
        let filled_total =
            ((total_fraction.clamp(0.0, 1.0) * count as f32).round() as usize).min(count);
        let in_flight = if is_active && filled_total < count {
            3.min(count - filled_total)
        } else {
            0
        };
        let pending_col = if ui.visuals().dark_mode {
            Color32::from_rgb(64, 50, 60)
        } else {
            Color32::from_rgb(222, 222, 232)
        };
        let dark_red = Color32::from_rgb(190, 18, 60);

        for i in 0..count {
            let (row, colm) = (i / per_row, i % per_row);
            let min = pos2(
                rect.left() + colm as f32 * (tri_w + gap),
                rect.top() + row as f32 * (tri_h + gap),
            );
            let col = if i < filled_total {
                // Older chunks a touch darker, the newest ones bright red.
                if i + 2 < filled_total {
                    dark_red
                } else {
                    ACCENT_PRIMARY
                }
            } else if i < filled_total + in_flight {
                ACCENT_PRIMARY.linear_multiply(0.45)
            } else {
                pending_col
            };
            paint_tri_cluster(p, Rect::from_min_size(min, vec2(tri_w, tri_h)), col);
        }
    }

    if !segments.is_empty() {
        response.clone().on_hover_ui(|ui| {
            for seg in segments {
                ui.horizontal(|ui| {
                    let (dot_rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                    ui.painter()
                        .circle_filled(dot_rect.center(), 4.0_f32, seg.color);
                    ui.label(format!(
                        "{}: {:.1}%",
                        seg.adapter_name,
                        seg.fraction * 100.0
                    ));
                });
            }
        });
    }

    response
}

/// Rounded file-type icon box shown on the left of each download row.
pub fn category_icon_box(ui: &mut Ui, category: FileCategory) {
    let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter();
    let bg = if ui.visuals().dark_mode {
        ACCENT_PRIMARY.linear_multiply(0.18)
    } else {
        ICON_TINT
    };
    let border = Stroke::new(1.0_f32, ACCENT_PRIMARY.linear_multiply(0.25));
    p.rect_filled(rect, CornerRadius::same(10), bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(8),
        border,
        egui::StrokeKind::Inside,
    );

    let icon = match category {
        FileCategory::Video => IconKind::VideoCam,
        FileCategory::Torrents => IconKind::Magnet,
        FileCategory::Archives => IconKind::ArchiveBox,
        FileCategory::Documents | FileCategory::Other => IconKind::DocPage,
    };
    let icon_rect = Rect::from_center_size(rect.center(), vec2(16.0, 16.0));
    paint_icon(p, icon_rect, icon, ACCENT_PRIMARY);
}

pub fn health_color(health: AdapterHealth) -> Color32 {
    match health {
        AdapterHealth::InternetAvailable => Color32::from_rgb(15, 157, 138),
        AdapterHealth::Connected => Color32::from_rgb(59, 130, 246),
        AdapterHealth::Unstable => Color32::from_rgb(180, 118, 22),
        AdapterHealth::Restricted => Color32::from_rgb(180, 118, 22),
        AdapterHealth::Disconnected => Color32::from_rgb(148, 163, 184),
    }
}

pub struct NetworkCardAction {
    pub toggled: Option<bool>,
    pub renamed: Option<String>,
    pub recolored: Option<Color32>,
}

/// Plain-language advisory shown under the throughput bar for degraded networks.
pub fn health_advisory(health: AdapterHealth) -> Option<&'static str> {
    match health {
        AdapterHealth::Unstable => {
            Some("Connections keep dropping, so Gravix uses fewer streams here.")
        }
        AdapterHealth::Restricted => {
            Some("A sign-in page is blocking internet access, so this network is left out for now.")
        }
        _ => None,
    }
}

/// Compact network card: icon tile, name + health, latency, sparkline, speed, switch.
/// Rename and recolor live in the card's right-click menu.
#[allow(clippy::too_many_arguments)]
pub fn network_card(
    ui: &mut Ui,
    size: Vec2,
    id_salt: &str,
    name: &str,
    color: Color32,
    health: AdapterHealth,
    speed_bps: u64,
    speed_history: &[u64],
    rtt_ms: Option<u64>,
    session_errors: u64,
    enabled: bool,
    rename_buf: &mut String,
) -> NetworkCardAction {
    let mut action = NetworkCardAction {
        toggled: None,
        renamed: None,
        recolored: None,
    };

    let (rect, card_resp) = ui.allocate_exact_size(size, Sense::click().union(Sense::hover()));
    if !ui.is_rect_visible(rect) {
        return action;
    }

    let fill = ui.visuals().window_fill;
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.painter()
        .add(card_shadow().as_shape(rect, CornerRadius::same(12)));
    ui.painter().rect_filled(rect, CornerRadius::same(12), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(12),
        border,
        egui::StrokeKind::Inside,
    );

    let inner = rect.shrink2(vec2(16.0, 12.0));
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt(("network_card", id_salt))
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let ui = &mut child;
    ui.spacing_mut().item_spacing.x = 12.0;

    // Icon tile in the network's color.
    let (tile, _) = ui.allocate_exact_size(vec2(38.0, 38.0), Sense::hover());
    ui.painter()
        .rect_filled(tile, CornerRadius::same(9), color.linear_multiply(0.10));
    paint_icon(
        ui.painter(),
        Rect::from_center_size(tile.center(), vec2(16.0, 16.0)),
        IconKind::Wifi,
        color,
    );

    let right_w = 150.0;
    let spark_w = 90.0;
    let text_w = (inner.width() - 38.0 - right_w - spark_w - 36.0).max(80.0);
    ui.allocate_ui_with_layout(
        vec2(text_w, inner.height()),
        Layout::top_down(Align::Min),
        |ui| {
            ui.set_width(text_w);
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.add(egui::Label::new(semibold_text(name, 14.0)).truncate());
                let hc = health_color(health);
                let (r, _) = ui.allocate_exact_size(vec2(7.0, 14.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 3.0_f32, hc);
                let label = if health == AdapterHealth::InternetAvailable {
                    "Online"
                } else {
                    health.label()
                };
                ui.label(RichText::new(label).size(12.0).color(hc));
            });
            let meta = if let Some(advice) = health_advisory(health) {
                advice.to_string()
            } else if !health.is_schedulable() {
                "Excluded automatically".to_string()
            } else {
                let rtt = rtt_ms
                    .map(|ms| format!("{ms} ms"))
                    .unwrap_or_else(|| "—".to_string());
                let word = if session_errors == 1 {
                    "error"
                } else {
                    "errors"
                };
                format!("{rtt} · {session_errors} {word} this session")
            };
            ui.add(egui::Label::new(RichText::new(meta).size(12.0).color(LIGHT_MUTED)).wrap());
        },
    );

    sparkline(ui, speed_history, color, vec2(spark_w, 24.0));

    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let usable = health.is_schedulable();
        let mut is_on = enabled && usable;
        ui.add_enabled_ui(usable, |ui| {
            let resp = pill_toggle(ui, &mut is_on, &format!("Toggle network {name}"));
            if resp.changed() {
                action.toggled = Some(is_on);
            }
            resp.on_disabled_hover_text(format!(
                "Can't be switched on while this network is {}.",
                health.label().to_lowercase()
            ));
        });
        let (num, unit) = format_speed_parts(if enabled { speed_bps } else { 0 });
        ui.with_layout(Layout::top_down(Align::Max), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space((inner.height() - 36.0).max(0.0) * 0.5);
            ui.label(semibold_text(num, 18.0));
            ui.label(RichText::new(unit).size(11.5).color(LIGHT_MUTED));
        });
    });

    card_resp.context_menu(|ui| {
        ui.label(semibold_text("Rename network", 12.5));
        if rename_buf.is_empty() {
            *rename_buf = name.to_string();
        }
        let edit = ui.text_edit_singleline(rename_buf);
        if (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            || ui.button("Apply").clicked()
        {
            let trimmed = rename_buf.trim();
            if !trimmed.is_empty() {
                action.renamed = Some(trimmed.to_string());
            }
            rename_buf.clear();
            ui.close_menu();
        }
        ui.separator();
        ui.label(semibold_text("Adapter color", 12.5));
        ui.horizontal(|ui| {
            for &swatch in ADAPTER_PALETTE {
                let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
                ui.painter().circle_filled(r.center(), 7.0_f32, swatch);
                if swatch == color {
                    ui.painter().circle_stroke(
                        r.center(),
                        8.5_f32,
                        Stroke::new(1.5_f32, ui.visuals().text_color()),
                    );
                }
                if resp.clicked() {
                    action.recolored = Some(swatch);
                    ui.close_menu();
                }
            }
        });
    });

    action
}

/// What one cell of a download's chunk strip shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChunkCell {
    /// Fully written and checked, in the color of the network that fetched it.
    Verified(Color32),
    /// Partly written; the fraction is how much.
    Downloading(f32, Color32),
    /// Next in line for a free stream.
    Queued,
    Waiting,
}

impl ChunkCell {
    pub fn word(self) -> &'static str {
        match self {
            Self::Verified(_) => "verified",
            Self::Downloading(..) => "downloading",
            Self::Queued => "queued",
            Self::Waiting => "waiting",
        }
    }
}

pub const CHUNK_COLS: usize = 48;

/// Two rows of square chunk cells spanning the card. Returns the clicked cell.
pub fn chunk_strip(ui: &mut Ui, cells: &[ChunkCell], selected: usize) -> Option<usize> {
    let gap = 5.0;
    let w = ui.available_width().max(200.0);
    let cell_w = (w - gap * (CHUNK_COLS - 1) as f32) / CHUNK_COLS as f32;
    let cell_h = cell_w.clamp(8.0, 18.0);
    let rows = cells.len().div_ceil(CHUNK_COLS).max(1);
    let (rect, _) = ui.allocate_exact_size(
        vec2(w, rows as f32 * cell_h + (rows - 1) as f32 * gap),
        Sense::hover(),
    );
    let mut clicked = None;
    for (i, &cell) in cells.iter().enumerate() {
        let (row, col) = (i / CHUNK_COLS, i % CHUNK_COLS);
        let r = Rect::from_min_size(
            pos2(
                rect.left() + col as f32 * (cell_w + gap),
                rect.top() + row as f32 * (cell_h + gap),
            ),
            vec2(cell_w, cell_h),
        );
        let resp = ui.interact(r, ui.id().with(("chunk", i)), Sense::click());
        if resp.clicked() {
            clicked = Some(i);
        }
        paint_chunk_cell(ui, r, cell);
        let p = ui.painter();
        if i == selected {
            p.rect_stroke(
                r.expand(2.5),
                CornerRadius::same(5),
                Stroke::new(2.0_f32, ui.visuals().text_color()),
                egui::StrokeKind::Inside,
            );
        }
        resp.on_hover_text(format!("Chunk #{} · {}", i + 1, cell.word()));
    }
    clicked
}

/// Small legend swatch matching a chunk cell look.
pub fn chunk_legend_item(ui: &mut Ui, cell: ChunkCell, label: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
    paint_chunk_cell(ui, r, cell);
    ui.label(RichText::new(label).size(12.5).color(LIGHT_MUTED));
}

/// Chunk map grid rendered in the Progress window's "Chunks map" tab.
pub fn chunks_map_grid(ui: &mut Ui, cells: &[(usize, Option<Color32>)]) {
    if cells.is_empty() {
        ui.label("No chunk map data available yet.");
        return;
    }

    let cell_size = 9.0;
    let gap = 2.0;
    let avail = ui.available_width().max(120.0);
    let cols = ((avail / (cell_size + gap)).floor() as usize).max(1);
    let rows = cells.len().div_ceil(cols);
    let total_h = rows as f32 * (cell_size + gap);

    let (rect, resp) = ui.allocate_exact_size(vec2(avail, total_h), Sense::hover());
    resp.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Other,
            true,
            format!("Chunks map with {} chunks", cells.len()),
        )
    });

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let pending_col = ui.visuals().faint_bg_color;
        let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
        for (i, (_, maybe_color)) in cells.iter().enumerate() {
            let r = i / cols;
            let c = i % cols;
            let x = rect.left() + c as f32 * (cell_size + gap);
            let y = rect.top() + r as f32 * (cell_size + gap);
            // One triangle per chunk, colored by the network that downloaded it.
            let pts = vec![
                pos2(x + cell_size * 0.5, y),
                pos2(x + cell_size, y + cell_size),
                pos2(x, y + cell_size),
            ];
            painter.add(egui::Shape::convex_polygon(
                pts,
                maybe_color.unwrap_or(pending_col),
                stroke,
            ));
        }
    }
}

/// Soft rose drop shadow shared by network cards and the downloads list.
pub fn card_shadow() -> egui::Shadow {
    egui::Shadow {
        offset: [0, 4],
        blur: 18,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(190, 18, 60, 18),
    }
}

/// One tile: a triangle split into three smaller triangles with hairline gaps.
fn paint_tri_cluster(p: &egui::Painter, r: Rect, col: Color32) {
    let apex = pos2(r.center().x, r.top());
    let (bl, br) = (r.left_bottom(), r.right_bottom());
    let mid = |a: Pos2, b: Pos2| pos2((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
    let (ml, mr, mb) = (mid(apex, bl), mid(apex, br), mid(bl, br));
    for tri in [[apex, ml, mr], [ml, bl, mb], [mr, mb, br]] {
        let c = pos2(
            (tri[0].x + tri[1].x + tri[2].x) / 3.0,
            (tri[0].y + tri[1].y + tri[2].y) / 3.0,
        );
        let pts = tri.iter().map(|&q| c + (q - c) * 0.82).collect();
        p.add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
    }
}

fn paint_chunk_cell(ui: &Ui, r: Rect, cell: ChunkCell) {
    let p = ui.painter();
    let radius = CornerRadius::same(3);
    match cell {
        ChunkCell::Verified(c) => {
            p.rect_filled(r, radius, c);
        }
        ChunkCell::Downloading(frac, c) => {
            p.rect_filled(r, radius, ui.visuals().window_fill);
            // Always show a sliver so a just-started cell reads as in progress.
            let w = r.width() * frac.clamp(0.2, 1.0);
            p.rect_filled(Rect::from_min_size(r.min, vec2(w, r.height())), radius, c);
            p.rect_stroke(r, radius, Stroke::new(1.2_f32, c), egui::StrokeKind::Inside);
        }
        ChunkCell::Queued => {
            p.rect_filled(r, radius, crate::theme::LIGHT_ROW_SEL);
            p.rect_stroke(
                r,
                radius,
                Stroke::new(1.0_f32, crate::theme::CHUNK_QUEUED_BORDER),
                egui::StrokeKind::Inside,
            );
        }
        ChunkCell::Waiting => {
            let c = if ui.visuals().dark_mode {
                Color32::from_rgb(64, 50, 60)
            } else {
                crate::theme::CHUNK_WAITING
            };
            p.rect_filled(r, radius, c);
        }
    }
}
