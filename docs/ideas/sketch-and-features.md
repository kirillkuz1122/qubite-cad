# Скетчер и фичи: расширение до уровня Fusion

Статус: черновик для обсуждения · 2026-12-14
База: `src/part.rs` (Feature/Profile/SketchSpec/evaluate), `src/sketch.rs` (Point2, Sketch, Constraint, LM-решатель), `src/fillet.rs`, `src/boolean.rs`, `docs/SPEC.md`.
Ядро проверено по `~/.cargo/registry/src/*/cadrum-0.9.3` (`src/traits.rs`, `src/common/*`, `examples/`, `tests/`).
Смежное: `docs/research/sketch-design.md`, `docs/research/topological-naming.md` (§3.1 — селекторы), `open-questions.md` (§3 парсер, §4 свой решатель).

## 0. Что есть и что станет

| Область | Сейчас | Станет |
|---|---|---|
| Плоскость скетча | только XY, `at[2]` = высота | XY/XZ/YZ + `offset` вдоль нормали |
| Геометрия | точки + линии | + дуги, окружности, сплайны, construction |
| Ограничения | Coincident, Horizontal, Vertical, Distance, FixedPoint | + 13: Equal, Parallel, Perpendicular, Tangent, Concentric, Symmetric, Midpoint, Radius, Diameter, Angle, DistanceX/Y, PointOn |
| Размеры | числа | число или выражение из `parameters` |
| Контур | строго в порядке `lines`, один цикл | по связности, любой порядок, внешний контур + отверстия |
| Фичи | box/cylinder/sphere/cone, extrude, revolve, sketch_extrude, fillet_all, chamfer_all | + hole, shell, fillet/chamfer по рёбрам, linear/circular pattern, mirror, combine, press-pull, split, scale |

Принцип: всё, что есть в OCCT, делаем через `cadrum`, а не полигонами. Нативно есть `extrude(edges, dir)`, `revolve(edges, o, axis, angle)`, `shell(t, faces)`, `fillet_edges(r, edges)`, `chamfer_edges(d, edges)`, `offset(d, faces)`, `boolean_build` (DIMACS-клаузы → `Vec<Solid>`), `half_space`, `mirror`, `scale`, `loft`, `sweep`, `Edge::arc_3pts/circle/bspline/helix`, `Face::project → (точка, внешняя нормаль)`, `Solid::iter_history → [post, src]`. Нет draft, hole, pattern, mirror фич и split как операции — собираем из перечисленного.

## 1. Скетчер

### 1.1 Плоскости и offset

Плоскость в JSON: `"plane": { "type": "xz", "offset": 5.0 }`.

| `type` | u (локальный X) | v (локальный Y) | нормаль n | `offset` вдоль |
|---|---|---|---|---|
| `xy` | +X | +Y | +Z | +Z |
| `xz` | +X | +Z | −Y | −Y |
| `yz` | +Y | +Z | +X | +X |

Тройка (u, v, n) правая, поэтому геометрия не зеркалится: у `xz` нормаль в −Y, у `yz` в +X. Точка `(u, v)` → `n·offset + u·U + v·V`. Без `plane` — прежнее поведение (`xy`, `offset = at[2]`), старые `part.json` читаются как есть; `at` остаётся мировым сдвигом после посадки на плоскость. Посадка — `Edge::align_z(normal, u_axis)` + `translate`, одна функция на проект (`src/workplane.rs`):

```rust
pub fn prism(profile: &[Edge], plane: &Plane, start: f64, length: f64) -> Result<Solid, CadError>
// локальные рёбра (z=0) -> align_z(n) -> translate(origin + n*start) -> Solid::extrude(n*length)
```

Из неё бесплатно получаются one/both/symmetric и выдавливание «вниз» (отрицательная `length`).

### 1.2 Геометрия: дуги, окружности, сплайны

Модель остаётся «точки + сущности по индексам», сущностей четыре вида:

- `Line2 { p0, p1 }` — как сейчас.
- `Arc2 { center, start, end, ccw }` — центр и концы как точки; радиус выводится из `|start − center|`, решатель добавляет внутреннее уравнение `|start−c| = |end−c|`.
- `Circle2 { center, radius }` — радиус это скалярная переменная, начальное значение из JSON.
- `Spline2 { points: [usize], closed }` — точки-вершины; для замкнутого `Boundary::Periodic`, для открытого `NotAKnot`.

Решатель знает только координаты точек (`n = 2·N`). Добавляем `Sketch.scalars: Vec<f64>`, индекс параметра `2N + k`: в LM это строка в `compile()` и ветка в `Row::eval`. Окружность без `Radius`/`Equal`/`Diameter` остаётся на начальном значении (её 1 DOF виден в `SolveReport.dof`). B-rep: `Edge::arc_3pts(start, mid, end)` (середина по углу), `Edge::circle(r, axis)`, `Edge::bspline(points, Boundary)` — полигональных приближений нет.

### 1.3 Ограничения

Новые — только для `line | arc | circle`; ограничения сплайна (G1/G2) — P2. `GeomRef` в JSON: `{"kind": "line"|"arc"|"circle", "index": 0}`, плоские индексы из разных массивов смешивать нельзя.

| JSON `type` | Поля | Уравнений | Остаток (нормированный) |
|---|---|---|---|
| `equal` | a, b: GeomRef | 1 | длина линии или радиус круга/дуги: `L_a − L_b` |
| `parallel` | a, b: line | 1 | `cross(d1,d2) / (|d1||d2|)` |
| `perpendicular` | a, b: line | 1 | `dot(d1,d2) / (|d1||d2|)` |
| `tangent` | a, b, `internal?` | 1 | линия-круг: `dist(c, line) − r`; круг-круг: `|c1−c2| − (r1±r2)` |
| `concentric` | a, b: GeomRef | 2 | `x_c1 − x_c2`, `y_c1 − y_c2` |
| `symmetric` | a, b: point, `axis`: line | 2 | середина на оси + `ab ⟂ оси` |
| `midpoint` | p: point, line | 2 | `p − (a+b)/2` покомпонентно |
| `point_on` | p: point, line | 1 | `cross(d, p−a) / |d|` |
| `radius` / `diameter` | entity: GeomRef, `r`/`d` | 1 | `r_var − r` / `2·r_var − d` |
| `angle` | a, b: line, `deg` | 1 | `wrap(atan2(cross,dot) − rad)` |
| `distance_x` / `distance_y` | a, b, `d` | 1 | `(x_b−x_a) − d` |

