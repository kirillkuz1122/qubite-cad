# 2D-скетчер с ограничениями: проект модуля `sketch`

**Статус:** исследование и проект, кода нет.
**Дата:** 2026-12-14.
**Контекст:** qubite-cad — параметрический CAD на Rust, ядро truck (чистый Rust B-rep).
Скетчер нужен как источник профилей для выдавливания/вращения и как основа
параметрической истории фич.

---

## 0. Краткий вывод

1. Модель данных — по образцу SolveSpace/planegcs: **плоский массив параметров**
   (`Vec<f64>`) + сущности, ссылающиеся на параметры индексами. Это даёт простой
   якобиан (столбец = индекс параметра) и дешёвое исключение закреплённых координат.
2. Решатель — **Levenberg–Marquardt** с минимально-норменным шагом для
   недоопределённых систем; диагностика — **rank-revealing QR** якобиана:
   `DOF = n − rank(J)`, лишние строки делятся на redundant/conflicting.
3. Готового зрелого Rust-крейта «под ключ» нет. Ближе всего `sketch-solver`
   (MIT/Apache, 4.6 тыс. строк, DOF и конфликтная диагностика) и `acs-solver`
   (MIT, 12.7 тыс. строк, DogLeg, эллипсы, сплайны). Оба из 2026, у обоих один
   автор — как фундамент рискованно, но как **эталон для дифференциального
   тестирования** — полезно.
4. Рекомендация: **свой решатель в `src/sketch/`** (2.5–3.5 тыс. строк, ~16 дней
   до рабочего MVP с 12 ограничениями), без C++/FFI и без GPL/LGPL-кода.
   `nalgebra`/`faer` — опционально, за feature-флагом.

---

## 1. Модель данных

### 1.1 Принципы

- **Всё выражается через точки.** Линия — две точки, дуга — центр + начало + конец,
  окружность — центр + радиус. Тогда `Coincident` — это два `PointId`, а общая
  вершина двух линий в модели задаётся явно (топология не «склеивается» решателем).
- **Параметры — единый пул.** Точка даёт 2 параметра `x, y`, радиус — 1. Внутри
  скрытых параметров (углы дуг) нет: угол дуги вычисляется из трёх точек, что
  убирает лишние степени свободы.
- **Размеры — числа в мм** на v1; позже — ссылка на выражение/параметр детали
  (`ExprId`), интерфейс это допускает (значение — отдельное поле).
- **Модель сериализуема** (serde), потому что скетч — часть `part.rs`-документа.

### 1.2 Типы

```rust
pub struct ParamId(pub u32);  pub struct PointId(pub u32);
pub struct EntityId(pub u32); pub struct ConstraintId(pub u32);

pub struct Point { pub x: ParamId, pub y: ParamId, pub fixed: bool }

pub enum Entity {
    Line  { a: PointId, b: PointId },
    /// центра+начало+конец; радиус = |start−center|,
    /// равенство |end−center| = |start−center| — внутреннее уравнение.
    Arc   { center: PointId, start: PointId, end: PointId },
    Circle { center: PointId, radius: ParamId },
}
```

Дуга из трёх точек (а не «центр + радиус + углы», как в FreeCAD) выбрана осознанно:
концы дуги — обычные точки, значит `Coincident` работает без «виртуальных» точек,
перетаскивание не схлопывает дугу, ноль лишних степеней свободы. Цена — одна
внутренняя строка `|e−c|² − |s−c|² = 0` на дугу.

### 1.3 Ограничения

```rust
pub enum Constraint {
    Coincident  { a: PointId, b: PointId },
    Horizontal  { line: EntityId },
    Vertical    { line: EntityId },
    Parallel    { a: EntityId, b: EntityId },
    Perpendicular { a: EntityId, b: EntityId },
    /// side фиксируется в момент создания по текущей геометрии
    Tangent     { a: EntityId, b: EntityId, side: TangencySide },
    Equal       { a: EntityId, b: EntityId },
    Concentric  { a: EntityId, b: EntityId },
    PointOn     { point: PointId, entity: EntityId },   // линия/окружность/дуга
    Midpoint    { point: PointId, line: EntityId },
    Symmetric   { a: PointId, b: PointId, axis: EntityId },
    // размерные
    Distance    { a: PointId, b: PointId, value: f64 },
    PointLineDistance { point: PointId, line: EntityId, value: f64 },
    Angle       { a: EntityId, b: EntityId, radians: f64 },
    Radius      { circle: EntityId, value: f64 },        // Circle и Arc
    Fix         { point: PointId, at: Option<[f64; 2]> },
}
pub enum TangencySide { External, Internal, Left, Right }
```

