# Fillet / Chamfer в truck и план для qubite-cad

Дата: 2026-12-14. Источники прочитаны, ничего не компилировалось (задача read-only).

## Выводы в двух словах

- В published-крейтах, которые стоят в `qubite-cad` (`truck-shapeops 0.4.0`, `truck-geometry 0.5.0`, `truck-geotrait 0.4.0`), **fillet-модуля нет вообще**. Вся реализация живёт только в git master (ещё не опубликована) и тянет на себя неопубликованную же геометрию.
- Мастер даёт `simple_fillet` / `fillet_with_side`: **одно ребро**, у которого оба концевых **вершины смежны ровно с 3 гранями**. «Непрерывные цепочки не поддерживаются» — это прямо в доке модуля.
- **Chamfer (фаска) в 3D в truck не реализована.** Есть только 2D-фаска углов проволочных сечений в `truck-drafting` (`corner::chamfer`, `Point2`), к твёрдотельному ребру она неприменима.
- Реалистичный MVP: **фаска через булево вычитание** (вытянутый по ребру клин-профиль) — точно для прямых рёбер между плоскостями, ~пара дней. **Скругление** — то же самое, но профиль «арка», для прямого ребра даёт точную канавку из вытянутого профиля; почти катан-балл для прямых рёбер. Произвольные (гнутые) рёбра — НЕ делать в MVP.

---

## 1. Точный API `truck-shapeops::fillet` (git master)

Код: `/tmp/truck-ref/truck-shapeops/src/fillet/mod.rs` и `.../src/lib.rs`. Тесты: `.../truck-shapeops/tests/fillet.rs`.

Док-комментарий модуля (`src/lib.rs:35`):

```rust
/// Attaching fillet
///
/// # Current Status
/// Fillets can be applied to a single edge whose end vertices are each adjacent to exactly three faces.
/// Continuous edges are currently unsupported.
pub mod fillet;
```

Два публичных типа результата и две функции:

```rust
// mod.rs:169
pub struct SimpleFillet<C, S> {
    pub face0: Face<Point3, C, S>,   // подрезанная первая грань
    pub face1: Face<Point3, C, S>,   // подрезанная вторая грань
    pub fillet: Face<Point3, C, S>,  // новая грань скругления
}

// mod.rs:179
pub fn simple_fillet<C, S, R>(
    face0: &Face<Point3, C, S>,
    face1: &Face<Point3, C, S>,
    filleted_edge_id: EdgeID<C>,
    radius: R,                 // f64 или ScalarFunctionD1 (переменный по ребру)
    tol: f64,
) -> Option<SimpleFillet<C, S>>
where
    C: FilletedCurve<S>,
    S: FilletedSurface<C>,
    R: ScalarFunctionD1,
    PCurve<BSplineCurve<Point2>, S>: ToSameGeometry<C>,
    ApproxFilletSurface<S, S>: ToSameGeometry<S>;
```

Трейты-ограничения (`mod.rs:7` и `:28`):

```rust
pub trait FilletedCurve<S>: ParametricCurve3D + SearchNearestParameter<D1, Point=Point3>
    + BoundedCurve + Cut + Invertible + std::fmt::Debug {}
pub trait FilletedSurface<C>: ParametricSurface3D + SearchParameter<D2, Point=Point3> + Invertible {}
```

`fillet_with_side` (`mod.rs:339`) — тот же `simple_fillet` плюс опциональные боковые грани на концах (это и есть закрытие тела на вершинах с 3 гранями). Возвращает `FilletWithSide { simple_fillet, side0: Option<Face>, side1: Option<Face> }`.

Пример вызова — `tests/fillet.rs:138`:

```rust
let res = simple_fillet(&face0, &face1, shared_edge_id, 0.3, 0.001).unwrap();
let shell: Shell = [res.face0, res.face1, res.fillet].into();
```

И `tests/fillet.rs:233` (радиус переменный, `ScalarFunctionD1`):

```rust
let FilletWithSide { simple_fillet: SimpleFillet { face0, face1, fillet }, side1, .. } =
    fillet_with_side(&face[0], &face[1], edge[3].id(), None, Some(&face[2]), Radius, 0.001).unwrap();
```

### ⚠ Главный практический барьер: интеграция с `truck_modeling::Curve/Surface` невозможна

Функции требуют `PCurve<BSplineCurve<Point2>, S>: ToSameGeometry<C>` и `ApproxFilletSurface<S, S>: ToSameGeometry<S>`. `ToSameGeometry` — трейт из неопубликованного `truck-geotrait` (`/tmp/truck-ref/truck-geotrait/src/traits/mod.rs:90`). В published `truck-geotrait-0.4.0` этого трейта **нет** (grep пуст). Для `truck_modeling::Surface/Curve` таких impl нет даже в master (`/tmp/truck-ref/truck-modeling/src/geometry.rs` даёт только `Line→Curve`, `Plane→Surface` и т.п., но не `PCurve→Curve` и не `ApproxFilletSurface→Surface`).

