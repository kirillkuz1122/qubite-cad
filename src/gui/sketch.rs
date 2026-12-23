//! Интерактивный 2D-эскиз: редактор, сессия, типы сущностей/инструментов
//! и методы `QcApp` для режима эскиза.

use super::*;

#[path = "sketch_dimensions.rs"]
mod dimensions;
use dimensions::{DimensionDraft, DimensionTool};
#[path = "sketch_slot.rs"]
mod slot;
use slot::SlotTool;
#[path = "sketch_vertex_drag.rs"]
mod vertex_drag;
use std::sync::Arc as Shared;
use vertex_drag::{VertexDrag, VertexDragInput};

#[path = "sketch_edit.rs"]
mod edit;
#[path = "sketch_precision.rs"]
mod precision;
use edit::SavedSketchEdit;
pub(super) use edit::SavedSketchUpdate;
#[path = "sketch_profile.rs"]
mod profile;
use precision::PrecisionInput;
pub(super) use profile::SketchPlanePreset;

/// Инструмент рисования в 2D-эскизе.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SketchTool {
    /// Выделение и удаление сущностей.
    Select,
    /// Управляющий размер существующей геометрии.
    Dimension,
    /// Отрезок по двум точкам.
    Line,
    /// Прямоугольник по двум противоположным углам.
    Rect,
    /// Окружность: центр и точка на радиусе.
    Circle,
    /// Дуга по трём точкам: начало, промежуточная, конец.
    Arc,
    /// Прямой паз по центрам двух полуокружностей.
    Slot,
}

impl SketchTool {
    /// Подпись для панели инструментов.
    pub fn label(self) -> &'static str {
        match self {
            Self::Select => "Выбор",
            Self::Dimension => "Размер",
            Self::Line => "Линия",
            Self::Rect => "Прямоугольник",
            Self::Circle => "Окружность",
            Self::Arc => "Дуга",
            Self::Slot => "Прямой паз",
        }
    }

    /// Горячая клавиша инструмента (пустая у выделения).
    pub fn shortcut(self) -> &'static str {
        match self {
            Self::Select => "V",
            Self::Dimension => "D",
            Self::Line => "L",
            Self::Rect => "R",
            Self::Circle => "C",
            Self::Arc => "A",
            Self::Slot => "",
        }
    }
}

impl SketchTool {
    fn step(self, pending: usize) -> &'static str {
        match (self, pending) {
            (Self::Select, _) => "Выберите элемент или перетащите свободную вершину",
            (Self::Dimension, _) => "Выберите отрезок или окружность",
            (Self::Line, 0) => "1/2 · Начало отрезка",
            (Self::Line, _) => "2/2 · Конец отрезка",
            (Self::Rect, 0) => "1/2 · Первый угол",
            (Self::Rect, _) => "2/2 · Второй угол или размер",
            (Self::Circle, 0) => "1/2 · Центр окружности",
            (Self::Circle, _) => "2/2 · Точка на окружности или радиус",
            (Self::Arc, 0) => "1/3 · Начало дуги",
            (Self::Arc, 1) => "2/3 · Точка на дуге",
            (Self::Arc, _) => "3/3 · Конец дуги",
            (Self::Slot, _) => "Паз по центрам",
        }
    }
}

/// Геометрическая сущность 2D-эскиза (координаты в мм).
#[derive(Debug, Clone, PartialEq)]
pub enum SketchEntity {
    /// Отрезок между двумя точками.
    Line {
        /// Начало, мм.
        p0: [f64; 2],
        /// Конец, мм.
        p1: [f64; 2],
    },
    /// Окружность.
    Circle {
        /// Центр, мм.
        center: [f64; 2],
        /// Радиус, мм.
        radius: f64,
    },
    /// Дуга по трём точкам. В точном профиле сохраняется аналитически;
    /// только устаревший профиль для вращения использует аппроксимацию.
    Arc {
        /// Начало дуги, мм.
        start: [f64; 2],
        /// Точка на дуге, мм.
        through: [f64; 2],
        /// Конец дуги, мм.
        end: [f64; 2],
    },
}

impl SketchEntity {
    /// Человекочитаемое описание для списка в панели скетча.
    pub fn describe(&self) -> String {
        match self {
            Self::Line { p0, p1 } => {
                let length = point_distance(*p0, *p1);
                format!(
                    "Линия ({:.1}; {:.1})→({:.1}; {:.1})  {:.2} мм",
                    p0[0], p0[1], p1[0], p1[1], length
                )
            }
            Self::Circle { center, radius } => format!(
                "Окружность ({:.1}; {:.1}) r={:.2} мм",
                center[0], center[1], radius
            ),
            Self::Arc {
                start,
                through,
                end,
            } => format!(
                "Дуга ({:.1}; {:.1}) — ({:.1}; {:.1}) — ({:.1}; {:.1})",
                start[0], start[1], through[0], through[1], end[0], end[1]
            ),
        }
    }
}

/// Вид привязки, сработавшей под курсором.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapKind {
    /// Существующая точка или конец линии/дуги.
    Point,
    /// Центр окружности.
    Center,
    /// Горизонталь относительно последней точки.
    Horizontal,
    /// Вертикаль относительно последней точки.
    Vertical,
    /// Узел сетки 1 мм.
    Grid,
}

impl SnapKind {
    /// Короткая подпись для строки статуса и маркера.
    pub fn label(self) -> &'static str {
        match self {
            Self::Point => "точка",
            Self::Center => "центр",
            Self::Horizontal => "горизонталь",
            Self::Vertical => "вертикаль",
            Self::Grid => "сетка",
        }
    }
}

/// Результат привязки курсора эскиза.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapResult {
    /// Привязанная позиция в мм.
    pub pos: [f64; 2],
    /// Сработавший вид привязки.
    pub kind: SnapKind,
}

/// Итог сборки профиля для выдавливания.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileResult {
    /// Профиль, готовый для `FeatureKind::Extrude`.
    pub profile: Profile,
}

/// Число сегментов дуги для устаревшего полигонального профиля.
pub const ARC_SEGMENTS: usize = 12;
const ARC_DISPLAY_SEGMENTS: usize = 72;

/// Допуск сшивки концов линий в общий узел контура, мм.
const SKETCH_JOIN_TOL: f64 = crate::exact_sketch::JOIN_TOL_MM;

/// Допуск привязки в экранных пикселях.
const SNAP_TOLERANCE_PX: f64 = 10.0;

/// Редактор 2D-эскиза: сущности, инструмент, незавершённые клики и
/// внутренняя история отмены. Вся логика чистая (без egui) — тестируется
/// через `tests/gui.rs`.
#[derive(Debug, Clone)]
pub struct SketchEditor {
    /// Нарисованные сущности.
    pub entities: Vec<SketchEntity>,
    /// Текущий инструмент.
    pub tool: SketchTool,
    /// Индекс выбранной сущности (для подсветки/удаления).
    pub selected: Option<usize>,
    /// Точки начатого, но не завершённого элемента.
    pub pending: Vec<[f64; 2]>,
    /// Высота выдавливания, мм.
    pub height: f64,
    /// Режим выдавливания (add/cut).
    pub mode: Mode,
    /// Последняя точка — опора для привязки к горизонтали/вертикали.
    last_point: Option<[f64; 2]>,
    // Undo must restore the equations and their solved coordinates together.
    dimensions: Option<Shared<DimensionDraft>>,
    history: Vec<SketchSnapshot>,
    redo: Vec<SketchSnapshot>,
}

#[derive(Debug, Clone)]
struct SketchSnapshot {
    entities: Vec<SketchEntity>,
    dimensions: Option<Shared<DimensionDraft>>,
}

impl Default for SketchEditor {
    fn default() -> Self {
        Self::new()
    }
}

impl SketchEditor {
    /// Новый пустой эскиз: инструмент «Линия», высота 5 мм, режим `add`.
    pub fn new() -> Self {
        Self {
            entities: Vec::new(),
            tool: SketchTool::Line,
            selected: None,
            pending: Vec::new(),
            height: 5.0,
            mode: Mode::Add,
            last_point: None,
            dimensions: None,
            history: Vec::new(),
            redo: Vec::new(),
        }
    }

    fn snapshot(&self) -> SketchSnapshot {
        SketchSnapshot {
            entities: self.entities.clone(),
            dimensions: self.dimensions.clone(),
        }
    }

    fn restore_snapshot(&mut self, previous: SketchSnapshot) {
        self.entities = previous.entities;
        self.dimensions = previous.dimensions;
        self.selected = None;
        self.update_anchor();
    }

    fn push_history(&mut self) {
        self.redo.clear();
        self.history.push(self.snapshot());
        if self.history.len() > UNDO_LIMIT {
            let excess = self.history.len() - UNDO_LIMIT;
            self.history.drain(0..excess);
        }
    }

    /// Переключает инструмент; незавершённый элемент сбрасывается.
    pub fn set_tool(&mut self, tool: SketchTool) {
        if self.tool != tool {
            self.pending.clear();
            self.update_anchor();
        }
        self.tool = tool;
        if tool != SketchTool::Select {
            self.selected = None;
        }
    }

    /// Добавляет отрезок (одна операция отмены).
    pub fn add_line(&mut self, p0: [f64; 2], p1: [f64; 2]) -> Result<(), String> {
        if point_distance(p0, p1) <= 1e-9 {
            return Err("Линия нулевой длины".to_string());
        }
        self.push_history();
        self.entities.push(SketchEntity::Line { p0, p1 });
        self.last_point = Some(p1);
        Ok(())
    }

    /// Добавляет прямоугольник по двум противоположным углам: 4 линии.
    pub fn add_rect(&mut self, p0: [f64; 2], p1: [f64; 2]) -> Result<(), String> {
        if (p1[0] - p0[0]).abs() <= 1e-9 || (p1[1] - p0[1]).abs() <= 1e-9 {
            return Err("Прямоугольник вырожден: нужны ненулевые ширина и высота".to_string());
        }
        self.push_history();
        let a = p0;
        let b = [p1[0], p0[1]];
        let c = p1;
        let d = [p0[0], p1[1]];
        for (start, end) in [(a, b), (b, c), (c, d), (d, a)] {
            self.entities
                .push(SketchEntity::Line { p0: start, p1: end });
        }
        self.last_point = Some(p1);
        Ok(())
    }

    /// Добавляет окружность с заданным центром и радиусом.
    pub fn add_circle(&mut self, center: [f64; 2], radius: f64) -> Result<(), String> {
        if !radius.is_finite() || radius <= 1e-9 {
            return Err("Радиус окружности должен быть положительным".to_string());
        }
        self.push_history();
        self.entities.push(SketchEntity::Circle { center, radius });
        self.last_point = Some(center);
        Ok(())
    }

