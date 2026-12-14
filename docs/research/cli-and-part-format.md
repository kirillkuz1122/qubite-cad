# CLI `qc` и формат `part.json`

Статус: черновик к обсуждению. Документ фиксирует два контракта, которые дальше нельзя менять
без миграции: интерфейс командной строки и JSON-описание детали. Оба опираются на один и тот же
тип `part::Part` из библиотеки, поэтому бинарь `qc` остаётся тонкой обёрткой.

Ориентиры: `README.md` (цель — лёгкий параметрический CAD на truck), `src/main.rs` (работающий
срез «коробка → STEP → повторный разбор»), `src/error.rs` (`CadError` уже содержит нужные
варианты), `Cargo.toml` (clap, serde, serde_json, thiserror уже есть).

---

## 1. CLI на clap

Бинарь называется `qc`.

### 1.1 Команды

| Команда | Назначение |
|---|---|
| `qc build <part.json>` | собрать деталь и записать тело в файл |
| `qc export` | пере-экспорт: `part.json` или `.stp` → `.stl`/`.stp` |
| `qc info` | метрики модели без записи файла (габариты, объём, масса, состав фич) |
| `qc validate` | проверить JSON и (опционально) геометрию, файл не писать |
| `qc demo` | сгенерировать три примера деталей в каталог |

### 1.2 Глобальные флаги (до подкоманды)

```
qc [--quiet|-q] [--verbose|-v] [--log-json] <COMMAND> ...
qc --version | --help
```

- `-q/--quiet` — не печатать человеческий прогресс, остаются только ошибки.
- `-v/--verbose` — время и результат каждой фичи (для отладки сборки).
- `--log-json` — служебные сообщения одной JSON-строкой в `stderr` (для сбора логов).
- По умолчанию: результат → `stdout`, диагностика → `stderr`.

### 1.3 `qc build`

```
qc build <PART> -o <FILE> [-f stp|step|stl]
qc build --stdin -o <FILE> [--stdin-name name]
qc build <PART> --check          # собрать, файл не писать (то же, что validate --geometry)
```

- `<PART>` — путь к `part.json`. `--stdin` читает JSON из stdin (для генераторов и пайпов).
- `-o/--output` — обязателен, если не указан `--check`.
- `-f/--format` — `stp` (синоним `step`) или `stl`.
  **Разрешение формата:** явный `-f` побеждает; иначе берётся расширение `-o`; иначе — ошибка
  использования (`E100` уровня CLI, exit 4). `.STEP`/`.STP`/`.stl` регистронезависимы.
- `--tessellation-lin <мм>` (по умолчанию `0.5`) и `--tessellation-ang <рад>` (по умолчанию
  `0.1745` ≈ 10°) — только для STL; на STEP не влияют и игнорируются с предупреждением `W003`.

Порядок работы: разбор JSON → логическая валидация → сборка тела → экспорт → повторный разбор
STEP (для `-f stp`) → запись файла. Файл пишется атомарно: сначала во временный `<file>.tmp`,
затем `rename`, чтобы неудачная сборка не оставляла битый `.stp`.

### 1.4 `qc export`

```
qc export -i <FILE> -o <FILE> -f stl|stp|step [--tessellation-lin ...] [--tessellation-ang ...]
```

- `-i/--input` — `part.json` (тогда сначала выполняется `build`) либо готовый `.stp` (пере-экспорт).
- `-o/--output`, `-f/--format` — обязательны; `-f` здесь не выводится из расширения, чтобы не
  путать «перекодировать» и «просто переименовать».
- Экспорт STEP→STL — единственный честный сценарий конвертации в v1; STL→STEP не поддерживается
  (сетка не восстанавливается в B-rep) — exit 2 с `E014`.

### 1.5 `qc info`

```
qc info <PART> [--json]
```

Без `--json` — таблица для человека: имя, `schema_version`, состав фич по типам, габаритный
бокс `min/max` по XYZ, объём, площадь поверхности, масса (если задана плотность).
С `--json` — объект из 1.7 на `stdout`. `info` не пишет файлов и не требует `-o`.