Следствие: **нетёсовые обёртки-энумы нельзя дописать извне** (orphan rule — все три типа внешние). Поэтому тесты truck заводят собственную пару `enum Curve` / `enum Surface` (`tests/fillet.rs:18,52`) с ручными impl `ToSameGeometry`. Значит для использования филе в qubite-cad придётся либо заводить свой слой типов геометрии (как в тесте), либо ждать публикацию truck с уже готовыми impl в `truck-modeling`. Это отдельная работа, не «подключить и вызвать».

---

## 2. Алгоритм внутри и почему ограничения

Скругление строится как «катящийся шар» (rolling ball):

1. **`RbfSurface`** — параметрическая поверхность тора-канала: окружность-профиль (contact circle) катится вдоль ребра, касаясь обеих граней. Конструктор `RbfSurface::new(curve, surface0, surface1, radius)` в `/tmp/truck-ref/truck-geometry/src/decorators/rbf_surface/mod.rs:5`; геометрия точки касания — `rbf_surface/contact_circle.rs` + `rbf_surface/algo.rs`.
2. **`ApproxFilletSurface::approx_rolling_ball_fillet(...)`** (`decorators/af_surface.rs:352`) — аппроксимирует RbfSurface б(N)URBS-поверхностью: стартует с 3 контактных окружностей, до 16 итераций уточняет сетку узлов, пока расстояние не станет `< tol`. По обеим сторонам строятся p-кривые контакта на исходных гранях (`side_pcurve0/1`).
3. **`cut_face_by_curve`** (`mod.rs:48`) — каждый из двух смежных рёбер (front/back) находит пересечение p-кривой контакта с соседними рёбрами грани (`search_intersection_parameter`), обрезает их и собирает новый граничный цикл: `[new_front, fillet_edge, new_back]` вместо `[front, филлетируемое, back]`.
4. **`create_pcurve_edge`** (`mod.rs:131`) — боковые рёбра новой грани филе как p-кривые на её поверхности.

### Почему «ровно 3 грани» и «одно ребро»

- Чтобы `simple_fillet` дал тело из 3 граней (`face0, face1, fillet`), концы ребра должны куда-то «упереться». Если на конце вершины смежно **только 2 грани** (как у кромки тора/цилиндра), подрезать нечего — получается незамкнутый `Shell` с дырками на концах. Нужна **третья (боковая) грань** на каждом конце — её подрезает `fillet_with_side`. Отсюда и док-условие «концы смежны ровно с 3 гранями».
- Реализация ищет на каждой грани **пару** соседних рёбер `(front, back)` вокруг филлетируемого (`find_adjacent_edge`, `mod.rs:36`) и меняет `cut_face_by_curve` ровно 3 подряд идущих слота границы. Для «хвоста» ребра (обрыв на вершине без боковой грани) код просто не имеет пути — закрывающей геометрии нет.
- **Непрерывные цепочки** (несколько касающихся рёбер подряд, общая грань) не поддерживаются: стык двух филе на общей вершине требует угловой «заплатки» (corner blend) — её в truck нет. В мастер-коде это вынесено в комментарий `mod.rs:401` `// The following is a prototype implementation for multiple fillets.` и полностью выключено (`mod.rs:560` `//mod experiment;`).
- Прототип цепочек есть в `fillet/experiment.rs` (`fillet_along_wire`, `:767`), но он: жёстко завязан на `NurbsSurface<Vector4>`, требует замкнутой/незамкнутой простой wire (замкнутая — не реализована), требует равный радиус на концах секций (`radius(0).near2(&radius(1))`), а главное — выдаёт только «общую грань + грани филе», **не гарантируя замкнутого тела**. Это не готовое решение.
- **Ошибки вместо диагностики**: API возвращает `Option`, а внутри `vrange` (`mod.rs:210–232`) стоит `.unwrap()` на `search_contact_curve...` — при несошедшемся поиске будет паника, а не `None`. Документируем как риск.

---

## 3. Что можно сделать сейчас / что нельзя (MVP)

Реально проверить на опубликованной зависимости truck **нельзя ничего** — в `qubite-cad` (зависит от crates.io `0.4.0`) модуля `fillet` нет. Проверенное в master-тестах:

- ✅ `simple_fillet` для ребра между двумя (возможно криволинейными BSP/плоскостями) гранями — `tests/fillet.rs:78` (`create_simple_fillet`, триангуляция).
- ✅ `fillet_with_side` с обеими боковыми гранями на концах; `tests/fillet.rs:255` (`complex_surface`) **подтверждает замкнутость**: `assert_eq!(shell.shell_condition(), ShellCondition::Closed)` после склейки `face0, face1, side0, side1, fillet`.
- ✅ Переменный радиус по ребру (пример с `ScalarFunctionD1`, `0.3 + 0.3*t`).

Нельзя:

- ❌ цепочки касательных рёбер / скругление подряд («непрерывные рёбра не поддерживаются»);
- ❌ круговая кромка с 2 гранями на вершине разомкнута — тело не замыкается;
- ❌ фаски (chamfer) в 3D — нет ни в master, ни в published;
- ❌ угловые «заплатки» на вершинах (corner blend);
- ❌ гарантии самопересечения/«радиус больше, чем можно» — проверок нет.

---

## 4. Альтернативы и реалистичность

### 4.1 Фаска булевым вычитанием (рекомендуемый MVP — работает)

Для прямого ребра `e` между гранями `f0`, `f1` (плоскости):

1. Найти касательные/наклонные векторы в концах ребра; по расстояниям `d0`, `d1` отступить по `f0`/`f1` и построить **треугольный профиль** в сечении.
2. **Вытянуть профиль вдоль ребра** с запасом за концы (margin), получить «клин»-твёрдое тело (tool). Sweep — `truck_modeling::builder::tsweep` (уже используется в `main.rs`).
3. `Solid_result = and(body, invert(tool))` — фактически вычитание (в `truck-shapeops-0.4.0` есть `and`/`or`, `src/transversal/integrate/mod.rs:103,126`; отдельного `subtract` нет, вычитание = `and` с инвертированным инструментом).

Оценка реалистичности: **высокая**. Топология решается самим булеана; на вершине автоматически получается правильный митер без угловой заплатки; диагонали двойных расстояний не нужны. Риск — только булева робастность truck на вырожденных касаниях. Для box это точный и интуитивный путь. Нюанс: `qubite-cad/src/boolean.rs` сейчас заглушка (`//! Булевы операции (в разработке).`, 1 строка) — сначала нужно поднять рабочий слой булевых операций (обёртку над `and`/`or`) и тесты на робастность.

### 4.2 «Фаска» из truck-drafting — не подходит

`truck-drafting/src/corner.rs:129` `corner::chamfer(edge0, edge1, d0, d1)` — это **2D**-обработка углов проволочного контура (`TrimmableCurve2D`, `Point2`); применяется к эскизным кривым для последующего вытягивания, не к рёбрам 3D-тела. Может помочь при построении 2D-профиля инструмента для 4.1/4.3, но не закрывает задачу прямо.

### 4.3 Скругление булевым вычитанием через профиль «арка»

То же, что 4.1, но профиль — **дуга радиуса** с касательными к обеим граням (по две контрольные точки от каждой). Вытягиваем вдоль прямого ребра.

- **Прямое ребро между плоскостями** → вытянутый профиль есть **точный** катящийся канал (окружность постоянного сечения вдоль прямолинейной траектории) — совпадает с результатом `simple_fillet`. Реалистично, сложнее только в построении профиля-дуги.
- **Кривое ребро / неплоские грани** → профиль должен вращаться вместе с нормалью и кручением ребра; вытягивание по фиксированной оси даёт лишь приближение. Для общего случая нужен канальный патч / френе-рейфрейминг вдоль ребра — **сложность резко растёт**, в MVP не закладывать.

### 4.4 Порт кода филе из master / git-зависимость

- Порт: скопировать `fillet/mod.rs` + `rbf_surface/` + `af_surface.rs` + трейт `ToSameGeometry` (Apache-2.0). Объём ~1400 строк, но больше всего боли — **типовая обвязка**: понадобится своя пара `Curve/Surface`-энумов (см. §1) или доп. impl в `truck-modeling`, которых снаружи не дописать. С `truck_modeling::Curve/Surface` порт **не собирается** из-за orphan-impl. Оценка: 3–5 дней, результат = те же ограничения single-edge/3-грани, плюс вечная поддержка копии.
- Git-зависимость на master: `truck-shapeops = { git = ... }` + то же для `truck-geometry`, `truck-geotrait`, `truck-modeling` (все они меняются согласованно). Минус: неопубликованное API, риск поломок на каждом `cargo update`; chamfer всё равно нет. Быстрый прототип ради проверки филе — можно, как production-вариант — нет.

**Рекомендация:** фаска через булев профиль (4.1) первым — даёт заметную пользователю фичу без глубокой геометрии. Скругление прямого ребра профилем-аркой (4.3) — вторым. Порт rolling-ball из master — отложить до стабилизации truck или необходимости криволинейных рёбер.

