# Qubite CAD — Технический SPEC продукта

Статус: **черновик** · Ревизия: 1 · Дата: 2026-12-14
База: `README.md`, `Cargo.toml`, `src/{lib,error,kernel,boolean,io,part,main}.rs`, `.github/workflows/ci.yml`.
Спецификации исследовательских направлений: `docs/research/cli-and-part-format.md` учтён в §3–4;
`sketch.md`, `fillet.md`, `viewport.md` пишутся параллельно — до их появления соответствующие
блоки помечены **TBD** и не являются обязательством.

## 1. Видение продукта и границы MVP

### 1.1 Видение
Qubite CAD — быстрый и лёгкий **параметрический CAD для Linux** на чистом Rust.
Твёрдотельное моделирование на базе B-rep ядра [`truck`](https://github.com/ricosjp/truck)
(чистый Rust, без C++-зависимостей): примитивы, булевы операции, параметрическая
история фич, экспорт STEP/STL. Принципы: **никакого облака, никакой телеметрии,
никакого Electron** — один компактный нативный бинарник, который работает
локально и мгновенно.

### 1.2 Целевой пользователь
- Инженер/хоббист на Linux, которому нужен командный/скриптовый параметрический CAD
  без тонн UI-накладных расходов (альтернатива-минимум в духе OpenSCAD, но на
  современном B-rep ядре и с честными STEP output'ом).
- Разработчик, встраивающий геометрию в свой пайплайн через библиотечный API `qubite_cad::...`.

### 1.3 MVP — что входит
Первый приёмлемый релиз (см. Milestone M6) даёт:
- примитивы: параллелепипед, цилиндр, сфера, конус (`kernel`);
- булево объединение/вычитание/пересечение двух тел (`boolean`);
- экспорт в STEP и STL (`io`);
- параметрическую модель детали из `part.json`: дерево фич → тело (`part`);
- командный интерфейс CLI (`cli`): `qubite-cad build <part.json> -o <file.step|stl>`.

### 1.4 MVP — что НЕ входит (явно отложено)
- Группы/составы из нескольких тел и сборки (assemblies);
- редактирование гранных поверхностей, продвинутые сопряжения (сложные скругления и фаски) за пределами базового `fillet`;
- 2D-эскиз с параметрическими ограничениями целиком — только заготовка в M6 `sketch` (TBD);
- интерактивный просмотрщик в реальном времени (только статический `viewport`, см. §6);
- импорт STEP/IGES/других форматов (MVP — экспорт + ре-парсинг своего STEP для валидации);
- Windows/macOS/графические приложения/распределённые сценарии;
- сетевое, облачное, экспертирование внешнего кода.

## 2. Архитектура

### 2.1 Модули и их назначение

| Модуль | Файл/ветка | Назначение | Статус |
|---|---|---|---|
| `kernel` | `src/kernel.rs` · `qc-kernel` | Примитивы (`box`, `cylinder`, `sphere`, `cone`) и трансформации (перенос, поворот, масштаб) | каркас, в разработке |
| `boolean` | `src/boolean.rs` · `qc-boolean` | `union` / `difference` / `intersection` на телах | каркас, в разработке |
| `io` | `src/io.rs` · `qc-io` | Экспорт STEP и STL | каркас, в разработке |
| `part` | `src/part.rs` | Параметрическая модель детали (JSON) → тело; история фич `Part/Feature/evaluate` | каркас, в разработке |
| `sketch` | — | 2D-эскизы (контуры, линии, дуги, окружности) как источник фич | **TBD** |
| `fillet` | — | Скругления и фаски кромок | **TBD** |
| `viewport` | — | Статическая визуализация/превью геометрии (MVP — рендер без интерактивности или заглушка) | **TBD** |
| `cli` | `src/main.rs` | Точка входа; парсинг аргументов (`clap`), чтение `part.json`, запуск пайплайна, вывод | smoke; полный CLI `qc` — M4 |
| `error` | `src/error.rs` | Единый тип ошибок `CadError` | реализован |

### 2.2 Зависимости между модулями

```
cli ──► part ──► kernel ──► boolean ──► solid (truck_topology::Solid)
  │           │        └────► io       ──► STEP / STL файл
  │           └────► error (общий для всех)
  └────► error
Part uses: kernel (построение примитивов), boolean (операции дерева фич),
          io (экспорт результата).
viewport (TBD): reads Solid из part, не изменяет геометрию.
sketch (TBD): feeds часть → part (создание фич из эскизов).
```

Правила слоёв:
1. **Никаких циклов**: `kernel` и `error` — самые нижние, ничего не знают о `part`/`cli`.
2. `boolean` работает только над телами (`Solid`), не знает про JSON/фичи.
3. `io` зависит от топологии и `error`, но не от `part`.
4. `part` — единственный, кто знает про JSON-формат и дерево фич.
5. `cli` — тонкая прослойка: чтение входа, вызов `part`/`io`, формат вывода в консоль.

### 2.3 Геометрия: крейты truck (из `Cargo.toml`)

```
truck-modeling  0.6.0   — высокоуровневое моделирование, builder (vertex/tsweep), Solid
truck-topology  0.6.0   — топология B-rep, CompressedSolid для сериализации
truck-shapeops  0.4.0   — операции над формами (булевы, трaнсформации)
truck-meshalgo  0.4.0   — триангуляция для STL/полимеша
truck-polymesh  0.6.0  — полигональные меши (STL-вывод)
truck-stepio    0.3.0   — экспорт STEP
ruststep        0.4.0   — парсинг STEP-документов (валидация re-parse)
serde/serde_json 1.x   — JSON (part.json), derive
clap            4.6.10 — CLI, derive
thiserror       2.0.21 — CadError
```

Проверено на практике (см. `src/main.rs`, CI smoke): цепочка
`builder::vertex → tsweep → Solid → compress() → StepModel → STEP-строка →
ruststep::parse` работает на Linux; box 2×1.5×0.8 собран за ~591µs, STEP ~7KB,
повторный парсинг успешен.

### 2.4 Единый тип ошибок — `CadError` (`src/error.rs`)
```rust
pub enum CadError {
    BooleanFailed,                          // результат булевой операции пуст/вырожден
    InvalidParameter(String),               // некорректный параметр фичи
    Io { path: PathBuf, source: io::Error },// ошибка чтения/записи файла
    Json(#[from] serde_json::Error),        // ошибка разбора part.json
    StepValidation(String),                 // STEP не прошёл обратный разбор
}
```
Все публичные функции библиотеки возвращают `Result<_, CadError>` — единый путь
для обработки ошибок в CLI и встраиванием.
---
## 3. Публичный API библиотеки (контракты)
Публичная поверхность экспортируется из `src/lib.rs`:
```rust
pub mod kernel;
pub mod boolean;
pub mod io;
pub mod part;
pub mod validate;   // вспомогательный слой проверок (по research)
pub mod sketch;     // TBD
pub mod fillet;     // TBD
pub mod viewport;   // TBD
pub mod error;
```

> Контракты ниже — целевые сигнатуры M1–M4. Тип `Solid` — публичная непрозрачная
> обёртка над `truck_topology::Solid` (в research — `TruckSolid`): внутренние типы
> truck наружу не выставляются, чтобы можно было менять ядро без ломки API.
> Любая публичная операция возвращает `Result<_, CadError>`. Где документ
> `docs/research/cli-and-part-format.md` задаёт иную форму — приоритет у него
> (этот раздел — сводка, а не замена).

### 3.1 `kernel` — примитивы
```rust
pub fn make_box(x: f64, y: f64, z: f64) -> Result<Solid, CadError>;      // центр в origin
pub fn make_cylinder(radius: f64, height: f64) -> Result<Solid, CadError>; // ось Z, центр в origin
pub fn make_sphere(radius: f64) -> Result<Solid, CadError>;              // центр в origin
pub fn make_cone(radius: f64, height: f64) -> Result<Solid, CadError>;   // основание в origin, вершина по +Z

pub fn translate(s: &Solid, d: [f64; 3]) -> Result<Solid, CadError>;
pub fn rotate(s: &Solid, rotate_deg: [f64; 3]) -> Result<Solid, CadError>; // X→Y→Z
pub fn scale(s: &Solid, factor: f64) -> Result<Solid, CadError>;
```
Ориентация вдоль произвольной оси (`axis: x|y|z`) и `apex: up|down` из `part.json`
реализуются трансформацией поверх базовых примитивов (M1/M4).
Гарантии: `radius <= 0`, `height <= 0`, любой размер `<= 0` → `CadError::InvalidParameter`.
### 3.2 `boolean` — булевы операции
```rust
pub fn union(a: &Solid, b: &Solid)        -> Result<Solid, CadError>;
pub fn difference(a: &Solid, b: &Solid)   -> Result<Solid, CadError>;
pub fn intersection(a: &Solid, b: &Solid) -> Result<Solid, CadError>;
pub enum BooleanOp { Union, Difference, Intersection }   // для динамического выбора
pub fn apply(a: &Solid, b: &Solid, op: BooleanOp) -> Result<Solid, CadError>;
```
Гарантии: вырожденный/пустой результат (касательные грани, вложенность без
пересечения) → `CadError::BooleanFailed`. Оба аргумента — консистентные замкнутые тела.

### 3.3 `io` — экспорт
```rust
pub fn export_step(solid: &Solid, path: impl AsRef<Path>) -> Result<(), CadError>;
pub fn export_stl(solid: &Solid, path: impl AsRef<Path>) -> Result<(), CadError>;
pub fn validate_step(path: impl AsRef<Path>) -> Result<(), CadError>;   // re-parse

// вариант из research: экспорт в строку + управление точностью STL
pub enum ExportFormat { Step, Stl }
pub struct TessOptions { pub linear: f64, pub angular: f64 } // по умолчанию 5e-4 м, 0.1745 рад
pub fn export(solid: &Solid, format: ExportFormat, tess: &TessOptions) -> Result<String, CadError>;
```
`export_step` — STEP AP214 через `truck-stepio`, `export_stl` — триангуляция
`truck-meshalgo`/`truck-polymesh`. `validate_step` при неудаче даёт
`CadError::StepValidation`; файловые ошибки — `CadError::Io`.
### 3.4 `part` — параметрическая модель детали
```rust
#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum Unit { Mm, Cm, M, Inch }                 // по умолчанию Mm
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default)]
pub enum FeatureMode { #[default] Add, Cut, Intersect }
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum FeatureKind {
    Box      { size: [f64; 3] },
    Cylinder { radius: f64, height: f64, #[serde(default)] axis: Axis },
    Sphere   { radius: f64 },
    Cone     { radius: f64, height: f64, #[serde(default)] axis: Axis,
               #[serde(default)] apex: Apex },
}
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Transform { pub translate: [f64; 3], pub rotate_deg: [f64; 3] } // сдвиг, затем повороты X→Y→Z
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Feature {
    pub name: Option<String>,
    pub mode: FeatureMode,
    #[serde(flatten)] pub kind: FeatureKind,
    #[serde(default)] pub transform: Transform,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Part {
    pub schema_version: u32,                 // v1
    pub name: String,                        // по умолчанию "untitled"
    pub units: Unit,
    pub features: Vec<Feature>,              // упорядоченная история, ≥ 1
    pub material: Material,                  // density_g_cm3, по умолчанию 1.0
}
impl Part {
    pub fn from_json(s: &str) -> Result<Part, CadError>;   // ошибки → CadError::Json
    pub fn to_json(&self) -> Result<String, CadError>;
    pub fn evaluate(&self) -> Result<Solid, CadError>;     // контракт задания
}
// Свободная функция — то же самое (имя из research, канонизируется в M4).
pub fn build(part: &Part) -> Result<Solid, CadError>;
```
`evaluate`/`build` — сердце параметрики: фичи применяются **строго последовательно**
в порядке массива (`add` = union, `cut` = difference, `intersect` = intersection);
первая фича создаёт тело. Пустое итоговое тело → ошибка модели, вырождение ядра →
`CadError::BooleanFailed`. Ошибка параметров → `CadError::InvalidParameter`.

### 3.5 `validate` — логические проверки (по research)
```rust
pub struct Problem { pub code: &'static str, pub severity: Severity, pub path: String, pub message: String }
pub enum Severity { Error, Warning }
pub fn validate_part(part: &Part, strict: bool) -> Vec<Problem>;   // E001–E013, W001
pub fn validate_geometry(part: &Part) -> Result<(), CadError>;     // + сборка тела
```
Коды ошибок/предупреждений — по таблице research (§4.2), в CLI пробрасываются как
exit-коды. Модуль может быть реализован внутри `part` — вынесение в отдельный
`validate` не является обязательным для MVP.
### 3.6 `sketch` / `fillet` / `viewport` — **TBD** (исследования)
Сигнатуры фиксируются по завершении `docs/research/sketch.md`, `fillet.md`,
`viewport.md`. Базовые ожидания:
- `sketch`: контуры (линия, дуга, окружность) → пригодные для вытягивания регионы; **TBD**;
- `fillet`: `fn fillet(solid: &Solid, edges: &[EdgeRef], radius: f64) -> Result<Solid, CadError>`; **TBD**;
- `viewport`: статический рендер `Solid` в `-o viewport.png`; **TBD**.
### 3.7 CLI — контракт команд (`docs/research/cli-and-part-format.md`)
Бинарь — **`qc`** (переименование из текущего `qubite-cad` — шаг M4). Общие флаги:
`-q/--quiet`, `-v/--verbose`, `--log-json`; версия/справка — `qc --version|--help`.
| Команда | Назначение |
|---|---|
| `qc build <part.json> -o FILE [-f stp\|step\|stl] [--stdin] [--no-validate] [--validate-only]` | основная: собрать и записать |
| `qc export -i FILE -o FILE -f stl\|stp\|step [--tessellation-lin …] [--tessellation-ang …]` | пере-экспорт/конвертация |
| `qc info <part.json> [--json]` | метаданные: объём, площадь, bbox, масса |
| `qc validate <part.json> [--json] [--strict]` | проверка без записи файла |
| `qc demo [DIR] [--list]` | сгенерировать cube/flange/bracket |
Контракт потоков: диагностика — `stderr`, машиночитаемые данные — `stdout`, файл —
только на диск. Exit-коды: `0` успех, `1` I/O, `2` ошибка валидации модели,
`3` ошибка геометрии ядра, `4` ошибка разбора аргументов, `130` Ctrl-C.
`--json` выдаёт один объект с обязательным `ok` и `verdict` (`ok|warning|fail`).
---
## 4. Формат `part.json`
Полная спецификация: **`docs/research/cli-and-part-format.md`** (разделы 2–4,
включая JSON Schema draft-07). Ниже — краткая схема; при расхождении приоритет у документа.
```json
{
  "schema_version": 1,
  "name": "cube",
  "units": "mm",
  "material": { "density_g_cm3": 7.85 },
  "features": [
    { "type": "box", "name": "body", "mode": "add",
      "params": { "size": [20, 20, 20] },
      "transform": { "translate": [0, 0, 0], "rotate_deg": [0, 0, 0] } },
    { "type": "cylinder", "mode": "cut",
      "params": { "radius": 4, "height": 30, "axis": "z" },
      "transform": { "translate": [0, 0, 0] } }
  ]
}
```

| Поле | Тип | Обяз. | По умолчанию |
|---|---|---|---|
| `schema_version` | int (`1`) | да | — |
| `name` | string | нет | `"untitled"` |
| `units` | `mm\|cm\|m\|in` | нет | `mm` |
| `material.density_g_cm3` | number > 0 | нет | `1.0` |
| `features` | array[Feature], min 1 | да | — |
| `features[].type` | `box\|cylinder\|sphere\|cone` | да | — |
| `features[].mode` | `add\|cut\|intersect` | да | `add` |
| `features[].name` | string | нет | — |
| `features[].params` | объект по типу | да | — |
| `features[].transform` | `{translate:[3], rotate_deg:[3]}` | нет | identity |

Параметры примитивов: `box.size=[w,h,d]`; `cylinder.radius/height/axis`;
`sphere.radius`; `cone.radius/height/axis/apex`. Все размеры — в `units`, все
примитивы центрированы в локальном нуле (конус — основание в нуле). Булевы
операции выполняются последовательно в порядке `features`, без ссылок по `id`.
`sketch`/`extrude` зарезервированы, но в v1 не реализуются (код `E012`).
Ошибки разбора/валидации — коды `E001–E013`, `W001` (research §4.2).

## 5. Нефункциональные требования (НФТ)

| # | Требование | Целевое значение | Как проверяется |
|---|---|---|---|
| N1 | Платформа | **Linux x86_64** (glibc-совместимый; см. CI на ubuntu-latest) | сборка в CI |
| N2 | Сторонние нативные зависимости | **Ноль C++-библиотек**; только чистый Rust (truck, serde, clap, thiserror, ruststep) | `cargo tree`, аудит `cc`/`pkg-config` билд-скриптов |
| N3 | Размер release-бинарника | **≤ 25 МБ** на диске (цель ~15 МБ для базового `qc`) | `ls -lh target/release/qc` |
| N4 | Потребление RAM при запуске и типовой операции | пик **≤ 150 МБ** на box→STEP; целая деталь ≤ 512 МБ | `/usr/bin/time -v` |
| N5 | Время старта до вывода результата | **≤ 1 с** для part.json из нескольких фич | `hyperfine 'qc build …'` |
| N6 | Паттерн геометрии (smoke) | box 2×1.5×0.8 → STEP за **< 5 мс** (сейчас ~0.6 мс) | тест в CI |
| N7 | Качество кода | `cargo fmt --check`, `clippy -D warnings`, юнит/интеграционные тесты проходят | CI workflow `.github/workflows/ci.yml` |
| N8 | Обратная совместимость STEP | любой экспортированный STEP успешно ре-парсится (`ruststep`) | `io::validate_step`, smoke в CI |
| N9 | Лицензия | **MIT** (в репо `LICENSE`) | неизменность LICENSE |
| N10 | Отсутствие сети/телеметрии | бинарник не обращается к сети, не содержит трекеров | аудит кода/зависимостей |

Текущая отправная точка: на master smoke box→STEP работает за ~591µs и даёт STEP ~7KB
— хороший задел под N5/N6.

## 6. Milestones (M1–M6)

Ветки-заготовки уже созданы: `feat/kernel` (M1), `feat/boolean` (M2), `feat/io` (M3);
ведётся разработка в ворктрисах `qc-{kernel,boolean,io}`. Слияния — только после
прогона критериев ниже. Оценки — ориентир на уверенную реализацию одним разработчиком.

### M1 — Ядро примитивов и трансформаций  ·  оценка ~2–3 дня
Критерии приёмки:
```bash
cargo test                          # юнит-тесты на box/cylinder/sphere/cone
cargo clippy --all-targets -- -D warnings
cargo build --release
```
Плюс: тесты на отрицательные размеры дают `CadError::InvalidParameter`; smoke
`main.rs` по-прежнему собирает box (регрессии нет). Ветка: `feat/kernel`.
**Done**: `kernel::make_{box,cylinder,sphere,cone}` + минимальные `translate/rotate/scale`.
### M2 — Булевы операции  ·  оценка ~2–3 дня
Критерии:
```bash
cargo test                          # union/difference/intersection на эталонных парах (напр. box+box, box∩цил)
cargo clippy --all-targets -- -D warnings
cargo test boolean_degenerate       # касательная/вложенная геометрия → CadError::BooleanFailed (без паники)
```
Ветка: `feat/boolean`. **Done**: `boolean::{union,difference,intersection}`
работают на перекрывающихся телах и корректно валят вырожденные случаи.

### M3 — Экспорт STEP/STL  ·  оценка ~2–3 дня
Критерии:
```bash
cargo test io_export                # каждое тело даёт непустой .step/.stl
cargo test io_step_roundtrip        # io::validate_step проходит на экспортированном STEP
cargo run --release                 # smoke master: box→STEP, файл непуст, re-parse Ok
```
Ветка: `feat/io`. **Done**: `io::{export_step, export_stl, validate_step, export}`; ре-парсинг
STEP всегда успешен (N8).
### M4 — Параметрическая модель part.json + CLI `qc`  ·  оценка ~4–5 дней
Критерии:
```bash
cargo test part                     # Part::from_json/to_json round-trip, evaluate на cube/flange/bracket-примерах
qc validate cube.part.json --json   # ok:true, verdict:"ok", exit 0
qc build cube.part.json -o /tmp/cube.stp        # exit 0, файл непуст
qc build --stdin -o /tmp/x.stp <<<'{"schema_version":1,"features":[]}'   # exit 2 (E009)
qc build missing.part.json -o /tmp/y.stp         # exit 1 (I/O)
```
**Done**: `part::{Part, Feature, FeatureKind, Transform, Unit, Material, from_json, to_json, evaluate}`,
модуль `validate` (E001–E013), CLI-команды `build/export/info/validate/demo`, бинарь переименован в `qc`.
Опора: `docs/research/cli-and-part-format.md` (готов, разделы 1–6).

### M5 — Эскизы и скругления ·  оценка ~4–6 дней
Критерии:
```bash
cargo test sketch                   # 2D-контур/регион из part.json строится без паники  (TBD)
cargo test fillet                   # скругление кромки меняет объём тела и не рвёт топологию (TBD)
cargo test
```
Опора: `docs/research/sketch.md`, `docs/research/fillet.md` (**TBD**). **Done**: базовый
`sketch` (TBD) + `fillet(edges, radius)`.
### M6 — Статический viewport, НФТ-обвязка и публичный релиз  ·  оценка ~3–5 дней
Критерии:
```bash
cargo build --release                        # N3: бинарник ≤ 25 МБ
/usr/bin/time -v ./target/release/qc build …  # N4: RAM ≤ 150 МБ
hyperfine './target/release/qc build …'       # N5: ≤ 1 с
./target/release/qc viewport … -o /tmp/v.png  # TBD viewport — статический рендер
cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt -- --check
```
**Done**: релиз `v0.1.0`, PASS всех критериев N1–N10, публичная документация
(`#![doc]`, rustdoc), заметки о релизе.

## 7. Риски и открытые вопросы

### Риски
| Риск | Вероятность | Влияние | Смягчение |
|---|---|---|---|
| Булевы операции truck выдают вырожденный результат на касательных/вложенных телах | средняя | среднее | жёсткие тесты в M2, обёртка через `CadError::BooleanFailed`, документация ограничений |
| STL-триангуляция `truck-meshalgo` даёт дыры/несовпадение параметров (отклонение от исходной поверхности) | средняя | высокое | тесты сетки в M3, контроль точности, ограничение размера ячеек |
| Разрастание дерева фич `part.json` до сложной логики (вложенные булевы, трансформации) | средняя | среднее | фиксированная схема v1 (`schema_version`), строгий `from_json` + `validate` |
| Размер/запуск бинарника выходят за НФТ из-за зависимостей | низкая–средняя | низкое | замер на каждом milestone (N3–N5), пересмотр фиче-флагов |
| Нативные билд-скрипты (`cc`, `pkg-config`) в транзитивных зависимостях | низкая | низкое | `cargo tree` на N2, удержание набора зависимостей в чисто-Rust |

### Открытые вопросы (нужны решения/исследования — помечено **TBD**)
1. Статус и границы модулей `sketch`, `fillet`, `viewport` — что реально входит в MVP, а что после (решит research).
2. Есть ли потребность в интерактивном `viewport` на старте или достаточно статического рендера в PNG.
3. Точный целевой размер бинарника и лимит RAM — зафиксировать числа по результатам замеров M1–M3.
4. Минимальная поддерживаемая версия Rust (в Cargo.toml `edition = "2024"`; поднять MSRV-политику).
5. Ре-парсинг STEP через `ruststep` — достаточен ли как критерий валидности экспорта (полнота, а не только парсинг).
6. Каноническое имя сборки модели: `Part::evaluate` (контракт задания) vs `part::build` (research) — свести к одному в M4, второй оставить алиасом.
7. Миграция `schema_version` > 1: политика чтения старых файлов и предупреждений о новых (research §2.2, E003).

## Приложение
- Исходники утверждающих свидетельств: `README.md`, `Cargo.toml`, `src/{lib,error,main}.rs`, CI smoke.
- Research-спецификации:
  - `docs/research/cli-and-part-format.md` — **готов**, учтён в §3.4–3.7 и §4;
  - `docs/research/sketch.md`, `docs/research/fillet.md`, `docs/research/viewport.md` — **TBD** (пишутся параллельно).
- Лицензия: MIT (файл `LICENSE` в корне репозитория).