//! Раскладка нескольких деталей на столе (плита) — чистая геометрия без GUI.
//!
//! [`pack_plate`] принимает список габаритов [`PackItem`], стол `(X, Y)` и
//! зазор и возвращает позиции [`Placement`] в том же порядке, что и вход.
//! Используется и GUI-плитой (`qr`-окно «Плита»), и может быть вызвана из
//! любых инструментов, у которых есть только габариты готовых деталей.

use std::cmp::Ordering;

/// Габариты готовой детали для раскладки на столе, мм.
#[derive(Debug, Clone, PartialEq)]
pub struct PackItem {
    /// Имя детали (для сообщений об ошибках).
    pub name: String,
    /// Габарит по X, мм.
    pub width: f64,
    /// Габарит по Y, мм.
    pub depth: f64,
    /// Габарит по Z, мм (на раскладку по осям X/Y не влияет, но валидируется).
    pub height: f64,
}

impl PackItem {
    /// Короткий конструктор.
    pub fn new(name: impl Into<String>, width: f64, depth: f64, height: f64) -> Self {
        Self {
            name: name.into(),
            width,
            depth,
            height,
        }
    }
}

/// Положение детали на столе после раскладки.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// Левый нижний угол габарита детали по X, мм.
    pub x: f64,
    /// Левый нижний угол габарита детали по Y, мм.
    pub y: f64,
    /// Деталь повёрнута на 90° вокруг Z (X и Y габарита поменяны местами).
    pub rotated: bool,
}

impl Placement {
    /// Короткий конструктор.
    pub const fn new(x: f64, y: f64, rotated: bool) -> Self {
        Self { x, y, rotated }
    }
}

/// Допуск сравнения с размерами стола, мм.
const EPS: f64 = 1e-6;

/// Раскладывает детали на столе полочным (shelf) алгоритмом.
///
/// Порядок на входе сохраняется: `result[i]` соответствует `items[i]`. Внутри
/// детали сортируются по площади убыв. (при равенстве — по большей стороне,
/// затем по имени) и укладываются рядами по X: в текущем ряду, а если не
/// влезает — со следующего. Для каждой детали выбирается ориентация `rotated`
/// (90° вокруг Z), которая лучше вписывается: в новом ряду — та, что делает
/// ряд ниже (большая сторона вдоль X стола), в текущем — та, что не растягивает
/// ряд и занимает меньше ширины. Между деталями оставляется `gap` мм.
///
/// Если хотя бы одна деталь больше стола в обеих ориентациях или весь набор
/// не помещается в стол, возвращается ошибка с текстом, где перечислены
/// детали, которые не влезли, и их габариты.
///
/// # Errors
/// - неположительные/неконечные размеры стола или `gap < 0` — ошибка параметра;
/// - неположительные/неконечные габариты детали — ошибка с её именем;
/// - деталь больше стола или набор не помещается — ошибка со списком деталей.
pub fn pack_plate(items: &[PackItem], bed: (f64, f64), gap: f64) -> Result<Vec<Placement>, String> {
    let (bed_x, bed_y) = bed;
    if !bed_x.is_finite() || !bed_y.is_finite() || bed_x <= 0.0 || bed_y <= 0.0 {
        return Err("стол: размеры X×Y должны быть положительными конечными числами".to_string());
    }
    if !gap.is_finite() || gap < 0.0 {
        return Err(format!(
            "зазор между деталями должен быть неотрицательным конечным числом, получено {gap}"
        ));
    }

    let mut placements = vec![Placement::new(0.0, 0.0, false); items.len()];
    if items.is_empty() {
        return Ok(placements);
    }

    // Проверка габаритов и деталей, не влезающих ни в какой ориентации.
    let mut too_big: Vec<String> = Vec::new();
    for item in items {
        if !item.width.is_finite()
            || !item.depth.is_finite()
            || !item.height.is_finite()
            || item.width <= 0.0
            || item.depth <= 0.0
            || item.height <= 0.0
        {
            return Err(format!(
                "деталь «{}»: габариты X×Y×Z должны быть положительными конечными числами",
                item.name
            ));
        }
        let fits_any = (item.width <= bed_x + EPS && item.depth <= bed_y + EPS)
            || (item.depth <= bed_x + EPS && item.width <= bed_y + EPS);
        if !fits_any {
            too_big.push(format!(
                "«{}» ({:.1}×{:.1} мм)",
                item.name, item.width, item.depth
            ));
        }
    }
    if !too_big.is_empty() {
        return Err(format!(
            "на стол {bed_x:.1}×{bed_y:.1} мм не помещаются детали больше стола: {}",
            too_big.join(", ")
        ));
    }

    // Порядок раскладки: по площади убыв., при равенстве — по большей стороне.
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&a, &b| {
        let ia = &items[a];
        let ib = &items[b];
        let area_a = ia.width * ia.depth;
        let area_b = ib.width * ib.depth;
        area_b
            .partial_cmp(&area_a)
            .unwrap_or(Ordering::Equal)
            .then_with(|| {
                ib.width
                    .max(ib.depth)
                    .partial_cmp(&ia.width.max(ia.depth))
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| ia.name.cmp(&ib.name))
    });

    let (mut cursor_x, mut cursor_y, mut row_depth) = (0.0_f64, 0.0_f64, 0.0_f64);
    let mut failed: Vec<String> = Vec::new();

    for &idx in &order {
        let item = &items[idx];
        let (w, d) = (item.width, item.depth);
        let candidates: [(f64, f64, bool); 2] = [(w, d, false), (d, w, true)];

        let mut chosen = pick_orientation(
            candidates,
            (bed_x, bed_y),
            (cursor_x, cursor_y),
            row_depth,
            true,
        );
        if chosen.is_none() && cursor_x > EPS {
            // Не влезает в текущий ряд — пробуем начать новый, если деталь
            // вообще может поместиться в пустой ряд по ширине.
            let can_new_row = candidates
                .iter()
                .any(|&(ow, od, _)| ow <= bed_x + EPS && od <= bed_y + EPS);
            if can_new_row {
                cursor_y += row_depth + gap;
                cursor_x = 0.0;
                row_depth = 0.0;
            }
        }
        if chosen.is_none() {
            chosen = pick_orientation(
                candidates,
                (bed_x, bed_y),
                (cursor_x, cursor_y),
                row_depth,
                false,
            );
        }

        match chosen {
            Some((ow, od, rotated)) => {
                placements[idx] = Placement::new(cursor_x, cursor_y, rotated);
                cursor_x += ow + gap;
                row_depth = row_depth.max(od);
            }
            None => {
                failed.push(format!("«{}» ({:.1}×{:.1} мм)", item.name, w, d));
            }
        }
    }

    if !failed.is_empty() {
        return Err(format!(
            "на стол {bed_x:.1}×{bed_y:.1} мм не помещаются детали: {}",
            failed.join(", ")
        ));
    }
    Ok(placements)
}