    /// Добавляет дугу по трём точкам (проверяет, что точки не на одной прямой).
    pub fn add_arc(
        &mut self,
        start: [f64; 2],
        through: [f64; 2],
        end: [f64; 2],
    ) -> Result<(), String> {
        arc_geometry(start, through, end)?;
        self.push_history();
        self.entities.push(SketchEntity::Arc {
            start,
            through,
            end,
        });
        self.last_point = Some(end);
        Ok(())
    }

    /// Обрабатывает клик ЛКМ в координатах модели (мм, уже с привязкой).
    ///
    /// - `Line` — два клика (p0, p1);
    /// - `Rect` — два противоположных угла (4 линии);
    /// - `Circle` — центр и точка на радиусе;
    /// - `Arc` — три точки на дуге;
    /// - `Select` — сбрасывает незавершённый элемент (выбор делает [`Self::pick`]).
    pub fn click_at(&mut self, point: [f64; 2]) -> Result<(), String> {
        self.click_from(point, None)
    }

    fn click_from(&mut self, point: [f64; 2], tail: Option<[f64; 2]>) -> Result<(), String> {
        if point
            .into_iter()
            .any(|v| !v.is_finite() || v.abs() > crate::exact_sketch::MAX_COORD_MM)
        {
            return Err("Координаты должны быть числами в пределах ±1 000 000 мм".into());
        }
        match self.tool {
            SketchTool::Dimension => Err("Укажите размер на холсте эскиза.".into()),
            SketchTool::Slot => Err("Используйте инструмент «Прямой паз».".into()),
            SketchTool::Select => {
                self.pending.clear();
                Ok(())
            }
            SketchTool::Line => {
                if let Some(p0) = self.pending.first().copied().or(tail) {
                    self.add_line(p0, point)?;
                    self.pending.clear();
                } else {
                    self.pending.push(point);
                    self.last_point = Some(point);
                }
                Ok(())
            }
            SketchTool::Rect => {
                if self.pending.is_empty() {
                    self.pending.push(point);
                    self.last_point = Some(point);
                    Ok(())
                } else {
                    let p0 = self.pending[0];
                    self.add_rect(p0, point)?;
                    self.pending.clear();
                    self.last_point = Some(point);
                    Ok(())
                }
            }
            SketchTool::Circle => {
                if self.pending.is_empty() {
                    self.pending.push(point);
                    self.last_point = Some(point);
                    Ok(())
                } else {
                    let center = self.pending[0];
                    let radius = point_distance(center, point);
                    if radius <= 1e-9 {
                        return Err(
                            "Радиус окружности нулевой — выберите точку дальше от центра"
                                .to_string(),
                        );
                    }
                    self.add_circle(center, radius)?;
                    self.pending.clear();
                    Ok(())
                }
            }
            SketchTool::Arc => {
                if self.pending.len() < 2 {
                    self.pending.push(point);
                    self.last_point = Some(point);
                    Ok(())
                } else {
                    let start = self.pending[0];
                    let through = self.pending[1];
                    self.add_arc(start, through, point)?;
                    self.pending.clear();
                    self.last_point = Some(point);
                    Ok(())
                }
            }
        }
    }

    fn update_anchor(&mut self) {
        self.last_point = self.pending.last().copied().or_else(|| {
            self.entities.last().map(|entity| match *entity {
                SketchEntity::Line { p1, .. } => p1,
                SketchEntity::Circle { center, .. } => center,
                SketchEntity::Arc { end, .. } => end,
            })
        });
    }

    /// Esc: отменить незавершённый элемент; иначе выйти из инструмента; а в
    /// режиме выделения — снять выделение.
    pub fn escape(&mut self) {
        if !self.pending.is_empty() {
            self.pending.clear();
            self.update_anchor();
        } else if self.tool != SketchTool::Select {
            self.tool = SketchTool::Select;
        } else {
            self.selected = None;
        }
    }

    /// Внутренний undo: сначала отменяет последний незавершённый клик, затем
    /// возвращает снимок сущностей. Возвращает `false`, если отменять нечего.
    pub fn undo(&mut self) -> bool {
        if !self.pending.is_empty() {
            self.pending.pop();
            self.update_anchor();
            return true;
        }
        if let Some(previous) = self.history.pop() {
            self.redo.push(self.snapshot());
            self.restore_snapshot(previous);
            return true;
        }
        false
    }

    /// Повторить действие с геометрией, включая сохранённые связи.
    pub fn redo(&mut self) -> bool {
        if self.pending.is_empty()
            && let Some(next) = self.redo.pop()
        {
            self.history.push(self.snapshot());
            self.restore_snapshot(next);
            return true;
        }
        false
    }

    /// Удаляет выбранную сущность. Возвращает `true`, если что-то удалено.
    pub fn delete_selected(&mut self) -> bool {
        let Some(index) = self.selected else {
            return false;
        };
        self.delete_entity(index)
    }

    /// Удаляет сущность по индексу (с записью в историю отмены).
    pub fn delete_entity(&mut self, index: usize) -> bool {
        if index >= self.entities.len() {
            self.selected = None;
            return false;
        }
        // A freshly drawn profile identifies curves by insertion order.
        // Never silently rebind a retained dimension to the next entity.
        if self.protected_entity(index) {
            return false;
        }
        self.push_history();
        self.entities.remove(index);
        self.selected = None;
        self.update_anchor();
        true
    }

    /// Выбирает ближайшую сущность в пределах допуска привязки (10 px).
    pub fn pick(&mut self, point: [f64; 2], px_per_mm: f64) -> Option<usize> {
        let scale = valid_scale(px_per_mm);
        let tolerance = SNAP_TOLERANCE_PX / scale;
        let mut best: Option<(usize, f64)> = None;
        for (index, entity) in self.entities.iter().enumerate() {
            let distance = match entity {
                SketchEntity::Line { p0, p1 } => distance_to_segment(point, *p0, *p1),
                SketchEntity::Circle { center, radius } => {
                    (point_distance(point, *center) - radius).abs()
                }
                SketchEntity::Arc {
                    start,
                    through,
                    end,
                } => arc_geometry(*start, *through, *end).map_or(f64::INFINITY, |arc| {
                    let [x, y] = arc.center;
                    let angle = (point[1] - y).atan2(point[0] - x);
                    if arc.contains_angle(angle) {
                        (point_distance(point, arc.center) - arc.radius).abs()
                    } else {
                        point_distance(point, *start).min(point_distance(point, *end))
                    }
                }),
            };
            if distance <= tolerance && best.is_none_or(|(_, best_d)| distance < best_d) {
                best = Some((index, distance));
            }
        }
        self.selected = best.map(|(index, _)| index);
        self.selected
    }

    /// Привязка курсора (мм) с учётом экранного масштаба `px_per_mm`.
    ///
    /// Порядок приоритета: существующие точки/концы (сильнее всего), центры
    /// окружностей, горизонталь/вертикаль относительно последней точки, сетка
    /// 1 мм. Допуск — [`SNAP_TOLERANCE_PX`] экранных пикселей.
    pub fn snap(&self, cursor: [f64; 2], px_per_mm: f64) -> SnapResult {
        let scale = valid_scale(px_per_mm);
        let tolerance = SNAP_TOLERANCE_PX / scale;

        let mut best_point: Option<([f64; 2], f64)> = None;
        let mut consider_point = |candidate: [f64; 2]| {
            let distance = point_distance(cursor, candidate);
            if distance <= tolerance && best_point.is_none_or(|(_, best_d)| distance < best_d) {
                best_point = Some((candidate, distance));
            }
        };
        for entity in &self.entities {
            match entity {
                SketchEntity::Line { p0, p1 } => {
                    consider_point(*p0);
                    consider_point(*p1);
                }
                SketchEntity::Arc {
                    start,
                    through,
                    end,
                } => {
                    consider_point(*start);
                    consider_point(*through);
                    consider_point(*end);
                }
                SketchEntity::Circle { .. } => {}
            }
        }
        if let Some((pos, _)) = best_point {
            return SnapResult {
                pos,
                kind: SnapKind::Point,
            };
        }

        let mut best_center: Option<([f64; 2], f64)> = None;
        for entity in &self.entities {
            if let SketchEntity::Circle { center, .. } = entity {
                let distance = point_distance(cursor, *center);
                if distance <= tolerance && best_center.is_none_or(|(_, best_d)| distance < best_d)
                {
                    best_center = Some((*center, distance));
                }
            }
        }
        if let Some((pos, _)) = best_center {
            return SnapResult {
                pos,
                kind: SnapKind::Center,
            };
        }

        let grid = [round_to_grid(cursor[0]), round_to_grid(cursor[1])];
        let anchor = self.pending.last().copied().or(self.last_point);
        if let Some(anchor) = anchor {
            let dx = (cursor[0] - anchor[0]).abs();
            let dy = (cursor[1] - anchor[1]).abs();
            if dx <= tolerance && dy <= tolerance {
                return SnapResult {
                    pos: anchor,
                    kind: SnapKind::Point,
                };
            }
            if dy <= tolerance {
                return SnapResult {
                    pos: [grid[0], anchor[1]],
                    kind: SnapKind::Horizontal,
                };
            }
            if dx <= tolerance {
                return SnapResult {
                    pos: [anchor[0], grid[1]],
                    kind: SnapKind::Vertical,
                };
            }
        }

        SnapResult {
            pos: grid,
            kind: SnapKind::Grid,
        }
    }

