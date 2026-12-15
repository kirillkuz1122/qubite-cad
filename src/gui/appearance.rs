//! Нативная адаптация дизайн-системы Qubite «Частицы»: семантические токены,
//! одна акцентная кнопка и короткие анимации только в оболочке, не в 3D.

use eframe::egui;
use egui::{Color32, Theme, ThemePreference};

const UI_MOTION_SECONDS: f32 = 0.14;
const fn rgb(value: u32) -> Color32 {
    Color32::from_rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub(super) canvas: Color32,
    pub(super) panel: Color32,
    raised: Color32,
    pub(super) ink: Color32,
    pub(super) mute: Color32,
    pub(super) line: Color32,
    pub(super) strong_line: Color32,
    pub(super) accent: Color32,
    accent_hover: Color32,
    on_accent: Color32,
    pub(super) selection: Color32,
    selection_bg: Color32,
    pub(super) success: Color32,
    pub(super) error: Color32,
    warning: Color32,
}

impl Palette {
    pub(super) fn for_theme(theme: Theme) -> Self {
        match theme {
            Theme::Dark => Self {
                canvas: rgb(0x100f0d),
                panel: rgb(0x1b1916),
                raised: rgb(0x24211d),
                ink: rgb(0xf3ede3),
                mute: rgb(0xa59c90),
                line: rgb(0x35322f),
                strong_line: rgb(0x534e46),
                accent: rgb(0xff9852),
                accent_hover: rgb(0xffad74),
                on_accent: rgb(0x100f0d),
                selection: rgb(0x71cfff),
                selection_bg: rgb(0x254557),
                success: rgb(0x90dea5),
                error: rgb(0xf08b85),
                warning: rgb(0xffe163),
            },
            Theme::Light => Self {
                canvas: rgb(0xf3eee5),
                panel: rgb(0xfffcf6),
                raised: rgb(0xebe4d8),
                ink: rgb(0x1f1a17),
                mute: rgb(0x5d5650),
                line: rgb(0xd8d1c5),
                strong_line: rgb(0xb9b0a3),
                accent: rgb(0xf7883e),
                accent_hover: rgb(0xe9772b),
                on_accent: rgb(0x1f1a17),
                selection: rgb(0x12648f),
                selection_bg: rgb(0xcae5f4),
                success: rgb(0x256f41),
                error: rgb(0xb0352f),
                warning: rgb(0x7a5e00),
            },
        }
    }

    pub(super) fn get(ui: &egui::Ui) -> Self {
        Self::for_theme(ui.ctx().theme())
    }
}

pub(super) fn install(ctx: &egui::Context) {
    for theme in [Theme::Dark, Theme::Light] {
        let p = Palette::for_theme(theme);
        ctx.style_mut_of(theme, |style| {
            style.animation_time = UI_MOTION_SECONDS;
            style.spacing.item_spacing = egui::vec2(8., 4.);
            style.spacing.button_padding = egui::vec2(8., 4.);
            let v = &mut style.visuals;
            v.panel_fill = p.canvas;
            v.window_fill = p.panel;
            v.window_stroke = egui::Stroke::new(1., p.strong_line);
            v.window_corner_radius = egui::CornerRadius::same(12);
            v.menu_corner_radius = egui::CornerRadius::same(8);
            v.window_shadow = egui::epaint::Shadow::NONE;
            v.popup_shadow = egui::epaint::Shadow::NONE;
            v.faint_bg_color = p.panel;
            v.extreme_bg_color = p.canvas;
            v.text_edit_bg_color = Some(p.panel);
            v.hyperlink_color = p.selection;
            v.weak_text_color = Some(p.mute);
            v.warn_fg_color = p.warning;
            v.error_fg_color = p.error;
            v.selection.bg_fill = p.selection_bg;
            v.selection.stroke = egui::Stroke::new(1., p.ink);
            let w = &mut v.widgets;
            for x in [
                &mut w.noninteractive,
                &mut w.inactive,
                &mut w.hovered,
                &mut w.active,
                &mut w.open,
            ] {
                x.bg_fill = p.panel;
                x.weak_bg_fill = p.panel;
                x.fg_stroke = egui::Stroke::new(1., p.ink);
                x.bg_stroke = egui::Stroke::new(1., p.line);
                x.corner_radius = egui::CornerRadius::same(8);
                x.expansion = 0.;
            }
            w.hovered.weak_bg_fill = p.raised;
            w.hovered.bg_fill = p.raised;
            w.hovered.bg_stroke = egui::Stroke::new(1., p.strong_line);
            w.active.bg_fill = p.selection_bg;
            w.active.weak_bg_fill = p.selection_bg;
            w.active.bg_stroke = egui::Stroke::new(1., p.selection);
            w.open.bg_stroke = egui::Stroke::new(1., p.strong_line);
        });
    }
}