Нормировка (важно для LM): все остатки безразмерные и O(1). Длины делим на `scale` как сейчас, `cross`/`dot` — на произведение длин, угол — в радианах с заворотом в `(−π, π]` (иначе шаг прыгает через 2π). Смешивать миллиметры и безразмерные в одной норме нельзя: демпфер `λ·dmax·I` перестанет быть сбалансированным. `Coincident` для концов дуг и центров окружностей работает без изменений.

### 1.4 Размеры как именованные параметры

Любое числовое поле `part.json` (включая `d` у `Distance`, `r` у `Radius`, координаты профиля) — `Expr`: число или строка-выражение.

```json
"constraints": [ { "type": "distance", "a": 0, "b": 1, "d": "width/2" },
                 { "type": "radius", "entity": { "kind": "circle", "index": 0 }, "r": "thickness + 1" } ]
```

Подстановка на этапе сборки фичи из `model.parameters` (§3); скетч своих переменных не заводит — один источник правды, имена видны и в эскизе, и в фичах.

### 1.5 Рабочая геометрия (construction)

В `Sketch`: `construction: {points, lines, arcs, circles, splines}` (индексы, `#[serde(default)]`), в API `set_construction(Entity, bool)` / `is_construction(Entity)`. Construction участвует в ограничениях, но не входит в профиль: ось симметрии, вспомогательная окружность для центров pattern, полка для размеров. Если обычной геометрии не осталось — E020.

### 1.6 Контур и профиль по связности

Сейчас `sketch_contour` требует линии строго в порядке массива и ровно один цикл — рисовать как в Fusion нельзя. `Sketch::profile_edges() -> Result<Vec<Edge>, CadError>`:

1. Для каждой не-construction сущности строим ребро; концы сводим в вершины с допуском `SKETCH_JOIN_TOL = 1e-6` (уже есть в `part.rs`).
2. Граф «вершина → инцидентные рёбра», обходим циклы. Ребро степени 1 — открытый профиль: E015 с координатой разрыва и номером сущности.
3. Циклы сортируем по |площади| по убыванию: `Solid::extrude` делит профиль на петли и считает первую внешней, остальные отверстиями. Без сортировки отверстие может стать внешним контуром.
4. `Edge::is_loop` — быстрая проверка до ядра; самопересечения внутри петли ловит OCCT. Площадь для сортировки — по `approximation_segments`.

### 1.7 API `sketch.rs`

```rust
pub enum PlaneKind { Xy, Xz, Yz }
pub struct Plane { pub kind: PlaneKind, pub offset: f64 }
impl Plane { pub fn normal(&self) -> DVec3; pub fn u_axis(&self) -> DVec3; pub fn v_axis(&self) -> DVec3;
             pub fn origin(&self) -> DVec3;  /* normal * offset */
             pub fn to_world(&self, p: Point2) -> DVec3; pub fn to_local(&self, p: DVec3) -> Point2; }
pub struct Sketch { /* points, lines, arcs, circles, splines, scalars, construction, constraints */ }
impl Sketch {
    pub fn add_arc(&mut self, center: usize, start: usize, end: usize, ccw: bool) -> usize;
    pub fn add_circle(&mut self, center: usize, radius: f64) -> usize;   // radius -> скаляр
    pub fn add_spline(&mut self, points: &[usize], closed: bool) -> usize;
    pub fn set_construction(&mut self, entity: Entity, flag: bool);
    pub fn profile_edges(&self) -> Result<Vec<Edge>, CadError>;          // локальная плоскость XY
    pub fn solve(&mut self) -> Result<SolveReport, CadError>;            // пишет точки и скаляры
    pub fn from_spec(spec: &SketchSpec, scope: &Scope) -> Result<Sketch, CadError>;
    pub fn to_spec(&self) -> SketchSpec; }
```

`SketchSpec`/`ConstraintSpec` переезжают из `part.rs` в `sketch.rs` и реэкспортируются: иначе `sketch` зависит от `part`, а `part` от `sketch`. Это рвёт цикл и убирает дублирование проверок индексов из `build_sketch_extrude`.

### 1.8 Формат `SketchSpec`

```json
{ "plane": { "type": "xz", "offset": 6.0 },
  "points": [[0,0], [40,0], [40,20], [0,20], [20,10], [10,10]],
  "lines": [[0,1], [1,2]],
  "arcs": [{ "center": 4, "start": 2, "end": 3, "ccw": true }],
  "circles": [{ "center": 5, "radius": "hole_d/2" }],
  "splines": [],
  "construction": { "lines": [1], "circles": [0] },
  "constraints": [
    { "type": "horizontal", "line": 0 }, { "type": "distance", "a": 0, "b": 1, "d": "width" },
    { "type": "perpendicular", "a": 0, "b": 1 }, { "type": "fixed_point", "p": 0 } ] }
```

Всё, кроме `points`, — `#[serde(default)]`, старые спеки валидны. `lines` остаются парами индексов; construction — отдельным блоком. Если решим ломать формат — перейдём на `entities: [{type, ..., construction}]` в `schema_version: 2`, но не сейчас. Границы решателя: якобиан `O(n·m)` на итерацию, 30–50 сущностей — миллисекунды, 300+ точек — секунды; декомпозиции на компоненты, continuation и диагностики redundant по строкам нет (см. T-013).

## 2. Фичи

Serde не меняется: `#[serde(tag = "type", rename_all = "snake_case")]`, числовые поля — `Expr`, `mode: Mode` (`add|cut|intersect`, default `add`), операции над телом идут без `mode`. `evaluate` расщепляется на переиспользуемое ядро:

```rust
struct Ctx<'a> { scope: &'a Scope, features: &'a [Feature] }
fn apply_range(body: Option<Solid>, range: Range<usize>, tf: &Rigid, ctx: &Ctx) -> Result<Solid, CadError>
// фича строит инструмент; tf применяется К ИНСТРУМЕНТУ (не к телу) — это и есть pattern
```

### 2.1 Extrude: направление, draft, thin

`{"type":"extrude","profile":{...},"plane":{"type":"xz"},"height":10,"direction":"one","height_back":5,"draft_deg":2,"thickness":1.5,"mode":"add"}`