    /// Счётчики сущностей: `(линий, окружностей, дуг)`.
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut lines = 0;
        let mut circles = 0;
        let mut arcs = 0;
        for entity in &self.entities {
            match entity {
                SketchEntity::Line { .. } => lines += 1,
                SketchEntity::Circle { .. } => circles += 1,
                SketchEntity::Arc { .. } => arcs += 1,
            }
        }
        (lines, circles, arcs)
    }

    /// Число уникальных характерных точек (концы линий/дуг, центры окружностей).
    pub fn point_count(&self) -> usize {
        let mut points: Vec<[f64; 2]> = Vec::new();
        let mut add = |p: [f64; 2]| {
            if !points
                .iter()
                .any(|q| point_distance(*q, p) <= SKETCH_JOIN_TOL)
            {
                points.push(p);
            }
        };
        for entity in &self.entities {
            match entity {
                SketchEntity::Line { p0, p1 } => {
                    add(*p0);
                    add(*p1);
                }
                SketchEntity::Circle { center, .. } => add(*center),
                SketchEntity::Arc {
                    start,
                    through,
                    end,
                } => {
                    add(*start);
                    add(*through);
                    add(*end);
                }
            }
        }
        points.len()
    }

    /// Собирает профиль для выдавливания из сущностей эскиза.
    ///
    /// - только одна окружность → [`Profile::Circle`];
    /// - линии/дуги образуют один замкнутый контур (степень 2 в каждом узле):
    ///   без окружностей внутри → [`Profile::Polygon`], с окружностями внутри →
    ///   [`Profile::Plate`] с отверстиями;
    /// - незамкнутый контур, ветвление, несколько частей или окружность вне
    ///   контура → понятная ошибка.
    pub fn build_profile(&self) -> Result<ProfileResult, String> {
        if self.dimensions.is_some() {
            return Err("Вращение пока не сохраняет размеры эскиза. Выберите выдавливание.".into());
        }
        let mut segments: Vec<([f64; 2], [f64; 2])> = Vec::new();
        let mut circles: Vec<([f64; 2], f64)> = Vec::new();
        for (index, entity) in self.entities.iter().enumerate() {
            match entity {
                SketchEntity::Line { p0, p1 } => {
                    if point_distance(*p0, *p1) <= 1e-9 {
                        return Err(format!("Линия #{} вырождена (нулевая длина)", index + 1));
                    }
                    segments.push((*p0, *p1));
                }
                SketchEntity::Arc {
                    start,
                    through,
                    end,
                } => {
                    let points = arc_polyline(*start, *through, *end, ARC_SEGMENTS)?;
                    for pair in points.windows(2) {
                        segments.push((pair[0], pair[1]));
                    }
                }
                SketchEntity::Circle { center, radius } => {
                    if !radius.is_finite() || *radius <= 1e-9 {
                        return Err(format!(
                            "Окружность #{}: радиус должен быть положительным",
                            index + 1
                        ));
                    }
                    circles.push((*center, *radius));
                }
            }
        }

        if segments.is_empty() {
            if circles.is_empty() {
                return Err("Эскиз пуст: нарисуйте замкнутый контур или окружность".to_string());
            }
            if circles.len() == 1 {
                return Ok(ProfileResult {
                    profile: Profile::Circle {
                        radius: circles[0].1,
                    },
                });
            }
            return Err(format!(
                "В эскизе {} окружности без внешнего контура: нарисуйте вокруг них замкнутый контур",
                circles.len()
            ));
        }

        let mut vertices: Vec<[f64; 2]> = Vec::new();
        let mut edges: Vec<(usize, usize)> = Vec::new();
        for (start, end) in &segments {
            let a = vertex_index(&mut vertices, *start);
            let b = vertex_index(&mut vertices, *end);
            if a == b {
                return Err("Контур вырожден: линия замкнута сама на себя".to_string());
            }
            edges.push((a, b));
        }

        let mut degree = vec![0usize; vertices.len()];
        for &(a, b) in &edges {
            degree[a] += 1;
            degree[b] += 1;
        }
        for (index, &deg) in degree.iter().enumerate() {
            if deg != 2 {
                let [x, y] = vertices[index];
                if deg == 1 {
                    return Err(format!(
                        "Контур не замкнут: конец в точке ({x:.3}; {y:.3}) не соединён с другой линией"
                    ));
                }
                return Err(format!(
                    "Контур не замкнут: в точке ({x:.3}; {y:.3}) сходится {deg} линий (нужно ровно 2)"
                ));
            }
        }

        let mut incident: Vec<Vec<usize>> = vec![Vec::new(); vertices.len()];
        for (edge, &(a, b)) in edges.iter().enumerate() {
            incident[a].push(edge);
            incident[b].push(edge);
        }
        let mut used = vec![false; edges.len()];
        let mut cycle: Vec<usize> = Vec::new();
        let mut current = 0usize;
        let mut previous_edge: Option<usize> = None;
        loop {
            cycle.push(current);
            let next_edge = incident[current]
                .iter()
                .copied()
                .find(|&edge| Some(edge) != previous_edge && !used[edge]);
            let Some(edge) = next_edge else {
                break;
            };
            used[edge] = true;
            let (a, b) = edges[edge];
            let next = if a == current { b } else { a };
            previous_edge = Some(edge);
            current = next;
            if current == 0 {
                break;
            }
            if cycle.len() > edges.len() {
                return Err("Контур не замкнут: обход не сходится".to_string());
            }
        }
        if used.iter().any(|&used_edge| !used_edge) {
            return Err(
                "Контур распадается на несколько частей — нужен один замкнутый внешний контур"
                    .to_string(),
            );
        }
        if cycle.len() < 3 {
            return Err("Для замкнутого контура нужно не меньше 3 точек".to_string());
        }
        let mut outer: Vec<[f64; 2]> = cycle.iter().map(|&index| vertices[index]).collect();
        let signed_area = polygon_signed_area(&outer);
        if signed_area.abs() <= 1e-9 {
            return Err("Контур вырожден (нулевая площадь)".to_string());
        }
        if signed_area < 0.0 {
            outer.reverse();
        }

        let mut holes: Vec<Circle2> = Vec::new();
        for (center, radius) in circles {
            if !point_in_polygon(&outer, center) {
                return Err(format!(
                    "Окружность с центром ({:.3}; {:.3}) лежит вне внешнего контура — отверстия допускаются только внутри",
                    center[0], center[1]
                ));
            }
            let clearance = outer
                .iter()
                .enumerate()
                .map(|(index, start)| {
                    let end = outer[(index + 1) % outer.len()];
                    distance_to_segment(center, *start, end)
                })
                .fold(f64::INFINITY, f64::min);
            if clearance + 1e-9 < radius {
                return Err(format!(
                    "Окружность r={radius:.3} с центром ({:.3}; {:.3}) выходит за внешний контур (зазор {clearance:.3})",
                    center[0], center[1]
                ));
            }
            holes.push(Circle2 { radius, center });
        }

        let profile = if holes.is_empty() {
            Profile::Polygon { points: outer }
        } else {
            Profile::Plate { outer, holes }
        };
        Ok(ProfileResult { profile })
    }
}

fn valid_scale(px_per_mm: f64) -> f64 {
    if px_per_mm.is_finite() && px_per_mm > 0.0 {
        px_per_mm
    } else {
        1.0
    }
}

fn round_to_grid(value: f64) -> f64 {
    let rounded = value.round();
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn point_distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn vertex_index(vertices: &mut Vec<[f64; 2]>, point: [f64; 2]) -> usize {
    if let Some(index) = vertices
        .iter()
        .position(|vertex| point_distance(*vertex, point) <= SKETCH_JOIN_TOL)
    {
        index
    } else {
        vertices.push(point);
        vertices.len() - 1
    }
}

fn polygon_signed_area(points: &[[f64; 2]]) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    let mut doubled = 0.0;
    for (index, start) in points.iter().enumerate() {
        let end = points[(index + 1) % points.len()];
        doubled += start[0] * end[1] - end[0] * start[1];
    }
    doubled / 2.0
}