### 1.6 `qc validate`

```
qc validate <PART> [--json] [--strict] [--geometry]
```

- `--json` — машиночитаемый отчёт (1.7).
- `--strict` — предупреждения становятся ошибками (exit 2).
- `--geometry` — дополнительно собрать тело: ловит `E013` (пустой результат) и `E100`
  (ядро не смогло выполнить булеву операцию). Без флага геометрия не считается — это быстрый
  фильтр для CI, который не зависит от truck.

### 1.7 `qc demo`

```
qc demo [DIR]        # создаёт DIR/{cube,flange,bracket}.part.json
qc demo --list       # печатает имена встроенных примеров, ничего не пишет
```

Встроенные примеры совпадают с разделом 3. `qc demo` без `DIR` пишет в текущий каталог.
Существующие файлы не перезаписываются без `--force`.

### 1.8 stdout / stderr / JSON

- Человеческий прогресс (`build`, `export`) — только `stderr`. Пример:
  `qc: flange: 10 features, body 51 043 mm³, STEP 12 480 bytes, 8 мс`.
- Данные (`info --json`, `validate --json`, `demo --list`) — `stdout`, ровно один JSON-объект.
- Бинарное содержимое файлов в `stdout` **никогда** не попадает; при `-o -` (позже) — только
  отдельной договорённостью.
- Код `--json`-ответа строится так, чтобы `jq -e .ok` был достаточен для проверки в скрипте.

Форма ответа `info --json`:

```json
{
  "ok": true,
  "name": "flange",
  "schema_version": 1,
  "units": "mm",
  "feature_counts": { "box": 0, "cylinder": 10, "sphere": 0, "cone": 0 },
  "bbox": { "min": [-40.0, -40.0, -4.0], "max": [40.0, 40.0, 4.0] },
  "volume_mm3": 51043.2,
  "surface_mm2": 21044.9,
  "mass_g": 400.7
}
```

Форма ответа `validate --json`:

```json
{
  "ok": false,
  "verdict": "fail",
  "problems": [
    { "code": "E002", "severity": "error", "path": "features[1].params.radius",
      "message": "radius must be > 0, got 0.0" }
  ]
}
```

`verdict`: `ok` (нет проблем), `warning` (только W-коды), `fail` (есть E-коды).
`ok` = `verdict == "ok" || (verdict == "warning" && !strict)`.

### 1.9 Коды возврата

| Код | Когда |
|---|---|
| `0` | успех; `validate` без ошибок (предупреждения допустимы, если не `--strict`) |
| `1` | ошибка ввода-вывода: файл не найден, нет прав, диск, битый UTF-8 |
| `2` | модель неверна: JSON, схема, параметры, пустое тело, неподдерживаемая конвертация |
| `3` | геометрический сбой ядра: булева операция выродилась или вернула пустоту |
| `4` | ошибка использования CLI: неизвестная команда/флаг, нет `-o`, формат не определён |
| `5` | `qc check-print`: вердикт `fail` (сетка не манифолд, не влезает в стол, пустая) |
| `130` | прервано SIGINT |

Практика реализации: `Cli::try_parse()` вместо `parse()`, потому что clap по умолчанию выходит
с кодом 2 и смешивается с «модель неверна». В `main` разбираем `clap::error::ErrorKind` и
завершаемся кодом 4 (`DisplayHelp`/`DisplayVersion` — код 0). Это единственное место, где CLI
переопределяет поведение clap.

---

## 2. Формат `part.json`

### 2.1 Принципы

- Файл декларативный: только данные, никакой логики и вычислений.
- История — линейный массив `features`, булевы операции применяются строго по порядку.
  Переставил элемент — изменился результат; это и есть минимальная параметрика.