`TangencySide` обязателен: иначе решатель может «перепрыгнуть» на
противоположную касательную и развернуть профиль.

### 1.4 Уравнения

Обозначения: `p=(x_p,y_p)`, вектор линии `d=b−a`, `L=|d|`. Все остатки
нормированы в единицы длины (мм), чтобы одна толерантность работала и для
координат, и для углов. Производные считаются аналитически по тем же формулам.

| Ограничение | Ур. | Остаток |
|---|---|---|
| `Coincident(a,b)` | 2 | `x_a−x_b`, `y_a−y_b` |
| `Horizontal`/`Vertical` | 1 | `y_b−y_a` / `x_b−x_a` |
| `Parallel(l1,l2)` | 1 | `(d1×d2)/(L1·L2)` |
| `Perpendicular(l1,l2)` | 1 | `(d1·d2)/(L1·L2)` |
| `Distance(a,b,v)` | 1 | `|a−b| − v` |
| `PointLineDistance(p,l,v)` | 1 | `|d×(p−a)|/L − v` |
| `Angle(l1,l2,θ)` | 1 | `(d1×d2)cosθ − (d1·d2)sinθ)/(L1·L2)` = `sin(φ₂−φ₁−θ)` |
| `Tangent(line,circle)` | 1 | `(d×(c−a))/L − s·r`, `s=±1` из side |
| `Tangent(c1,c2)` | 1 | `|c1−c2| − (r1+r2)` внешн. / `− |r1−r2|` внутр. |
| `Equal(l1,l2)` / `Equal(r1,r2)` | 1 | `L1−L2` / `r1−r2` |
| `Radius(e,v)` | 1 | `r − v` |
| `Concentric(a,b)` | 2 | `x_c1−x_c2`, `y_c1−y_c2` |
| `PointOn(p,line)` | 1 | `(d×(p−a))/L` |
| `PointOn(p,circle/arc)` | 1 | `|p−c| − r` |
| `Midpoint(p,l)` / `Symmetric(a,b,axis)` | 2 | средние координаты; середина на оси + `(b−a)·d_axis=0` |
| `Fix(p)` | 2 | `x_p−x₀`, `y_p−y₀` |
| дуга (внутр.) | 1 | `|e−c|² − |s−c|²` |

Пример: прямоугольник из 4 линий с общими углами = 4 точки = 8 параметров;
`Fix` угла (2) + 2 `Horizontal` + 2 `Vertical` + 2 `Distance` (6) → 8 ур. → DOF 0.

### 1.5 Хранение

```rust
pub struct Sketch {
    params: Vec<f64>,                 // значения; ParamId = индекс
    points: Vec<Point>,
    entities: Vec<Entity>,
    constraints: Vec<(ConstraintId, Constraint)>,
    next_constraint: u32, next_entity: u32,
}
```
Параметры **не удаляются** (иначе поедут индексы); мёртвые слоты переиспользуются.
Id в рамках сессии не переиспользуются (удобно для undo/redo и диагностики).
Скетч живёт в 2D-плоскости (u,v); привязка к грани — на уровне `part.rs`.

---

## 2. Математика

### 2.1 Постановка