- `direction: "one"` (default) — от плоскости по нормали на `height`.
- `"symmetric"` — `prism(profile, plane, -h/2, h)`: одна операция, без булевых.
- `"both"` — `prism(profile, plane, -height_back, height + height_back)`: тоже одна операция, промежуточные сечения не нужны.
- `draft_deg` — в cadrum draft-операции нет. Обход: `Solid::loft(&[base, top], true)`, где `top` смещён внутрь на `h·tan α` (круг `r − h·tan α`, многоугольник — 2D-offset с miter). Только выпуклые контуры и круги, на вогнутых отказывать. P2.
- `thickness` — тонкая стенка: обычная призма, затем `shell(-t, cap)`, где cap — грани с `|normal·dir| > cos 1°`. Для открытой кривой нужен 2D-offset полилинии — P2.
- `to_face` / `up_to_next` — не делаем: нужен ray casting и обрезка, в cadrum нет.

### 2.2 Revolve

`{"type":"revolve","profile":{...},"plane":{"type":"xz"},"axis":{"from":[0,0],"to":[0,1]},"angle_deg":270,"complete":false,"mode":"add"}`

`Solid::revolve(edges, origin, dir, angle_rad)`, `|angle| ≤ 2π`, отрицательный угол крутит в другую сторону. Ось задаётся двумя точками в координатах скетча — тогда она гарантированно лежит в плоскости профиля. Валидация: сечение не пересекает ось (знак 2D-`cross` не меняется), иначе E018. `complete: true` = 360°, `angle_deg` игнорируется. Снять ограничение «только polygon»: `Profile::Circle`/`Plate` поддержать (в `06_revolve.rs` круг в сечении даёт тороидальный канал).

### 2.3 Hole

`{"type":"hole","at":[20,10,8],"direction":[0,0,-1],"diameter":6,"depth":12,"through":false,"kind":"simple","counterbore":{"diameter":11,"depth":6},"countersink":{"diameter":11,"angle_deg":90},"thread":{"pitch":1.0,"label":"M6x1"},"mode":"cut"}`

Инструмент — цилиндр `diameter/2` от `at` вдоль `direction` на `depth`. `through: true` — длина = диагональ bbox + 2·margin, старт `at − dir·margin`. Цековка — union двух цилиндров; зенковка — union цилиндра и усечённого конуса `Solid::cone(r1, r2, h)` (в `kernel` добавить `make_cone_frustum`, текущий `make_cone` умеет только `r2 = 0`). Резьба в v1 косметическая: геометрия — гладкое отверстие, `thread` уходит в метаданные для чертежа (в Fusion по умолчанию так же). Настоящая резьба — P2 через `Edge::helix` + `sweep` + cut. Отверстие «по грани» (точка + нормаль) — P2, нужен селектор граней и топологическое именование.

### 2.4 Fillet/Chamfer по рёбрам + EdgeSelector

```json
{ "type": "fillet", "radius": 2, "edges": [
  { "by": "line", "from": [0,0,10], "to": [40,0,10], "tol": 0.5 },
  { "by": "face_normal", "normal": [0,0,1] }, { "by": "point", "at": [0,0,10], "tol": 0.5 },
  { "by": "box", "min": [-1,-1,9], "max": [41,21,11] }, { "by": "index", "index": 3 } ] }
```

Селекторы объединяются по ИЛИ, порядок — от устойчивого к хрупкому (это `topological-naming.md` §3.1; ребро резолвится против текущего тела, пока в истории нет тел по фичам):

- `line` — оба конца ребра в допуске от отрезка, направления параллельны. Основной способ для коробок: «скруглить 4 вертикальных ребра».
- `face_normal` — рёбра, инцидентные грани с данной внешней нормалью (`face.project(mid).1`, инцидентность `face.iter_edge().any(|e| e.id() == edge.id())`). Закрывает «скруглить верхнюю кромку».
- `point` — `Edge::project(p)` ближе `tol`; `box` — обе вершины внутри bbox; `index` — позиция в `iter_edge()`, последнее средство, ломается при правке соседних фич.

`{"by":"all"}` = все рёбра (совместимо с `fillet_all`). Пустой выбор — E040 (не молчаливый no-op: рёбра просили явно). Операция — `fillet_edges(r, edges)` / `chamfer_edges(d, edges)`; `Error::Fillet` → E044 с подсказкой «уменьшите радиус до ~{треть короткого ребра}».

### 2.5 Shell

`{"type":"shell","thickness":2,"outward":false,"open_faces":[{"by":"face_normal","normal":[0,0,1]}]}`

`solid.shell(-t, faces)` внутрь (как в Fusion) или `+t` при `outward: true`. Пустой `open_faces` даёт замкнутую полость внутри тела — валидный, но неожиданный кейс: предупреждение W006. `Error::Shell` → E044 («толщина больше половины местной стенки»).

### 2.6 Linear / Circular Pattern

```json
{ "type": "linear_pattern", "features": [1, 2], "direction": [1,0,0], "count": 4, "spacing": 15, "mode": "add" }
{ "type": "circular_pattern", "features": [4], "axis_origin": [0,0,0], "axis_dir": [0,0,1], "count": 6, "angle_deg": 360, "mode": "add" }
```

`features` — индексы предыдущих фич (после таймлайна заменим на `id`). Копии: для `i in 1..count` собрать `Rigid` (translate `i·spacing` или rotate `i·angle`) и вызвать `apply_range(body, range, &tf, ctx)` — сдвигаются инструменты, тело остаётся текущим. Поэтому отверстие в паттерне режет текущее тело, а не копию базы. Паттернить можно только фичи, дающие инструмент (примитивы, extrude, revolve, hole, combine); модифицирующие фичи (fillet/shell/press-pull) → E045 («постройте скругление после паттерна»). `count < 2` или `count ≥ 2` при `spacing = 0` → E045. Для `circular` при `angle_deg == 360` шаг `360/count`, последняя копия не дублирует первую.

### 2.7 Mirror

`{"type":"mirror","plane":{"type":"yz","offset":0},"keep_original":true,"mode":"add"}`

`solid.mirror(origin, normal)` + `boolean::union` с исходным (или без него). Зеркалим тело, не фичи: дёшево и предсказуемо. Тело, пересекающее плоскость, при объединении даёт себя же — не ошибка, но в подсказке «разрежьте тело split перед зеркалом». Зеркало фич — P2 вместе с таймлайном.

### 2.8 Combine / Boolean по двум телам

`{"type":"combine","op":"cut","tool":{"features":[{"type":"cylinder","radius":8,"height":30,"at":[10,0,-5]}]}}`

`mode` покрывает «фича → тело», но не «тело → тело». `tool.features` — вложенная мини-деталь со своим `Scope`, оценивается своим `evaluate` (глубина ≤ 4, E047), затем `union|difference|intersection`. Позволяет вырезать составным телом без временных файлов. Многотельная модель (`bodies: [...]`, ссылки по имени) — P2 и согласуется с таймлайном.