- Все длины — числа в единицах `units`. Углы — только в градусах, чтобы не путать с радианами.
- Примитивы строятся вокруг локального начала координат, затем применяется `transform`.
- Расширение через `type` — новый вариант enum не ломает старые файлы.

### 2.2 Верхний уровень

```json
{
  "schema_version": 1,
  "name": "flange",
  "units": "mm",
  "material": { "density_g_cm3": 7.85 },
  "features": [ ... ]
}
```

| Поле | Тип | Обяз. | По умолчанию | Смысл |
|---|---|---|---|---|
| `schema_version` | int | да | — | версия схемы; сейчас только `1` |
| `name` | string | нет | `"untitled"` | имя для STEP-заголовка и логов |
| `units` | enum | нет | `"mm"` | `mm`, `cm`, `m`, `in`; масштаб всех длин |
| `material.density_g_cm3` | number | нет | `1.0` | только для массы в `qc info` |
| `features` | array | да | — | минимум одна фича |

### 2.3 Фича

```json
{
  "type": "cylinder",
  "mode": "cut",
  "name": "bolt_hole_1",
  "params": { "radius": 4, "height": 12, "axis": "z" },
  "transform": { "translate": [30, 0, 0], "rotate_deg": [0, 0, 0] }
}
```

- `mode`: `add` (по умолчанию, объединение; для первой фичи — просто построение),
  `cut` (вычитание), `intersect` (пересечение). Любой `mode` кроме `add` для первой фичи — `E011`.
- `name` опционален, попадает в сообщения об ошибках (`features[3] ("bolt_hole_1")`).
- `transform` опционален; отсутствие = тождественное преобразование.
- **Порядок:** примитив строится в локальных координатах → `translate` → поворот
  `rotate_deg` вокруг X, затем Y, затем Z (углы Эйлера, градусы). Порядок фиксирован и
  документирован, чтобы файл читался однозначно.

### 2.4 Примитивы

| `type` | `params` | Геометрия |
|---|---|---|
| `box` | `size: [w, h, d]`, все > 0 | параллелепипед с центром в локальном нуле, грани вдоль осей |
| `cylinder` | `radius > 0`, `height > 0`, `axis: "x"\|"y"\|"z"` (по умолчанию `z`) | цилиндр, центр в нуле, ось вдоль `axis`, полная высота `height` |
| `sphere` | `radius > 0` | сфера с центром в локальном нуле |
| `cone` | `radius > 0`, `height > 0`, `axis` (по умолчанию `z`), `apex: "up"\|"down"` (по умолчанию `up`) | конус: основание в локальном нуле, вершина на расстоянии `height` вдоль `axis` (`down` — в противоположную сторону) |

Смысл «центр в нуле» выбран специально: куб 20×20×20 стоит в центре координат, и его габариты
симметричны (`[-10..10]`), что совпадает с текущим `main.rs` и упрощает тесты. Если понадобится
«на плоскости стола», это делается одной трансляцией, а не вторым набором правил.

### 2.5 Будущее: `sketch` / `extrude`

Схема зарезервирована, но в v1 **не реализована**. Появится блок верхнего уровня
`sketches: { "<имя>": { "plane": "xy|xz|yz", "contours": [...] } }` и фича:

```json
{ "type": "extrude", "mode": "add",
  "params": { "sketch": "slot", "depth": 10, "direction": [0, 0, 1] } }
```

Правило совместимости: `schema_version` повышается только при изменении смысла существующих
полей. Добавление новых `type` и необязательных полей — без повышения версии; парсер v1 на
`extrude` отвечает `E012` с понятным сообщением «sketch/extrude не реализованы».

---

## 3. Примеры

### 3.1 Куб

```json
{
  "schema_version": 1,
  "name": "cube",
  "units": "mm",
  "features": [
    { "type": "box", "mode": "add", "params": { "size": [20, 20, 20] } }
  ]
}
```

### 3.2 Фланец с отверстиями

Основание Ø80×8, центральное отверстие Ø24, восемь крепёжных отверстий Ø8 на окружности Ø60.