fn point_in_polygon(points: &[[f64; 2]], point: [f64; 2]) -> bool {
    if points.is_empty() {
        return false;
    }
    let [px, py] = point;
    let mut inside = false;
    let mut previous = points.len() - 1;
    for current in 0..points.len() {
        let [xi, yi] = points[current];
        let [xj, yj] = points[previous];
        if (yi > py) != (yj > py) && px < (xj - xi) * (py - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        previous = current;
    }
    inside
}

fn distance_to_segment(point: [f64; 2], start: [f64; 2], end: [f64; 2]) -> f64 {
    let (dx, dy) = (end[0] - start[0], end[1] - start[1]);
    let length_squared = dx * dx + dy * dy;
    let t = if length_squared <= f64::EPSILON {
        0.0
    } else {
        (((point[0] - start[0]) * dx + (point[1] - start[1]) * dy) / length_squared).clamp(0.0, 1.0)
    };
    let (cx, cy) = (start[0] + t * dx, start[1] + t * dy);
    (point[0] - cx).hypot(point[1] - cy)
}

#[derive(Debug)]
struct DraftArc {
    center: [f64; 2],
    radius: f64,
    start_angle: f64,
    sweep: f64,
}

impl DraftArc {
    fn contains_angle(&self, angle: f64) -> bool {
        let ccw = (angle - self.start_angle).rem_euclid(std::f64::consts::TAU);
        let cw = (self.start_angle - angle).rem_euclid(std::f64::consts::TAU);
        (self.sweep >= 0.0 && ccw <= self.sweep) || (self.sweep < 0.0 && cw <= -self.sweep)
    }
}

/// Analytic pick/paint geometry for an uncommitted arc. Stored profiles are
/// independently validated by ExactSketch before they are passed to OCCT.
fn arc_geometry(start: [f64; 2], through: [f64; 2], end: [f64; 2]) -> Result<DraftArc, String> {
    if point_distance(start, end) <= 1e-9 {
        return Err("Начало и конец дуги совпадают".into());
    }
    // Compute relative to the first point, so distant sketches don't lose
    // short local arcs to the subtraction of large squared coordinates.
    let b = [through[0] - start[0], through[1] - start[1]];
    let c = [end[0] - start[0], end[1] - start[1]];
    let cross = b[0] * c[1] - b[1] * c[0];
    if !cross.is_finite() || cross.abs() <= 1e-9 {
        return Err("Три точки дуги лежат на одной прямой".into());
    }
    let b2 = b[0] * b[0] + b[1] * b[1];
    let c2 = c[0] * c[0] + c[1] * c[1];
    let u = [
        (b2 * c[1] - c2 * b[1]) / (2.0 * cross),
        (b[0] * c2 - c[0] * b2) / (2.0 * cross),
    ];
    let ta = (-u[1]).atan2(-u[0]);
    let tb = (b[1] - u[1]).atan2(b[0] - u[0]);
    let tc = (c[1] - u[1]).atan2(c[0] - u[0]);
    let tau = std::f64::consts::TAU;
    let ccw_end = (tc - ta).rem_euclid(tau);
    let sweep = if (tb - ta).rem_euclid(tau) <= ccw_end {
        ccw_end
    } else {
        ccw_end - tau
    };
    let radius = u[0].hypot(u[1]);
    if !radius.is_finite() || !sweep.is_finite() {
        return Err("Не удалось построить дугу".into());
    }
    Ok(DraftArc {
        center: [start[0] + u[0], start[1] + u[1]],
        radius,
        start_angle: ta,
        sweep,
    })
}

/// Аппроксимация только для отображения и устаревшего полигонального профиля.
fn arc_polyline(
    start: [f64; 2],
    through: [f64; 2],
    end: [f64; 2],
    segments: usize,
) -> Result<Vec<[f64; 2]>, String> {
    let arc = arc_geometry(start, through, end)?;
    let segments = segments.max(2);
    let mut points = Vec::with_capacity(segments + 1);
    points.push(start);
    for step in 1..segments {
        let angle = arc.start_angle + arc.sweep * (step as f64 / segments as f64);
        points.push([
            arc.center[0] + arc.radius * angle.cos(),
            arc.center[1] + arc.radius * angle.sin(),
        ]);
    }
    points.push(end);
    Ok(points)
}

/// Состояние холста эскиза: редактор и параметры вида (пан/зум).
pub(crate) struct SketchSession {
    pub(super) editor: SketchEditor,
    pub(super) plane: SketchPlanePreset,
    pub(super) face: Option<face_probe::SketchFace>,
    pub(super) face_revision: Option<u64>,
    pub(super) saved_edit: Option<SavedSketchEdit>,
    precision: PrecisionInput,
    dimensions: DimensionTool,
    slot: SlotTool,
    vertex_drag: VertexDrag,
    snapping: bool,
    show_stock: bool,
    chain_lines: bool,
    chain_first: Option<usize>,
    /// Смещение начала координат от центра холста в пикселях.
    pan: egui::Vec2,
    /// Масштаб: пикселей на миллиметр.
    px_per_mm: f32,
    /// Был ли уже выполнен первичный «вписать».
    fitted: bool,
    /// Последняя ошибка ввода/подсказка инструмента.
    pub(super) message: Option<String>,
    pub(super) blocked_preview: Option<String>,
}

/// The run points into geometry rather than holding a second, pending point.
/// Thus undo/redo changes the live tail, and D/E see only committed edges.
#[derive(Clone, Copy)]
struct LineRun {
    start: [f64; 2],
    previous: [f64; 2],
    tail: [f64; 2],
    edges: usize,
}

impl LineRun {
    fn closes(self, point: [f64; 2]) -> bool {
        self.edges >= 2 && point_distance(point, self.start) <= SKETCH_JOIN_TOL
    }

    fn closed(self) -> bool {
        self.closes(self.tail)
    }
}

impl SketchSession {
    fn line_run(&self) -> Option<LineRun> {
        if self.editor.tool != SketchTool::Line
            || !self.chain_lines
            || !self.editor.pending.is_empty()
        {
            return None;
        }
        let first = self.chain_first?;
        let run = self.editor.entities.get(first..)?;
        let (SketchEntity::Line { p0, .. }, SketchEntity::Line { p0: previous, p1 }) =
            (run.first()?, run.last()?)
        else {
            return None;
        };
        Some(LineRun {
            start: *p0,
            previous: *previous,
            tail: *p1,
            edges: run.len(),
        })
    }

    fn open_run(&self) -> Option<LineRun> {
        self.line_run().filter(|run| !run.closed())
    }

    fn place_point(&mut self, point: [f64; 2]) -> Result<(), String> {
        if self.editor.tool != SketchTool::Line || !self.chain_lines {
            return self.editor.click_at(point);
        }
        // Re-picking an endpoint (including the final double click) must
        // neither create a zero edge nor leave a phantom pending point.
        let run = self.line_run();
        let last = self
            .editor
            .pending
            .first()
            .copied()
            .or_else(|| run.map(|r| r.tail));
        if last.is_some_and(|p| point_distance(p, point) <= SKETCH_JOIN_TOL) {
            return Ok(());
        }
        if let Some(run) = run.filter(|r| !r.closed()) {
            if point_distance(point, run.previous) <= SKETCH_JOIN_TOL {
                return Err("Этот отрезок уже есть. Ctrl+Z отменяет последний отрезок.".into());
            }
            // Match exact-profile interning even for sub-micron numeric input.
            let endpoint = if run.closes(point) { run.start } else { point };
            return self.editor.click_from(endpoint, Some(run.tail));
        }
        let first = self.editor.entities.len();
        self.editor.click_at(point)?;
        self.chain_first = self.editor.pending.is_empty().then_some(first);
        Ok(())
    }

    fn step_hint(&self, hover: Option<[f64; 2]>) -> &'static str {
        if self.editor.tool != SketchTool::Line || !self.chain_lines {
            return self.editor.tool.step(self.editor.pending.len());
        }
        match self.line_run() {
            Some(run) if run.closed() => "Цепочка замкнута · D размеры · E в 3D",
            Some(run) if hover.is_some_and(|p| run.closes(p)) => "Замкнуть цепочку",
            Some(run) if run.edges >= 2 => "В начало для замыкания · Esc закончить",
            Some(_) => "Следующая точка · Esc закончить",
            None if self.editor.pending.is_empty() => "Щёлкайте по углам контура",
            None => "Конец первого отрезка · Esc отменить",
        }
    }
}

impl SketchSession {
    const MIN_SCALE: f32 = 0.2;
    const MAX_SCALE: f32 = 120.0;

    fn new() -> Self {
        Self {
            editor: SketchEditor::new(),
            plane: SketchPlanePreset::default(),
            face: None,
            face_revision: None,
            saved_edit: None,
            precision: PrecisionInput::default(),
            dimensions: DimensionTool::default(),
            slot: SlotTool::default(),
            vertex_drag: VertexDrag::default(),
            snapping: true,
            show_stock: true,
            chain_lines: true,
            chain_first: None,
            pan: egui::Vec2::ZERO,
            px_per_mm: 4.0,
            fitted: false,
            message: None,
            blocked_preview: None,
        }
    }

    fn displayed_axes(&self) -> [&'static str; 2] {
        if self.face.is_some() {
            return ["U", "V"];
        }
        self.saved_edit
            .as_ref()
            .map_or_else(|| self.plane.names(), |edit| edit.axes)
    }

    fn displayed_plane(&self) -> &'static str {
        if let Some(face) = self.face {
            return face.support.side.label();
        }
        self.saved_edit
            .as_ref()
            .map_or_else(|| self.plane.label(), |edit| edit.plane_label)
    }

    pub(super) fn exact_profile(&self) -> Result<Profile, String> {
        self.check_dimension_input()?;
        if self.saved_edit.is_some() {
            return Err("Для сохранённого профиля используйте предпросмотр правки.".into());
        }
        let mut profile = self.editor.build_exact_profile_on(self.plane)?.profile;
        if self.face.is_some() {
            let Profile::SketchV1 { sketch } = &mut profile else {
                return Err("Для грани нужен точный профиль.".into());
            };
            // Attachment is the sole source of placement. Local U/V
            // coordinates are not another absolute plane in the file.
            sketch.plane = None;
        }
        Ok(profile)
    }

    pub(super) fn check_face_revision(&self, revision: u64) -> Result<(), CadError> {
        if self.face.is_some() && self.face_revision != Some(revision) {
            return Err(CadError::InvalidParameter("Деталь изменилась во время редактирования. Отмените этот эскиз и выберите грань заново.".into()));
        }
        Ok(())
    }

    pub(super) fn extrusion_kind(&self, revision: u64) -> Result<FeatureKind, CadError> {
        self.check_face_revision(revision)?;
        let profile = self.exact_profile().map_err(CadError::InvalidParameter)?;
        let height = self.editor.height;
        if !height.is_finite() || height <= 0. {
            return Err(CadError::InvalidParameter(
                "Высота выдавливания должна быть положительной.".into(),
            ));
        }
        if let Some(face) = self.face {
            if self.editor.mode != Mode::Add {
                return Err(CadError::InvalidParameter(
                    "Эскиз на грани поддерживает только выступ наружу.".into(),
                ));
            }
            return Ok(FeatureKind::FaceSketchBoss(crate::part::FaceSketchBoss {
                support: face.support,
                profile,
                height,
            }));
        }
        Ok(FeatureKind::Extrude {
            profile,
            height,
            symmetric: false,
            on_plane: None,
            at: [0.; 3],
            mode: self.editor.mode,
        })
    }

    fn snap_at(&self, world: [f64; 2], bypass: bool) -> Option<SnapResult> {
        if !self.snapping
            || bypass
            || matches!(self.editor.tool, SketchTool::Select | SketchTool::Dimension)
        {
            return None;
        }
        let scale = f64::from(self.px_per_mm);
        let snap = self.editor.snap(world, scale);
        // An endpoint placed with P can be inside the origin's hit box.
        // A repeat or a closing click must hit the real end, not (0, 0).
        let chained = self.editor.tool == SketchTool::Line && self.chain_lines;
        if chained && let Some(&anchor) = self.editor.pending.first() {
            // The pending anchor is not an entity yet. Prefer it over a
            // nearby older vertex only when it is closer to the cursor.
            let distance = point_distance(world, anchor);
            if distance * scale <= SNAP_TOLERANCE_PX && distance < point_distance(world, snap.pos) {
                return Some(SnapResult {
                    pos: anchor,
                    kind: SnapKind::Point,
                });
            }
        }
        let chain_endpoint = chained
            && snap.kind == SnapKind::Point
            && (self.editor.pending.first() == Some(&snap.pos)
                || self
                    .line_run()
                    .is_some_and(|r| snap.pos == r.start || snap.pos == r.tail));
        if !chain_endpoint && point_distance(world, [0.0; 2]) * scale <= 7.0 {
            return Some(SnapResult {
                pos: [0.0; 2],
                kind: SnapKind::Point,
            });
        }
        Some(snap)
    }

    pub(super) fn to_screen(&self, rect: egui::Rect, point: [f64; 2]) -> egui::Pos2 {
        let center = rect.center();
        egui::pos2(
            center.x + self.pan.x + point[0] as f32 * self.px_per_mm,
            center.y + self.pan.y - point[1] as f32 * self.px_per_mm,
        )
    }

    fn to_world(&self, rect: egui::Rect, pos: egui::Pos2) -> [f64; 2] {
        let center = rect.center();
        let x = (pos.x - center.x - self.pan.x) / self.px_per_mm;
        let y = -(pos.y - center.y - self.pan.y) / self.px_per_mm;
        [x as f64, y as f64]
    }

    fn fit(&mut self, rect: egui::Rect, stock: Option<ModelStats>) {
        let mut bounds: Option<(f64, f64, f64, f64)> = None;
        let mut include = |point: [f64; 2]| match bounds.as_mut() {
            Some((min_x, min_y, max_x, max_y)) => {
                *min_x = min_x.min(point[0]);
                *min_y = min_y.min(point[1]);
                *max_x = max_x.max(point[0]);
                *max_y = max_y.max(point[1]);
            }
            None => bounds = Some((point[0], point[1], point[0], point[1])),
        };
        if let Some(face) = self.face {
            for uv in face.outline {
                include(uv);
            }
        } else if let Some(stock) = stock {
            include(self.plane.project(stock.bbox.0));
            include(self.plane.project(stock.bbox.1));
        }
        for entity in &self.editor.entities {
            match entity {
                SketchEntity::Line { p0, p1 } => {
                    include(*p0);
                    include(*p1);
                }
                SketchEntity::Circle { center, radius } => {
                    include([center[0] - radius, center[1] - radius]);
                    include([center[0] + radius, center[1] + radius]);
                }
                SketchEntity::Arc {
                    start,
                    through,
                    end,
                } => {
                    include(*start);
                    include(*through);
                    include(*end);
                    if let Ok(points) = arc_polyline(*start, *through, *end, ARC_SEGMENTS) {
                        for point in points {
                            include(point);
                        }
                    }
                }
            }
        }
        if let Some((min_x, min_y, max_x, max_y)) = bounds {
            let width = (max_x - min_x).max(1e-3);
            let height = (max_y - min_y).max(1e-3);
            let margin = if self.editor.dimensions.is_some() {
                egui::vec2(252.0, 238.0)
            } else {
                egui::Vec2::splat(80.0)
            };
            let available_width = (rect.width() - margin.x).max(32.0) as f64;
            let available_height = (rect.height() - margin.y).max(32.0) as f64;
            let scale = (available_width / width)
                .min(available_height / height)
                .clamp(Self::MIN_SCALE as f64, Self::MAX_SCALE as f64);
            self.px_per_mm = scale as f32;
            let center_x = (min_x + max_x) / 2.0;
            let center_y = (min_y + max_y) / 2.0;
            self.pan = egui::vec2(
                -(center_x as f32) * self.px_per_mm,
                (center_y as f32) * self.px_per_mm,
            );
        } else {
            self.px_per_mm = 4.0;
            self.pan = egui::Vec2::ZERO;
        }
        self.fitted = true;
    }

    fn zoom_at(&mut self, rect: egui::Rect, cursor: egui::Pos2, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let world = self.to_world(rect, cursor);
        let new_scale = (self.px_per_mm * factor).clamp(Self::MIN_SCALE, Self::MAX_SCALE);
        self.px_per_mm = new_scale;
        let center = rect.center();
        self.pan = egui::vec2(
            cursor.x - center.x - world[0] as f32 * new_scale,
            cursor.y - center.y + world[1] as f32 * new_scale,
        );
    }
}
impl QcApp {
    // ---- интерактивный 2D-эскиз ----