### 2.9 Press-Pull и Scale

`{"type":"press_pull","faces":[{"by":"face_normal","normal":[0,0,1]}],"distance":2}` · `{"type":"scale","factor":1.25,"center":[0,0,0]}`

`solid.offset(d, faces)` — `d > 0` наружу, соседние грани подтягиваются; селекторы граней как у shell, пустой выбор — E040, `Error::Offset` → E044. `solid.scale(center, factor)` — одна строка, без ошибок, только равномерный масштаб (неравномерный ломает радиусы и допуски OCCT). После масштаба радиусы скруглений умножаются — ожидаемо, упомянуть в подсказке. Сдвиг части одной грани не поддержан — нужен разрез.

### 2.10 Split body

`{"type":"split","plane":{"type":"xy","offset":0},"keep":"positive"}`

`half_space(origin, normal)` — сплошное полупространство в сторону нормали (`tests/solid_bspline.rs`), поэтому `keep: "positive"` = `intersection(solid, half_space)`, `"negative"` = `half_space(-n)`. `keep: "both"` даёт два тела — в однотельной модели их некуда положить, в v1 E046 с подсказкой. Плоскость мимо тела — E046.

### 2.11 Сводка сложности

| Фича | cadrum | Оценка |
|---|---|---|
| Extrude one/both/symmetric · thin · draft | `extrude(dir)`+`align_z` · `shell` · `loft` | 1 · 1 · 2.5 дн |
| Revolve (ось в плоскости, complete, circle) | `revolve` | 0.75 дн |
| Hole простое/насквозь · цековка/зенковка | `cylinder`+`difference` · `cone(r1,r2)`+union | 1.5 · 1 дн |
| Fillet/Chamfer по рёбрам | `fillet_edges`/`chamfer_edges` | 0.5 + 1.5 дн (селекторы) |
| Shell | `shell(t, faces)` | 0.75 дн |
| Linear / Circular pattern | переоценка диапазона истории | 2 + 1 дн |
| Mirror · Combine · Split | `mirror`+`union` · вложенный `evaluate` · `half_space` | 1 · 1.5 · 0.75 дн |
| Press-Pull · Scale | `offset(d, faces)` · `scale` | 0.5 · 0.25 дн |

Не делаем вовсе: sweep/loft как пользовательские фичи (в cadrum есть, но это отдельный класс задач), rib/web/emboss, листовой металл, поверхности, CAM/чертежи (`open-questions.md` §10).

## 3. Именованные параметры и выражения

### 3.1 Формат

```json
{ "schema_version": 1, "name": "кронштейн",
  "parameters": { "width": 40, "thickness": 6, "boss_d": 12, "boss_h": "thickness + 2" },
  "features": [ { "type": "box", "size": ["width", "thickness", 20] },
                { "type": "cylinder", "radius": "boss_d/2", "height": "boss_h" } ] }
```

`parameters: BTreeMap<String, Expr>` (детерминированный порядок в JSON и ошибках). `Expr` — `#[serde(untagged)] enum Expr { Number(f64), Text(String) }` с `Display`, `PartialEq`, `Serialize/Deserialize`. `to_json` сохраняет выражения, а не подставляет числа: иначе GUI и агент теряют параметрику при сохранении. Это главная причина не подставлять значения в `serde_json::Value` перед парсингом. Все поля с `Expr` принимают числа, поэтому `schema_version` остаётся 1 и старые файлы читаются без миграции.

### 3.2 Грамматика

```
expr    := term (('+'|'-') term)*          term  := unary (('*'|'/') unary)*
unary   := ('-'|'+')? power                power := primary ('^' unary)?   // ^ правоассоциативен
primary := number | ident | '(' expr ')' | func '(' [expr (',' expr)*] ')'
func    := sqrt|abs|min|max|round|floor|ceil|sin|cos|tan|atan2
```

Константа `pi`. Тригонометрия в градусах (`sin(30) = 0.5`), как во всех CAD — выделить в доках, иначе агенты путаются. Деление на ноль, `sqrt` от отрицательного, `NaN`/`inf` — E032 с позицией. Размерной алгебры (мм/град) нет: все числа мм, углы градусы; «сложить угол с длиной» не отлавливается — осознанное упрощение v1.

### 3.3 Порядок зависимостей

`Scope::resolve(&parameters) -> Result<BTreeMap<String, f64>, CadError>`: DFS по именам с тремя цветами; на сером узле цикл → E031 с путём `a → b → a`; мемоизация, порядок объявления не важен, ссылки вперёд разрешены; в `validate` собираем все проблемы, в `evaluate` — первую. Результат `Scope { values }`, фичи держат `&Scope` и вызывают `expr.eval(scope)` в момент сборки — подстановка ленивая.

### 3.4 Ошибки

| Ситуация | Код | Сообщение |
|---|---|---|
| неизвестное имя | E030 | `неизвестный параметр "widht" в "widht/2" (колонка 6); есть: width, thickness` |
| цикл | E031 | `цикл параметров: a → b → a` |
| деление на ноль / NaN | E032 | `деление на ноль в "width/(thickness-6)" при thickness=6` |
| зарезервированное имя | E033 | `имя "pi" зарезервировано` |
| недопустимое имя / пустое | E034/E035 | `недопустимое имя параметра "2x"` / `пустое выражение у параметра "width"` |

### 3.5 Свой парсер или `evalexpr`

Рекомендация: свой Притт-парсер (~250 строк, 0.5 дн), как в `open-questions.md` §3. Причины: ноль новых зависимостей (N2 в SPEC); русские ошибки с позицией вместо `evalexpr::EvalexprError`; градусы и `pi` из коробки; полный контроль над `^` и унарным минусом (в `evalexpr` они ведут себя не как ждут инженеры). `evalexpr` брать только если понадобятся строки/условия/пользовательские функции — тогда +1 зависимость и маппинг ошибок. `meval`/`fasteval` выигрыша не дают.

## 4. Валидация и ошибки

### 4.1 Форма диагностики

Строковые ошибки `features[3].radius: ...` остаются для старых путей, новый код возвращает структуру:

```rust
pub struct Diag { pub code: &'static str, pub path: String, pub message: String,
                  pub hint: Option<String>, pub severity: Severity }
```

