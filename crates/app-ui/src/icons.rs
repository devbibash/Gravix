//! Crisp 1.5px vector line icons painted directly via `egui::Painter`
//! so every icon renders sharply on all DPI scales without missing Unicode glyphs.

use egui::{pos2, vec2, Color32, CornerRadius, Painter, Pos2, Rect, Response, Sense, Stroke, Ui};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    Plus,
    Play,
    Pause,
    Trash,
    Clock,
    Sliders,
    #[allow(dead_code)]
    ShieldLock,
    GridAll,
    BoltActive,
    QueueBars,
    Check,
    VideoCam,
    Magnet,
    ArchiveBox,
    DocPage,
    Refresh,
    SortArrows,
    Search,
    Folder,
    Wifi,
    WinMinimize,
    WinMaximize,
    WinClose,
}

pub fn paint_icon(p: &Painter, rect: Rect, kind: IconKind, color: Color32) {
    let s = Stroke::new(1.5_f32, color);
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.42;

    match kind {
        IconKind::Plus => {
            p.line_segment([pos2(c.x - r, c.y), pos2(c.x + r, c.y)], s);
            p.line_segment([pos2(c.x, c.y - r), pos2(c.x, c.y + r)], s);
        }
        IconKind::Play => {
            let pts = vec![
                pos2(c.x - r * 0.65, c.y - r * 0.85),
                pos2(c.x + r * 0.85, c.y),
                pos2(c.x - r * 0.65, c.y + r * 0.85),
                pos2(c.x - r * 0.65, c.y - r * 0.85),
            ];
            p.add(egui::Shape::line(pts, s));
        }
        IconKind::Pause => {
            let dx = r * 0.42;
            p.line_segment(
                [pos2(c.x - dx, c.y - r * 0.8), pos2(c.x - dx, c.y + r * 0.8)],
                s,
            );
            p.line_segment(
                [pos2(c.x + dx, c.y - r * 0.8), pos2(c.x + dx, c.y + r * 0.8)],
                s,
            );
        }
        IconKind::Trash => {
            p.line_segment(
                [
                    pos2(c.x - r * 0.85, c.y - r * 0.5),
                    pos2(c.x + r * 0.85, c.y - r * 0.5),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(c.x - r * 0.35, c.y - r * 0.8),
                    pos2(c.x + r * 0.35, c.y - r * 0.8),
                ],
                s,
            );
            let body = Rect::from_min_max(
                pos2(c.x - r * 0.6, c.y - r * 0.45),
                pos2(c.x + r * 0.6, c.y + r * 0.85),
            );
            p.rect_stroke(body, CornerRadius::same(1), s, egui::StrokeKind::Inside);
        }
        IconKind::Clock => {
            p.circle_stroke(c, r * 0.9, s);
            p.line_segment([c, pos2(c.x, c.y - r * 0.5)], s);
            p.line_segment([c, pos2(c.x + r * 0.42, c.y + r * 0.2)], s);
        }
        IconKind::Sliders => {
            for (i, dy) in [-0.55_f32, 0.0, 0.55].into_iter().enumerate() {
                let y = c.y + dy * r;
                p.line_segment([pos2(c.x - r * 0.85, y), pos2(c.x + r * 0.85, y)], s);
                let kx = if i == 1 { c.x + r * 0.3 } else { c.x - r * 0.3 };
                p.circle_filled(pos2(kx, y), 2.1_f32, color);
            }
        }
        IconKind::ShieldLock => {
            let pts = vec![
                pos2(c.x, c.y - r * 0.95),
                pos2(c.x + r * 0.8, c.y - r * 0.55),
                pos2(c.x + r * 0.68, c.y + r * 0.35),
                pos2(c.x, c.y + r * 0.95),
                pos2(c.x - r * 0.68, c.y + r * 0.35),
                pos2(c.x - r * 0.8, c.y - r * 0.55),
                pos2(c.x, c.y - r * 0.95),
            ];
            p.add(egui::Shape::line(pts, s));
            p.circle_filled(pos2(c.x, c.y + r * 0.05), 1.8_f32, color);
        }
        IconKind::GridAll => {
            let g = r * 0.82;
            let b = r * 0.14;
            for (x0, x1) in [(-g, -b), (b, g)] {
                for (y0, y1) in [(-g, -b), (b, g)] {
                    let box_r =
                        Rect::from_min_max(pos2(c.x + x0, c.y + y0), pos2(c.x + x1, c.y + y1));
                    p.rect_stroke(box_r, CornerRadius::same(1), s, egui::StrokeKind::Inside);
                }
            }
        }
        IconKind::BoltActive => {
            let pts = vec![
                pos2(c.x + r * 0.15, c.y - r * 0.95),
                pos2(c.x - r * 0.6, c.y + r * 0.08),
                pos2(c.x + r * 0.05, c.y + r * 0.08),
                pos2(c.x - r * 0.15, c.y + r * 0.95),
                pos2(c.x + r * 0.6, c.y - r * 0.08),
                pos2(c.x - r * 0.05, c.y - r * 0.08),
                pos2(c.x + r * 0.15, c.y - r * 0.95),
            ];
            p.add(egui::Shape::line(pts, s));
        }
        IconKind::QueueBars => {
            for (dy, w) in [(-0.55_f32, 0.85_f32), (0.0, 0.85), (0.55, 0.5)] {
                let y = c.y + dy * r;
                p.line_segment(
                    [
                        pos2(c.x - r * 0.85, y),
                        pos2(c.x - r * 0.85 + r * 1.7 * w, y),
                    ],
                    s,
                );
            }
        }
        IconKind::Check => {
            let pts = vec![
                pos2(c.x - r * 0.75, c.y + r * 0.05),
                pos2(c.x - r * 0.2, c.y + r * 0.6),
                pos2(c.x + r * 0.8, c.y - r * 0.55),
            ];
            p.add(egui::Shape::line(pts, s));
        }
        IconKind::VideoCam => {
            let body = Rect::from_min_max(
                pos2(c.x - r * 0.9, c.y - r * 0.55),
                pos2(c.x + r * 0.35, c.y + r * 0.55),
            );
            p.rect_stroke(body, CornerRadius::same(2), s, egui::StrokeKind::Inside);
            let lens = vec![
                pos2(c.x + r * 0.35, c.y - r * 0.2),
                pos2(c.x + r * 0.9, c.y - r * 0.5),
                pos2(c.x + r * 0.9, c.y + r * 0.5),
                pos2(c.x + r * 0.35, c.y + r * 0.2),
            ];
            p.add(egui::Shape::line(lens, s));
        }
        IconKind::Magnet => {
            let pts = vec![
                pos2(c.x - r * 0.65, c.y - r * 0.8),
                pos2(c.x - r * 0.65, c.y + r * 0.25),
                pos2(c.x - r * 0.35, c.y + r * 0.75),
                pos2(c.x + r * 0.35, c.y + r * 0.75),
                pos2(c.x + r * 0.65, c.y + r * 0.25),
                pos2(c.x + r * 0.65, c.y - r * 0.8),
            ];
            p.add(egui::Shape::line(pts, s));
            // Magnet pole bands across both tips.
            let band_y = c.y - r * 0.42;
            p.line_segment(
                [pos2(c.x - r * 0.85, band_y), pos2(c.x - r * 0.45, band_y)],
                s,
            );
            p.line_segment(
                [pos2(c.x + r * 0.45, band_y), pos2(c.x + r * 0.85, band_y)],
                s,
            );
        }
        IconKind::ArchiveBox => {
            let lid = Rect::from_min_max(
                pos2(c.x - r * 0.85, c.y - r * 0.75),
                pos2(c.x + r * 0.85, c.y - r * 0.3),
            );
            let body = Rect::from_min_max(
                pos2(c.x - r * 0.72, c.y - r * 0.3),
                pos2(c.x + r * 0.72, c.y + r * 0.75),
            );
            p.rect_stroke(lid, CornerRadius::same(1), s, egui::StrokeKind::Inside);
            p.rect_stroke(body, CornerRadius::same(1), s, egui::StrokeKind::Inside);
            p.line_segment(
                [
                    pos2(c.x - r * 0.25, c.y + r * 0.15),
                    pos2(c.x + r * 0.25, c.y + r * 0.15),
                ],
                s,
            );
        }
        IconKind::DocPage => {
            // Page outline with a folded top-right corner and two text lines.
            let (l, rt, t, b) = (c.x - r * 0.65, c.x + r * 0.65, c.y - r * 0.9, c.y + r * 0.9);
            let fold = r * 0.42;
            let outline = vec![
                pos2(l, t),
                pos2(rt - fold, t),
                pos2(rt, t + fold),
                pos2(rt, b),
                pos2(l, b),
                pos2(l, t),
            ];
            p.add(egui::Shape::line(outline, s));
            p.add(egui::Shape::line(
                vec![
                    pos2(rt - fold, t),
                    pos2(rt - fold, t + fold),
                    pos2(rt, t + fold),
                ],
                s,
            ));
            p.line_segment(
                [
                    pos2(c.x - r * 0.35, c.y + r * 0.05),
                    pos2(c.x + r * 0.35, c.y + r * 0.05),
                ],
                s,
            );
            p.line_segment(
                [
                    pos2(c.x - r * 0.35, c.y + r * 0.45),
                    pos2(c.x + r * 0.35, c.y + r * 0.45),
                ],
                s,
            );
        }
        IconKind::Refresh => {
            // Two opposing arcs, each ending in an arrowhead.
            let rr = r * 0.78;
            let arc = |a0: f32, a1: f32| -> Vec<Pos2> {
                (0..=12)
                    .map(|i| {
                        let a = a0 + (a1 - a0) * i as f32 / 12.0;
                        pos2(c.x + rr * a.cos(), c.y + rr * a.sin())
                    })
                    .collect()
            };
            use std::f32::consts::PI;
            for (a0, a1) in [(-PI * 0.95, -PI * 0.15), (PI * 0.05, PI * 0.85)] {
                let pts = arc(a0, a1);
                let tip = *pts.last().unwrap();
                let prev = pts[pts.len() - 2];
                p.add(egui::Shape::line(pts, s));
                // Arrowhead pointing along the arc direction.
                let dir = (tip - prev).normalized();
                let n = vec2(-dir.y, dir.x);
                let head = r * 0.38;
                p.line_segment([tip, tip - dir * head + n * head * 0.7], s);
                p.line_segment([tip, tip - dir * head - n * head * 0.7], s);
            }
        }
        IconKind::SortArrows => {
            let x1 = c.x - r * 0.38;
            let x2 = c.x + r * 0.38;
            p.line_segment([pos2(x1, c.y - r * 0.75), pos2(x1, c.y + r * 0.75)], s);
            p.line_segment(
                [
                    pos2(x1 - r * 0.28, c.y + r * 0.42),
                    pos2(x1, c.y + r * 0.75),
                ],
                s,
            );
            p.line_segment([pos2(x2, c.y - r * 0.75), pos2(x2, c.y + r * 0.75)], s);
            p.line_segment(
                [
                    pos2(x2 + r * 0.28, c.y - r * 0.42),
                    pos2(x2, c.y - r * 0.75),
                ],
                s,
            );
        }
        IconKind::Search => {
            let lens = pos2(c.x - r * 0.18, c.y - r * 0.18);
            p.circle_stroke(lens, r * 0.62, s);
            p.line_segment(
                [
                    pos2(c.x + r * 0.28, c.y + r * 0.28),
                    pos2(c.x + r * 0.9, c.y + r * 0.9),
                ],
                s,
            );
        }
        IconKind::Folder => {
            let (l, rt, t, b) = (c.x - r, c.x + r, c.y - r * 0.7, c.y + r * 0.75);
            let tab = vec![
                pos2(l, b),
                pos2(l, t),
                pos2(c.x - r * 0.25, t),
                pos2(c.x, t + r * 0.3),
                pos2(rt, t + r * 0.3),
                pos2(rt, b),
                pos2(l, b),
            ];
            p.add(egui::Shape::line(tab, s));
        }
        IconKind::WinMinimize => {
            p.line_segment(
                [pos2(c.x - r, c.y), pos2(c.x + r, c.y)],
                Stroke::new(1.0_f32, color),
            );
        }
        IconKind::WinMaximize => {
            let sq = Rect::from_center_size(c, vec2(r * 1.7, r * 1.7));
            p.rect_stroke(
                sq,
                CornerRadius::same(1),
                Stroke::new(1.0_f32, color),
                egui::StrokeKind::Inside,
            );
        }
        IconKind::WinClose => {
            let k = r * 0.85;
            let s1 = Stroke::new(1.0_f32, color);
            p.line_segment([pos2(c.x - k, c.y - k), pos2(c.x + k, c.y + k)], s1);
            p.line_segment([pos2(c.x - k, c.y + k), pos2(c.x + k, c.y - k)], s1);
        }
        IconKind::Wifi => {
            use std::f32::consts::PI;
            let base = pos2(c.x, c.y + r * 0.7);
            for k in [0.45_f32, 0.9, 1.35] {
                let rr = r * k;
                let pts: Vec<Pos2> = (0..=10)
                    .map(|i| {
                        let a = -PI * 0.75 + (PI * 0.5) * i as f32 / 10.0;
                        pos2(base.x + rr * a.cos(), base.y + rr * a.sin())
                    })
                    .collect();
                p.add(egui::Shape::line(pts, s));
            }
            p.circle_filled(base, 1.4_f32, color);
        }
    }
}

