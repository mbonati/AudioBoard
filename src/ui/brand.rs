//! AudioBoard's name as the website sets it, in Chillax (Indian Type
//! Foundry, from Fontshare: ITF Free Font License, which allows embedding
//! in desktop apps), and the website's logo: two nodes joined by a cable.

use egui::{
    Align2, Color32, FontFamily, FontId, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui,
    pos2, vec2,
};

use super::theme;

/// The version in Cargo.toml, raised by each release.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Chillax-Semibold.ttf");
const BOLD: &[u8] = include_bytes!("../../assets/fonts/Chillax-Bold.ttf");

/// The website's logo colours.
const LOGO_BLUE: Color32 = Color32::from_rgb(0x60, 0xa5, 0xee);
const LOGO_PINK: Color32 = Color32::from_rgb(0xe2, 0x70, 0x96);
const LOGO_BG: Color32 = Color32::from_rgb(0x14, 0x15, 0x18);

/// Adds the Chillax faces to `ctx`, as the families `brand` (semibold,
/// the site's nav) and `brand-bold` (its headings).
pub fn install(ctx: &egui::Context) {
    for (name, data, family) in [
        ("chillax-semibold", SEMIBOLD, "brand"),
        ("chillax-bold", BOLD, "brand-bold"),
    ] {
        ctx.add_font(egui::epaint::text::FontInsert::new(
            name,
            egui::FontData::from_static(data),
            vec![egui::epaint::text::InsertFontFamily {
                family: FontFamily::Name(family.into()),
                priority: egui::epaint::text::FontPriority::Highest,
            }],
        ));
    }
}

/// Chillax Semibold.
pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("brand".into()))
}

/// Chillax Bold.
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("brand-bold".into()))
}

/// "AudioBoard" in Chillax, the version beside it in small mono: the
/// toolbar's name.
pub fn wordmark(ui: &mut Ui, size: f32) -> Response {
    let p = ui.painter();
    let name = p.layout_no_wrap("AudioBoard".to_owned(), font(size), theme::TEXT);
    let version = p.layout_no_wrap(
        VERSION.to_owned(),
        theme::mono(size * 0.62),
        theme::TEXT_FAINT,
    );
    let gap = size * 0.35;
    let (rect, resp) = ui.allocate_exact_size(
        vec2(
            name.size().x + gap + version.size().x,
            name.size().y.max(20.0),
        ),
        Sense::hover(),
    );
    let p = ui.painter();
    let top = rect.center().y - name.size().y * 0.5;
    // The version sits on the name's baseline.
    let v_top = top + baseline(&name) - baseline(&version);
    p.galley(pos2(rect.left(), top), name.clone(), theme::TEXT);
    p.galley(
        pos2(rect.left() + name.size().x + gap, v_top),
        version,
        theme::TEXT_FAINT,
    );
    resp
}

/// Where a one-line galley's baseline is, from its top.
fn baseline(g: &egui::Galley) -> f32 {
    g.rows
        .first()
        .and_then(|r| r.row.glyphs.first().map(|gl| r.pos.y + gl.pos.y))
        .unwrap_or(g.size().y * 0.8)
}

