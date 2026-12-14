//! 2D-скетчер с ограничениями (MVP).
//!
//! Модель данных — плоский набор точек (`Vec<Point2>`), линии ссылаются на
//! точки индексами, ограничения — на точки и линии. Неизвестные решателя —
//! координаты всех точек (`x₀,y₀,x₁,y₁,…`), уравнения — остатки ограничений
//! в миллиметрах. Линия — просто пара точек: общей вершины у двух линий нет,
//! пока её не свяжет [`Constraint::Coincident`] (та же идея, что в
//! SolveSpace/planegcs, см. `docs/research/sketch-design.md`).
//!
//! Решатель — Levenberg–Marquardt с численным якобианом (центральные разности)
//! и демпфированием `JᵀJ + λ·dmax·I`. Демпфер кратен единичной матрице, поэтому
//! шаг лежит в `range(Jᵀ)` и свободные (недоопределённые) направления не
//! уползают: минимально-норменный шаг получается сам, без отдельного SVD/Schur.
//! Система линейных уравнений решается разложением Холецкого, число степеней
//! свободы — `2·Nточек − rank(J)`, где ранг считается гауссовым исключением с
//! полным выбором ведущего элемента.
//!
//! Что не сделано в этой версии (см. `docs/research/sketch-design.md`):
//! - аналитический якобиан (пока численный, O(n·m) вычислений остатков на
//!   итерацию — для скетчей до ~200 точек достаточно);
//! - декомпозиция на связные компоненты и continuation для «перевёрнутых»
//!   ветвей решения;
//! - диагностика redundant/conflicting по строкам (сейчас только общий
//!   `Err(CadError::SketchUnsatisfied)`, если остаток не сошёлся);
//! - нормировка масштаба сделана упрощённо: координаты делятся на максимум
//!   модуля координат (не на диагональ bbox).

use serde::{Deserialize, Serialize};

use crate::error::CadError;

/// Допуск сходимости по остаткам, мм: `max|fᵢ| ≤ RESIDUAL_TOL`.
pub const RESIDUAL_TOL: f64 = 1e-9;
/// Предел числа итераций решателя.
pub const MAX_ITERATIONS: u32 = 100;

/// Минимальный масштаб нормировки координат (мм).
const MIN_SCALE: f64 = 1.0;
/// Относительный порог численного ранга якобиана.
const RANK_TOL: f64 = 1e-9;
/// Внутренний предел попыток подобрать демпфер на одной итерации.
const MAX_DAMPING_TRIES: u32 = 40;

/// Точка на плоскости эскиза, мм.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point2 {
    /// Координата по X, мм.
    pub x: f64,
    /// Координата по Y, мм.
    pub y: f64,
}

impl Point2 {
    /// Создаёт точку с заданными координатами.
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// Евклидово расстояние до другой точки, мм.
    pub fn distance(self, other: Point2) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// Отрезок: индексы двух точек в [`Sketch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line2 {
    /// Индекс начальной точки.
    pub p0: usize,
    /// Индекс конечной точки.
    pub p1: usize,
}

/// Ограничение скетча.
///
/// Индексы — позиции в соответствующих массивах [`Sketch`] (точки/линии).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Constraint {
    /// Точки `a` и `b` совпадают (2 уравнения).
    Coincident { a: usize, b: usize },
    /// Линия горизонтальна: `y₁ − y₀ = 0` (1 уравнение).
    Horizontal { line: usize },
    /// Линия вертикальна: `x₁ − x₀ = 0` (1 уравнение).
    Vertical { line: usize },
    /// Расстояние между точками `a` и `b` равно `d` мм (1 уравнение).
    Distance { a: usize, b: usize, d: f64 },
    /// Точка `p` закреплена в том положении, в котором она была в момент
    /// добавления ограничения (2 уравнения).
    FixedPoint { p: usize },
}

/// Ограничение вместе с привязкой для `FixedPoint`.
///
/// Якорь снимается в [`Sketch::add_constraint`], потому что в самом
/// [`Constraint::FixedPoint`] по контракту хранится только индекс точки, а
/// «зафиксировать» значит «запомнить, где она сейчас».
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ConstraintEntry {
    constraint: Constraint,
    anchor: Point2,
}

/// 2D-скетч: точки, линии и ограничения.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sketch {
    points: Vec<Point2>,
    lines: Vec<Line2>,
    constraints: Vec<ConstraintEntry>,
}