Свободные параметры `x ∈ Rⁿ` (закреплённые исключены), `f: Rⁿ→Rᵐ` — вектор
остатков (§1.4). Ищем `min_x ½‖f(x)‖²`. Якобиан `J=∂f/∂x` — **аналитический**
(численная аппроксимация теряет точность на касательных и стоит n вычислений f
на итерацию). Так же работают SolveSpace («equations in a symbolic algebra
system… solved by a modified Newton's method») и planegcs.

### 2.2 Newton → LM → DogLeg

Шаг Ньютона `J·Δx = −f` годится для квадратных систем. В общем случае —
**Levenberg–Marquardt**: `(JᵀJ + λ·diag(JᵀJ))·Δx = −Jᵀf`.

- `λ` по **gain ratio** `ρ = (‖f_k‖²−‖f_{k+1}‖²)/(Δxᵀ(λΔx − Jᵀf))`:
  `ρ>0.75 → λ/=3`, `ρ<0.25 → λ*=2` (Madsen–Nielsen–Tingleff, alg. 4.1–4.3).
- Старт `λ=1e-3·max(diag(JᵀJ))`, `max_iter=100`; останова: `max|f|<1e-10`
  (как `convergence`/`maxIter` в planegcs), либо `‖Δx‖<1e-12`, либо лимит итераций.

**DogLeg** (trust region) в planegcs есть, в ACS — основной: устойчивее к плохому
старту, но больше кода. На v1 достаточно LM.

**Недоопределённые системы** (`m<n` или `rank(J)<n`): нужен минимально-норменный шаг,
иначе свободные направления «уползают» на каждой итерации:
`Δx = −Jᵀ(λI + J·Jᵀ)⁻¹f`. Именно так решает недоопределённый якобиан и
`solve-space` («least squares sense… less surprising when dragging»), и
`sketch-solver` («damped minimal-norm steps leave unconstrained directions where
they were drawn»).

### 2.3 Степени свободы

`DOF = n − rank(J)` (ранг в сошедшейся точке). `rank` — **QR с выбором столбцов**
(rank-revealing), порог `|R_ii| < tol·|R_00|`, `tol≈1e-9`; плотный Хаусхолдер для
n≤500 — 150–250 строк и детерминизм. `dof=0` — полностью определён; `dof>0` —
недоопределён. Свободные параметры: из нуль-пространства J, либо (как FreeCAD) из
QR транспонированного якобиана `Jᵀ` — ведущие строки дают зафиксированные параметры.

SolveSpace делает проще и дороже: каждый параметр по очереди помечает тегом
`VAR_DOF_TEST` и пересчитывает ранг (`MarkParamsFree`, `rank==m` ⇒ свободен) —
O(n) QR. Для интерактива не годится, но годится как эталон «что можно двигать».

### 2.4 Диагностика пере-/недоопределённости

Схема из planegcs `System::diagnose`:
1. `J` в текущей точке, `rank` из QR по `Jᵀ` с полным выбором; `dof = n−rank`.
2. Если `m>rank`: строки (ограничения) в порядке добавления; линейно зависимая
   с `|f|<tol` — **redundant**, с `|f|>tol` — **conflicting**.
3. Конфликтной строке приписываем множество более ранних строк, от которых она
   зависит, — «группа конфликта» для UI.

Разница для пользователя: **недоопределён** — «не хватает N степеней», тяни мышью;
**избыточно** — «X дублирует Y», решение существует; **конфликт** — «X несовместимо
с Y», решения нет.

### 2.5 Стабилизация ветки

Нелинейная система многозначна (зеркальные/вывернутые дуги, касание с другой
стороны). Меры: (1) начальное приближение = текущий рисунок; (2) **continuation**
при провале — вести размеры от текущих к целевым малыми шагами, стартуя каждый раз
с предыдущего решения; (3) проверка ориентации после решения (знаки `cross`,
сторона касания), расхождение → откат; (4) фиксация `TangencySide` в ограничении.

### 2.6 Численные детали

- **Масштаб.** Координаты в мм; перед решением нормируем `x̃=x/s`, `s` — диагональ
  bbox (min 1 мм). Иначе при детали 1000 мм и допуске 1e-9 обусловленность
  `JᵀJ` падает на 6 порядков.
- **Два порога:** `residual_tol=1e-10` для сходимости, `diagnosis_tol=1e-6` для
  «совместно/конфликт» (как `convergenceRedundant` в planegcs) — иначе почти
  избыточные строки ложно конфликтуют.
- **Декомпозиция.** Двудольный граф «параметр—уравнение», связные компоненты
  решаются отдельно: скорость (O(k³) на k компонентах вместо O(n³)) + изоляция
  диагностики. Так в planegcs (`SubSystem`), `sketch-solver`, ACS.
- **Подстановка.** `Fix` и общие точки убирают параметры до решения (в planegcs —
  отдельный шаг «identification of equality constraints and parameter reduction»).
- **Детерминизм.** Нет HashMap в порядке обхода, фиксированный порядок ограничений,
  тригонометрия через `libm` под wasm — результат бит-в-бит одинаков на платформах
  (цель из `sketch-solver`; важно для того, чтобы сохранённый документ открывался
  одинаково).

---

## 3. Готовые Rust-библиотеки

Данные crates.io, дата проверки 2026-12-14; «возраст» — первая публикация.

### 3.1 Специализированные 2D-решатели

| Крейт | Версия | Лицензия | Загрузки | Возраст | Объём | Что внутри |
|---|---|---|---|---|---|---|
| [`sketch-solver`](https://crates.io/crates/sketch-solver) (neoscad) | 0.1.0 | MIT OR Apache-2.0 | ~1.2 тыс. | 10.2026, 1 релиз | 4.6 тыс. стр. | точки/линии/дуги/окружности, 17 типов ограничений, LM+GN, QR-диагностика DOF/redundant/conflict, continuation, детерминизм, wasm, без зависимостей |
| [`acs-solver`](https://crates.io/crates/acs-solver) (A. Bartolome) | 0.1.19 | MIT | ~2.8 тыс. | 10.2026, 16 релизов | 12.7 тыс. стр. | DogLeg, аналитические производные, компоненты, pre-solver, диагностика, drag soft-goal, эллипсы/сплайны, C ABI + WASM; прод. в Part3D |
| [`arael-sketch-solver`](https://crates.io/crates/arael-sketch-solver) | 0.10.1 | MIT | ~1.1 тыс. | 03.2026, 23 релиза | 15.3 тыс. стр. | надстройка над NLS-фреймворком `arael` (proc-macro AD, sparse Cholesky, GPU); для скетчера избыточен |
| [`ferrocad_sketch_solver`](https://crates.io/crates/ferrocad_sketch_solver) | 0.1.6 | **LGPL-2.1-or-later** | 26 | 11.2026 | — | LM + rank-revealing DOF; лицензия не подходит |
| [`brepkit-sketch`](https://crates.io/crates/brepkit-sketch) | 4.12.9 | **AGPL-3.0-only** | ~16 тыс. | 2026 | 3.7 тыс. стр. | DogLeg GCS в brepkit; AGPL — стоп-фактор, но полезен как референс |

Выводы:
- **`sketch-solver` — самый близкий по духу**: плоские данные, id-ссылки, без
  зависимостей, `sol.dof/free/conflicts/redundant` — ровно отчёт, который нужен UI.
  Но один релиз 0.1.0 и один автор → как зависимость рискован (bus factor), как
  **эталон для сравнения** наших решений — ценен.
- **`acs-solver` — самый функциональный из MIT** (эллипсы, сплайны, drag, WASM,
  реальное приложение). Тоже молод (2 месяца), API строково-ориентирован
  (`String`-id) — для нас неудобно и медленнее.
- `arael-sketch-solver` тянет целый фреймворк с макросами — лишний вес для 12 ограничений.
- `ferrocad` (LGPL) и `brepkit` (AGPL) несовместимы с MIT-распространением qubite-cad
  (при статической линковке Rust LGPL требует объектных файлов для пересборки).

### 3.2 Общая численная база

| Крейт | Версия | Лицензия | Загрузки | Комментарий |
|---|---|---|---|---|
| `nalgebra` | 0.35 | Apache-2.0 | ~111 млн | плотная/разр. линейная алгебра, `ColPivHouseholderQR`, SVD |
| `faer` | 0.24.4 | MIT | ~7 млн | быстрее nalgebra на росте, чистый Rust |
| `sprs` | 0.11.6 | MIT OR Apache-2.0 | ~10.8 млн | разреженные матрицы |
| `argmin` | 0.11 | MIT OR Apache-2.0 | ~6 млн | фреймворк оптимизации; для скетчера оверхед |
| `levenberg-marquardt` | 0.15 | MIT | ~1.7 млн | готовый LM на nalgebra; **нет** min-norm для m<n и DOF-диагностики → не подходит как есть |
| `levenberg-marquardt-sparse` | 0.2 | MIT | ~8.8 тыс. | sparse LM через PCG; для n<500 не нужен |
| `kurbo` | 0.13 | Apache OR MIT | ~86 млн | 2D-кривые, но дуги как кубики Безье — **не источник истины** для радиусов/касаний |
| `geo` | 0.34 | MIT OR Apache-2.0 | ~29 млн | 2D-алгоритмы; ограничений нет |

Вывод: `levenberg-marquardt` не даёт ни min-norm шага, ни диагностики, а LM-цикл —
это ~200 строк; писать самому дешевле, чем обходить чужой API. Линейную алгебру
можно взять у `nalgebra` (Apache-2.0 совместим с MIT) либо написать плотный QR
руками (как `sketch-solver`) ради детерминизма и нуля зависимостей.

### 3.3 C++-варианты (не брать, только референс)

- **SolveSpace / slvs** — GPL-3.0: копировать код нельзя, алгоритмы можно
  переизложить; тест-корпуса тоже GPL.
- **planegcs (FreeCAD)** — LGPL-2.1, ~450 КБ исходников (`GCS.cpp` 234 КБ,
  `Constraints.cpp` 91 КБ), ~13–15 тыс. строк C++. Есть Python-биндинги
  ([planegcs.readthedocs.io](https://planegcs.readthedocs.io/en/latest/)) и WASM.
  Для нас — источник идей; C++/Eigen противоречит цели «чистый Rust без C++».

### 3.4 Объём своего решателя

Ориентиры: `sketch-solver` 4.6 тыс. строк на 3 примитива/17 ограничений (без
зависимостей), `acs-solver` 12.7 тыс. на 7 примитивов + эллипсы/сплайны/C ABI/WASM.
Наш MVP (3 примитива, 12 ограничений, LM, QR-диагностика) — **2.5–3.5 тыс. строк**:

| Часть | Строк (оценка) |
|---|---|
| модель, id, serde | 350–450 |
| остатки + аналитические производные (12 ограничений + дуга) | 800–1000 |
| LM (damped, min-norm), масштаб, компоненты | 350–450 |
| QR с выбором столбцов, rank, DOF, redundant/conflict | 250–350 |
| конвертация в truck, обвязка ошибок | 200–250 |
| тесты (сценарии + property-тесты + эталоны) | 600–900 |

---

## 4. Предлагаемый API модуля `sketch`

```
src/sketch/
  mod.rs        // реэкспорт
  model.rs      // Sketch, Point, Entity, Constraint, id-типы
  equations.rs  // остатки и производные
  solve.rs      // LM, масштаб, компоненты
  diagnose.rs   // QR, rank, DOF, redundant/conflict
  error.rs      // SketchError
```

### 4.1 Публичный интерфейс

```rust
pub struct Sketch { /* params, points, entities, constraints */ }

impl Sketch {
    pub fn new() -> Self;

    // --- геометрия ---
    pub fn add_point(&mut self, at: [f64; 2]) -> PointId;
    pub fn add_line(&mut self, a: PointId, b: PointId) -> EntityId;
    pub fn add_arc(&mut self, center: PointId, start: PointId, end: PointId) -> EntityId;
    pub fn add_circle(&mut self, center: PointId, radius: f64) -> EntityId;

    pub fn point(&self, id: PointId) -> [f64; 2];
    pub fn set_point(&mut self, id: PointId, at: [f64; 2]);
    pub fn set_fixed(&mut self, id: PointId, fixed: bool);
    pub fn entity(&self, id: EntityId) -> Option<&Entity>;

    // --- ограничения ---
    pub fn add_constraint(&mut self, c: Constraint) -> Result<ConstraintId, SketchError>;
    pub fn remove_constraint(&mut self, id: ConstraintId) -> Result<(), SketchError>;
    pub fn constraints(&self) -> impl Iterator<Item = (ConstraintId, &Constraint)>;

    // --- решение ---
    pub fn solve(&mut self, opts: &SolveOptions) -> SolveReport;     // записывает координаты
    pub fn evaluate(&self, opts: &SolveOptions) -> SolveReport;      // только диагностика
    pub fn drag(&mut self, target: DragTarget, to: [f64; 2],
                opts: &SolveOptions) -> SolveReport;                 // тянуть, остальное жёстко
}

pub enum DragTarget { Point(PointId), Line(EntityId), Radius(EntityId) }
```

### 4.2 Опции и отчёт

```rust
pub struct SolveOptions {
    pub max_iterations: usize,   // 100
    pub residual_tol: f64,       // 1e-10, мм
    pub step_tol: f64,           // 1e-12
    pub diagnosis_tol: f64,      // 1e-6 — «совместно/конфликт»
    pub max_params: usize,       // предохранитель, 4096
    pub continuation: bool,      // true: откат + проводка размеров шагами
}
impl Default for SolveOptions { /* значения выше */ }

pub enum SolveStatus {
    Solved,
    Converged { max_residual: f64 },        // решение есть, остаток выше строгого допуска
    Failed(SolveFailure),
}
pub enum SolveFailure {
    NotConverged { max_residual: f64 },
    Conflicting { constraints: Vec<ConstraintId> },
    Degenerate(String),                     // нулевой радиус, совпавшие точки, NaN
    TooManyParams { params: usize, limit: usize },
}

pub struct SolveReport {
    pub status: SolveStatus,
    pub iterations: usize,
    pub max_residual: f64,
    pub dof: usize,                         // n − rank(J); 0 — полностью определён
    pub free_points: Vec<PointId>,          // что ещё можно двигать
    pub redundant: Vec<ConstraintId>,
    pub conflicting: Vec<ConstraintId>,
}
```

### 4.3 Внутренний контракт решателя

```rust
// equations.rs
pub(crate) struct CompiledSystem {
    pub n: usize,                       // свободных параметров после исключения fixed
    pub columns: Vec<ParamId>,          // столбец → ParamId (для отчёта и записи)
    pub equations: Vec<Equation>,
}
pub(crate) struct Equation {
    pub params: SmallVec<[usize; 6]>,
    pub eval: fn(&[f64], &mut Residual<'_>),   // остаток + производные, без аллокаций
}
pub(crate) fn compile(sketch: &Sketch) -> CompiledSystem;
pub(crate) fn components(sys: &CompiledSystem) -> Vec<Vec<usize>>;

// diagnose.rs
pub(crate) struct RankInfo { pub rank: usize, pub leading: Vec<usize>, pub dependent_rows: Vec<usize> }
pub(crate) fn rank_of(j: &Matrix, tol: f64) -> RankInfo;

// solve.rs
pub(crate) fn lm_solve(sys: &CompiledSystem, x: &mut [f64], o: &SolveOptions) -> LmOutcome;
pub(crate) fn min_norm_step(j: &Matrix, f: &[f64], lambda: f64) -> Vec<f64>;
```

### 4.4 Ошибки и стык с truck

```rust
#[derive(Debug, thiserror::Error)]
pub enum SketchError {
    #[error("unknown point id {0:?}")]      UnknownPoint(PointId),
    #[error("entity {0:?} is not a line")]  NotALine(EntityId),
    #[error("entity {0:?} has no radius")]  NotARadius(EntityId),
    #[error("constraint refers to incompatible entities")] IncompatibleEntities,
    #[error("invalid dimension value {0}")] InvalidValue(f64),
    #[error("duplicate constraint")]        DuplicateConstraint,
}
// в CadError добавляется #[error(transparent)] Sketch(#[from] SketchError).

// truck.rs — конвертация в B-rep
impl Sketch {
    pub fn to_point3(&self, id: PointId) -> truck_modeling::Point3;
    pub fn edge(&self, id: EntityId) -> Result<truck_modeling::Edge, SketchError>;
    pub fn wire(&self, ids: &[EntityId]) -> Result<truck_modeling::Wire, SketchError>;
}
```
`Line` → `builder::line(&v0,&v1)`; `Arc` → `builder::circle_arc(&v_start,&v_end,
ArcConstraint::Transit(точка_на_дуге))` (truck строит дугу по двум концам и
промежуточной точке); `Circle` → замкнутый `Wire` из двух полудуг. Плоскость
эскиза (`Matrix4`) — на уровне `part.rs`.

---

## 5. План реализации и риски

Оценки — рабочие дни одного разработчика, включая тесты, без UI.

| № | Шаг | Дни | Результат |
|---|---|---|---|
| 1 | Модель: id, `Sketch`, точки/линии/окружности, serde, инварианты | 1.5 | сериализуемая модель |
| 2 | Остатки+производные: Coincident, Horizontal, Vertical, Parallel, Perpendicular, Distance, Radius, Equal | 2.0 | 8 ограничений, проверка производных конечными разностями |
| 3 | LM: масштаб, damped-шаг, min-norm для m<n, критерии останова | 2.0 | решаются недо- и полностью определённые скетчи |
| 4 | Диагностика: QR с выбором столбцов, rank, dof, free_points, redundant/conflict | 2.0 | отчёт §4.2 |
| 5 | Дуги + Tangent, Concentric, PointOn, Midpoint, Symmetric, Angle | 2.5 | все 12 ограничений ТЗ |
| 6 | Драг soft-goal + continuation + проверка ориентации | 1.5 | перетаскивание не ломает скетч |
| 7 | Компоненты, подстановка fixed, производительность 200–500 пар. | 1.0 | < 5 мс на типовом скетче |
| 8 | Конвертация в truck (`edge`,`wire`), интеграция с `part.rs` | 1.5 | профиль выдавливается |
| 9 | Тесты: сценарии, property-тесты (инвариант к повороту/переносу), дифференциальное сравнение с `sketch-solver`/`acs-solver` | 2.0 | регрессия 30–50 сценариев |
| | **Итого MVP** | **16.0** | |
| 10 | Эллипсы, сплайны, размерные цепочки, выражения | 5–7 | после MVP |
| 11 | Sparse-решатель для n > 500 | 3–4 | по необходимости |

Календарь: **3–4 недели** на MVP (16 дней + буфер на отладку касаний и
диагностики), ещё 1–1.5 недели на эллипсы/сплайны.

| Риск | В·В | Что делаем |
|---|---|---|
| Ветка решения «переворачивается» при драге | выс., UX | continuation + фиксация `TangencySide` + сравнение ориентации; шаг 6 нельзя сокращать |
| Ложная диагностика (почти-избыточные) | выс. | два порога (1e-10/1e-6), тесты на границах |
| Касание вырождается (r→0, концы совпали) | ср. | проверка `Degenerate`, мин. радиус, ограничение шага |
| Плохая обусловленность на 0.1 мм / 10 м | ср. | нормировка по bbox |
| Ошибка в производной ловится поздно | ср. | одна функция на ограничение + проверка конечными разностями в тестах |
| API модели «протечёт» в UI | ср. | `Constraint` как данные; UI работает только через `SolveReport` |
| GPL/LGPL-загрязнение | низ. | не копировать код/тест-данные; сверять «чёрный ящик» |
| Захочется заменить на чужой решатель | низ. | `Sketch::solve` не зависит от внутренностей; `sketch-solver` подключить адаптером для сравнения |

**Решение сейчас:** свой решатель в `src/sketch/`, LM + QR-диагностика, без
внешних численных зависимостей на v1 (плотная алгебра руками — как в
`sketch-solver` — ради детерминизма и минимума зависимостей); `nalgebra` — позже,
за feature-флагом, если упрёмся в n > 300. `sketch-solver` и `acs-solver` —
эталоны для дифференциальных тестов, не зависимости.

---

## Источники

1. SolveSpace, «Technology: solving constraints» — <https://solvespace.com/tech.pl>
2. SolveSpace, `src/system.cpp` — <https://github.com/solvespace/solvespace/blob/master/src/system.cpp>
3. FreeCAD, `planegcs/GCS.cpp` (`solve_BFGS/LM/DL`, `diagnose`, QR по `Jᵀ`, `dofs=params−rank`) —
   <https://github.com/FreeCAD/FreeCAD/blob/main/src/Mod/Sketcher/App/planegcs/GCS.cpp>
4. FreeCAD, «Sketcher Solver Architecture» (PDF) —
   <https://devtalk.freecad.org/uploads/short-url/xvG2E1XGncM4SrjDeyohY25laqG.pdf>
5. planegcs Python-биндинги, документация — <https://planegcs.readthedocs.io/en/latest/>
6. «planegcs — Deep Technical Analysis» (дефолты `convergence=1e-10`, `maxIter=100`) —
   <https://github.com/lrakar/planegcs-analysis>
7. Madsen, Nielsen, Tingleff, «Methods for Non-Linear Least Squares Problems», 2nd ed., DTU 2004 —
   <https://www2.imm.dtu.dk/pubdb/pubs/3215-full.html>
8. Bettig, Hoffmann, «Geometric Constraint Solving in Parametric CAD», JCISE 11(2) 2011 —
   <https://www.cs.purdue.edu/cgvlab/www/resources/papers/Bettig-Comp_and_Info_Sci_in_Eng-2011-Geometric_Constraint_Solving_In_Parametric_CAD.pdf>
9. crates.io: `sketch-solver` / `acs-solver` / `arael-sketch-solver` / `ferrocad_sketch_solver` /
   `brepkit-sketch` / `levenberg-marquardt` / `nalgebra` / `faer` / `sprs` /
   `kurbo` / `geo` — <https://crates.io/crates/<имя>>
10. truck `truck-modeling::builder` (`line`, `circle_arc`, `ArcConstraint::Transit`) —
    локальная копия `/tmp/truck-ref/truck-modeling/src/builder.rs`