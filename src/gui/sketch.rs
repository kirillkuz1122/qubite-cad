//! Интерактивный 2D-эскиз: редактор, сессия, типы сущностей/инструментов
//! и методы `QcApp` для режима эскиза.

use super::*;

/// Инструмент рисования в 2D-эскизе.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SketchTool {
    /// Выделение и удаление сущностей.
    Select,
    /// Отрезок по двум точкам.
    Line,
    /// Прямоугольник по двум противоположным углам.
    Rect,
    /// Окружность: центр и точка на радиусе.
    Circle,
    /// Дуга по трём точкам: начало, промежуточная, конец.
    Arc,
}

impl SketchTool {
    /// Подпись для панели инструментов.
    pub fn label(self) -> &'static str {
        match self {
            Self::Select => "Выделить",
            Self::Line => "Линия",
            Self::Rect => "Прямоугольник",
            Self::Circle => "Окружность",
            Self::Arc => "Дуга",
        }
    }

    /// Горячая клавиша инструмента (пустая у выделения).
    pub fn shortcut(self) -> &'static str {
        match self {
            Self::Select => "",
            Self::Line => "L",
            Self::Rect => "R",
            Self::Circle => "C",
            Self::Arc => "A",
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
    /// Дуга по трём точкам (хранится аналитически, для контура
    /// приближается ломаной из [`ARC_SEGMENTS`] сегментов).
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

/// Число сегментов, которыми дуга приближается ломаной.
pub const ARC_SEGMENTS: usize = 12;

/// Допуск сшивки концов линий в общий узел контура, мм.
const SKETCH_JOIN_TOL: f64 = 1.0e-6;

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
    /// Стек снимков сущностей для внутреннего undo (Ctrl+Z).
    history: Vec<Vec<SketchEntity>>,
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
            history: Vec::new(),
        }
    }

    fn push_history(&mut self) {
        self.history.push(self.entities.clone());
        if self.history.len() > UNDO_LIMIT {
            let excess = self.history.len() - UNDO_LIMIT;
            self.history.drain(0..excess);
        }
    }

    /// Переключает инструмент; незавершённый элемент сбрасывается.
    pub fn set_tool(&mut self, tool: SketchTool) {
        if self.tool != tool {
            self.pending.clear();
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
        arc_polyline(start, through, end, ARC_SEGMENTS)?;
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
        if !point[0].is_finite() || !point[1].is_finite() {
            return Err("Координаты должны быть конечными числами".to_string());
        }
        match self.tool {
            SketchTool::Select => {
                self.pending.clear();
                Ok(())
            }
            SketchTool::Line => {
                if self.pending.is_empty() {
                    self.pending.push(point);
                    self.last_point = Some(point);
                    Ok(())
                } else {
                    let p0 = self.pending[0];
                    self.add_line(p0, point)?;
                    self.pending.clear();
                    self.last_point = Some(point);
                    Ok(())
                }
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

    /// Esc: отменить незавершённый элемент; иначе выйти из инструмента; а в
    /// режиме выделения — снять выделение.
    pub fn escape(&mut self) {
        if !self.pending.is_empty() {
            self.pending.clear();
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
            return true;
        }
        if let Some(previous) = self.history.pop() {
            self.entities = previous;
            self.selected = None;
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
        self.push_history();
        self.entities.remove(index);
        self.selected = None;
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
                } => arc_polyline(*start, *through, *end, ARC_SEGMENTS)
                    .map(|points| {
                        points
                            .windows(2)
                            .map(|pair| distance_to_segment(point, pair[0], pair[1]))
                            .fold(f64::INFINITY, f64::min)
                    })
                    .unwrap_or(f64::INFINITY),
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

/// Приближает дугу по трём точкам ломаной из `segments` сегментов.
fn arc_polyline(
    start: [f64; 2],
    through: [f64; 2],
    end: [f64; 2],
    segments: usize,
) -> Result<Vec<[f64; 2]>, String> {
    let segments = segments.max(2);
    if point_distance(start, end) <= 1e-9 {
        return Err("Начало и конец дуги совпадают".to_string());
    }
    let (ax, ay) = (start[0], start[1]);
    let (bx, by) = (through[0], through[1]);
    let (cx, cy) = (end[0], end[1]);
    let cross = (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
    if cross.abs() <= 1e-9 {
        return Err("Три точки дуги лежат на одной прямой".to_string());
    }
    let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    if d.abs() <= 1e-12 {
        return Err("Три точки дуги лежат на одной прямой".to_string());
    }
    let a2 = ax * ax + ay * ay;
    let b2 = bx * bx + by * by;
    let c2 = cx * cx + cy * cy;
    let ux = (a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d;
    let uy = (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d;
    let ta = (ay - uy).atan2(ax - ux);
    let tb = (by - uy).atan2(bx - ux);
    let tc = (cy - uy).atan2(cx - ux);
    let two_pi = std::f64::consts::TAU;
    let ccw_through = (tb - ta).rem_euclid(two_pi);
    let ccw_end = (tc - ta).rem_euclid(two_pi);
    let sweep = if ccw_through <= ccw_end {
        ccw_end
    } else {
        ccw_end - two_pi
    };
    let radius = (ax - ux).hypot(ay - uy);
    let mut points = Vec::with_capacity(segments + 1);
    for step in 0..=segments {
        if step == 0 {
            points.push(start);
        } else if step == segments {
            points.push(end);
        } else {
            let t = step as f64 / segments as f64;
            let angle = ta + sweep * t;
            points.push([ux + radius * angle.cos(), uy + radius * angle.sin()]);
        }
    }
    Ok(points)
}

/// Состояние холста эскиза: редактор и параметры вида (пан/зум).
pub(crate) struct SketchSession {
    pub(super) editor: SketchEditor,
    /// Смещение начала координат от центра холста в пикселях.
    pan: egui::Vec2,
    /// Масштаб: пикселей на миллиметр.
    px_per_mm: f32,
    /// Был ли уже выполнен первичный «вписать».
    fitted: bool,
    /// Последняя ошибка ввода/подсказка инструмента.
    pub(super) message: Option<String>,
}

impl SketchSession {
    const MIN_SCALE: f32 = 0.2;
    const MAX_SCALE: f32 = 120.0;

    fn new() -> Self {
        Self {
            editor: SketchEditor::new(),
            pan: egui::Vec2::ZERO,
            px_per_mm: 4.0,
            fitted: false,
            message: None,
        }
    }

    fn to_screen(&self, rect: egui::Rect, point: [f64; 2]) -> egui::Pos2 {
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

    fn fit(&mut self, rect: egui::Rect) {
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
            let available_width = (rect.width() - 80.0).max(32.0) as f64;
            let available_height = (rect.height() - 80.0).max(32.0) as f64;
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
        self.sketch.as_mut().map(|session| &mut session.editor)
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

    /// Выходит из режима эскиза без создания фичи.
    pub fn cancel_sketch(&mut self) {
        if self.sketch.take().is_none() {
            return;
        }
        if self.part.is_none() {
            self.status = Status::Empty;
        } else {
            self.status = Status::Ok("Эскиз отменён".to_string());
        }
    }

    /// «Готово»: собирает профиль из замкнутого контура и окружностей внутри,
    /// создаёт фичу [`FeatureKind::Extrude`] (polygon/plate/circle) и выходит в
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
        let profile_result = match session.editor.build_profile() {
            Ok(result) => result,
            Err(message) => {
                let text = format!("Эскиз: {message}");
                self.status = Status::Error(text.clone());
                return Err(CadError::InvalidParameter(text));
            }
        };
        let height = session.editor.height;
        if !height.is_finite() || height <= 0.0 {
            let text = format!("Эскиз: высота должна быть положительной, получено {height}");
            self.status = Status::Error(text.clone());
            return Err(CadError::InvalidParameter(text));
        }
        let mode = session.editor.mode;
        let kind = FeatureKind::Extrude {
            profile: profile_result.profile,
            height,
            symmetric: false,
            on_plane: None,
            at: [0.0, 0.0, 0.0],
            mode,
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
    pub(super) fn fit_studio_sketch(&mut self) {
        if let Some(session) = self.sketch.as_mut() {
            session.fitted = false;
        }
    }

    pub(super) fn studio_sketch_inspector(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let c = self.studio.colors();
        let mut action = PanelAction::None;
        let has_body = self.solid().is_some();
        let Some(session) = self.sketch.as_mut() else {
            return action;
        };
        workbench::eyebrow(ui, "ЭСКИЗ  /  КОНТУР", c);
        ui.heading("Текущий эскиз");
        ui.colored_label(c.accent, "Плоскость XY · мм");
        ui.add_space(6.0);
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
                                session.editor.set_tool(SketchTool::Select);
                                session.editor.selected = Some(index);
                            }
                            if ui.small_button("Удалить").clicked() {
                                delete = Some(index);
                            }
                        });
                    }
                    if let Some(index) = delete {
                        session.editor.delete_entity(index);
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
        if has_body {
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
        ui.weak("ЛКМ рисует. СКМ или ПКМ перемещает вид. Колесо масштаба, F вписывает эскиз.");
        ui.weak("L линия · R прямоугольник · C окружность · A дуга · Enter предпросмотр.");
        ui.weak("Esc сбрасывает текущий элемент. Delete удаляет выделенный.");
        action
    }

    /// Центральная 2D-область эскиза: сетка, оси, сущности, привязки и
    /// обработка мыши/клавиатуры.
    pub(crate) fn sketch_canvas(&mut self, ui: &mut egui::Ui) -> PanelAction {
        let Some(mut session) = self.sketch.take() else {
            return PanelAction::None;
        };
        let keys_active = self.dialog == Dialog::None && !self.palette_open;
        let c = self.studio.colors();
        let mut action = PanelAction::None;
        let available = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(available, egui::Sense::click_and_drag());
        if rect.width() < 8.0 || rect.height() < 8.0 {
            self.sketch = Some(session);
            return PanelAction::None;
        }
        if !session.fitted {
            session.fit(rect);
        }

        // Клавиатура: инструменты, Esc/Delete/Ctrl+Z, F — вписать, Enter — готово.
        if keys_active && !ui.ctx().egui_wants_keyboard_input() {
            let (pressed, ctrl) = ui.ctx().input(|input| {
                let keys: Vec<egui::Key> = [
                    egui::Key::L,
                    egui::Key::R,
                    egui::Key::C,
                    egui::Key::A,
                    egui::Key::Z,
                    egui::Key::F,
                    egui::Key::Escape,
                    egui::Key::Delete,
                    egui::Key::Enter,
                    egui::Key::E,
                ]
                .into_iter()
                .filter(|&key| input.key_pressed(key))
                .collect();
                let ctrl = input.modifiers.ctrl || input.modifiers.command;
                let keys = if input.modifiers.alt || input.modifiers.shift {
                    Vec::new()
                } else if ctrl {
                    keys.into_iter()
                        .filter(|key| *key == egui::Key::Z)
                        .collect()
                } else {
                    keys
                };
                (keys, ctrl)
            });
            for key in pressed {
                match key {
                    egui::Key::L => session.editor.set_tool(SketchTool::Line),
                    egui::Key::R => session.editor.set_tool(SketchTool::Rect),
                    egui::Key::C => session.editor.set_tool(SketchTool::Circle),
                    egui::Key::A => session.editor.set_tool(SketchTool::Arc),
                    egui::Key::Z if ctrl => {
                        session.editor.undo();
                    }
                    egui::Key::Z => {}
                    egui::Key::F => session.fit(rect),
                    egui::Key::Escape => {
                        session.editor.escape();
                        session.message = None;
                    }
                    egui::Key::Delete => {
                        session.editor.delete_selected();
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
        if keys_active && response.hovered() {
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

        // Клик ЛКМ: выбор сущности или постановка точки с привязкой.
        if keys_active
            && response.clicked_by(egui::PointerButton::Primary)
            && let Some(pos) = response.interact_pointer_pos()
        {
            let world = session.to_world(rect, pos);
            match session.editor.tool {
                SketchTool::Select => {
                    session.editor.pick(world, session.px_per_mm as f64);
                    session.message = None;
                }
                _ => {
                    let snapped = session.editor.snap(world, session.px_per_mm as f64);
                    match session.editor.click_at(snapped.pos) {
                        Ok(()) => session.message = None,
                        Err(message) => session.message = Some(message),
                    }
                }
            }
        }

        let hover_pos = response.hover_pos();
        let cursor_world = hover_pos.map(|pos| session.to_world(rect, pos));
        let hover_snap =
            cursor_world.map(|world| session.editor.snap(world, session.px_per_mm as f64));

        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 0.0, c.canvas);
        if self.studio.grid_visible {
            draw_sketch_grid(&painter, rect, &session, c, self.studio.axes_visible);
        }
        draw_sketch_entities(&painter, rect, &session, hover_snap, cursor_world, c);
        draw_sketch_overlay(&painter, rect, &session, cursor_world, hover_snap, c);

        self.sketch = Some(session);
        action
    }
}

/// Сетка 1 мм (крупная 10 мм) и оси X/Y на холсте эскиза.
fn draw_sketch_grid(
    painter: &egui::Painter,
    rect: egui::Rect,
    session: &SketchSession,
    c: workbench::StudioColors,
    show_axes: bool,
) {
    let scale = session.px_per_mm.max(0.0001);
    let top_left = session.to_world(rect, rect.left_top());
    let bottom_right = session.to_world(rect, rect.right_bottom());
    let x_min = top_left[0].min(bottom_right[0]);
    let x_max = top_left[0].max(bottom_right[0]);
    let y_min = top_left[1].min(bottom_right[1]);
    let y_max = top_left[1].max(bottom_right[1]);

    // A readable 1–2–5 engineering grid, scaled to the current view.
    let target_step = 16.0 / f64::from(scale);
    let decade = 10.0_f64.powf(target_step.log10().floor());
    let minor = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|step| step * decade)
        .find(|step| *step >= target_step)
        .unwrap_or(10.0 * decade);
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

    if show_axes && x_min <= 0.0 && x_max >= 0.0 {
        painter.line_segment(
            [
                session.to_screen(rect, [0.0, y_min]),
                session.to_screen(rect, [0.0, y_max]),
            ],
            egui::Stroke::new(1.5, egui::Color32::from_rgb(160, 80, 80)),
        );
    }
    if show_axes && y_min <= 0.0 && y_max >= 0.0 {
        painter.line_segment(
            [
                session.to_screen(rect, [x_min, 0.0]),
                session.to_screen(rect, [x_max, 0.0]),
            ],
            egui::Stroke::new(1.5, egui::Color32::from_rgb(80, 150, 95)),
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

    for (index, entity) in session.editor.entities.iter().enumerate() {
        let selected = session.editor.selected == Some(index);
        let color = if selected { selected_color } else { normal };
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
                if let Ok(points) = arc_polyline(*start, *through, *end, ARC_SEGMENTS) {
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
    for entity in &session.editor.entities {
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
    let snap_pos = hover_snap.map(|snap| snap.pos).or(cursor_world);
    if let Some(cursor) = snap_pos {
        let preview = egui::Stroke::new(1.5, preview_color);
        match session.editor.tool {
            SketchTool::Line => {
                if let Some(&p0) = session.editor.pending.first() {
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
                    if let Ok(points) = arc_polyline(*start, *through, cursor, ARC_SEGMENTS) {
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
            SketchTool::Select => {}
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
    let mut status = format!("Инструмент: {}", session.editor.tool.label());
    if let Some(world) = cursor_world {
        status.push_str(&format!(" · X: {:.2} мм  Y: {:.2} мм", world[0], world[1]));
    }
    if let Some(snap) = hover_snap {
        status.push_str(&format!(" · привязка: {}", snap.kind.label()));
        if let Some(&anchor) = session.editor.pending.last() {
            status.push_str(&format!(
                " · длина: {:.2} мм",
                point_distance(anchor, snap.pos)
            ));
        }
    }
    painter.text(
        rect.left_top() + egui::vec2(10.0, 8.0),
        egui::Align2::LEFT_TOP,
        status,
        egui::FontId::proportional(13.0),
        c.text,
    );
    if let Some(message) = &session.message {
        painter.text(
            rect.left_top() + egui::vec2(10.0, 28.0),
            egui::Align2::LEFT_TOP,
            message,
            egui::FontId::proportional(13.0),
            c.error,
        );
    }
    let hints = "ЛКМ — точка · ПКМ/СКМ — пан · колесо — зум · F — вписать · Enter — готово · Esc — отмена · Ctrl+Z — отменить";
    painter.text(
        rect.left_bottom() + egui::vec2(10.0, -8.0),
        egui::Align2::LEFT_BOTTOM,
        hints,
        egui::FontId::proportional(11.5),
        egui::Color32::from_gray(145),
    );
}