/// Итог работы [`Sketch::solve`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SolveReport {
    /// Число принятых итераций решателя.
    pub iterations: u32,
    /// Максимальный по модулю остаток после решения, мм.
    pub residual: f64,
    /// Число степеней свободы: `2·Nточек − rank(J)`. `0` — скетч полностью
    /// определён, `> 0` — остаются свободные направления.
    pub dof: i32,
}

impl Sketch {
    /// Создаёт пустой скетч.
    pub fn new() -> Self {
        Self::default()
    }

    /// Добавляет точку и возвращает её индекс.
    pub fn add_point(&mut self, x: f64, y: f64) -> usize {
        self.points.push(Point2 { x, y });
        self.points.len() - 1
    }

    /// Добавляет линию по индексам двух точек и возвращает её индекс.
    ///
    /// Индексы не проверяются здесь (сигнатура без `Result`); ссылки на
    /// несуществующие точки или линии отсеиваются в [`Sketch::solve`] как
    /// [`CadError::InvalidParameter`].
    pub fn add_line(&mut self, p0: usize, p1: usize) -> usize {
        self.lines.push(Line2 { p0, p1 });
        self.lines.len() - 1
    }

    /// Добавляет ограничение. Для [`Constraint::FixedPoint`] запоминается
    /// текущее положение точки — оно и будет удерживаться при решении.
    pub fn add_constraint(&mut self, c: Constraint) {
        let anchor = match c {
            Constraint::FixedPoint { p } => self
                .points
                .get(p)
                .copied()
                .unwrap_or(Point2 { x: 0.0, y: 0.0 }),
            _ => Point2 { x: 0.0, y: 0.0 },
        };
        self.constraints.push(ConstraintEntry {
            constraint: c,
            anchor,
        });
    }

    /// Точка по индексу.
    pub fn point(&self, index: usize) -> Option<Point2> {
        self.points.get(index).copied()
    }

    /// Все точки скетча.
    pub fn points(&self) -> &[Point2] {
        &self.points
    }

    /// Линия по индексу.
    pub fn line(&self, index: usize) -> Option<Line2> {
        self.lines.get(index).copied()
    }

    /// Все линии скетча.
    pub fn lines(&self) -> &[Line2] {
        &self.lines
    }

    /// Все ограничения в порядке добавления.
    pub fn constraints(&self) -> impl Iterator<Item = &Constraint> {
        self.constraints.iter().map(|e| &e.constraint)
    }

    /// Перемещает точку (например, до решения или для «перетаскивания»).
    pub fn set_point(&mut self, index: usize, x: f64, y: f64) -> Result<(), CadError> {
        let total = self.points.len();
        let p = self.points.get_mut(index).ok_or_else(|| {
            CadError::InvalidParameter(format!(
                "set_point: точка #{index} не существует (всего {total})"
            ))
        })?;
        p.x = x;
        p.y = y;
        Ok(())
    }