    /// Активен ли режим 2D-эскиза.
    pub fn is_sketch_mode(&self) -> bool {
        self.sketch.is_some()
    }

    /// Текущий редактор эскиза (только для чтения), если режим активен.
    pub fn sketch(&self) -> Option<&SketchEditor> {
        self.sketch.as_ref().map(|session| &session.editor)
    }

    /// Изменяемый редактор эскиза — для тестов и внешнего кода.
    pub fn sketch_editor_mut(&mut self) -> Option<&mut SketchEditor> {
        self.sketch
            .as_mut()
            .filter(|session| session.saved_edit.is_none())
            .map(|session| &mut session.editor)
    }

    pub(super) fn editing_saved_sketch(&self) -> bool {
        self.sketch
            .as_ref()
            .is_some_and(|session| session.saved_edit.is_some())
    }

    /// Входит в режим 2D-эскиза. Если детали нет, эскиз начинается с пустого
    /// холста, а деталь будет создана при «Готово» из первого выдавливания.
    pub fn start_sketch(&mut self) {
        if self.sketch.is_some() {
            return;
        }
        self.dialog = Dialog::None;
        self.sketch = Some(SketchSession::new());
        self.studio.next_sketch_operation = StudioOperation::Extrude;
        self.studio_tab(StudioTab::Model);
        self.studio.inspector_visible = true;
        self.status = Status::Ok("Эскиз: рисуйте контур на сетке".to_string());
    }

    pub(super) fn start_sketch_from_selection(&mut self) {
        if self.studio.body_selected && self.studio.picked_point.is_some() {
            self.start_face_sketch();
        } else {
            self.start_sketch();
        }
    }

    fn can_enter_face_pick(&self) -> bool {
        self.operation.is_none()
            && self.failed_at.is_none()
            && self
                .face_probe
                .as_ref()
                .is_some_and(|p| p.supports_face_sketch())
            && self.sketch.as_ref().is_some_and(|s| {
                s.saved_edit.is_none()
                    && s.face.is_none()
                    && s.editor.entities.is_empty()
                    && s.editor.pending.is_empty()
                    && s.editor.history.is_empty()
                    && s.editor.redo.is_empty()
            })
    }

    pub(super) fn choose_sketch_face(&mut self) {
        if !self.can_enter_face_pick() {
            return;
        }
        self.sketch = None;
        self.studio.body_selected = true;
        self.editor.selected = None;
        self.studio.picked_point = None;
        if let Some(probe) = self.face_probe.as_mut() {
            probe.set_edge_mode(false);
            probe.choosing_support = true;
        }
        self.dirty = true;
        self.status = Status::Ok("Щёлкните по грани для эскиза. Esc — отмена.".into());
    }

    /// Explicit face action never falls back to the world XY plane on a stale pick.
    pub(super) fn start_face_sketch(&mut self) {
        let Some(face) = self.fresh_sketch_face() else {
            self.status = Status::Error(
                "Выберите грань исходного прямоугольного выдавливания заново или нажмите «Эскиз на базовой плоскости».".into(),
            );
            return;
        };
        self.start_sketch();
        if let Some(session) = self.sketch.as_mut() {
            session.face = Some(face);
            session.face_revision = Some(self.change_seq);
        }
        self.status = Status::Ok(format!(
            "Эскиз на грани {} · U/V от отмеченного угла",
            face.support.side.label()
        ));
    }

    /// Выходит из режима эскиза без создания фичи.
    pub fn cancel_sketch(&mut self) {
        let Some(session) = self.sketch.take() else {
            return;
        };
        if self.part.is_none() {
            self.status = Status::Empty;
        } else if session.saved_edit.is_some() {
            self.status = Status::Ok("Правка эскиза отменена. Деталь не изменена.".into());
        } else {
            self.status = Status::Ok("Эскиз отменён".to_string());
        }
    }

    /// «Готово»: собирает профиль из замкнутого контура и окружностей внутри,
    /// создаёт фичу [`FeatureKind::Extrude`] с точным профилем и выходит в
    /// 3D. При ошибке эскиза режим остаётся открытым, причина — в статусе.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если контур не замкнут/пуст, высота
    /// не положительна или построение фичи не удалось.
    pub fn finish_sketch(&mut self) -> Result<(), CadError> {
        let Some(session) = self.sketch.as_ref() else {
            return self.fail(CadError::InvalidParameter(
                "режим эскиза не активен".to_string(),
            ));
        };
        let height = session.editor.height;
        let kind = match session.extrusion_kind(self.change_seq) {
            Ok(kind) => kind,
            Err(err) => return self.fail(err),
        };
        if let Err(err) = validate_kind(&kind) {
            self.status = Status::Error(format!("Эскиз: {err}"));
            return Err(err);
        }

        if let Some(part) = self.part.clone() {
            let mut candidate = part;
            let index = match Self::insert_active_feature(
                &mut candidate,
                &mut self.eval_cache,
                kind,
                Some("Эскиз"),
            ) {
                Ok(index) => index,
                Err(message) => {
                    self.status = Status::Error(format!("Эскиз: {message}"));
                    return Err(CadError::InvalidParameter(message));
                }
            };
            self.commit_part(candidate, "эскиз: выдавливание")?;
            self.sketch = None;
            let _ = self.select_feature(Some(index));
            if self.failed_at.is_none()
                && let Some(volume) = self.volume()
            {
                self.status = Status::Ok(format!(
                    "Эскиз → выдавливание {height:.2} мм: объём {volume:.2} мм³"
                ));
            }
            return Ok(());
        }

        // Детали ещё нет — создаём её с первой фичей-выдавливанием.
        let mut part = crate::template::build_part("Деталь", vec![kind]);
        part.features[0].name = Some("Эскиз".to_string());
        self.eval_cache.clear();
        let report = self.eval_cache.evaluate_report(&part);
        if report.failed_at.is_some() {
            let message = match report.statuses.first() {
                Some(FeatureStatus::Error { message }) => message.clone(),
                _ => "выдавливание не построилось".to_string(),
            };
            self.status = Status::Error(format!("Эскиз: {message}"));
            return Err(CadError::InvalidParameter(message));
        }
        self.part = Some(part);
        self.sketch = None;
        self.undo_stack.clear();
        self.apply_report(report)?;
        self.mark_changed();
        let _ = self.select_feature(Some(0));
        if let Some(stats) = self.stats {
            self.camera.fit(stats.bbox);
        }
        let volume_text = self
            .volume()
            .map(|volume| format!(", объём {volume:.2} мм³"))
            .unwrap_or_default();
        self.status = Status::Ok(format!("Эскиз → выдавливание {height:.2} мм{volume_text}"));
        Ok(())
    }
}

impl QcApp {
    // Reuse the committed viewport mesh. Bound CPU projection work on
    // low-end machines; a failed/prefix result must not stand in for stock.
    fn sketch_stock(&self) -> Option<&MeshData> {
        self.mesh.as_ref().filter(|mesh| {
            self.part.is_some()
                && self.failed_at.is_none()
                && mesh.triangle_count() <= 8_192
                && mesh.positions.len() <= 24_576
        })
    }

    pub(super) fn fit_studio_sketch(&mut self) {
        if let Some(session) = self.sketch.as_mut() {
            session.fitted = false;
        }
    }

    pub(super) fn toggle_saved_sketch_alignment(&mut self, persistent: bool) {
        if let Some(session) = self.sketch.as_mut()
            && let Some(edit) = session.saved_edit.as_mut()
        {
            if session.editor.has_canvas_edits() {
                return;
            }
            session.dimensions = DimensionTool::default();
            session.slot = SlotTool::default();
            session.editor.set_tool(SketchTool::Select);
            edit.toggle_alignment(persistent);
            session.editor.entities = edit.projected_entities();
            session.message = None;
        }
    }