pub(super) fn chrome_frame(ui: &egui::Ui) -> egui::Frame {
    let p = Palette::get(ui);
    egui::Frame::side_top_panel(ui.style())
        .fill(p.panel)
        .stroke(egui::Stroke::new(1., p.line))
}

pub(super) fn view_preferences(ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    ui.menu_button("Оформление", |ui| {
        let current = ctx.options(|options| options.theme_preference);
        for (setting, label) in [
            (ThemePreference::System, "Как в системе"),
            (ThemePreference::Dark, "Тёплая тёмная"),
            (ThemePreference::Light, "Тёплая светлая"),
        ] {
            if ui.selectable_label(current == setting, label).clicked() {
                ctx.set_theme(setting);
                ui.close();
            }
        }
        let mut less_motion = ctx.global_style().animation_time == 0.;
        if ui.checkbox(&mut less_motion, "Меньше движения").changed() {
            set_less_motion(&ctx, less_motion);
        }
    });
}

fn set_less_motion(ctx: &egui::Context, enabled: bool) {
    for theme in [Theme::Dark, Theme::Light] {
        ctx.style_mut_of(theme, |style| {
            style.animation_time = if enabled { 0. } else { UI_MOTION_SECONDS };
        });
    }
}

pub(super) fn primary(
    ui: &mut egui::Ui,
    label: &str,
    min_size: [f32; 2],
    enabled: bool,
) -> egui::Response {
    let p = Palette::get(ui);
    ui.scope(|ui| {
        if enabled {
            let w = &mut ui.visuals_mut().widgets;
            w.inactive.weak_bg_fill = p.accent;
            w.inactive.bg_stroke = egui::Stroke::new(1., p.accent);
            w.inactive.fg_stroke = egui::Stroke::new(1., p.on_accent);
            w.hovered.weak_bg_fill = p.accent_hover;
            w.hovered.bg_stroke = egui::Stroke::new(1., p.ink);
            w.hovered.fg_stroke = egui::Stroke::new(1., p.on_accent);
            w.active.weak_bg_fill = p.accent_hover;
            w.active.fg_stroke = egui::Stroke::new(1., p.on_accent);
        }
        ui.add_enabled(
            enabled,
            egui::Button::new(label).min_size(egui::vec2(min_size[0], min_size[1])),
        )
    })
    .inner
}

pub(super) fn dotted_mark(ui: &mut egui::Ui) {
    // Собственный векторный знак; одна сетка, без копирования изображений или
    // стороннего шрифта. Геометрия знака не меняет размеры во время анимации.
    const MARK: [&str; 9] = [
        "o.............o",
        "o....oooo......",
        "o...o....o.....o",
        "o...o....o......o",
        "o...o....o.......o",
        "o....ooooo......o",
        "o........x.....o",
        "o........x....o",
        "o........x...o",
    ];
    let (rect, _) = ui.allocate_exact_size(egui::vec2(76., 40.), egui::Sense::hover());
    let p = Palette::get(ui);
    let id = ui.scope_id().with("qc-particles-mark");
    let seconds = ui.style().animation_time;
    let elapsed = if seconds == 0. {
        1.
    } else {
        let presented = ui.ctx().data_mut(|data| {
            let presented = data.get_temp::<bool>(id).unwrap_or_default();
            data.insert_temp(id, true);
            presented
        });
        if !presented {
            ui.ctx().request_repaint();
        }
        ui.ctx().animate_bool_with_time(id, presented, seconds)
    };
    let alpha = (elapsed * 255.).round() as u8;
    let start = rect.center() - egui::vec2(32., 16.);
    for (row, line) in MARK.iter().enumerate() {
        for (col, value) in line.bytes().enumerate() {
            let color = match value {
                b'o' => p.ink,
                b'x' => p.accent,
                _ => continue,
            };
            let color = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha);
            ui.painter().circle_filled(
                start + egui::vec2(col as f32 * 4., row as f32 * 4.),
                1.65,
                color,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_palettes_install_and_less_motion_disables_each_theme() {
        let ctx = egui::Context::default();
        install(&ctx);
        for theme in [Theme::Dark, Theme::Light] {
            ctx.set_theme(theme);
            let style = ctx.global_style();
            assert_eq!(style.visuals.panel_fill, Palette::for_theme(theme).canvas);
            assert!(style.animation_time > 0.);
        }
        set_less_motion(&ctx, true);
        for theme in [Theme::Dark, Theme::Light] {
            ctx.set_theme(theme);
            assert_eq!(ctx.global_style().animation_time, 0.);
        }
    }
}