/// Выбирает лучшую ориентацию детали для текущего (`current_row`) или нового
/// ряда: минимальная прибавка высоты ряда, затем ширина, затем без поворота.
fn pick_orientation(
    candidates: [(f64, f64, bool); 2],
    bed: (f64, f64),
    cursor: (f64, f64),
    row_depth: f64,
    current_row: bool,
) -> Option<(f64, f64, bool)> {
    let (bed_x, bed_y) = bed;
    let (cursor_x, cursor_y) = cursor;
    let mut best: Option<(f64, f64, bool)> = None;
    let mut best_grade = (f64::INFINITY, f64::INFINITY, u8::MAX);
    for &(ow, od, rotated) in &candidates {
        let fits = if current_row {
            cursor_x + ow <= bed_x + EPS && cursor_y + row_depth.max(od) <= bed_y + EPS
        } else {
            ow <= bed_x + EPS && cursor_y + od <= bed_y + EPS
        };
        if !fits {
            continue;
        }
        let grade = if current_row {
            ((od - row_depth).max(0.0), ow, u8::from(rotated))
        } else {
            (od, ow, u8::from(rotated))
        };
        if grade < best_grade {
            best_grade = grade;
            best = Some((ow, od, rotated));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(name: &str, side: f64) -> PackItem {
        PackItem::new(name, side, side, side)
    }

    fn assert_inside_bed(placements: &[Placement], items: &[PackItem], bed: (f64, f64), gap: f64) {
        let (bed_x, bed_y) = bed;
        for (item, p) in items.iter().zip(placements) {
            let (w, d) = if p.rotated {
                (item.depth, item.width)
            } else {
                (item.width, item.depth)
            };
            assert!(p.x >= 0.0 && p.y >= 0.0, "p={p:?}");
            assert!(
                p.x + w <= bed_x + 1e-6,
                "правая граница {p:?} выходит за стол {bed_x}"
            );
            assert!(
                p.y + d <= bed_y + 1e-6,
                "верхняя граница {p:?} выходит за стол {bed_y}"
            );
        }
        // Никаких пересечений с учётом зазора.
        for i in 0..placements.len() {
            for j in i + 1..placements.len() {
                let rect_a = rect(&placements[i], &items[i]);
                let rect_b = rect(&placements[j], &items[j]);
                let separated = rect_a.0 + gap <= rect_b.0 + 1e-6
                    || rect_b.0 + gap <= rect_a.0 + 1e-6
                    || rect_a.1 + gap <= rect_b.1 + 1e-6
                    || rect_b.1 + gap <= rect_a.1 + 1e-6;
                assert!(
                    separated,
                    "детали «{}» и «{}» пересекаются без зазора ≥ {gap} мм: a={rect_a:?} b={rect_b:?}",
                    items[i].name, items[j].name
                );
            }
        }
    }

    fn rect(p: &Placement, item: &PackItem) -> (f64, f64) {
        // (x1 + w, y1 + d) — правый верхний угол.
        if p.rotated {
            (p.x + item.depth, p.y + item.width)
        } else {
            (p.x + item.width, p.y + item.depth)
        }
    }

    #[test]
    fn empty_plate_is_ok() {
        let result = pack_plate(&[], (250.0, 210.0), 3.0).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn three_cubes_fit_without_overlap() {
        let items = vec![
            cube("cube_a", 20.0),
            cube("cube_b", 20.0),
            cube("cube_c", 20.0),
        ];
        let placements = pack_plate(&items, (250.0, 210.0), 2.0).unwrap();
        assert_eq!(placements.len(), 3);
        assert_inside_bed(&placements, &items, (250.0, 210.0), 2.0);
        // Все три куба в первом ряду по X.
        assert_eq!(placements[0].y, placements[1].y);
        assert_eq!(placements[1].y, placements[2].y);
    }

    #[test]
    fn twenty_large_plates_do_not_fit() {
        let items: Vec<PackItem> = (0..20)
            .map(|i| cube(&format!("plate_{i}"), 100.0))
            .collect();
        let err = pack_plate(&items, (250.0, 210.0), 3.0).unwrap_err();
        assert!(err.contains("не помещаются"), "{err}");
        assert!(err.contains("«plate_19»"), "{err}");
        assert!(err.contains("100.0×100.0"), "{err}");
    }

    #[test]
    fn individual_plate_bigger_than_bed_errs_with_name() {
        let items = vec![PackItem::new("huge", 300.0, 200.0, 10.0)];
        let err = pack_plate(&items, (250.0, 210.0), 3.0).unwrap_err();
        assert!(err.contains("«huge»"), "{err}");
        assert!(err.contains("300.0×200.0"), "{err}");
    }

    #[test]
    fn rotation_and_rows_keep_inside_bed_with_gap() {
        // a — глубокая в Y (120), b — квадрат, c — мелкая. Сортируются по площади:
        // a (40×120), затем b (30×30), затем c (20×10).
        let items = vec![
            PackItem::new("c", 20.0, 10.0, 5.0),
            PackItem::new("b", 30.0, 30.0, 10.0),
            PackItem::new("a", 40.0, 120.0, 10.0),
        ];
        let placements = pack_plate(&items, (130.0, 100.0), 3.0).unwrap();
        assert_eq!(placements.len(), 3);
        // «a» ставится с поворотом: большая сторона (120) вдоль X стола,
        // а малая (40) вдоль Y — так ряд ниже.
        let pa = placements[2];
        assert!(pa.rotated, "ожидался поворот «a»: {pa:?}");
        assert_eq!((pa.x, pa.y), (0.0, 0.0));
        // «b» не влезает в первый ряд и уходит на новый ряд ниже.
        let pb = placements[1];
        assert!(pb.y > pa.y, "b должен перейти на новый ряд: {pb:?}");
        assert_inside_bed(&placements, &items, (130.0, 100.0), 3.0);
    }

    #[test]
    fn placements_map_back_to_input_order() {
        let items = vec![
            PackItem::new("small", 10.0, 10.0, 4.0),
            PackItem::new("big", 60.0, 40.0, 8.0),
        ];
        let placements = pack_plate(&items, (250.0, 210.0), 3.0).unwrap();
        // Индексы соответствуют входным: большая деталь раскладывается раньше
        // по площади и занимает первый ряд с нулевым углом.
        assert_eq!(placements[1].x, 0.0);
        assert_eq!(placements[1].y, 0.0);
        assert_inside_bed(&placements, &items, (250.0, 210.0), 3.0);
    }
}
