use crate::fonts::semibold_text;
use crate::format::{format_speed_parts, FileCategory};
use crate::icons::{paint_icon, IconKind};
use crate::theme::{ACCENT_PRIMARY, ADAPTER_PALETTE, LIGHT_MUTED};
use egui::{
    pos2, vec2, Align, Color32, CornerRadius, Layout, Pos2, Rect, Response, RichText, Sense,
    Stroke, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType,
};
use gravix_net_bind::{AdapterHealth, AdapterKind};

pub struct ProgressSegment {
    pub adapter_name: String,
    pub color: Color32,
    pub fraction: f32,
}

fn load_convergence_mark_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let cache_id = egui::Id::new("gravix_convergence_mark_tex_v1");
    if let Some(handle) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(cache_id)) {
        return Some(handle);
    }
    const PNG_BYTES: &[u8] = include_bytes!("../../../assets/convergence-mark-ui.png");
    let mut decoder = png::Decoder::new(std::io::Cursor::new(PNG_BYTES));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let color_image =
        egui::ColorImage::from_rgba_unmultiplied([info.width as usize, info.height as usize], &buf);
    let handle = ctx.load_texture(
        "gravix_convergence_mark",
        color_image,
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(cache_id, handle.clone()));
    Some(handle)
}

/// Gravix multi-stream convergence mark rendered in the toolbar next to the wordmark.
pub fn gravix_logo_mark(ui: &mut Ui) {
    let size = vec2(30.0, 22.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    if let Some(tex) = load_convergence_mark_texture(ui.ctx()) {
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter().image(tex.id(), rect, uv, Color32::WHITE);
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

/// Discrete vertical pill-tick segmented progress bar matching the Gravix design.
/// Filled capsules are colored proportionally per contributing network; active frontier
/// capsules are outlined in indigo; remaining capsules are muted gray.
pub fn pill_tick_progress_bar(
    ui: &mut Ui,
    total_fraction: f32,
    segments: &[ProgressSegment],
    is_active: bool,
    accessible_label: &str,
) -> Response {
    let avail_w = ui.available_width().max(120.0);
    let height = 11.0;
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
        let pill_w = 4.5_f32;
        let gap = 2.5_f32;
        let count = ((rect.width() + gap) / (pill_w + gap)).floor().max(10.0) as usize;
        let filled_total =
            ((total_fraction.clamp(0.0, 1.0) * count as f32).round() as usize).min(count);

        // Build per-pill color assignment from contributing network fractions
        let mut pill_colors: Vec<Color32> = Vec::with_capacity(filled_total);
        let seg_sum: f32 = segments.iter().map(|s| s.fraction.max(0.0)).sum();
        if !segments.is_empty() && seg_sum > 0.0 && filled_total > 0 {
            // Interleave networks pill by pill in proportion to their share, the way
            // chunks from parallel streams actually land: each pill goes to the network
            // that is furthest behind its target count.
            let mut assigned = vec![0f32; segments.len()];
            for i in 0..filled_total {
                let pos = (i + 1) as f32;
                let mut best = 0;
                let mut best_deficit = f32::MIN;
                for (s, seg) in segments.iter().enumerate() {
                    let deficit = (seg.fraction.max(0.0) / seg_sum) * pos - assigned[s];
                    if deficit > best_deficit {
                        best_deficit = deficit;
                        best = s;
                    }
                }
                assigned[best] += 1.0;
                pill_colors.push(segments[best].color);
            }
        } else {
            pill_colors.resize(filled_total, ACCENT_PRIMARY);
        }

        let in_flight_pills = if is_active && filled_total < count {
            3.min(count - filled_total)
        } else {
            0
        };
        let pending_col = if ui.visuals().dark_mode {
            Color32::from_rgb(51, 58, 78)
        } else {
            Color32::from_rgb(226, 230, 238)
        };

        for i in 0..count {
            let x = rect.left() + i as f32 * (pill_w + gap);
            let pill = Rect::from_min_size(pos2(x, rect.top()), vec2(pill_w, height));
            if let Some(&col) = pill_colors.get(i) {
                p.rect_filled(pill, CornerRadius::same(2), col);
            } else if i < filled_total + in_flight_pills {
                p.rect_stroke(
                    pill,
                    CornerRadius::same(2),
                    Stroke::new(1.3_f32, ACCENT_PRIMARY),
                    egui::StrokeKind::Inside,
                );
            } else {
                p.rect_filled(pill, CornerRadius::same(2), pending_col);
            }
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
    let bg = ui.visuals().faint_bg_color;
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    p.rect_filled(rect, CornerRadius::same(8), bg);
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
    paint_icon(p, icon_rect, icon, LIGHT_MUTED);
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

pub fn kind_subtitle(kind: AdapterKind) -> &'static str {
    match kind {
        AdapterKind::Ethernet => "Ethernet",
        AdapterKind::Wifi => "Wi-Fi",
        AdapterKind::Cellular => "USB tethering",
        AdapterKind::Virtual => "Virtual adapter",
        AdapterKind::Loopback => "Loopback",
        AdapterKind::Other => "Network adapter",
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

const ADVISORY_TEXT: Color32 = Color32::from_rgb(161, 98, 7);

/// Fixed-size network card. The card always occupies exactly `size`, so a row of
/// cards lines up evenly no matter how long a name or advisory is.
#[allow(clippy::too_many_arguments)]
pub fn network_card(
    ui: &mut Ui,
    size: Vec2,
    id_salt: &str,
    name: &str,
    kind: AdapterKind,
    color: Color32,
    health: AdapterHealth,
    speed_bps: u64,
    peak_speed_bps: u64,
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

    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return action;
    }

    let fill = ui.visuals().window_fill;
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.painter().rect_filled(rect, CornerRadius::same(14), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(14),
        border,
        egui::StrokeKind::Inside,
    );

    let inner = rect.shrink2(vec2(18.0, 16.0));
    let w = inner.width();
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt(("network_card", id_salt))
            .max_rect(inner)
            .layout(Layout::top_down(Align::Min)),
    );
    let ui = &mut child;
    ui.spacing_mut().item_spacing.y = 0.0;

    // Header: colored dot, name + kind (truncated), toggle on the far side.
    let toggle_w = 36.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let (dot_rect, _) = ui.allocate_exact_size(vec2(10.0, 36.0), Sense::hover());
        ui.painter().circle_filled(
            pos2(dot_rect.center().x, dot_rect.top() + 10.0),
            5.0_f32,
            color,
        );

        let text_w = (w - 10.0 - toggle_w - 30.0).max(40.0);
        ui.allocate_ui_with_layout(vec2(text_w, 36.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(text_w);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(egui::Label::new(semibold_text(name, 14.5)).truncate());
            ui.add(
                egui::Label::new(
                    RichText::new(kind_subtitle(kind))
                        .size(12.0)
                        .color(LIGHT_MUTED),
                )
                .truncate(),
            );
        });

        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            // A network that can't carry downloads (Restricted / Disconnected / no
            // internet) can't be switched on: the switch is locked and says why.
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
        });
    });

    ui.add_space(10.0);

    // Health line
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let hc = health_color(health);
        let (r, _) = ui.allocate_exact_size(vec2(8.0, 16.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 3.5_f32, hc);
        ui.label(RichText::new(health.label()).size(12.5).color(hc));
    });

    ui.add_space(8.0);

    // Speed readout + sparkline
    let (speed_num, speed_unit) = format_speed_parts(speed_bps);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(semibold_text(speed_num, 26.0));
        ui.add(egui::Label::new(
            RichText::new(speed_unit).size(12.0).color(LIGHT_MUTED),
        ));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let spark_w = (w * 0.42).clamp(70.0, 130.0);
            sparkline(ui, speed_history, color, vec2(spark_w, 26.0));
        });
    });

    ui.add_space(8.0);

    // Throughput bar
    let frac = if peak_speed_bps > 0 && enabled {
        (speed_bps as f32 / peak_speed_bps as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (bar_rect, _) = ui.allocate_exact_size(vec2(w, 5.0), Sense::hover());
    ui.painter()
        .rect_filled(bar_rect, CornerRadius::same(3), ui.visuals().faint_bg_color);
    if frac > 0.0 {
        let fill = Rect::from_min_max(
            bar_rect.min,
            pos2(bar_rect.left() + bar_rect.width() * frac, bar_rect.bottom()),
        );
        ui.painter().rect_filled(fill, CornerRadius::same(3), color);
    }

    ui.add_space(12.0);

    if let Some(advice) = health_advisory(health) {
        ui.add(egui::Label::new(RichText::new(advice).size(12.0).color(ADVISORY_TEXT)).wrap());
    }

    // Bottom metadata row pinned to the card's bottom edge.
    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        ui.horizontal(|ui| {
            let icons_w = 60.0;
            let meta_w = (w - icons_w - 8.0).max(40.0);
            let meta_text = if !health.is_schedulable() {
                "Excluded automatically".to_string()
            } else {
                let rtt = rtt_ms
                    .map(|ms| format!("{ms} ms"))
                    .unwrap_or_else(|| "—".to_string());
                let err_word = if session_errors == 1 {
                    "error"
                } else {
                    "errors"
                };
                format!("{rtt} · {session_errors} {err_word} this session")
            };
            ui.allocate_ui_with_layout(vec2(meta_w, 30.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(meta_w);
                ui.add(
                    egui::Label::new(RichText::new(meta_text).size(12.0).color(LIGHT_MUTED)).wrap(),
                );
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                // Frameless icon buttons, like the mockup.
                let v = &mut ui.style_mut().visuals.widgets;
                v.inactive.bg_stroke = Stroke::NONE;
                v.inactive.weak_bg_fill = Color32::TRANSPARENT;
                v.inactive.bg_fill = Color32::TRANSPARENT;
                v.hovered.bg_stroke = Stroke::NONE;
                v.open.bg_stroke = Stroke::NONE;
                ui.spacing_mut().button_padding = vec2(8.0, 5.0);

                let color_btn = ui.menu_button("  ", |ui| {
                    ui.label(semibold_text("Adapter color", 12.5));
                    ui.horizontal(|ui| {
                        for &swatch in ADAPTER_PALETTE {
                            let (r, resp) =
                                ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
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
                paint_icon(
                    ui.painter(),
                    Rect::from_center_size(color_btn.response.rect.center(), vec2(15.0, 15.0)),
                    IconKind::Palette,
                    LIGHT_MUTED,
                );
                color_btn.response.on_hover_text("Change color");

                let rename_btn = ui.menu_button("  ", |ui| {
                    ui.label(semibold_text("Rename network", 12.5));
                    let edit = ui.text_edit_singleline(rename_buf);
                    if (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                        || ui.button("Apply").clicked()
                    {
                        let trimmed = rename_buf.trim();
                        if !trimmed.is_empty() {
                            action.renamed = Some(trimmed.to_string());
                        }
                        ui.close_menu();
                    }
                });
                paint_icon(
                    ui.painter(),
                    Rect::from_center_size(rename_btn.response.rect.center(), vec2(15.0, 15.0)),
                    IconKind::Pencil,
                    LIGHT_MUTED,
                );
                // Each time the box is opened it starts from the current name, so
                // text typed and then abandoned isn't shown again.
                if rename_btn.response.clicked() {
                    *rename_buf = name.to_string();
                }
                rename_btn.response.on_hover_text("Rename network");
            });
        });
    });

    action
}

/// Chunk map grid rendered in the Progress window's "Chunks map" tab.
pub fn chunks_map_grid(ui: &mut Ui, cells: &[(usize, Option<Color32>)]) {
    if cells.is_empty() {
        ui.label("No chunk map data available yet.");
        return;
    }

    let cell_size = 14.0;
    let gap = 3.0;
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
            let cell = Rect::from_min_size(pos2(x, y), vec2(cell_size, cell_size));
            painter.rect_filled(
                cell,
                CornerRadius::same(2),
                maybe_color.unwrap_or(pending_col),
            );
            painter.rect_stroke(
                cell,
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
        }
    }
}