```json
{
  "schema_version": 1,
  "name": "flange",
  "units": "mm",
  "material": { "density_g_cm3": 7.85 },
  "features": [
    { "type": "cylinder", "mode": "add", "name": "base",
      "params": { "radius": 40, "height": 8, "axis": "z" } },
    { "type": "cylinder", "mode": "cut", "name": "bore",
      "params": { "radius": 12, "height": 10, "axis": "z" } },

    { "type": "cylinder", "mode": "cut", "name": "bolt_1",
      "transform": { "translate": [30, 0, 0] },
      "params": { "radius": 4, "height": 10, "axis": "z" } },
    { "type": "cylinder", "mode": "cut", "name": "bolt_2",
      "transform": { "translate": [21.213, 21.213, 0] },
      "params": { "radius": 4, "height": 10, "axis": "z" } },
    { "type": "cylinder", "mode": "cut", "name": "bolt_3",
      "transform": { "translate": [0, 30, 0] },
      "params": { "radius": 4, "height": 10, "axis": "z" } },
    { "type": "cylinder", "mode": "cut", "name": "bolt_4",
      "transform": { "translate": [-21.213, 21.213, 0] },
      "params": { "radius": 4, "height": 10, "axis": "z" } },
    { "type": "cylinder", "mode": "cut", "name": "bolt_5",
      "transform": { "translate": [-30, 0, 0] },
      "params": { "radius": 4, "height": 10, "axis": "z" } },
    { "type": "cylinder", "mode": "cut", "name": "bolt_6",
      "transform": { "translate": [-21.213, -21.213, 0] },
      "params": { "radius": 4, "height": 10, "axis": "z" } },
    { "type": "cylinder", "mode": "cut", "name": "bolt_7",
      "transform": { "translate": [0, -30, 0] },
      "params": { "radius": 4, "height": 10, "axis": "z" } },
    { "type": "cylinder", "mode": "cut", "name": "bolt_8",
      "transform": { "translate": [21.213, -21.213, 0] },
      "params": { "radius": 4, "height": 10, "axis": "z" } }
  ]
}
```

Высота отверстий `10 > 8` — намеренно: режущий инструмент должен выходить за тело с обеих сторон,
иначе на гранях остаются совпадающие поверхности, которые truck не любит. Это же правило
описываем в документации: «cut всегда длиннее, чем материал».

### 3.3 Кронштейн

Плита 60×40×6, вертикальная стенка 60×6×40 у заднего края, отверстие Ø10 сквозь стенку,
два отверстия Ø6 в плите.

```json
{
  "schema_version": 1,
  "name": "bracket",
  "units": "mm",
  "features": [
    { "type": "box", "mode": "add", "name": "plate",
      "params": { "size": [60, 40, 6] } },
    { "type": "box", "mode": "add", "name": "wall",
      "transform": { "translate": [0, 17, 20] },
      "params": { "size": [60, 6, 40] } },
    { "type": "box", "mode": "add", "name": "gusset",
      "transform": { "translate": [0, 8, 12], "rotate_deg": [-45, 0, 0] },
      "params": { "size": [8, 30, 30] } },
    { "type": "cylinder", "mode": "cut", "name": "shaft_hole",
      "transform": { "translate": [0, 17, 28], "rotate_deg": [90, 0, 0] },
      "params": { "radius": 5, "height": 20, "axis": "z" } },
    { "type": "cylinder", "mode": "cut", "name": "mount_hole_l",
      "transform": { "translate": [-22, -10, 0] },
      "params": { "radius": 3, "height": 10, "axis": "z" } },
    { "type": "cylinder", "mode": "cut", "name": "mount_hole_r",
      "transform": { "translate": [22, -10, 0] },
      "params": { "radius": 3, "height": 10, "axis": "z" } }
  ]
}
```

`shaft_hole` повёрнут на 90° вокруг X: ось `z` примитива становится осью `-y`, то есть отверстие
идёт горизонтально сквозь стенку.