CLI печатает `qc: ошибка[E044] features[3].radius: скругление r=5 не вмещается — подсказка: уменьшите радиус до ~2.4`. `qc validate --json` отдаёт массив `{code, severity, path, message, hint}` — формат уже описан в `cli-and-part-format.md`, добавляются новые коды. Нумерация продолжает E001–E014 оттуда.

### 4.2 Коды

| Код | Где | Сообщение (шаблон) |
|---|---|---|
| E015 | скетч | `профиль не замкнут: разрыв {d:.3} мм у точки ({x}, {y})` |
| E016 | скетч | `профиль распадается на {n} независимых контура; нужен один внешний` |
| E017 | скетч | `дуга/окружность: концы не на одной окружности (|r1−r2| = {d:.3} мм)` |
| E018 | revolve | `сечение пересекает ось вращения — профиль должен лежать по одну сторону` |
| E019 | скетч | `сплайн: нужно не меньше {n} точек, получено {m}` |
| E020 | скетч | `в профиле нет обычной геометрии: все сущности construction` |
| E030–E035 | параметры | см. §3.4 |
| E040 | селектор | `селектор не выбрал ни одного ребра/грани: {selector}` |
| E041 | селектор | `селектор неоднозначен: {n} кандидатов, уточните anchor/tol` |
| E042 | boolean | `результат распался на {n} тела — деталь должна быть одним телом` |
| E043 | boolean | `пустой результат: {фича} не пересекается с телом` |
| E044 | fillet/shell/offset | `{операция} не выполнима: {причина}; подсказка: {что уменьшить}` |
| E045 | pattern | `паттерн: {причина} (count/spacing/неподдерживаемая фича {i})` |
| E046 | split | `плоскость не пересекает тело / keep=both пока не поддержан` |
| E047 | combine | `вложенное тело: глубина > 4 или тело не замкнуто` |
| W004 | скетч | `скетч недоопределён: {dof} степеней свободы` |
| W005 | cut | `вычитание ничего не изменило — проверьте at/размеры инструмента` |
| W006 | shell | `открытых граней нет: получилась закрытая полость внутри тела` |
| W007 | параметры | `параметр "{name}" не используется` |

### 4.3 Пустой результат

Сейчас `boolean` возвращает `BooleanFailed` без деталей, а «cut мимо» молча ничего не делает. Правила: (1) дополнить `boolean` вариантом `try_*` → `Result<Option<Solid>, CadError>` (или `apply_op -> Result<Vec<Solid>, CadError>`), чтобы различать «пусто» и «распалось», старые функции оставить обёртками; (2) `intersection` пустой — E043 («тела не пересекаются: проверьте at и размеры»); (3) `difference` пустой (срезали всё) — E043 («фича удалила всё тело: уменьшите depth/сместите инструмент»); (4) `difference` без изменений (объём тот же) — не ошибка, W005: частая ситуация при подборе размеров, валить сборку нельзя; (5) `union`, давший несколько тел, — E042 (мультитело — P2).

### 4.4 Проверки после фичи

Дешёвые (`BRepGProp` быстрый): `volume()` конечен и `> 1e-9`; объём не вырос на `cut`/`intersect` (W005); bbox конечен. Дорогие (`clean`, проверка самопересечений) — только в `validate --geometry`, не в каждом `evaluate`.

## 5. Тачки

P0 — без этого нет базового сценария; P1 — привычный Fusion; P2 — редкое и полировка. Оценки — дни агентской работы.