/// The website's logo in `rect` (square): two nodes and the cable
/// between them on a dark rounded tile.
pub fn logo(p: &Painter, rect: Rect) {
    let s = rect.width() / 64.0;
    let at = |x: f32, y: f32| rect.min + vec2(x, y) * s;
    let stroke = |c| Stroke::new(3.0 * s, c);
    p.rect_filled(rect, 14.0 * s, LOGO_BG);
    let node = |x, y, c| {
        p.rect_stroke(
            Rect::from_min_size(at(x, y), vec2(20.0, 17.0) * s),
            4.0 * s,
            stroke(c),
            egui::StrokeKind::Middle,
        )
    };
    node(7.0, 12.0, LOGO_BLUE);
    node(37.0, 35.0, LOGO_PINK);
    // M27 20.5 c11 0 0 23 10 23
    let cable = egui::epaint::CubicBezierShape::from_points_stroke(
        [
            at(27.0, 20.5),
            at(38.0, 20.5),
            at(27.0, 43.5),
            at(37.0, 43.5),
        ],
        false,
        Color32::TRANSPARENT,
        stroke(theme::TEXT),
    );
    p.add(cable);
    for (c, col) in [(at(27.0, 20.5), LOGO_BLUE), (at(37.0, 43.5), LOGO_PINK)] {
        p.add(Shape::circle_filled(c, 3.2 * s + 1.5 * s, LOGO_BG));
        p.circle_stroke(c, 3.2 * s, stroke(col));
    }
}

/// The splash's face: logo, name, what it is, the version and `status`.
pub fn splash(ui: &mut Ui, status: &str) {
    let rect = ui.max_rect();
    let p = ui.painter();
    p.rect(
        rect,
        0.0,
        theme::BG,
        Stroke::new(1.0, theme::PANEL_BORDER),
        egui::StrokeKind::Inside,
    );
    let pad = 36.0;
    let logo_rect = Rect::from_min_size(rect.min + vec2(pad, pad), vec2(56.0, 56.0));
    logo(p, logo_rect);
    let left = rect.left() + pad;
    let title = pos2(left - 3.0, logo_rect.bottom() + 22.0);
    p.text(
        title,
        Align2::LEFT_TOP,
        "AudioBoard",
        bold(58.0),
        theme::TEXT,
    );
    p.text(
        pos2(left, title.y + 74.0),
        Align2::LEFT_TOP,
        "MODULAR SYNTHESIZER",
        theme::mono(11.0),
        theme::ACCENT,
    );
    let foot = rect.bottom() - pad + 6.0;
    p.text(
        pos2(left, foot),
        Align2::LEFT_BOTTOM,
        format!("v{VERSION}"),
        theme::mono(11.0),
        theme::TEXT_DIM,
    );
    p.text(
        pos2(rect.right() - pad, foot),
        Align2::RIGHT_BOTTOM,
        status,
        theme::mono(11.0),
        theme::TEXT_FAINT,
    );
    // A drone's slow wave along the right, in the site's colours.
    let wave = Rect::from_min_max(
        pos2(rect.left() + rect.width() * 0.56, rect.top() + pad + 8.0),
        pos2(rect.right() - pad, rect.top() + pad + 48.0),
    );
    for (i, (col, phase)) in [(LOGO_BLUE, 0.0), (LOGO_PINK, 0.33)]
        .into_iter()
        .enumerate()
    {
        let pts: Vec<Pos2> = (0..=96)
            .map(|k| {
                let t = k as f32 / 96.0;
                let y = (t * std::f32::consts::TAU * 1.5 + phase * std::f32::consts::TAU).sin()
                    * (0.35 + 0.15 * i as f32);
                pos2(
                    wave.left() + t * wave.width(),
                    wave.center().y + y * wave.height() * 0.5,
                )
            })
            .collect();
        p.add(Shape::line(pts, Stroke::new(2.0, col)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_is_set_in_chillax() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        install(&ctx);
        let mut widths = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut width = |font: FontId| {
                ui.painter()
                    .layout_no_wrap("AudioBoard".into(), font, theme::TEXT)
                    .size()
                    .x
            };
            widths = Some((
                width(font(20.0)),
                width(bold(20.0)),
                width(theme::strong(20.0)),
            ));
            wordmark(ui, 15.0);
        });
        out.textures_delta.clear();
        let (semibold, bold, system) = widths.unwrap();
        // Chillax's faces, not the system font: other widths, bold the wider.
        assert!(semibold > 0.0 && bold > semibold, "{semibold} {bold}");
        assert!((semibold - system).abs() > 0.5, "{semibold} {system}");
    }
}