### 3.4 JSON Schema (draft-07)

```json
{
  "$schema": "http://json-schema.org/draft-07/schema#",
  "$id": "https://qubiteapp.online/cad/part.schema.json",
  "title": "Qubite CAD part",
  "type": "object",
  "required": ["schema_version", "features"],
  "additionalProperties": false,
  "properties": {
    "schema_version": { "const": 1 },
    "name": { "type": "string", "minLength": 1 },
    "units": { "enum": ["mm", "cm", "m", "in"], "default": "mm" },
    "material": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "density_g_cm3": { "type": "number", "exclusiveMinimum": 0 }
      }
    },
    "features": {
      "type": "array", "minItems": 1,
      "items": { "$ref": "#/definitions/feature" }
    }
  },
  "definitions": {
    "xyz": {
      "type": "array", "minItems": 3, "maxItems": 3,
      "items": { "type": "number" }
    },
    "positive": { "type": "number", "exclusiveMinimum": 0 },
    "transform": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "translate": { "$ref": "#/definitions/xyz" },
        "rotate_deg":  { "$ref": "#/definitions/xyz" }
      }
    },
    "feature": {
      "type": "object",
      "required": ["type", "params"],
      "additionalProperties": false,
      "properties": {
        "type": { "enum": ["box", "cylinder", "sphere", "cone"] },
        "mode": { "enum": ["add", "cut", "intersect"], "default": "add" },
        "name": { "type": "string", "minLength": 1 },
        "params": { "type": "object" },
        "transform": { "$ref": "#/definitions/transform" }
      },
      "allOf": [
        { "if":   { "properties": { "type": { "const": "box" } } },
          "then": { "properties": {
            "params": {
              "type": "object",
              "required": ["size"],
              "additionalProperties": false,
              "properties": {
                "size": { "type": "array", "minItems": 3, "maxItems": 3,
                          "items": { "$ref": "#/definitions/positive" } }
              }
            } } } },

        { "if":   { "properties": { "type": { "const": "cylinder" } } },
          "then": { "properties": {
            "params": {
              "type": "object",
              "required": ["radius", "height"],
              "additionalProperties": false,
              "properties": {
                "radius": { "$ref": "#/definitions/positive" },
                "height": { "$ref": "#/definitions/positive" },
                "axis":   { "enum": ["x", "y", "z"], "default": "z" }
              }
            } } } },

        { "if":   { "properties": { "type": { "const": "sphere" } } },
          "then": { "properties": {
            "params": {
              "type": "object",
              "required": ["radius"],
              "additionalProperties": false,
              "properties": { "radius": { "$ref": "#/definitions/positive" } }
            } } } },

        { "if":   { "properties": { "type": { "const": "cone" } } },
          "then": { "properties": {
            "params": {
              "type": "object",
              "required": ["radius", "height"],
              "additionalProperties": false,
              "properties": {
                "radius": { "$ref": "#/definitions/positive" },
                "height": { "$ref": "#/definitions/positive" },
                "axis":   { "enum": ["x", "y", "z"], "default": "z" },
                "apex":   { "enum": ["up", "down"], "default": "up" }
              }
            } } } }
      ]
    }
  }
}
```

Почему `if/then`, а не `oneOf` по `params`: JSON Schema не умеет связывать два соседних поля,
а `oneOf` из четырёх веток без дискриминатора ловил бы `{"radius":4}` одновременно в
`cylinder` и `sphere`. `if/then` привязывает форму `params` к значению `type` — это корректно
в draft-07 и проверяется `ajv`/`jsonschema`.

---

## 4. Ошибки и валидация

### 4.1 Что считаем ошибкой

**Ошибка модели (exit 2)** — деталь нельзя корректно собрать:
- JSON не парсится, нет `features`, `schema_version` не `1`;
- неизвестный `type`/`mode`, лишние поля (при `--strict`);
- параметры вне области определения: `size`/`radius`/`height` ≤ 0, `NaN`/`Infinity`;
- первая фича с `mode != add`;
- пустое итоговое тело (всё вырезано).