    /// Решает систему ограничений и записывает найденные координаты в точки.
    ///
    /// Возвращает [`SolveReport`] при сходимости (`max|fᵢ| ≤ RESIDUAL_TOL`).
    /// Если система несовместна или решатель не сошёлся за
    /// [`MAX_ITERATIONS`] итераций, возвращается
    /// [`CadError::SketchUnsatisfied`], а координаты точек **не** меняются.
    /// Ссылки на несуществующие точки/линии и нечисловые значения дают
    /// [`CadError::InvalidParameter`].
    pub fn solve(&mut self) -> Result<SolveReport, CadError> {
        // Сначала валидация: даже пустой скетч с «висячей» ссылкой должен
        // вернуть ошибку, а не тихий успех.
        let sys = self.compile()?;
        let n = sys.n_params;
        let m = sys.rows.len();

        if n == 0 || m == 0 {
            return Ok(SolveReport {
                iterations: 0,
                residual: 0.0,
                dof: n as i32,
            });
        }

        // Нормированные координаты: x = координата_мм / scale.
        let mut x: Vec<f64> = Vec::with_capacity(n);
        for p in &self.points {
            x.push(p.x / sys.scale);
            x.push(p.y / sys.scale);
        }

        let mut f = sys.eval(&x);
        let mut cost = cost_of(&f);
        let mut iterations: u32 = 0;
        let mut lambda = 1e-3_f64;
        let mut last_step = f64::INFINITY;

        while iterations < MAX_ITERATIONS {
            let residual_mm = max_abs(&f) * sys.scale;
            if !residual_mm.is_finite() {
                return Err(CadError::SketchUnsatisfied(
                    "остаток перестал быть конечным числом (вырожденная геометрия)".into(),
                ));
            }
            if residual_mm <= RESIDUAL_TOL {
                break;
            }

            let jac = jacobian(&sys, &x);
            let (grad, normal) = normal_equations(&jac, &f, m, n);
            let dmax = (0..n).map(|i| normal[i * n + i]).fold(0.0, f64::max);
            if dmax <= 0.0 {
                // Все столбцы якобиана нулевые: двигаться некуда.
                break;
            }

            let mut accepted = false;
            for _ in 0..MAX_DAMPING_TRIES {
                // (JᵀJ + λ·dmax·I)·Δ = −Jᵀf — демпфер кратен I, поэтому шаг
                // остаётся в range(Jᵀ) (минимально-норменный).
                let mut a = normal.clone();
                let damp = lambda * dmax;
                for i in 0..n {
                    a[i * n + i] += damp;
                }
                let mut delta: Vec<f64> = grad.iter().map(|g| -g).collect();
                if !cholesky_solve(&mut a, n, &mut delta) {
                    lambda = (lambda * 10.0).min(1e6);
                    continue;
                }
                let step_max = max_abs(&delta);
                if !step_max.is_finite() {
                    lambda = (lambda * 10.0).min(1e6);
                    continue;
                }

                let x_new: Vec<f64> = (0..n).map(|i| x[i] + delta[i]).collect();
                let f_new = sys.eval(&x_new);
                let cost_new = cost_of(&f_new);
                if cost_new.is_finite() && cost_new < cost {
                    x = x_new;
                    f = f_new;
                    cost = cost_new;
                    lambda = (lambda * 0.3).max(1e-12);
                    last_step = step_max;
                    iterations += 1;
                    accepted = true;
                    break;
                }
                lambda = (lambda * 8.0).min(1e6);
            }

            if !accepted {
                break;
            }
            if last_step * sys.scale <= 1e-14 {
                break;
            }
        }

        let residual = max_abs(&f) * sys.scale;
        if residual.is_nan() || residual > RESIDUAL_TOL {
            return Err(CadError::SketchUnsatisfied(format!(
                "остаток {residual:.3e} мм после {iterations} итераций (допуск {RESIDUAL_TOL:.0e} мм)"
            )));
        }

        let jac = jacobian(&sys, &x);
        let rank = rank_of(&jac, m, n);
        let dof = n as i32 - rank as i32;

        if iterations > 0 {
            for (i, p) in self.points.iter_mut().enumerate() {
                p.x = x[2 * i] * sys.scale;
                p.y = x[2 * i + 1] * sys.scale;
            }
        }

        Ok(SolveReport {
            iterations,
            residual,
            dof,
        })
    }

    /// Проверяет индекс линии и её концов, возвращает линию.
    fn checked_line(&self, line: usize, what: &str) -> Result<Line2, CadError> {
        let l = self.lines.get(line).copied().ok_or_else(|| {
            CadError::InvalidParameter(format!(
                "{what}: линия #{line} не существует (всего {})",
                self.lines.len()
            ))
        })?;
        for (name, p) in [("p0", l.p0), ("p1", l.p1)] {
            self.checked_point(p, &format!("{what}.{name}"))?;
        }
        Ok(l)
    }

    /// Проверяет индекс точки.
    fn checked_point(&self, p: usize, what: &str) -> Result<(), CadError> {
        if p >= self.points.len() {
            return Err(CadError::InvalidParameter(format!(
                "{what}: точка #{p} не существует (всего {})",
                self.points.len()
            )));
        }
        Ok(())
    }

    /// Компилирует ограничения в плоский список уравнений и считает масштаб.
    fn compile(&self) -> Result<System, CadError> {
        let mut scale = MIN_SCALE;
        for (i, p) in self.points.iter().enumerate() {
            if !p.x.is_finite() || !p.y.is_finite() {
                return Err(CadError::InvalidParameter(format!(
                    "точка #{i}: координаты должны быть конечными числами, получено ({}, {})",
                    p.x, p.y
                )));
            }
            scale = scale.max(p.x.abs()).max(p.y.abs());
        }

        let mut rows: Vec<Row> = Vec::new();
        for entry in &self.constraints {
            match entry.constraint {
                Constraint::Coincident { a, b } => {
                    self.checked_point(a, "Coincident.a")?;
                    self.checked_point(b, "Coincident.b")?;
                    rows.push(Row::Diff { a, b, axis: 0 });
                    rows.push(Row::Diff { a, b, axis: 1 });
                }
                Constraint::Horizontal { line } => {
                    let l = self.checked_line(line, "Horizontal")?;
                    rows.push(Row::Diff {
                        a: l.p0,
                        b: l.p1,
                        axis: 1,
                    });
                }
                Constraint::Vertical { line } => {
                    let l = self.checked_line(line, "Vertical")?;
                    rows.push(Row::Diff {
                        a: l.p0,
                        b: l.p1,
                        axis: 0,
                    });
                }
                Constraint::Distance { a, b, d } => {
                    self.checked_point(a, "Distance.a")?;
                    self.checked_point(b, "Distance.b")?;
                    if !d.is_finite() || d < 0.0 {
                        return Err(CadError::InvalidParameter(format!(
                            "Distance: ожидается неотрицательное конечное расстояние, получено {d}"
                        )));
                    }
                    rows.push(Row::Distance {
                        a,
                        b,
                        target: d / scale,
                    });
                }
                Constraint::FixedPoint { p } => {
                    self.checked_point(p, "FixedPoint.p")?;
                    rows.push(Row::Fix {
                        p,
                        axis: 0,
                        target: entry.anchor.x / scale,
                    });
                    rows.push(Row::Fix {
                        p,
                        axis: 1,
                        target: entry.anchor.y / scale,
                    });
                }
            }
        }

        Ok(System {
            rows,
            n_params: 2 * self.points.len(),
            scale,
        })
    }
}

