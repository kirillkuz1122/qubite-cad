//! Lucide glyphs from the accepted desktop design, embedded as one alpha atlas.
//! See assets/workbench/lucide/LICENSE. No system font or runtime SVG parser.

use eframe::egui;

pub(super) const NOTICE: &str = include_str!("../../assets/workbench/lucide/LICENSE");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Icon {
    File,
    Undo2,
    Redo2,
    Save,
    Search,
    SquarePen,
    ArrowUpFromLine,
    Rotate3D,
    Route,
    Layers,
    CircleDot,
    Radius,
    Triangle,
    Grid2X2,
    UnfoldHorizontal,
    SquareDashed,
    Axis3D,
    Ruler,
    ScanLine,
    Upload,
    Box,
    SlidersHorizontal,
    Orbit,
    Hand,
    ZoomIn,
    Maximize,
    LayoutGrid,
    Minus,
    Square,
    Circle,
    Check,
    Scissors,
    Slot,
}

impl Icon {
    /// An exact-size icon that can be used in a labeled native egui button.
    pub(super) fn image(
        self,
        ui: &egui::Ui,
        size: f32,
        tint: egui::Color32,
    ) -> egui::Image<'static> {
        let handle = texture(ui.ctx());
        egui::Image::new((handle.id(), egui::vec2(size, size)))
            .uv(self.uv(&handle))
            .tint(tint)
    }

    pub(super) fn paint(self, ui: &egui::Ui, pos: egui::Pos2, size: f32, tint: egui::Color32) {
        if self == Self::Slot {
            let p = ui.painter();
            let body = egui::Rect::from_center_size(pos, egui::vec2(size * 0.91, size * 0.49));
            let stroke = egui::Stroke::new((size * 0.075).max(1.0), tint);
            p.rect_stroke(body, size * 0.245, stroke, egui::StrokeKind::Inside);
            for x in [-0.20, 0.0, 0.20] {
                p.line_segment(
                    [
                        pos + egui::vec2(size * (x - 0.035), 0.0),
                        pos + egui::vec2(size * (x + 0.035), 0.0),
                    ],
                    stroke,
                );
            }
            return;
        }
        let handle = texture(ui.ctx());
        let rect = egui::Rect::from_center_size(pos, egui::Vec2::splat(size));
        ui.painter()
            .image(handle.id(), rect, self.uv(&handle), tint);
    }

    fn uv(self, handle: &egui::TextureHandle) -> egui::Rect {
        let [w, h] = handle.resolution();
        let tile = 72.0;
        let x = (self as usize % 8) as f32 * tile;
        let y = (self as usize / 8) as f32 * tile;
        egui::Rect::from_min_max(
            egui::pos2((x + 0.5) / w as f32, (y + 0.5) / h as f32),
            egui::pos2((x + tile - 0.5) / w as f32, (y + tile - 0.5) / h as f32),
        )
    }
}

fn texture(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::unique("qc-workbench-lucide");
    if let Some(texture) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return texture;
    }
    let bytes = include_bytes!("../../assets/workbench/lucide.png");
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .expect("embedded CAD toolbar icon atlas");
    let mut rgba = vec![0; reader.output_buffer_size().expect("bounded icon atlas")];
    let info = reader.next_frame(&mut rgba).expect("valid icon atlas");
    let texture = ctx.load_texture(
        "Lucide CAD toolbar",
        egui::ColorImage::from_rgba_unmultiplied(
            [info.width as usize, info.height as usize],
            &rgba,
        ),
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
    texture
}