**Предупреждение (exit 0)** — модель собирается, но подозрительна:
- `cut`/`intersect`, который не пересекает тело (фича бесполезна);
- единицы не `mm` (риск перепутать масштаб);
- STL-триангуляция грубее 1% от габарита.

**Сбой ядра (exit 3)** — данные корректны, но геометрия не получилась: вырождение, касание
границ, самопересечение после булевой операции. Это отдельный код, потому что предсказать
такое из JSON нельзя, и пользователю важно понимать: «файл верный, движок не справился».

### 4.2 Коды

| Код | Уровень | Сообщение (шаблон) |
|---|---|---|
| `E001` | error | `invalid JSON: {serde_message}` |
| `E002` | error | `{param} must be > 0, got {value}` |
| `E003` | error | `unsupported schema_version {v}, expected 1` |
| `E004` | error | `missing required field "{field}"` |
| `E005` | error | `unknown feature type "{value}"` |
| `E006` | error | `unknown mode "{value}", expected add/cut/intersect` |
| `E007` | error | `params for "{type}" cannot be parsed: {serde_message}` |
| `E008` | error | `unknown field "{field}"` (только `--strict`) |
| `E009` | error | `"features" must contain at least one feature` |
| `E010` | error | `feature {i} uses non-add mode on an empty body` |
| `E011` | error | `transform must have 3 finite numbers` |
| `E012` | error | `feature type "{t}" is reserved for a future version` |
| `E013` | error | `resulting body is empty: all features cancelled out` |
| `E014` | error | `conversion {from} -> {to} is not supported` |
| `E100` | error | `boolean operation failed: empty or degenerate result` |
| `W001` | warning | `feature {i} ("{name}") does not intersect the body` |
| `W002` | warning | `units are "{u}", not mm; dimensions are scaled` |
| `W003` | warning | `tessellation tolerance {t} is coarse for part size {s}` |

Формат человеческой строки: `qc: error[E002] at features[2].params.radius: radius must be > 0, got 0`.
В JSON — поля `code`, `severity`, `path` (JSON-путь, не RFC6901, чтобы читалось глазами),
`message`. Один и тот же `Problem` используется в CLI и в библиотеке, поэтому сообщения
не дублируются.

### 4.3 Что ошибкой НЕ является

- Погрешность `f64` в последних разрядах.
- Лишние необязательные поля вроде `"comment"`: в мягком режиме игнорируются (в `--strict` — `E008`).
- Отсутствие `name`, `units`, `material` — берутся значения по умолчанию.
- Повторная сборка одного файла — детерминирована, побайтово одинаковый `.stp` (кроме
  временной метки в заголовке; её тоже фиксируем, чтобы тесты были стабильны).

---

## 5. Публичный API библиотеки (`lib.rs`)

Задача: пользователь библиотеки не должен видеть типы truck. Меняем ядро — не ломаем API.

```rust
pub mod error;     // CadError (уже есть)
pub mod kernel;    // примитивы → Solid
pub mod boolean;   // union / difference / intersection
pub mod io;        // export_step / export_stl
pub mod part;      // Part и разбор JSON
pub mod validate;  // Problem, проверки
```

### 5.1 Модель