/// Одно уравнение системы в нормированных координатах.
#[derive(Debug, Clone, Copy)]
enum Row {
    /// Разность одноимённых координат: `x_a − x_b` (axis = 0) или `y_a − y_b`.
    Diff { a: usize, b: usize, axis: usize },
    /// `|p_b − p_a| − target`.
    Distance { a: usize, b: usize, target: f64 },
    /// `coord_p − target` (закреплённая координата).
    Fix { p: usize, axis: usize, target: f64 },
}

impl Row {
    /// Значение остатка (нормированные единицы).
    fn eval(&self, x: &[f64]) -> f64 {
        match *self {
            Row::Diff { a, b, axis } => x[2 * a + axis] - x[2 * b + axis],
            Row::Distance { a, b, target } => {
                let dx = x[2 * b] - x[2 * a];
                let dy = x[2 * b + 1] - x[2 * a + 1];
                dx.hypot(dy) - target
            }
            Row::Fix { p, axis, target } => x[2 * p + axis] - target,
        }
    }
}

/// Скомпилированная система: уравнения + размерность + масштаб.
struct System {
    rows: Vec<Row>,
    n_params: usize,
    scale: f64,
}

impl System {
    /// Вектор остатков для вектора параметров.
    fn eval(&self, x: &[f64]) -> Vec<f64> {
        self.rows.iter().map(|r| r.eval(x)).collect()
    }
}

/// Максимум модуля компонент вектора (0 для пустого).
fn max_abs(v: &[f64]) -> f64 {
    v.iter().fold(0.0_f64, |acc, x| acc.max(x.abs()))
}

/// Половина квадрата нормы: `½‖f‖²`.
fn cost_of(f: &[f64]) -> f64 {
    0.5 * f.iter().map(|v| v * v).sum::<f64>()
}

/// Численный якобиан (центральные разности), row-major `m × n`.
///
/// Шаг `h = cbrt(ε)·(1 + |xⱼ|)` балансирует ошибку усечения `O(h²)` и
/// округления `O(ε/h)`.
fn jacobian(sys: &System, x: &[f64]) -> Vec<f64> {
    let m = sys.rows.len();
    let n = x.len();
    let mut jac = vec![0.0; m * n];
    let mut probe = x.to_vec();
    for col in 0..n {
        let h = f64::EPSILON.cbrt() * (1.0 + x[col].abs());
        probe[col] = x[col] + h;
        let plus = sys.eval(&probe);
        probe[col] = x[col] - h;
        let minus = sys.eval(&probe);
        probe[col] = x[col];
        let inv = 0.5 / h;
        for row in 0..m {
            jac[row * n + col] = (plus[row] - minus[row]) * inv;
        }
    }
    jac
}

/// Градиент `Jᵀf` и нормальная матрица `JᵀJ` (симметричная, row-major `n × n`).
fn normal_equations(jac: &[f64], f: &[f64], m: usize, n: usize) -> (Vec<f64>, Vec<f64>) {
    let mut grad = vec![0.0; n];
    let mut normal = vec![0.0; n * n];
    for (row, &fr) in f.iter().enumerate().take(m) {
        let base = row * n;
        for i in 0..n {
            let ji = jac[base + i];
            if ji == 0.0 {
                continue;
            }
            grad[i] += ji * fr;
            for j in 0..=i {
                normal[i * n + j] += ji * jac[base + j];
            }
        }
    }
    for i in 0..n {
        for j in 0..i {
            normal[j * n + i] = normal[i * n + j];
        }
    }
    (grad, normal)
}