    pub(super) fn studio_sketch_inspector(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let c = self.studio.colors();
        let mut action = PanelAction::None;
        let has_body = self.solid().is_some();
        let can_show_stock = self.sketch_stock().is_some();
        let can_pick_face = self.can_enter_face_pick();
        let keys_active =
            self.dialog == Dialog::None && !self.palette_open && self.pending_unsaved.is_none();
        let Some(session) = self.sketch.as_mut() else {
            return action;
        };
        if session.editor.tool == SketchTool::Slot {
            return session.slot_inspector(ui, c, keys_active);
        }
        if session.dimension_inspector_active() {
            return session.dimension_inspector(ui, c);
        }
        if let Some(edit) = session.saved_edit.as_mut() {
            let (action, changed) = edit.inspector(ui, c, session.message.as_deref());
            if changed {
                session.editor.entities = edit.projected_entities();
                session.editor.redo.clear();
                session.message = None;
            }
            return action;
        }
        workbench::eyebrow(ui, "ЭСКИЗ  /  КОНТУР", c);
        ui.heading("Текущий эскиз");
        ui.horizontal(|ui| {
            if let Some(face) = session.face {
                ui.label("Опорная грань");
                ui.strong(face.support.side.label());
                let [u, v] = face.axis_labels();
                ui.weak(format!("· U {u} · V {v}"));
                return;
            }
            ui.label("Плоскость");
            egui::ComboBox::from_id_salt("qc-sketch-plane")
                .selected_text(session.plane.label())
                .show_ui(ui, |ui| {
                    for plane in SketchPlanePreset::ALL {
                        if ui
                            .selectable_value(&mut session.plane, plane, plane.label())
                            .changed()
                            && session.editor.entities.is_empty()
                            && session.editor.pending.is_empty()
                        {
                            session.fitted = false;
                        }
                    }
                });
            ui.weak("мм");
        });
        if can_pick_face && ui.button("Выбрать грань для эскиза").clicked() {
            return PanelAction::PickSketchFace;
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut session.snapping, "Привязки")
                .on_hover_text("Начало координат, точки, центры, горизонталь/вертикаль и шаг 1 мм. Alt временно отключает.");
            if session.face.is_some() {
                ui.checkbox(&mut session.show_stock, "Контур опорной грани")
                    .on_hover_text("Ориентир в координатах U/V. Границы не входят в профиль выступа.");
            } else if can_show_stock {
                ui.checkbox(&mut session.show_stock, "Силуэт детали")
                    .on_hover_text("Проекция существующего тела на плоскость эскиза. Только ориентир, без привязок к граням.");
            }
            if session.editor.tool == SketchTool::Line
                && ui.checkbox(&mut session.chain_lines, "Цепочка отрезков")
                    .on_hover_text("По одному щелчку на угол. Снимите флажок для независимых отрезков.")
                    .changed()
            {
                session.chain_first = None;
            }
        });
        ui.weak(session.step_hint(None));
        if !session.editor.entities.is_empty() {
            if ui
                .button("Размер на эскизе  D")
                .on_hover_text("Проставьте размеры уже нарисованных линий и окружностей.")
                .clicked()
            {
                session.choose_tool(SketchTool::Dimension);
            }
            session.constraint_badge(ui, c);
        }
        session.precision_ui(ui, c);
        ui.separator();
        let (lines, circles, arcs) = session.editor.counts();
        workbench::studio_property(ui, "Отрезков", lines.to_string(), c);
        workbench::studio_property(ui, "Окружностей", circles.to_string(), c);
        workbench::studio_property(ui, "Дуг", arcs.to_string(), c);
        ui.add_space(6.0);
        if !session.editor.entities.is_empty() {
            egui::CollapsingHeader::new("Элементы контура")
                .default_open(false)
                .show(ui, |ui| {
                    let mut delete = None;
                    for index in 0..session.editor.entities.len() {
                        let text = session.editor.entities[index].describe();
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .selectable_label(session.editor.selected == Some(index), text)
                                .clicked()
                            {
                                session.choose_tool(SketchTool::Select);
                                session.editor.selected = Some(index);
                            }
                            if ui.small_button("Удалить").clicked() {
                                delete = Some(index);
                            }
                        });
                    }
                    if let Some(index) = delete {
                        session.try_delete_entity(index);
                    }
                });
        }
        ui.separator();
        let next = self.studio.next_sketch_operation;
        ui.label(egui::RichText::new(next.label()).strong());
        if next == StudioOperation::Revolve {
            ui.weak(next.description());
        }
        if next == StudioOperation::Extrude {
            ui.horizontal(|ui| {
                ui.label("Расстояние, мм");
                ui.add(
                    egui::DragValue::new(&mut session.editor.height)
                        .speed(0.1)
                        .range(0.01..=100_000.0),
                );
            });
        }
        if session.face.is_some() {
            ui.label("Операция: выступ наружу от опорной грани");
        } else if has_body {
            ui.horizontal(|ui| {
                ui.label("Операция");
                egui::ComboBox::from_id_salt("qc-sketch-mode")
                    .selected_text(workbench::studio_mode_label(session.editor.mode))
                    .show_ui(ui, |ui| {
                        for mode in [Mode::Add, Mode::Cut, Mode::Intersect] {
                            ui.selectable_value(
                                &mut session.editor.mode,
                                mode,
                                workbench::studio_mode_label(mode),
                            );
                        }
                    });
            });
        }
        if let Some(message) = &session.message {
            ui.colored_label(c.error, message);
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if workbench::accent_button(ui, "К предпросмотру", c).clicked() {
                action = PanelAction::SketchDone;
            }
            if ui.button("Отмена").clicked() {
                action = PanelAction::SketchCancel;
            }
        });
        ui.add_space(8.0);
        ui.weak("Alt — временно без привязок. Ctrl+Z отменяет последнее действие в эскизе.");
        ui.weak("V выбор · L линия · R прямоугольник · C окружность · A дуга · D размер · P точный ввод.");
        action
    }

    /// Центральная 2D-область эскиза: сетка, оси, сущности, привязки и
    /// обработка мыши/клавиатуры.
    pub(crate) fn sketch_canvas(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let Some(mut session) = self.sketch.take() else {
            return PanelAction::None;
        };
        let keys_active =
            self.dialog == Dialog::None && !self.palette_open && self.pending_unsaved.is_none();
        let c = self.studio.colors();
        let mut action = PanelAction::None;
        let available = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(available, egui::Sense::click_and_drag());
        if rect.width() < 8.0 || rect.height() < 8.0 {
            session.vertex_drag.cancel();
            session.cancel_slot_drag();
            self.sketch = Some(session);
            return PanelAction::None;
        }
        let stock_bounds = self
            .sketch_stock()
            .and(self.stats)
            .filter(|_| session.show_stock && session.saved_edit.is_none());
        if !session.fitted {
            session.fit(rect, stock_bounds);
        }

        let drag_input = if session.slot_drag_input(ui, rect, &response, keys_active) {
            VertexDragInput::Owned
        } else {
            session.vertex_drag_input(ui, rect, &response, keys_active)
        };
        let tool_keys = keys_active
            && drag_input != VertexDragInput::Owned
            && !session.slot_keys(ui.ctx())
            && !session.dimension_keys(ui.ctx(), rect)
            && !ui.ctx().egui_wants_keyboard_input();
        if tool_keys && session.saved_edit.is_some() {
            if ui.input(|input| {
                input.modifiers == egui::Modifiers::NONE && input.key_pressed(egui::Key::V)
            }) {
                session.choose_tool(SketchTool::Select);
            } else if ui.input(|input| input.key_pressed(egui::Key::F)) {
                session.fit(rect, stock_bounds);
            } else if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                if let Some(edit) = session
                    .saved_edit
                    .as_mut()
                    .filter(|edit| edit.auxiliary_open())
                {
                    edit.return_to_numeric();
                    session.editor.entities = edit.projected_entities();
                    session.message = None;
                } else {
                    action = PanelAction::SketchCancel;
                }
            } else if ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                action = PanelAction::PreviewSavedSketch;
            }
        }

        // Sketch-local undo/redo has already been consumed by dimension_keys.
        if tool_keys && session.saved_edit.is_none() {
            let pressed = ui.ctx().input(|input| {
                [
                    egui::Key::L,
                    egui::Key::R,
                    egui::Key::C,
                    egui::Key::A,
                    egui::Key::V,
                    egui::Key::P,
                    egui::Key::F,
                    egui::Key::Escape,
                    egui::Key::Delete,
                    egui::Key::Enter,
                    egui::Key::E,
                ]
                .into_iter()
                .filter(|&key| input.modifiers == egui::Modifiers::NONE && input.key_pressed(key))
                .collect::<Vec<_>>()
            });
            for key in pressed {
                match key {
                    egui::Key::L => session.choose_tool(SketchTool::Line),
                    egui::Key::R => session.choose_tool(SketchTool::Rect),
                    egui::Key::C => session.choose_tool(SketchTool::Circle),
                    egui::Key::A => session.choose_tool(SketchTool::Arc),
                    egui::Key::V => session.choose_tool(SketchTool::Select),
                    egui::Key::P
                        if !matches!(
                            session.editor.tool,
                            SketchTool::Select | SketchTool::Dimension | SketchTool::Slot
                        ) =>
                    {
                        session.precision.open = true;
                        session.precision.focus_next = true;
                        ui.ctx().request_repaint();
                    }
                    egui::Key::F => session.fit(rect, stock_bounds),
                    egui::Key::Escape => {
                        if session.open_run().is_none() {
                            session.editor.escape();
                        }
                        session.chain_first = None;
                        session.message = None;
                    }
                    egui::Key::Delete => {
                        if let Some(index) = session.editor.selected {
                            session.try_delete_entity(index);
                        }
                    }
                    egui::Key::Enter | egui::Key::E => action = PanelAction::SketchDone,
                    _ => {}
                }
            }
        }

        // Пан: средняя или правая кнопка.
        if keys_active
            && (response.dragged_by(egui::PointerButton::Middle)
                || response.dragged_by(egui::PointerButton::Secondary))
        {
            session.pan += response.drag_delta();
        }

        // Зум колесом вокруг курсора.
        if keys_active
            && !session.vertex_drag.moving()
            && !session.slot_drag_captured()
            && (response.hovered()
                || (response.contains_pointer() && ui.input(|i| i.multi_touch().is_some())))
        {
            let (scroll, zoom) =
                ui.input(|state| (state.smooth_scroll_delta.y, state.zoom_delta()));
            let cursor = response.hover_pos().unwrap_or(rect.center());
            if let Some(touch) = ui.input(|state| state.multi_touch()) {
                session.pan += touch.translation_delta;
                session.zoom_at(rect, cursor, touch.zoom_delta);
            } else if (zoom - 1.0).abs() > 0.0001 {
                session.zoom_at(rect, cursor, zoom);
            } else if scroll != 0.0 {
                session.zoom_at(rect, cursor, (scroll * 0.0015).exp());
            }
        }

        // Alt временно отключает привязки, не меняя настроек эскиза.
        let bypass_snap = ui.input(|input| input.modifiers.alt);
        // Клик ЛКМ: выбор сущности или постановка точки с привязкой.
        if keys_active
            && drag_input == VertexDragInput::Unclaimed
            && response.clicked_by(egui::PointerButton::Primary)
            && let Some(pos) = response.interact_pointer_pos()
        {
            let world = session.to_world(rect, pos);
            if session.slot_canvas_click(rect, pos, world, bypass_snap) {
                // The slot owns its placement clicks and dimension callouts.
            } else if session.dimension_click(
                rect,
                pos,
                response.double_clicked() || response.triple_clicked(),
            ) {
                // Dimension labels take priority over underlying drawing tools.
            } else if let Some(edit) = session.saved_edit.as_mut() {
                let tolerance = SNAP_TOLERANCE_PX / f64::from(session.px_per_mm);
                if edit.alignment_open() {
                    if edit.pick_line(world, tolerance) {
                        session.editor.entities = edit.projected_entities();
                        session.message = None;
                    }
                } else {
                    edit.pick_anchor(world, tolerance);
                }
            } else {
                match session.editor.tool {
                    SketchTool::Select => {
                        session.editor.pick(world, session.px_per_mm as f64);
                        session.message = None;
                    }
                    _ => {
                        let point = session
                            .snap_at(world, bypass_snap)
                            .map_or(world, |snap| snap.pos);
                        match session.place_point(point) {
                            Ok(()) => session.message = None,
                            Err(message) => session.message = Some(message),
                        }
                    }
                }
            }
        }

        let hover_pos = response.hover_pos();
        let cursor_world = hover_pos.map(|pos| session.to_world(rect, pos));
        let hover_snap = cursor_world.and_then(|world| session.snap_at(world, bypass_snap));

        // A corrected draft must not still show the previous preview error
        // in the document status bar. Unrelated I/O errors remain visible.
        if session.message.is_none()
            && let Some(message) = session.blocked_preview.take()
            && matches!(&self.status, Status::Error(current) if current == &message)
        {
            self.status = Status::Ok("Эскиз обновлён".into());
        }

        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 0.0, c.canvas);
        if let Some(face) = session.face {
            if session.show_stock {
                let corners = face.outline.map(|uv| session.to_screen(rect, uv));
                painter.add(egui::Shape::convex_polygon(
                    corners.to_vec(),
                    c.canvas.lerp_to_gamma(c.accent, 0.16),
                    egui::Stroke::new(1.5, c.accent),
                ));
            }
        } else if stock_bounds.is_some()
            && let Some(body) = self.mesh.as_ref()
        {
            draw_stock_silhouette(&painter, rect, &session, body, c);
        }
        if self.studio.grid_visible {
            draw_sketch_grid(&painter, rect, &session, c);
        }
        if self.studio.axes_visible {
            draw_sketch_axes(&painter, rect, &session, c);
        }
        draw_sketch_entities(&painter, rect, &session, hover_snap, cursor_world, c);
        if let Some(edit) = &session.saved_edit
            && !session.vertex_drag.moving()
            && session.editor.tool != SketchTool::Slot
            && !session.dimension_inspector_active()
        {
            if edit.alignment_open() {
                if let Some(line) = edit.alignment_overlay() {
                    line.draw(&painter, |point| session.to_screen(rect, point), c);
                }
            } else if let Some((point, label)) = edit.highlighted_anchor() {
                let point = session.to_screen(rect, point);
                painter.circle_stroke(point, 6.0, egui::Stroke::new(1.5, c.primary));
                painter.text(
                    point + egui::vec2(8.0, -6.0),
                    egui::Align2::LEFT_BOTTOM,
                    label,
                    egui::FontId::monospace(12.0),
                    c.primary,
                );
            }
        }
        if let Some((point, hint)) = session.vertex_drag.hint(session.displayed_axes()) {
            let at = session.to_screen(rect, point);
            painter.circle_stroke(at, 7.0, egui::Stroke::new(2.0, c.primary));
            painter.text(
                at + egui::vec2(9.0, -8.0),
                egui::Align2::LEFT_BOTTOM,
                hint,
                egui::FontId::proportional(13.0),
                c.primary,
            );
        } else {
            session.draw_dimensions(&painter, rect, hover_pos, c);
        }
        session.draw_slot(&painter, rect, cursor_world, hover_snap, c);
        draw_sketch_overlay(&painter, rect, &session, cursor_world, hover_snap, c);
        session.dimension_field(ui, rect, keys_active, c);

        self.sketch = Some(session);
        action
    }
}