```rust
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub enum Unit { #[default] Mm, Cm, M, Inch }

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub enum Axis { X, Y, #[default] Z }

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub enum FeatureMode { #[default] Add, Cut, Intersect }

/// Тело примитива: тип и параметры живут вместе, JSON выглядит как
/// { "type": "box", "params": { "size": [20,20,20] } }.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type", content = "params", rename_all = "lowercase")]
pub enum Primitive {
    Box { size: [f64; 3] },
    Cylinder { radius: f64, height: f64, #[serde(default)] axis: Axis },
    Sphere { radius: f64 },
    Cone { radius: f64, height: f64, #[serde(default)] axis: Axis,
           #[serde(default)] apex: Apex },
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub struct Transform {
    #[serde(default)] pub translate: [f64; 3],
    #[serde(default)] pub rotate_deg: [f64; 3],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Feature {
    #[serde(default)] pub name: Option<String>,
    #[serde(default)] pub mode: FeatureMode,
    #[serde(default)] pub transform: Transform,
    #[serde(flatten)] pub primitive: Primitive,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Material {
    #[serde(default = "one")] pub density_g_cm3: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Part {
    pub schema_version: u32,
    #[serde(default = "untitled")] pub name: String,
    #[serde(default)] pub units: Unit,
    #[serde(default)] pub material: Material,
    #[serde(default)] pub features: Vec<Feature>,
}

impl Part {
    /// Разбор с проверкой схемы (schema_version, непустой features).
    pub fn from_json(s: &str) -> Result<Self, CadError>;
    pub fn to_json(&self) -> Result<String, CadError>;
}
```

Замечание по serde: `#[serde(flatten)]` вместе с `tag/content`-enum — рабочий, но капризный
паттерн; при реализации шага 2 его надо закрыть юнит-тестом на все четыре типа и на
`deny_unknown_fields`. Запасной вариант, если flatten не сложится: сделать в `Feature`
поле `params: Primitive` с `#[serde(untagged)]` — JSON не меняется, меняется только Rust-тип.

### 5.2 Геометрия

```rust
/// Непрозрачное тело. Внутри — truck::topology::Solid, наружу это не протекает.
pub struct Solid(/* private */);

#[derive(Clone, Copy, Debug)]
pub struct BBox { pub min: [f64; 3], pub max: [f64; 3] }

pub struct MassProperties {
    pub volume_mm3: f64,
    pub surface_mm2: f64,
    pub bbox: BBox,
}

impl Solid {
    pub fn from_primitive(p: &Primitive, t: &Transform) -> Result<Self, CadError>;
    pub fn union(&self, other: &Solid) -> Result<Solid, CadError>;
    pub fn difference(&self, other: &Solid) -> Result<Solid, CadError>;
    pub fn intersection(&self, other: &Solid) -> Result<Solid, CadError>;
    pub fn mass_properties(&self) -> MassProperties;
    /// Сквозная проверка: контур замкнут, объём положителен.
    pub fn is_valid(&self) -> bool;
}

/// Собрать деталь: фичи применяются по порядку.
pub fn build(part: &Part) -> Result<Solid, CadError>;
```

Сознательно **не** вводим трейт `SolidLike` с `dyn`: у нас одно ядро, а трейт-объекты усложняют
сигнатуры и мешают возвращать `Result<Solid, _>`. Если появится второе ядро, трейт добавится
вторым слоем без ломки этого API.

### 5.3 Экспорт и валидация

```rust
pub struct TessOptions { pub linear_mm: f64, pub angular_rad: f64 }
impl Default for TessOptions { /* 0.5 мм, 10° */ }

pub enum ExportFormat { Step, Stl }

pub fn export_step(solid: &Solid, name: &str) -> Result<String, CadError>;
pub fn export_stl(solid: &Solid, tess: &TessOptions) -> Result<String, CadError>;
/// STEP дополнительно разбирается обратно (ruststep), иначе StepValidation.
pub fn export_verified(solid: &Solid, format: ExportFormat, name: &str,
                       tess: &TessOptions) -> Result<String, CadError>;

pub enum Severity { Error, Warning }
pub struct Problem { pub code: &'static str, pub severity: Severity,
                     pub path: String, pub message: String }

pub fn validate(part: &Part) -> Vec<Problem>;
pub fn validate_with_geometry(part: &Part) -> Vec<Problem>;
```

### 5.4 Что не экспортируем

- `truck_*` типы и `CompressedSolid` — деталь реализации.
- Коды возврата процесса — это контракт бинаря, а не библиотеки.
- Внутренние структуры валидатора (промежуточные AST-узлы), чтобы не обещать их стабильность.