/// Clean button combining a painted vector line icon + crisp label.
pub fn icon_label_button(
    ui: &mut Ui,
    icon: IconKind,
    label: &str,
    primary_fill: Option<Color32>,
) -> Response {
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let text_col = if primary_fill.is_some() {
        Color32::WHITE
    } else if !ui.is_enabled() {
        ui.visuals().weak_text_color()
    } else {
        ui.visuals().text_color()
    };

    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_id, text_col);
    let pad = vec2(12.0, 7.0);
    let icon_sz = 14.0;
    let gap = 7.0;
    let size = vec2(
        pad.x * 2.0 + icon_sz + gap + galley.size().x,
        (galley.size().y + pad.y * 2.0).max(32.0),
    );

    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&resp);
        let bg = match primary_fill {
            Some(c) => {
                if resp.hovered() && ui.is_enabled() {
                    Color32::from_rgb(
                        c.r().saturating_sub(10),
                        c.g().saturating_sub(10),
                        c.b().saturating_sub(8),
                    )
                } else {
                    c
                }
            }
            None => visuals.bg_fill,
        };
        let stroke = if primary_fill.is_some() {
            Stroke::NONE
        } else {
            visuals.bg_stroke
        };

        ui.painter().rect_filled(rect, CornerRadius::same(10), bg);
        if stroke != Stroke::NONE {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(8),
                stroke,
                egui::StrokeKind::Inside,
            );
        }

        let icon_rect = Rect::from_center_size(
            pos2(rect.left() + pad.x + icon_sz * 0.5, rect.center().y),
            vec2(icon_sz, icon_sz),
        );
        // Secondary buttons get a red icon; disabled ones stay grey.
        let icon_col = if primary_fill.is_none() && ui.is_enabled() {
            crate::theme::ACCENT_PRIMARY
        } else {
            text_col
        };
        paint_icon(ui.painter(), icon_rect, icon, icon_col);

        let text_pos: Pos2 = pos2(
            icon_rect.right() + gap,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, text_col);
    }

    resp
}