/// Решает `A·x = b` разложением Холецкого (in-place, `A` — симметричная
/// положительно определённая, row-major `n × n`). `false`, если матрица не
/// положительно определена или разложение вырождено.
fn cholesky_solve(a: &mut [f64], n: usize, b: &mut [f64]) -> bool {
    for i in 0..n {
        for j in 0..=i {
            let mut sum = a[i * n + j];
            for k in 0..j {
                sum -= a[i * n + k] * a[j * n + k];
            }
            if i == j {
                if sum.is_nan() || sum <= 0.0 || !sum.is_finite() {
                    return false;
                }
                a[i * n + j] = sum.sqrt();
            } else {
                let d = a[j * n + j];
                if d == 0.0 || !d.is_finite() {
                    return false;
                }
                a[i * n + j] = sum / d;
            }
        }
    }
    // Прямой ход: L·y = b.
    for i in 0..n {
        let mut sum = b[i];
        for k in 0..i {
            sum -= a[i * n + k] * b[k];
        }
        b[i] = sum / a[i * n + i];
    }
    // Обратный ход: Lᵀ·x = y.
    for i in (0..n).rev() {
        let mut sum = b[i];
        for k in (i + 1)..n {
            sum -= a[k * n + i] * b[k];
        }
        b[i] = sum / a[i * n + i];
    }
    b.iter().all(|v| v.is_finite())
}

/// Численный ранг матрицы `rows × cols` (row-major): гауссово исключение с
/// полным выбором ведущего элемента, порог `RANK_TOL · max|aᵢⱼ|`.
fn rank_of(m: &[f64], rows: usize, cols: usize) -> usize {
    let mut scale = 0.0_f64;
    for v in m {
        scale = scale.max(v.abs());
    }
    if scale == 0.0 || !scale.is_finite() {
        return 0;
    }
    let tol = RANK_TOL * scale;
    let mut a = m.to_vec();
    let lim = rows.min(cols);
    let mut rank = 0;
    for k in 0..lim {
        // Полный выбор ведущего элемента в подматрице k..rows × k..cols.
        let mut best = 0.0_f64;
        let (mut pi, mut pj) = (k, k);
        for i in k..rows {
            for j in k..cols {
                let v = a[i * cols + j].abs();
                if v > best {
                    best = v;
                    pi = i;
                    pj = j;
                }
            }
        }
        if best <= tol {
            break;
        }
        if pi != k {
            for j in 0..cols {
                a.swap(k * cols + j, pi * cols + j);
            }
        }
        if pj != k {
            for i in 0..rows {
                a.swap(i * cols + k, i * cols + pj);
            }
        }
        let pivot = a[k * cols + k];
        for i in (k + 1)..rows {
            let factor = a[i * cols + k] / pivot;
            if factor == 0.0 {
                continue;
            }
            for j in k..cols {
                a[i * cols + j] -= factor * a[k * cols + j];
            }
        }
        rank += 1;
    }
    rank
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cholesky_solves_spd_system() {
        // A = [[4, 1], [1, 3]], b = [1, 2] → x = [1/11, 7/11].
        let mut a = vec![4.0, 1.0, 1.0, 3.0];
        let mut b = vec![1.0, 2.0];
        assert!(cholesky_solve(&mut a, 2, &mut b));
        assert!((b[0] - 1.0 / 11.0).abs() < 1e-12, "x0 = {}", b[0]);
        assert!((b[1] - 7.0 / 11.0).abs() < 1e-12, "x1 = {}", b[1]);
    }

    #[test]
    fn cholesky_rejects_indefinite() {
        let mut a = vec![1.0, 2.0, 2.0, 1.0];
        let mut b = vec![1.0, 1.0];
        assert!(!cholesky_solve(&mut a, 2, &mut b));
    }

    #[test]
    fn rank_counts_independent_rows() {
        // [[1, 0], [0, 1], [1, 1]] — ранг 2.
        let m = vec![1.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        assert_eq!(rank_of(&m, 3, 2), 2);
        // Третья строка — сумма первых двух: ранг 2.
        let m = vec![1.0, 2.0, 3.0, 4.0, 4.0, 6.0];
        assert_eq!(rank_of(&m, 3, 2), 2);
        // Одна ненулевая строка.
        let m = vec![0.0, 0.0, 0.0, 0.0, 0.0, 5.0];
        assert_eq!(rank_of(&m, 3, 2), 1);
        // Нулевая матрица.
        assert_eq!(rank_of(&[0.0; 4], 2, 2), 0);
    }
}