---

## 6. План реализации

Каждый шаг — отдельный PR, зелёный CI (`fmt`, `clippy -D warnings`, тесты), без коммита в чужие ветки.

1. **Каркас CLI.** `main.rs` разбить на `cli/mod.rs` + `cli/{build,export,info,validate,demo}.rs`.
   Clap-derive структуры, коды возврата из 1.9, заглушки команд возвращают `E012`/exit 2.
   Тесты: `assert_cmd` + `predicates` в `dev-dependencies`.
2. **`part`.** Типы из 5.1, `Part::from_json`, `deny_unknown_fields`, тест на трёх примерах и на
   каждую ошибку `E001`–`E011`.
3. **`validate`.** Логические проверки без геометрии, `Problem`, `validate --json`. Тест: битый
   фланец даёт ровно ожидаемый набор кодов и exit 2.
4. **`kernel`.** `box`, `cylinder`, `sphere`, `cone` через `truck::builder`, честный `axis`:
   поворот базовой окружности до `tsweep`. Тесты: `bbox` и объём с точностью 1e-9.
5. **`boolean`.** Обёртки над `truck::shapeops` с маппингом ошибок в `CadError::BooleanFailed`.
   Тесты: куб∪сфера, куб−цилиндр, куб∩куб.
6. **`io`.** STEP вынести из `main.rs`; STL через `truck_polymesh::triangulation` +
   `TessOptions`. Обязательный обратный разбор STEP. Тесты: round-trip и размер файла > 0.
7. **`part::build`.** Последовательное применение фич; пустое тело → `E013`; несовпадение
   `mode` у первой фичи → `E010`. Тесты на фланец и кронштейн из раздела 3 (сверка объёма
   с расчётным в пределах 0.1%).
8. **Сквозной `qc build`.** Связать всё: `build cube.part.json -o cube.stp`, атомарная запись,
   `--stdin`. Тест-скрипт: сборка, повторная сборка, побайтовое сравнение.
9. **`qc demo` и `qc info`.** Встроенные примеры (те же строки, что в разделе 3) + `--list`;
   `info` с массой. Тест: `qc demo` в tempdir → `qc validate` по каждому файлу.
10. **Документация.** README: раздел «CLI» с пятью командами, ссылка на этот файл; схема
    `part.schema.json` кладётся рядом с примером в `examples/` и проверяется в CI
    (`ajv` или `python -m jsonschema`).

Критерий готовности этапа:
```bash
qc demo /tmp/qc && qc validate /tmp/qc/cube.part.json --json   # ok, exit 0
qc build /tmp/qc/flange.part.json -o /tmp/flange.stp           # exit 0, файл непустой
qc build /tmp/qc/flange.part.json -o /tmp/flange.stl -f stl     # exit 0
echo '{"schema_version":1,"features":[]}' | qc build --stdin -o /tmp/x.stp  # exit 2, E009
qc export -i /tmp/flange.stl -o /tmp/y.stp -f stp               # exit 2, E014
```

---

## 7. Открытые вопросы для ревью

- **Пустые `params` у `box`.** Сейчас `size` обязателен. Альтернатива — `{"size":20}` как куб
  со стороной 20. Решение: оставить строго три числа, чтобы не плодить неоднозначность чтения.
- **`rotate_deg` и повторные повороты.** Порядок X→Y→Z выбран и зафиксирован. Если пользователям
  понадобятся произвольные оси, добавим `rotate_axis_angle: { axis: [x,y,z], deg: f64 }` без
  ломки текущего поля.
- **`qc build -o -`** (вывод в stdout) — полезно для пайпов, но мешает человеческому прогрессу в
  `stderr`; вернёмся после первого релиза.
- **Детерминированный STEP.** В заголовок `FILE_NAME`/`FILE_DESCRIPTION` пишем фиксированную
  временную метку, иначе побайтовые тесты нестабильны. Уточнить при реализации шага 6.