/// All projected triangles share an opaque tint: overlap never darkens
/// the silhouette and hidden surfaces cannot become selectable sketch data.
fn draw_stock_silhouette(
    painter: &egui::Painter,
    rect: egui::Rect,
    session: &SketchSession,
    body: &MeshData,
    c: workbench::StudioColors,
) {
    let tint = c.canvas.lerp_to_gamma(c.accent, 0.20);
    let mut mesh = egui::Mesh::default();
    mesh.vertices.reserve(body.positions.len());
    for &point in &body.positions {
        let pos = session.to_screen(rect, session.plane.project(point));
        if !pos.is_finite() {
            return;
        }
        mesh.colored_vertex(pos, tint);
    }
    mesh.indices.extend_from_slice(&body.indices);
    painter.add(mesh);
}

/// A 1–2–5 engineering grid sized for legibility in screen pixels.
fn grid_step(scale: f32) -> f64 {
    let target_step = 16.0 / f64::from(scale.max(0.0001));
    let decade = 10.0_f64.powf(target_step.log10().floor());
    [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|step| step * decade)
        .find(|step| *step >= target_step)
        .unwrap_or(10.0 * decade)
}

fn draw_sketch_grid(
    painter: &egui::Painter,
    rect: egui::Rect,
    session: &SketchSession,
    c: workbench::StudioColors,
) {
    let top_left = session.to_world(rect, rect.left_top());
    let bottom_right = session.to_world(rect, rect.right_bottom());
    let x_min = top_left[0].min(bottom_right[0]);
    let x_max = top_left[0].max(bottom_right[0]);
    let y_min = top_left[1].min(bottom_right[1]);
    let y_max = top_left[1].max(bottom_right[1]);

    let minor = grid_step(session.px_per_mm);
    let minor_color = c.border.gamma_multiply(0.40);
    let major_color = c.border.gamma_multiply(0.75);

    let x_start = (x_min / minor).floor() as i64;
    let x_end = (x_max / minor).ceil() as i64;
    if x_end - x_start <= 4000 {
        for index in x_start..=x_end {
            let x = index as f64 * minor;
            let is_major = index.rem_euclid(5) == 0;
            let stroke = egui::Stroke::new(
                if is_major { 1.0 } else { 0.5 },
                if is_major { major_color } else { minor_color },
            );
            painter.line_segment(
                [
                    session.to_screen(rect, [x, y_min]),
                    session.to_screen(rect, [x, y_max]),
                ],
                stroke,
            );
        }
    }
    let y_start = (y_min / minor).floor() as i64;
    let y_end = (y_max / minor).ceil() as i64;
    if y_end - y_start <= 4000 {
        for index in y_start..=y_end {
            let y = index as f64 * minor;
            let is_major = index.rem_euclid(5) == 0;
            let stroke = egui::Stroke::new(
                if is_major { 1.0 } else { 0.5 },
                if is_major { major_color } else { minor_color },
            );
            painter.line_segment(
                [
                    session.to_screen(rect, [x_min, y]),
                    session.to_screen(rect, [x_max, y]),
                ],
                stroke,
            );
        }
    }
}

fn draw_sketch_axes(
    painter: &egui::Painter,
    rect: egui::Rect,
    session: &SketchSession,
    c: workbench::StudioColors,
) {
    let origin = session.to_screen(rect, [0.0; 2]);
    let [u, v] = session.displayed_axes();
    let axis_color = |name| match name {
        "X" => egui::Color32::from_rgb(225, 123, 108),
        "Y" => egui::Color32::from_rgb(119, 190, 132),
        _ => egui::Color32::from_rgb(105, 163, 235),
    };
    let label = egui::FontId::monospace(12.0);
    if origin.x >= rect.left() && origin.x <= rect.right() {
        let color = axis_color(v);
        painter.line_segment(
            [
                egui::pos2(origin.x, rect.top()),
                egui::pos2(origin.x, rect.bottom()),
            ],
            egui::Stroke::new(1.35, color.gamma_multiply(0.67)),
        );
        painter.text(
            egui::pos2(origin.x + 7.0, rect.top() + 56.0),
            egui::Align2::LEFT_CENTER,
            v,
            label.clone(),
            color,
        );
    }
    if origin.y >= rect.top() && origin.y <= rect.bottom() {
        let color = axis_color(u);
        painter.line_segment(
            [
                egui::pos2(rect.left(), origin.y),
                egui::pos2(rect.right(), origin.y),
            ],
            egui::Stroke::new(1.35, color.gamma_multiply(0.67)),
        );
        painter.text(
            egui::pos2(rect.right() - 11.0, origin.y - 7.0),
            egui::Align2::RIGHT_BOTTOM,
            u,
            label.clone(),
            color,
        );
    }
    if rect.contains(origin) {
        painter.circle_filled(origin, 6.0, c.canvas);
        painter.circle_stroke(origin, 5.0, egui::Stroke::new(1.5, c.muted));
        painter.circle_filled(origin, 1.65, c.text);
        painter.text(
            origin + egui::vec2(9.0, 8.0),
            egui::Align2::LEFT_TOP,
            "0, 0",
            label,
            c.muted,
        );
    }
}