/// Compact frameless icon button for download rows; the hover text names the action.
pub fn icon_button(ui: &mut Ui, icon: IconKind, tooltip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(6),
                ui.visuals().widgets.hovered.bg_fill,
            );
        }
        let icon_rect = Rect::from_center_size(rect.center(), vec2(15.0, 15.0));
        paint_icon(ui.painter(), icon_rect, icon, crate::theme::ACCENT_PRIMARY);
    }
    resp.on_hover_text(tooltip)
}

/// Window caption button (minimize / maximize / close) in neutral text color;
/// close turns red on hover like the native Windows button.
pub fn caption_button(ui: &mut Ui, icon: IconKind, label: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(40.0, 30.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    if ui.is_rect_visible(rect) {
        let close = icon == IconKind::WinClose;
        let mut color = ui.visuals().text_color();
        if resp.hovered() {
            let fill = if close {
                color = Color32::WHITE;
                Color32::from_rgb(196, 43, 28)
            } else {
                ui.visuals().widgets.hovered.bg_fill
            };
            ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
        }
        let icon_rect = Rect::from_center_size(rect.center(), vec2(12.0, 12.0));
        paint_icon(ui.painter(), icon_rect, icon, color);
    }
    resp.on_hover_text(label)
}

/// Square button with a soft rose fill and a red icon (download card actions).
pub fn tinted_icon_button(ui: &mut Ui, icon: IconKind, tooltip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if resp.hovered() {
            crate::theme::LIGHT_PILL_BG
        } else {
            crate::theme::LIGHT_ROW_SEL
        };
        ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0_f32, crate::theme::CHUNK_QUEUED_BORDER),
            egui::StrokeKind::Inside,
        );
        let icon_rect = Rect::from_center_size(rect.center(), vec2(15.0, 15.0));
        paint_icon(ui.painter(), icon_rect, icon, crate::theme::ACCENT_PRIMARY);
    }
    resp.on_hover_text(tooltip)
}

/// Frameless icon + text link ("Re-check", "Date added").
pub fn text_icon_button(ui: &mut Ui, icon: IconKind, label: &str) -> Response {
    let font = egui::FontId::proportional(13.5);
    let col = ui.visuals().text_color();
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, col);
    let size = vec2(14.0 + 6.0 + galley.size().x + 8.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), ui.visuals().faint_bg_color);
        }
        let icon_rect =
            Rect::from_center_size(pos2(rect.left() + 11.0, rect.center().y), vec2(13.0, 13.0));
        paint_icon(ui.painter(), icon_rect, icon, col);
        ui.painter().galley(
            pos2(
                icon_rect.right() + 6.0,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            col,
        );
    }
    resp
}