### T-001 · Плоскости скетча XY/XZ/YZ + offset
> **Статус (v0.17.0):** ✅ v0.17.0 — on_plane xy/xz/yz
**Приоритет** P0 · **Оценка** 1.5 · **Зависит от** —
**Зачем** без XZ/YZ нельзя построить половину деталей: кронштейн, фланец, вал.
**Что** `src/workplane.rs`: `Plane`, `PlaneKind`, `prism()`, `to_world/to_local`; поле `plane` у extrude/revolve/sketch_extrude; `at` — мировой сдвиг после посадки.
**Как** локальные рёбра → `Edge::align_z(n, u)` → `translate(n·offset)` → `Solid::extrude(n·len)`; без `plane` — прежний путь.
**Критерий приёмки** `plane.xz` + прямоугольник 40×20 на offset 6 даёт тело 40×20×h с `min.z ≈ 6`; старые тесты `part` проходят без правок.
### T-002 · Extrude: symmetric, both, направление по нормали
> **Статус (v0.17.0):** ✅ v0.17.0 — symmetric, on_plane, направление
**Приоритет** P0 · **Оценка** 1 · **Зависит от** T-001
**Зачем** симметричное выдавливание — половина «симметричных» деталей; сейчас только от плоскости вверх.
**Что** `direction: one|both|symmetric`, `height_back`, отрицательное направление.
**Как** один `prism(profile, plane, start, len)`: symmetric → `start=-h/2, len=h`; both → `start=-height_back, len=h+height_back`; булевых нет.
**Критерий приёмки** три варианта дают объёмы `S·h`, `S·(h+h2)`, `S·h` и bbox, симметричный относительно плоскости; тест на XZ.
### T-003 · Контур скетча по связности
> **Статус (v0.17.0):** ✅ v0.17.0 — контур по связности → polygon/plate
**Приоритет** P0 · **Оценка** 1 · **Зависит от** —
**Зачем** сейчас линии обязаны идти в порядке массива и давать один цикл — рисовать как в Fusion нельзя, отверстия в скетче невозможны.
**Что** `Sketch::profile_edges()`: граф по вершинам (допуск 1e-6), обход циклов, сортировка петель по площади, E015/E016.
**Как** `Vec<(Point2, Vec<edge_idx>)>`, обход с флагом посещения; первая петля — наибольшая (cadrum считает первую внешней).
**Критерий приёмки** квадрат 40×40 с отверстием r=8, линии в перемешанном порядке и против часовой, даёт пластину с отверстием (`S_outer·h − πr²h ± 1`); открытый контур → E015 с координатой.
### T-004 · Hole: простое и «насквозь»
> **Статус (v0.17.0):** ✅ v0.17.0 — hole сквозное/глухое
**Приоритет** P0 · **Оценка** 1.5 · **Зависит от** —
**Зачем** отверстия — самая частая операция после выдавливания; «насквозь» экономит подбор глубины.
**Что** `Feature::Hole { at, direction, diameter, depth, through, kind }`, инструмент-цилиндр, `Mode::Cut`.
**Как** цилиндр вдоль `direction`; `through` → длина = диагональ bbox + 2·margin, старт `at − dir·margin`; E043, если не пересеклось.
**Критерий приёмки** пластина 40×40×5 + hole d=6 through → объём `8000 − π·9·5 ± 1`; depth=2 → `8000 − π·9·2 ± 0.5`; мимо → E043.
### T-005 · Селекторы рёбер и граней
> **Статус (v0.17.0):** 🟡 частично — EdgeSelector indices/at/dir; выбора из вьюпорта нет
**Приоритет** P0 · **Оценка** 1.5 · **Зависит от** —
**Зачем** без выбора рёбер нет fillet по рёбрам, shell с открытой гранью и press-pull; сейчас только «все рёбра».
**Что** `EdgeSelector` (`line|face_normal|point|box|index|all`), `FaceSelector` (`face_normal|point|box|index|all`), резолвер против текущего `Solid`, E040/E041.
**Как** `line` — обе вершины в допуске от отрезка; `face_normal` — инцидентность через `face.iter_edge()` + нормаль из `face.project(mid).1`; `point` — `Edge::project`; `box` — обе вершины внутри; `index` — порядок `iter_edge()`.
**Критерий приёмки** куб 20³: `face_normal [0,0,1]` → 4 верхних ребра, `line` по вертикали → 4 боковых, `point` в центре верхней грани → 0 рёбер и E040; тесты на каждый вид.
### T-006 · Fillet/Chamfer по выбранным рёбрам
> **Статус (v0.17.0):** ✅ v0.17.0 — fillet_edges/chamfer_edges
**Приоритет** P0 · **Оценка** 0.5 · **Зависит от** T-005
**Зачем** `fillet_all` скругляет всё — на реальной детали это редко нужно и часто ломается.
**Что** `Feature::Fillet { radius, edges }`, `Feature::Chamfer { distance, edges }`, `fillet_all`/`chamfer_all` = `edges: [{"by":"all"}]`.
**Как** `fillet_edges(r, edges)` / `chamfer_edges(d, edges)`; `Error::Fillet` → E044 с подсказкой; пустой селектор → E040.
**Критерий приёмки** куб 20³, fillet r=3 по 4 верхним рёбрам: объём между полным скруглением и кубом, верх уменьшился, боковые рёбра острые; chamfer d=2 по одному ребру меняет объём на `≈ d²/2·L`.
### T-007 · Параметры модели и выражения
> **Статус (v0.17.0):** ✅ v0.17.0 — parameters + expr
**Приоритет** P0 · **Оценка** 2 · **Зависит от** —
**Зачем** без параметров деталь нельзя менять одной цифрой — это главное обещание параметрики и сценарий агента.
**Что** `Part.parameters`, `Expr` (число|строка), парсер/вычислитель, `Scope::resolve`, E030–E035, `to_json` сохраняет выражения.
**Как** `#[serde(untagged)] Expr` во всех числовых полях; Притт-парсер ~250 строк; DFS-резолв с мемоизацией и детекцией циклов; `expr.eval(&scope)` при сборке фичи.
**Критерий приёмки** `{"width":40,"thickness":6,"w2":"width/2"}` + box `["width","thickness",20]` → 40×6×20; `"thickness + 2"` = 8; цикл `a→b→a` → E031; `"widht/2"` → E030 со списком имён; round-trip сохраняет строки выражений.
### T-008 · LinearPattern по диапазону истории
> **Статус (v0.17.0):** ✅ v0.17.0 — linear_pattern
**Приоритет** P0 · **Оценка** 2 · **Зависит от** T-002, T-003
**Зачем** без паттерна нет фланца с 6 отверстиями и радиатора — половины печатных деталей.
**Что** `Feature::LinearPattern { features, direction, count, spacing }`, рефактор `evaluate` на `apply_range(body, range, tf, ctx)`.
**Как** для каждой копии `Rigid` (translate) и `apply_range` с текущим телом: инструменты сдвигаются, тело нет; модифицирующие фичи в диапазоне → E045.
**Критерий приёмки** пластина + hole в паттерне 4×15 даёт 4 отверстия (объём минус `4·πr²h`), шаг 15±1e-6; count=1 без изменений; fillet в паттерне → E045.
### T-009 · Shell
> **Статус (v0.17.0):** ✅ v0.17.0 — shell
**Приоритет** P0 · **Оценка** 0.75 · **Зависит от** T-005
**Зачем** корпуса, крышки, стаканы — почти всё, что печатают, это оболочка.
**Что** `Feature::Shell { thickness, outward, open_faces }`, `shell(±t, faces)`, W006 при пустом списке.
**Как** `open_faces` резолвим в `Vec<&Face>`, `outward` выбирает знак, `Error::Shell` → E044.
**Критерий приёмки** куб 20³, shell t=2 с открытым верхом: объём `≈ 20³ − 16·16·18 = 3392` (±5 %), стенка 2 по bbox; t=11 → E044 с подсказкой.
### T-010 · Ограничения скетча: базовый набор
> **Статус (v0.17.0):** ✅ v0.17.0 — базовые ограничения скетча (LM-решатель)
**Приоритет** P1 · **Оценка** 2 · **Зависит от** T-003
**Зачем** без Equal/Parallel/Perpendicular прямоугольник не доопределить, скетч остаётся наброском.
**Что** `Equal`, `Parallel`, `Perpendicular`, `Midpoint`, `Symmetric`, `Concentric`, `Radius`, `Diameter`, `Angle`, `PointOn`, `DistanceX/Y`, `GeomRef`; тест на каждое.
**Как** новые `Row`-варианты, остатки безразмерные O(1) (cross/dot нормируем на длины, угол с заворотом); `GeomRef` резолвится в индекс сущности.
**Критерий приёмки** прямоугольник с H/V, Equal на паре и Distance=20 даёт квадрат 20×20, `dof=0`; параллельные не сходятся; угол 45° даёт ровно 45±1e-6.
### T-011 · Дуги, окружности и construction в скетче
> **Статус (v0.17.0):** 🟡 частично — дуги/окружности в GUI-скетче; construction нет
**Приоритет** P1 · **Оценка** 2.5 · **Зависит от** T-010
**Зачем** скругления, пазы, отверстия и вспомогательная геометрия в эскизе; сейчас только многоугольники из линий.
**Что** `Arc2`, `Circle2`, `Sketch.scalars`, `add_arc/add_circle`, внутренние уравнения дуги, `construction`-флаги и `set_construction`, `profile_edges` для дуг и кругов.
**Как** параметр `2N+k`; `Row::Radius { center, var }`, `Row::ArcEqualRadius`; `Edge::arc_3pts` через угол, `Edge::circle` для полного круга; construction исключается из профиля.
**Критерий приёмки** окружность r=10 + дуга 180° дают замкнутый профиль, выдавливание — половина цилиндра (`πr²h/2 ± 1`); `Radius` фиксирует радиус, без него `dof+1`; construction-линия не меняет объём, без обычных сущностей → E020.
### T-012 · Касательность
> **Статус (v0.17.0):** 🟡 частично — касательность не подтверждена
**Приоритет** P1 · **Оценка** 1 · **Зависит от** T-011
**Зачем** скругление в эскизе и плавные переходы без касательности не решаются.
**Что** `Tangent` для line-circle, circle-circle (внешняя/внутренняя), arc-line.
**Как** `dist(center, line) − r` и `|c1−c2| − (r1±r2)`; радиус дуги из `start−center`.
**Критерий приёмки** линия, касательная к окружности r=5, даёт ровно одно решение с `dist=5±1e-6` из трёх разных стартов.
### T-013 · Диагностика решателя
> **Статус (v0.17.0):** ❌ не сделано — диагностики решателя нет
**Приоритет** P1 · **Оценка** 1 · **Зависит от** T-010
**Зачем** при несовместности видно только «остаток 3.2e-1» и непонятно, какое ограничение виновато — главная боль скетчера.
**Что** при неуспехе топ-3 остатка с путём ограничения, `dof` в `SolveReport` (уже есть), W004 при `dof>0`.
**Как** после провала считать `sys.eval(x)` по строкам, хранить `row → (constraint_index, kind)`, отсортировать по |f|.
**Критерий приёмки** противоречие `Distance 10` + `Distance 20` между теми же точками даёт ошибку с обоими индексами; определённый квадрат → `dof=0`, недоопределённый → `dof>0` и W004.
### T-014 · Revolve: ось в плоскости, complete, круглые профили
> **Статус (v0.17.0):** ✅ v0.17.0 — revolve
**Приоритет** P1 · **Оценка** 0.75 · **Зависит от** T-001
**Зачем** сейчас ось жёстко вертикальная, угол только в градусах и только polygon — вал, кольцо, тарелку не построить.
**Что** `axis: {from:[u,v], to:[u,v]}`, `complete: true`, `Profile::Circle`/`Plate`, E018.
**Как** две точки скетча → мировые через `Plane::to_world`; `revolve(edges, origin, dir, angle)`; проверка знака 2D-`cross` относительно оси.
**Критерий приёмки** прямоугольник 5×20, ось по X → кольцо `π(25²−5²)·20 ± 1`; `complete:true` равен `angle_deg:360`; профиль через ось → E018.
### T-015 · Mirror тела
> **Статус (v0.17.0):** ✅ v0.17.0 — mirror
**Приоритет** P1 · **Оценка** 1 · **Зависит от** T-005
**Зачем** симметричные кронштейны и стойки собираются одной фичей вместо ручного дублирования.
**Что** `Feature::Mirror { plane, keep_original }`, `mirror` + union.
**Как** `Plane::origin/normal` → `solid.mirror`; при `keep_original` объединение; конфликт с плоскостью — подсказка про split.
**Критерий приёмки** несимметричный блок + mirror по YZ даёт bbox вдвое шире по X; `keep_original:false` — только копию; пересекающая плоскость деталь не падает.
### T-016 · CircularPattern
> **Статус (v0.17.0):** ❌ не сделано — circular_pattern не реализован
**Приоритет** P1 · **Оценка** 1 · **Зависит от** T-008
**Зачем** фланцы, ступицы, диски — 90 % круглых деталей.
**Что** `circular_pattern { features, axis_origin, axis_dir, count, angle_deg }`.
**Как** `Rigid::rotate(origin, dir, angle_i)` и тот же `apply_range`; `angle_deg=360` → шаг `360/count`, без дубля последней копии.
**Критерий приёмки** куб + hole на R=20, pattern 6×360 → 6 отверстий на радиусе 20±0.01, объём минус `6·πr²h`; angle=180, count=3 → шаги 0/90/180.
### T-017 · Hole: зенковка, цековка, метаданные резьбы
> **Статус (v0.17.0):** ❌ не сделано — зенковки/цековки/метаданных резьбы в hole нет
**Приоритет** P1 · **Оценка** 1 · **Зависит от** T-004
**Зачем** под винты M3–M8 нужны цековка/зенковка, иначе головка торчит; стандарт печатных корпусов.
**Что** `counterbore {diameter, depth}`, `countersink {diameter, angle_deg}`, `thread {pitch, label}` (косметически), `kernel::make_cone_frustum`; настоящая резьба (helix+sweep) — отдельная P2-фича, 3 дн.
**Как** union инструментов (цилиндр + цилиндр / цилиндр + `cone(r1,r2,h)`); высота зенковки `(D−d)/2 / tan(угол/2)`; резьба только в метаданных.
**Критерий приёмки** M6 цековка Ø11×6 и зенковка Ø11×90° дают ожидаемые объёмы (±2 %), STEP открывается; `thread.label` сохраняется и не меняет геометрию.
### T-018 · Combine: булева с отдельным телом-инструментом
> **Статус (v0.17.0):** ❌ не сделано — combine с отдельным телом (мульти-тел нет)
**Приоритет** P1 · **Оценка** 1.5 · **Зависит от** T-007
**Зачем** `mode` умеет «фича → тело», но не «тело из нескольких фич → тело»; иначе сложный вырез делают в два файла.
**Что** `Feature::Combine { op, tool: { features } }`, вложенный `evaluate` со своим `Scope`, E047.
**Как** `evaluate` вложенного списка (глубина ≤ 4), затем union/difference/intersection; ошибки помечаем путём `features[i].tool.features[j]`.
**Критерий приёмки** корпус + combine cut инструментом «цилиндр + box» вырезает составную полость; вложенная ошибка указывает полный путь; глубина 5 → E047.
### T-019 · Press-Pull и Scale
> **Статус (v0.17.0):** 🟡 частично — scale есть; press-pull нет
**Приоритет** P1 · **Оценка** 0.75 · **Зависит от** T-005
**Зачем** быстрая правка «эту грань на 2 мм выше» — самый частый жест в Fusion; масштаб нужен под печать и заготовку.
**Что** `Feature::PressPull { faces, distance }` → `offset(d, faces)`; `Feature::Scale { factor, center }` → `scale(center, factor)`.
**Как** селекторы граней как у shell; `Error::Offset` → E044; factor > 0.
**Критерий приёмки** куб 20³, верхняя грань +2 → bbox 20×20×22, объём 8800; внутрь −25 → E044; scale 1.5 → 30³ и объём ×3.375; factor 0 → E002.
### T-020 · Split body по плоскости
> **Статус (v0.17.0):** ✅ v0.17.0 — split
**Приоритет** P1 · **Оценка** 0.75 · **Зависит от** T-001
**Зачем** «отрезать половину» — типовой шаг перед зеркалом и упрощением детали.
**Что** `Feature::Split { plane, keep: positive|negative }`, E046.
**Как** `intersection(solid, half_space(origin, ±normal))`; `both` → E046 с причиной.
**Критерий приёмки** куб 20³ split по z=10 keep=positive → объём 4000, bbox z 0..10; плоскость мимо → E046.
### T-021 · Thin extrude
> **Статус (v0.17.0):** ❌ не сделано — thin extrude
**Приоритет** P1 · **Оценка** 1 · **Зависит от** T-009
**Зачем** тонкостенные рёбра и рамки; без них печать корпусов требует ручного shell.
**Что** `thickness` у extrude, кап-грани по нормали, `shell(-t, caps)`.
**Как** `filter(planar && |normal·dir| > cos1°)`; для открытых профилей — понятная ошибка.
**Критерий приёмки** кольцо + thin 1.5 даёт трубу со стенкой 1.5 (±0.05) и открытыми торцами, объём ≈ периметр·h·t.
### T-022 · Коды ошибок и подсказки (Diag)
> **Статус (v0.17.0):** ✅ v0.17.0 — коды ошибок/подсказки
**Приоритет** P1 · **Оценка** 1 · **Зависит от** T-007
**Зачем** агент и пользователь должны понимать, что чинить; сейчас половина ошибок — безымянный `BooleanFailed`.
**Что** `Diag { code, path, message, hint, severity }`, `CadError::Feature`, `boolean::try_*`, коды E015–E047 и W004–W007, `qc validate --json`.
**Как** маппинг ошибок ядра в коды, русские шаблоны, путь фичи; W005 через сравнение `volume()` до/после.
**Критерий приёмки** каждый код имеет тест, который его вызывает; `qc validate --json` отдаёт code/path/hint; cut мимо — W005, не ошибка.
### T-023 · Сплайны в скетче
> **Статус (v0.17.0):** ❌ не сделано — сплайнов в скетче нет
**Приоритет** P2 · **Оценка** 1.5 · **Зависит от** T-011
**Зачем** свободные кривые нужны для эргономичных ручек и декора, но 90 % деталей без них.
**Что** `Spline2`, `Edge::bspline(Periodic|NotAKnot)`, ограничения только на концы.
**Как** точки как обычные вершины; для замкнутого `Periodic` и запрет дублировать первую точку.
**Критерий приёмки** замкнутый сплайн из 8 точек выдавливается без ошибок, объём положителен; открытый сплайн в профиле → E015.
### T-024 · Draft angle
> **Статус (v0.17.0):** ❌ не сделано — draft
**Приоритет** P2 · **Оценка** 2.5 · **Зависит от** T-002
**Зачем** уклон нужен для литья и съёма с формы, для 3D-печати почти не нужен.
**Что** `draft_deg` у extrude через `loft(base, top, ruled=true)`.
**Как** 2D-offset контура внутрь на `h·tan α` (miter); круг `r − h·tan α`; вогнутые контуры — явный отказ.
**Критерий приёмки** квадрат 20×20, draft 5° при h=10 → верх 18.25×18.25 (±0.05); вогнутый L-профиль → понятная ошибка, не мусор.
### T-025 · Настоящая резьба
> **Статус (v0.17.0):** ✅ v0.17.0 — thread (наружная/внутренняя, M3…M20)
**Приоритет** P2 · **Оценка** 3 · **Зависит от** T-017
**Зачем** печать резьбы напрямую; большинство печатает метчиком, поэтому P2.
**Что** `Edge::helix(radius, pitch, height, axis, x_ref)` + `Solid::sweep` треугольного профиля + cut, `Feature::Thread`.
**Как** отдельная фича; предупреждение о времени (десятки тысяч граней) и риске отказа OCCT.
**Критерий приёмки** M8×1.25 даёт винтовой паз с шагом 1.25±0.01; мелкий шаг < 0.5 мм → явная ошибка, не падение.
### T-026 · Многотельная модель и split both
> **Статус (v0.17.0):** ❌ не сделано — многотельной модели/split both нет
**Приоритет** P2 · **Оценка** 3 · **Зависит от** T-020, T-018
**Зачем** несколько тел нужны для сборок и печати нескольких деталей одним файлом; сейчас модель строго однотельная.
**Что** `Part.bodies: [{name, features}]`, ссылки по имени, `keep: "both"`, экспорт в STEP как assembly.
**Как** `evaluate` возвращает `Vec<(name, Solid)>`; булевы между телами по имени; старый JSON читается как одно тело `"body"`.
**Критерий приёмки** две детали экспортируются в один STEP с двумя телами; split both даёт два тела с суммарным объёмом исходного.
### T-027 · Скетч на выбранной грани
> **Статус (v0.17.0):** ❌ не сделано — скетча на выбранной грани нет
**Приоритет** P2 · **Оценка** 2 · **Зависит от** T-005
**Зачем** «нарисуй на этой грани» — привычный жест Fusion; без него каждая плоскость считается вручную.
**Что** `plane: {"type":"face","selector":{...}}` — плоскость из грани (`Face::surface().axis_z`, `Face::center`).
**Как** резолв грани → origin/normal → `Plane`; при правке предыдущих фич грань может исчезнуть — E041 с понятным сообщением.
**Критерий приёмки** скетч на верхней грани куба строит выступ ровно по грани; после изменения высоты куба выступ остаётся на грани; удаление грани → E041.

## Порядок работ

1. **Волна 1 (P0, ~11 дн):** T-001 → T-002, T-003, T-004, T-005 → T-006, T-007, T-008, T-009. Закрывает «фланец/кронштейн/корпус» целиком.
2. **Волна 2 (P1, ~14 дн):** T-010…T-022 — привычный Fusion и понятные ошибки.
3. **Волна 3 (P2, ~12 дн):** T-023…T-027 — по запросу, релиз не блокируют.

Каждая задача = отдельный PR: формат JSON + реализация + тесты с проверкой объёма/bbox + пример в `examples/`. Фича готова, когда `part.json` с ней проходит `cargo test`, а `qc build` даёт валидный STEP.