/// Рисует сущности эскиза, характерные точки, превью текущего инструмента и
/// маркер привязки.
fn draw_sketch_entities(
    painter: &egui::Painter,
    rect: egui::Rect,
    session: &SketchSession,
    hover_snap: Option<SnapResult>,
    cursor_world: Option<[f64; 2]>,
    c: workbench::StudioColors,
) {
    let normal = c.accent;
    let selected_color = c.primary;
    let preview_color = c.accent.gamma_multiply(0.58);
    let point_color = c.text;

    let locked = session.locked_curves();
    let entities = session
        .vertex_drag
        .ghost()
        .unwrap_or(&session.editor.entities);
    for (index, entity) in entities.iter().enumerate() {
        let selected = session.editor.selected == Some(index);
        let color = if selected {
            selected_color
        } else if locked(index) {
            c.text
        } else {
            normal
        };
        let stroke = egui::Stroke::new(if selected { 3.0 } else { 2.0 }, color);
        match entity {
            SketchEntity::Line { p0, p1 } => {
                painter.line_segment(
                    [session.to_screen(rect, *p0), session.to_screen(rect, *p1)],
                    stroke,
                );
            }
            SketchEntity::Circle { center, radius } => {
                let center_px = session.to_screen(rect, *center);
                let radius_px = *radius as f32 * session.px_per_mm;
                if radius_px.is_finite() && radius_px > 0.1 {
                    painter.circle_stroke(center_px, radius_px, stroke);
                }
            }
            SketchEntity::Arc {
                start,
                through,
                end,
            } => {
                if let Ok(points) = arc_polyline(*start, *through, *end, ARC_DISPLAY_SEGMENTS) {
                    for pair in points.windows(2) {
                        painter.line_segment(
                            [
                                session.to_screen(rect, pair[0]),
                                session.to_screen(rect, pair[1]),
                            ],
                            stroke,
                        );
                    }
                }
            }
        }
    }

    // Характерные точки: концы линий/дуг и центры окружностей.
    for entity in entities {
        let points: Vec<[f64; 2]> = match entity {
            SketchEntity::Line { p0, p1 } => vec![*p0, *p1],
            SketchEntity::Circle { center, .. } => vec![*center],
            SketchEntity::Arc {
                start,
                through,
                end,
            } => vec![*start, *through, *end],
        };
        for point in points {
            painter.circle_filled(session.to_screen(rect, point), 3.0, point_color);
        }
    }

    // Превью текущего элемента от незавершённых кликов до курсора.
    let snap_pos = hover_snap
        .map(|snap| snap.pos)
        .or(cursor_world)
        .or_else(|| {
            if session.precision.open
                && (!session.editor.pending.is_empty() || session.open_run().is_some())
            {
                session.numeric_placement().ok()
            } else {
                None
            }
        });
    if let Some(cursor) = snap_pos {
        let preview = egui::Stroke::new(1.5, preview_color);
        match session.editor.tool {
            SketchTool::Line => {
                let run = session.open_run();
                if let Some(run) = run.filter(|r| r.edges >= 2) {
                    let closing = run.closes(cursor);
                    painter.circle_stroke(
                        session.to_screen(rect, run.start),
                        if closing { 11.0 } else { 6.0 },
                        egui::Stroke::new(1.5, if closing { c.primary } else { c.accent }),
                    );
                }
                if let Some(p0) = session
                    .editor
                    .pending
                    .first()
                    .copied()
                    .or_else(|| run.map(|r| r.tail))
                {
                    painter.line_segment(
                        [session.to_screen(rect, p0), session.to_screen(rect, cursor)],
                        preview,
                    );
                }
            }
            SketchTool::Rect => {
                if let Some(&p0) = session.editor.pending.first() {
                    let corners = [p0, [cursor[0], p0[1]], cursor, [p0[0], cursor[1]]];
                    for corner in 0..4 {
                        painter.line_segment(
                            [
                                session.to_screen(rect, corners[corner]),
                                session.to_screen(rect, corners[(corner + 1) % 4]),
                            ],
                            preview,
                        );
                    }
                }
            }
            SketchTool::Circle => {
                if let Some(&center) = session.editor.pending.first() {
                    let radius = point_distance(center, cursor) as f32 * session.px_per_mm;
                    let center_px = session.to_screen(rect, center);
                    if radius.is_finite() && radius > 0.1 {
                        painter.circle_stroke(center_px, radius, preview);
                    }
                    painter.line_segment([center_px, session.to_screen(rect, cursor)], preview);
                }
            }
            SketchTool::Arc => match session.editor.pending.as_slice() {
                [start] => {
                    painter.line_segment(
                        [
                            session.to_screen(rect, *start),
                            session.to_screen(rect, cursor),
                        ],
                        preview,
                    );
                }
                [start, through] => {
                    if let Ok(points) = arc_polyline(*start, *through, cursor, ARC_DISPLAY_SEGMENTS)
                    {
                        for pair in points.windows(2) {
                            painter.line_segment(
                                [
                                    session.to_screen(rect, pair[0]),
                                    session.to_screen(rect, pair[1]),
                                ],
                                preview,
                            );
                        }
                    } else {
                        painter.line_segment(
                            [
                                session.to_screen(rect, *start),
                                session.to_screen(rect, *through),
                            ],
                            preview,
                        );
                        painter.line_segment(
                            [
                                session.to_screen(rect, *through),
                                session.to_screen(rect, cursor),
                            ],
                            preview,
                        );
                    }
                }
                _ => {}
            },
            SketchTool::Select | SketchTool::Dimension | SketchTool::Slot => {}
        }
    }

    // Маркер привязки.
    if let Some(snap) = hover_snap {
        let pos = session.to_screen(rect, snap.pos);
        match snap.kind {
            SnapKind::Point => {
                let color = egui::Color32::from_rgb(90, 220, 240);
                painter.circle_stroke(pos, 6.0, egui::Stroke::new(1.5, color));
                painter.line_segment(
                    [pos + egui::vec2(-9.0, 0.0), pos + egui::vec2(9.0, 0.0)],
                    egui::Stroke::new(1.0, color),
                );
                painter.line_segment(
                    [pos + egui::vec2(0.0, -9.0), pos + egui::vec2(0.0, 9.0)],
                    egui::Stroke::new(1.0, color),
                );
            }
            SnapKind::Center => {
                let color = egui::Color32::from_rgb(220, 120, 240);
                for corner in 0..4 {
                    let angle = std::f32::consts::FRAC_PI_2 * corner as f32;
                    let next = std::f32::consts::FRAC_PI_2 * (corner + 1) as f32;
                    let p0 = pos + egui::vec2(angle.cos(), angle.sin()) * 6.0;
                    let p1 = pos + egui::vec2(next.cos(), next.sin()) * 6.0;
                    painter.line_segment([p0, p1], egui::Stroke::new(1.5, color));
                }
            }
            SnapKind::Horizontal => {
                let color = egui::Color32::from_rgb(120, 220, 130);
                painter.line_segment(
                    [pos + egui::vec2(-9.0, 0.0), pos + egui::vec2(9.0, 0.0)],
                    egui::Stroke::new(2.0, color),
                );
            }
            SnapKind::Vertical => {
                let color = egui::Color32::from_rgb(120, 220, 130);
                painter.line_segment(
                    [pos + egui::vec2(0.0, -9.0), pos + egui::vec2(0.0, 9.0)],
                    egui::Stroke::new(2.0, color),
                );
            }
            SnapKind::Grid => {
                painter.circle_filled(pos, 2.5, egui::Color32::from_rgb(170, 180, 195));
            }
        }
    }
}

/// Строка состояния эскиза поверх холста: координаты курсора, длина текущего
/// сегмента, привязка, подсказки и сообщение об ошибке.
fn draw_sketch_overlay(
    painter: &egui::Painter,
    rect: egui::Rect,
    session: &SketchSession,
    cursor_world: Option<[f64; 2]>,
    hover_snap: Option<SnapResult>,
    c: workbench::StudioColors,
) {
    let [u, v] = session.displayed_axes();
    let step = grid_step(session.px_per_mm);
    let mut status = format!(
        "ЭСКИЗ  ·  {}  ·  {}  ·  шаг вида {step} мм",
        session.displayed_plane(),
        if session.saved_edit.is_some()
            && !matches!(
                session.editor.tool,
                SketchTool::Dimension | SketchTool::Slot
            )
        {
            "ПРАВКА"
        } else {
            session.editor.tool.label()
        },
    );
    if let Some(caption) = session.constraint_caption() {
        status.push_str("  ·  ");
        status.push_str(&caption);
    }
    let aligning = session
        .saved_edit
        .as_ref()
        .is_some_and(SavedSketchEdit::alignment_open);
    let persistent = session
        .saved_edit
        .as_ref()
        .is_some_and(SavedSketchEdit::persist_relation_open);
    let mut detail = if session.editor.tool == SketchTool::Slot {
        session.slot_hint().to_string()
    } else if let Some(hint) = session.dimension_hint() {
        hint
    } else if persistent {
        "ЛКМ выбирает отрезок · Черновик связи H/V".into()
    } else if aligning {
        "ЛКМ выбирает отрезок · Разовое выравнивание".into()
    } else if session.saved_edit.is_some() {
        "Черновик сохранённого контура · ЛКМ выбирает точку".into()
    } else {
        session
            .step_hint(hover_snap.map(|s| s.pos).or(cursor_world))
            .to_string()
    };
    if let Some([x, y]) = hover_snap.map(|snap| snap.pos).or(cursor_world) {
        detail.push_str(&format!("  ·  {u} {x:.2}  {v} {y:.2} мм"));
    }
    if let Some(snap) = hover_snap {
        detail.push_str(&format!("  ·  {}", snap.kind.label()));
    }
    painter.text(
        rect.left_top() + egui::vec2(12.0, 9.0),
        egui::Align2::LEFT_TOP,
        status,
        egui::FontId::monospace(13.0),
        c.accent,
    );
    painter.text(
        rect.left_top() + egui::vec2(12.0, 29.0),
        egui::Align2::LEFT_TOP,
        detail,
        egui::FontId::proportional(13.0),
        c.text,
    );
    if let Some(message) = &session.message {
        painter.text(
            rect.left_top() + egui::vec2(12.0, 50.0),
            egui::Align2::LEFT_TOP,
            message,
            egui::FontId::proportional(13.0),
            c.error,
        );
    }
    let hints = if session.editor.tool == SketchTool::Slot {
        "ЛКМ выбрать  ·  Enter подтвердить число  ·  Esc к выбору"
    } else if session.dimension_inspector_active() {
        "ЛКМ выбрать  ·  двойной щелчок по подписи: открыть  ·  Esc назад"
    } else if session
        .saved_edit
        .as_ref()
        .is_some_and(SavedSketchEdit::auxiliary_open)
    {
        "F вписать  ·  Esc к числовой правке"
    } else if session.saved_edit.is_some() {
        "D размер  ·  Enter предпросмотр правки  ·  Esc отменить"
    } else if rect.width() >= 500.0 {
        "ЛКМ точка  ·  СКМ/ПКМ пан  ·  колесо зум  ·  D размер  ·  P точный ввод  ·  Enter предпросмотр"
    } else {
        "D размер  ·  P точный ввод  ·  Enter предпросмотр"
    };
    painter.text(
        rect.left_bottom() + egui::vec2(12.0, -9.0),
        egui::Align2::LEFT_BOTTOM,
        hints,
        egui::FontId::proportional(11.5),
        c.muted,
    );
}