---

## 5. Предлагаемый API модуля `fillet` в qubite-cad

Модуль `src/fillet.rs` (пока без зависимости от truck-master). Типы опираются на published truck, булевы — на собственную обёртку.

```rust
// qubite-cad
use truck_modeling::{Curve, Solid};

/// Селектор ребра: id рёбра + пара граней, которые оно разделяет.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct EdgeRef {
    pub edge_id: usize,        // truck EdgeID<Curve> (u64-счётчик)
    pub face0: usize,          // индексы граней в shell, делящих это ребро
    pub face1: usize,
}

#[derive(Clone, Debug)]
pub struct ChamferSpec {
    pub dist0: f64,      // срез по первой грани
    pub dist1: f64,      // срез по второй грани
    pub tolerance: f64,  // дефолт 1e-4
}

#[derive(Clone, Debug)]
pub struct FilletSpec {
    pub radius: f64,
    pub tolerance: f64,
}

/// Единая ошибка операций над телом.
#[derive(thiserror::Error, Debug)]
pub enum FilletError {
    #[error("ребро {0:?} не найдено в твердом теле")]
    EdgeNotFound(EdgeRef),
    #[error("у ребра {0:?} концевые вершины могут иметь не ровно 2 стороны; фаска требует прямых боковых граней")]
    AmbientGeometry,
    #[error("булева операция вернула {0} оболочек (ожидалось 1)")]
    BooleanUnexpectedShape(usize),
    #[error("геометрия не сошлась (truck вернул None): {0}")]
    NotConverged(&'static str),
}

/// Фаска одного прямого ребра между плоскостями — булевым вычитанием.
pub fn chamfer_edge(body: &Solid, edge: &EdgeRef, spec: &ChamferSpec) -> Result<Solid, FilletError>;

/// Скругление одного прямого ребра профилем-дугой — булевым вычитанием.
pub fn fillet_edge(body: &Solid, edge: &EdgeRef, spec: &FilletSpec) -> Result<Solid, FilletError>;

/// (позже, когда появится булев «обход всех рёбер») фаска N рёбер за один вычитание
/// инструмента = объединение клиньев. Углы-митеры получаются автоматически.
pub fn chamfer_edges(body: &Solid, edges: &[EdgeRef], spec: &ChamferSpec) -> Result<Solid, FilletError>;

// Хелпер, закрывающий дефицит truck: вычитание = and(body, invert(tool)).
pub(crate) fn subtract_impl(body: &Solid, tool: &Solid) -> Result<Solid, FilletError>;
```

Ключевые решения по API:

- Конкретные типы `truck_modeling::{Solid, Curve, EdgeID}` — не генерики `C/S`, чтобы не тащить сложную обвязку и не упираться в orphan-impl. Свою пару энумов заводим только если пойдём в порт rolling-ball.
- Селектор по индексам/id, а не по указателю, чтобы переживать булевы перестроения топологии (после `and` id рёбер меняются — об этом в доке).
- Ошибки — enum, а не `Option`: источники паник truck превращаем в `NotConverged`.

---

## 6. План и оценка

Этап 0 (предусловие): поднять рабочий слой булевых операций (`and`/`or` + `invert`, `src/boolean.rs` уже выделен) и добиться устойчивого `subtract` на box. **Оценка: 1–2 дня** + тесты на робастность.

Этап 1 — **фаска одного ребра** (`chamfer_edge`): профиль-клин, tsweep с margin, вычитание, замена топологии. Точная для box/плоских граней. **1–2 дня.** Достаточно для демо-фичи.

Этап 2 — **скругление прямого ребра** (`fillet_edge`): профиль-дуга + параметрический расчёт точек касания по `dist=d·(1−cosθ)/sinθ` и т.п.; вычитание. **2–3 дня.** Даёт точное филе для прямых рёбер между плоскостями.

Этап 3 — **несколько рёбер/углы**: объединение клиньев в один tool и один `and` → автоматические митеры на углах. Гнутые рёбра и неплоские грани — НЕ в скоупе. **2–4 дня.**

Этап 4 (опционально/на потом) — порт rolling-ball из truck master (4.4) для криволинейных рёбер, если появится потребность. **3–5 дней, без гарантий на замыкание тела.**

Промежуточный маркер: после Этапа 1 завести тест, где `Solid` с фаской успешно экспортируется в STEP и пере-парсится (как сейчас умеет `main.rs` с `box.stp`) — это сразу доказывает целостность топологии.

Итого: коридоры **2–4 дня** до работающей фаски одного ребра, **4–7 дней** до фаски+скругления прямого ребра без угловых сложностей. От truck-master филе на этом этапе не зависит.