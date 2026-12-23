# Qubite CAD — руководство пользователя

Документ описывает формат `part.json`, команды `qc` и библиотеку готовых примеров.
Контракт формата и CLI зафиксирован в [`docs/research/cli-and-part-format.md`](research/cli-and-part-format.md);
здесь — практическая часть: как собрать, как описать деталь, что делать, когда не собирается.

> **Статус реализации.** Ядро (`kernel`, `boolean`, `io`) и модуль `part` работают: примитивы,
> выдавливание 2D-профилей, тело вращения, loft/sweep/coil, резьба, отверстия и оболочка,
> скругления/фаски, массивы/зеркало, scale/split/offset, text/rib, импорт STEP, экспорт STEP/STL/3MF.
> Есть параметры и выражения, история v2 с rollback/таймлайном, шаблоны печати, инспекция и отчёты,
> пакетная обработка, проверка печати и нарезка через OrcaSlicer.

---

**Если вы работаете мышью:** в нативном редакторе нарисуйте замкнутый контур,
нажмите **D** → отрезок → место размера → число → **Enter**.
[Правка размеров и пример пластины с отверстиями](NATIVE-WORKBENCH.md#сначала-нарисовать-потом-проставить-размеры).

## 1. Что нужно для работы

- Linux x86_64, Rust 1.99+, C++-тулчейн (OpenCASCADE 8.0.2 линкуется статически, системный OCCT не нужен);
- готовый бинарник — один файл, без внешних зависимостей.

```bash
git clone <repo> qubite-cad && cd qubite-cad
cargo build --release          # target/release/qubite-cad
cargo test                     # тесты ядра: примитивы, булевы, STEP/STL round-trip
```

### 1.1 Демо-бинарник (то, что уже собирается)

```bash
cargo run --release --bin qubite-cad -- demo --out-dir examples_output
```

Пишет `demo.stp` и `demo.stl` (куб со сквозным отверстием), печатает объём, габариты и время по этапам.
Параметрические детали живут в `part.json` — см. раздел 2.

### 1.2 Автосохранение в GUI

Окно `qc-gui` каждые 60 с при наличии правок атомарно пишет копию детали в `<stem>.autosave.json`
рядом с файлом (несохранённые — в `~/.cache/qubite-cad/autosave/untitled.autosave.json`); после
успешного «Сохранить» файл автосохранения удаляется. Если при открытии автосохранение новее
`part.json` (или найден слот несохранённой детали), сверху показывается баннер
«Найдено автосохранение от …: Восстановить / Удалить».

### 1.3 Разрез детали в GUI

«Вид → Разрез» (или чекбокс «Разрез» над вьюпортом) включает сечение по плоскости `z = const`:
ползунок задаёт уровень от нижней до верхней грани (по умолчанию — середина габарита), кнопка
«Середина» возвращает его; вьюпорт показывает часть детали ниже плоскости разреза.

### 1.4 Параметры в GUI

«Правка → Параметры…» открывает таблицу `parameters`: имя, выражение/число и вычисленное
значение. Значение можно изменить (число или строка-выражение) кнопкой «Применить» или Enter,
добавить новый параметр («Новый параметр» → «Добавить») и удалить существующий. Имя проверяется
по правилам `expr` (`[A-Za-z_][A-Za-z0-9_]*`, не `pi` и не имя функции); выражения разбираются и
пересчитываются сразу, а при ошибке (неизвестный параметр `E030`, цикл `E031`, синтаксис `E036` и
т.п.) текст показывается в окне и строке статуса, модель при этом не меняется. Параметр, на
который ссылаются другие параметры или фичи, удалить нельзя — пересчёт вернёт ошибку, и параметр
останется.

В редакторе фичи числовые поля (размеры, `radius`, `height`, `at`, шаги массива и т.п.) принимают
числа и выражения: например, `width/2` или `min(width, 100)`. Выражение проверяется и
вычисляется по текущим параметрам, сохраняется строкой в `part.json` (через `expression_sources`)
и переживает сохранение/перечитывание; ввод числа в поле заменяет выражение числом. После любого
изменения тело пересчитывается и обновляется статус — как после правки фичи; ошибка выражения
показывается в статусе, введённый текст остаётся в поле.

### 1.5 Защита несохранённого и недавние файлы в GUI

Заголовок окна и статус-бар показывают имя файла и пометку `* (не сохранено)`, пока правки не
сохранены. При открытии другого файла, примера, новой детали или закрытии окна появляется диалог
«Сохранить и …» / «Не сохранять» / «Отмена». Меню «Файл → Недавние» и стартовый экран показывают до
10 последних файлов из `~/.config/qubite-cad/recent.json` (отсутствующие скрываются).

### 1.6 Плита в GUI: несколько деталей на столе

«Печать → Плита…» (или кнопка «Плита…» на тулбаре и стартовом экране) открывает окно
«Плита (несколько деталей на столе)»: в нём на один стол добавляют несколько `part.json` и
смотрят их вместе в 3D-вьюпорте (каждая деталь рисуется со своим смещением и поворотом; пока
плита пуста, обычный режим одной детали не меняется).

- **Стол** задаётся полями X×Y, мм, и зазором; по умолчанию берётся `bed` из `slicer.json`
  (если поле задано), иначе 250×210 мм, зазор 3 мм.
- **Добавить файл…** — путь к `part.json` (или выбор из встроенных примеров): деталь строится
  и тесселируется, дубликатам имён добавляется суффикс `_2`, `_3`, …
- **Убрать** удаляет деталь, **Очистить** — всю плиту (вьюпорт возвращается к текущей детали).
- **Разложить автоматически** укладывает детали полками (`pack_plate`): сортировка по площади,
  поворот на 90° выбирается по влезанию, между деталями выдерживается зазор. Если деталь больше
  стола или набор не помещается, окно показывает ошибку с именами и габаритами не влезших
  деталей, а раскладка не меняется.
- **Экспорт 3MF** пишет один 3MF по текущей раскладке (отдельный `<object>` на деталь,
  координаты вершин итоговые, `min z = 0`); стол проверяется повторно. Нарезка плиты из GUI
  пока не поддерживается: экспортируйте 3MF и откройте его в OrcaSlicer (CLI-аналог —
  `qc plate`, см. §2.6).

Публичные методы для тестов и автоматизации: `QcApp::plate_add`, `plate_remove`,
`plate_auto_layout`, `plate_clear`, `plate_export_3mf`, `plate_set_bed`, `plate_set_gap`,
`plate_items`, `plate_bounds`, `plate_mesh`; чистая функция раскладки —
`qubite_cad::pack::pack_plate(&[PackItem], (X, Y), gap)` (доступна без фичи `gui`).

### 1.7 Шаблоны печати в GUI

«Файл → Шаблоны…» (или кнопка «Шаблоны… (печать)» на стартовом экране) открывает окно
«Шаблоны печати» с карточками из каталога `examples/templates` (тот же каталог, что у
`qc template`): название, тип, описание частей и миниатюра-заглушка (контур детали/крышки;
полноценный 3D-рендер на карточке не выполняется). В карточке — числовые параметры с
дефолтами и диапазонами из `template.json` (поля ввода) и переключатели вариантов.
**Создать** раскрывает шаблон в отдельный временный каталог (`<tmp>/qubite-cad-templates/
<шаблон>-…`, там же `manifest.json`) и открывает первую часть (`body`/`box`) как текущую
деталь. **На плиту** раскрывает шаблон и добавляет все его части на плиту с автораскладкой
(для `enclosure` — корпус и крышку), не меняя текущую деталь. Ошибки (неизвестный шаблон или
параметр, значение вне диапазона) показываются в окне, деталь и плита при этом не меняются.

Публичные методы для тестов и автоматизации: `QcApp::templates_list`, `template_create`,
`template_create_with`, `template_plate_add`, `template_plate_add_with`,
`set_templates_directory`, `set_template_output_dir`, `open_templates_dialog`; карточка —
`TemplateCard` (`TemplateParamField`, `TemplateVariantField`).

---

## 2. Команды `qc`

Глобальные флаги ставятся **до или после** подкоманды (clap global): `qc [--quiet] [--json] [--verbose] <команда>`.
Результат — в `stdout`, диагностика и прогресс — в `stderr`.

| Команда | Назначение |
|---|---|
| `qc demo [--out-dir DIR] [--size N] [--hole-radius R] [--stl-tolerance MM]` | сгенерировать демо-куб со сквозным отверстием → `demo.stp`/`demo.stl` |
| `qc build <part.json> [-o <файл.stp>] [--stl <файл.stl>] [--stl-tolerance MM]` | собрать деталь и записать STEP (по умолчанию `<имя>.stp`) и опционально STL |
| `qc export <part.json> -f stl\|step\|3mf -o <выход> [--parts N] [--spacing 5] [--place-on-bed] [--material ID]` | экспорт в явно заданном формате |
| `qc info <part.json> [--json]` | имя, единицы, число фич, габариты, объём и грани (если тело собирается) — без записи файла |
| `qc import <file.stp> [-o out.json] [--name NAME]` | импорт STEP как готового тела без истории → `part.json` |
| `qc validate <part.json> [--geometry] [--strict] [--json]` | проверить JSON, схему, параметры и собрать тело (см. §2.1) |
| `qc timeline <part.json> [--json] [--sketch-supports]` | история построения и статусы фич; опционально — стороны опоры и рамки UV |
| `qc params list <part.json> [--json]` | параметры, выражения и вычисленные значения |
| `qc params set <part.json> K=V [--geometry]` | задать/изменить параметр (число или выражение) и пересчитать фичи |
| `qc params eval <part.json> [KEY] [--json]` | вычисленные значения параметров (все или один) |
| `qc feature <add\|edit\|remove\|move\|enable\|disable\|rename\|duplicate> <part.json> ...` | правка истории по `--index` (1-based) или `--id`; для add/edit — `--param`, `--name`, `--mode`, `--feature-json` |
| `qc rollback <part.json> <N>` / `qc rollback <part.json> --end` | построить первые N фич / снять маркер конца истории |
| `qc check-print <part.json> [--json] [--tolerance 0.02] [--bed 250x210x210] [--max-triangles N] [--dfm] [--overhang-angle 45] [--min-wall 0.8] [--strict]` | проверить сетку перед печатью: манифолд, габариты, объём, треугольники; с `--dfm` — нависания, ориентация, оценка тонких стенок |
| `qc slice <PART.json> [--out out.gcode] [--printer P.json] [--process P.json] [--filament F.json] [--orca PATH] [--timeout 300] [--skip-preflight]` | preflight (сетка/стол/профили) и нарезка детали в G-code через установленный OrcaSlicer CLI |
| `qc print <part.json> [-o DIR] [--material ID] [--name ИМЯ] [--through N] [--no-slice] [--json] [--strict]` | печатный пакет одной командой: preflight → 3MF → нарезка → gcode-info → `report.json` (см. §2.2.1) |
| `qc profile list [--profiles-dir DIR] [--json]` | список профилей OrcaSlicer: принтеры, процессы, филаменты (см. §2.2.3) |
| `qc profile set [--profiles-dir DIR] [--printer ИМЯ\|ПУТЬ] [--process ...] [--filament ...] [--json]` | выбрать профили по имени/пути и записать абсолютные пути (и стол принтера) в `slicer.json` |
| `qc gcode-info <FILE.gcode> [--json] [--density 1.24] [--price 1500]` | сводка по G-code: слои, время, пластик, масса и цена |
| `qc template list\|info NAME\|expand NAME [--param K=V] [--variant NAME\|K=V] [-o DIR]\|check [--dir DIR]` | каталог шаблонов печати и раскрытие шаблона в `part.json` |
| `qc plate <part.json>... -o <out.3mf> [--spacing 5] [--bed 250x210x210] [--copies N] [--tolerance 0.02] [--place-on-bed]` | несколько разных деталей в один 3MF на столе (exit 5, если не влезает) |
| `qc batch <PATH...> [--json] [--csv] [--through N] [--strict] [--report FILE.md]` | пакетная сборка файлов/каталога деталей: таблица, JSON-массив или CSV; масса и справочная цена по материалу каждой детали; exit 5 при ошибках |
| `qc csv <base.json> <params.csv> [-o DIR] [--name-col COL] [--json]` | CSV-матрица параметров → N `part.json` в каталог (по умолчанию `out`); материал базовой детали наследуется |
| `qc measure <part.json> [--material ID] [--density Г/СМ3] [--through N] [--json]` | объём, площадь поверхности, центр масс, масса и габариты |
| `qc materials [--json]` | справочная таблица материалов: плотность и цена за кг |
| `qc set-material <part.json> <ID\|none> [--density Г/СМ3] [--price ₽/КГ] [--clear] [--json]` | задать/сменить/убрать материал детали в `part.json` (атомарно, остальные поля сохраняются) |
| `qc report <part.json> [--material ID] [--density Г/СМ3] [--out FILE.md\|-\|FILE.json] [--json]` | отчёт о детали в Markdown или JSON |
| `qc drawing <part.json> [-o FILE.svg] [--views front,top,right\|iso\|all] [--scale N] [--hidden] [--json]` | 2D-чертёж детали в SVG: ортографические виды на A4, рамка и штамп (см. §2.9) |
| `qc diff <a.json> <b.json> [--exit-code] [--json]` | сравнить две детали: объём, масса, габариты, фичи, параметры |
| `qc doctor [--json] [--fix]` | диагностика окружения и установки: версия, права, конфиг, glibc, диск, примеры и шаблоны; exit 5 при FAIL |
| `qc repair <part.json> [--write] [--json] [--strict]` | диагностика модели и безопасная починка `part.json` (дубли `id`, `rollback`/`next_feature_id`, миграция v1→v2, битые выражения, осиротевшие `step.path`) с бэкапом `<file>.bak` (см. §2.8) |
| `qc catalog [ID] [--json]` | стабильные ID, аргументы и привязки существующих команд: см. [каталог](COMMAND-CATALOG.md) |
| `qc assembly INPUT [--edits JSON --out NEW] [--json]` | инспекция сборки и атомарная запись размещений в новый .qcad.json: [формат и примеры](DOCUMENT.md#assembly-authoring) |

Правила, которые чаще всего нужны на практике:

- Формат вывода: у `qc build` он определяется флагами (`-o` — STEP, `--stl` — STL), у `qc export` `-f/--format` обязателен.
- Файл пишется атомарно (`.tmp` + `rename`): неудачная сборка не оставит битый `.stp`.
- `qc demo --out-dir DIR` пишет `DIR/demo.stp` и `DIR/demo.stl` (параметры `--size`, `--hole-radius`,
  `--stl-tolerance`); библиотека примеров деталей — в `examples/parts/` (см. §6).
- Каталог для `-o` создаётся автоматически, отдельный `mkdir` не нужен.

### 2.1 Коды возврата

Коды возврата общие для `qc` (значения из `src/commands/mod.rs`):

| Код | Когда | Что делать |
|---|---|---|
| `0` | успех | — |
| `1` | прочее (`SketchUnsatisfied`, ошибка вьюпорта и другие неклассифицированные ошибки) | смотреть сообщение в stderr |
| `2` | модель неверна: JSON, схема, параметры, пустое тело; `qc validate --strict` с предупреждениями; ошибка разбора аргументов CLI (clap) | читать сообщение, править JSON или команду (`qc <команда> --help`) |
| `3` | сбой ядра: булева операция выродилась, ошибка импорта/проверки STEP | править геометрию (см. §8) |
| `4` | ошибка ввода-вывода: нет файла, нет прав, диск | проверить путь и права |
| `5` | провал проверки: `qc check-print` (вердикт `fail`); preflight перед `qc slice`/`qc print` (сетка, стол, профили); `qc print --strict` при `status: "no_slicer"`; `qc batch`/`qc csv`: есть детали или строки с ошибками; `qc doctor`: есть проверка со статусом `fail`; `qc plate`: детали не влезают в стол; `qc repair`: остались проблемы модели (без `--write` или неустранимые/при `--strict`) | смотреть `errors`/`error`/`problems` в выводе, править модель, профили или CSV; для `doctor` — подсказки в строках `[FAIL]`, для `repair` — список проблем и `fixed` |
| `6` | `qc slice`/`qc print`: OrcaSlicer не найден (у `slice`), вернул ошибку или сработал таймаут; у `qc print` при этом статус `error` в `report.json` | установить OrcaSlicer / указать `--orca` или `QC_ORCA_SLICER`, проверить профили и лог |
| `130` | прервано Ctrl+C | — |

`qc validate` всегда разбирает JSON, проверяет схему/параметры и **строит тело** (без записи файлов).
`--geometry` принимается для совместимости со скриптами и на результат не влияет; `--strict` превращает
предупреждения в ошибки (код `2`). `--json` печатает отчёт:

```json
{
  "ok": true,
  "verdict": "ok",
  "problems": [
    {"severity": "warning", "message": "имя детали пустое", "path": "/name"}
  ]
}
```

- `ok` — `true`, если в `problems` нет ошибок (предупреждения допустимы без `--strict`);
- `verdict` — `"ok"`, `"warnings"` или `"errors"`;
- `problems` — список `{severity, message, path?}`; `severity` — `"warning"` или `"error"`.
- Предупреждения модели: пустое `name` (`/name`) и установленный маркер `rollback` (`/rollback`).
  С `--strict` они получают `severity: "error"`, `ok` становится `false`, `verdict: "errors"`, exit `2`.
- Ошибка чтения/JSON/схемы/сборки тела тоже возвращается в этом формате единственной проблемой
  `severity: "error"` (код возврата — обычный: `2` модель, `3` ядро, `4` ввод-вывод).
  Без `--json` при ошибке печатается `qc: …` в stderr, как у остальных команд.

### 2.2 Нарезка через OrcaSlicer

`qc slice` вызывает установленный OrcaSlicer отдельным процессом (AGPL-3.0 не затрагивает наш MIT-код):
сначала ищет бинарь в `QC_ORCA_SLICER` → `~/.config/qubite-cad/slicer.json` (`orca_path`) → `PATH`
(`orca-slicer`, `OrcaSlicer`, `orca-slicer-cli`) → типовых местах установки, проверяя `--help`.
`part.json` экспортируется во временный 3MF (готовые `.3mf`/`.stl` передаются как есть), затем
запускается `orca-slicer model.3mf --load-settings "printer;process" --load-filaments filament
--slice 0 --outputdir <временный каталог>`; по умолчанию таймаут 300 с. Профили можно задать флагами
`--printer/--process/--filament` или полями `printer_profile`/`process_profile`/`filament_profile`
в `slicer.json`. Готовый `plate_1.gcode` атомарно копируется в `--out` (по умолчанию `<имя>.gcode`).

**Preflight до запуска OrcaSlicer.** Перед нарезкой `qc slice` (а также кнопка «Нарезать»
в GUI и `qc print`) выполняет общую проверку (`src/preflight.rs`):

- `check_mesh` — замкнутость, манифолд, вырожденные треугольники, ориентация наружу и
  сходимость объёма сетки с B-rep (то же, что `qc check-print`);
- габариты против `bed` из `slicer.json` (формат `250x210x210`); если поле `bed` не задано,
  проверка пропускается с предупреждением;
- существование файлов профилей printer/process/filament (из флагов или `slicer.json`).

При ошибке preflight `qc slice` печатает понятные причины в stderr (или JSON ошибки с
`problems` при `--json`), возвращает код `5` и **не запускает OrcaSlicer**. Флаг
`--skip-preflight` отключает проверку (полезно для готовых `.stl`/`.3mf` без параметров стола).
Для готовых `.3mf`/`.stl` проверяется только наличие профилей, без разбора сетки.

```bash
qc slice examples/parts/cube.json --out out/cube.gcode \
  --printer ~/.config/OrcaSlicer/system/Prusa/machine.json \
  --process ~/.config/OrcaSlicer/user/default/process/0.20mm.json \
  --filament ~/.config/OrcaSlicer/user/default/filament/PLA.json
qc gcode-info out/cube.gcode
qc gcode-info out/cube.gcode --json
```

`qc gcode-info` разбирает G-code потоково: слои по `;Z:`/`;LAYER_CHANGE` (или `G1 Z`), время из
`;TIME:`/`; estimated printing time` (fallback — оценка по `F`), пластик по `E` или заголовку
`; filament used [mm]`, массу и цену по плотности/цене из заголовка, флагов `--density/--price`
или значений по умолчанию (1.24 г/см³, 1500 ₽/кг). Примеры и синтетические тесты работают без
установленной OrcaSlicer; для реальной проверки на машине с Orca достаточно одной команды выше.

### 2.2.1 Печатный пакет: `qc print`

`qc print <part.json> [-o DIR] [--material ID] [--name ИМЯ] [--through N] [--no-slice] [--json] [--strict]`
делает всю печатную цепочку одной командой:

1. читает и валидирует деталь (`--through N` — последняя активная фича 0-based, как в `qc measure`);
2. выполняет preflight (сетка, стол из `slicer.json`, профили) — при ошибке геометрии/валидации
   возвращает код `5` и **ничего не пишет**;
3. пишет 3MF `DIR/<имя>.3mf` (метаданные `Material`/`Density`, если материал задан флагом
   `--material` или в `part.json`);
4. если не `--no-slice`: нарезает через OrcaSlicer тем же кодом, что `qc slice` (профили из
   `slicer.json`, `QC_ORCA_SLICER`/`--orca`-поиск), G-code — `DIR/<имя>.gcode`;
5. считает `gcode-info` (время, грамм, слои) и пишет `DIR/report.json`.

Имя по умолчанию — stem `part.json`; `--name` меняет имя файлов и пакета. `DIR` по умолчанию —
`<stem>_print/` рядом с `part.json` (создаётся автоматически).

`report.json`:

```json
{
  "name": "cube",
  "created_at": "2026-12-15T12:34:56Z",
  "part": "examples/parts/cube.json",
  "sha256_part": "…",
  "sha256_3mf": "…",
  "material": "pla",
  "volume_mm3": 8000.0,
  "mass_g": 9.92,
  "bbox_mm": {"min": [-10, -10, -10], "max": [10, 10, 10]},
  "triangles": 12,
  "slicer": {"path": "…", "version": "2.5.3", "profiles": {"printer": "…", "process": "…", "filament": "…"}},
  "gcode": {"file": "out/cube.gcode", "minutes": 1.083, "grams": 0.04, "layers": 3},
  "price_rub": 0.06,
  "status": "ok",
  "errors": [],
  "warnings": []
}
```

- `status`: `"ok"` — всё собрано (или `--no-slice`), `"no_slicer"` — OrcaSlicer не найден или
  `slicer.json`/профили не настроены (3MF и `report.json` всё равно созданы, `gcode: null`,
  предупреждение в stderr, код `0`, а с `--strict` — код `5`), `"error"` — слайсер найден, но
  нарезка не удалась (ошибка в `errors`, код `6`);
- `gcode.minutes` — время печати из G-code (или оценка парсера), `grams` — пластик по G-code,
  `price_rub` — справочная цена пластика по материалу (`mass_g`, если нарезки нет, иначе
  масса пластика из G-code); `bbox_mm` — min/max габарита в мм;
- `--json` печатает тот же отчёт плюс `command`, `dir` и `files` (список созданных файлов).

```bash
qc print examples/parts/cube.json -o out/cube --material pla
qc print examples/parts/cube.json --no-slice --json
qc print examples/parts/cube.json --strict   # ошибка 5, если слайсера нет
```

### 2.2.2 Проверка перед печатью: `qc check-print` и DFM

`qc check-print <part.json> [--json] [--tolerance 0.02] [--bed 250x210x210] [--max-triangles N]`
строит тело, тесселирует его тем же допуском, что экспорт, и проверяет сетку без записи файлов:
`check_mesh` (замкнутость, манифолд, вырожденные треугольники, ориентация наружу, сходимость
объёма с B-rep), габариты против `--bed` (по умолчанию `250x210x210`), `min_z` (деталь под
столом — предупреждение) и число треугольников (`--max-triangles`, по умолчанию 2 000 000).
Вердикт `ok` / `warning` / `fail`; `fail` (манифолд/стол/пустая сетка) — код возврата `5`,
ошибка модели — `2`. Без `--dfm` вывод и JSON прежние.

**Точность и манифолд.** Тесселяция идёт с линейным допуском `--tolerance` (по умолчанию
`0.02` мм) и угловым допуском `0.15` рад — так объём криволинейных деталей (пружина `coil`,
`flange_rounded`) сходится с B-rep лучше 0.5 %, а число треугольников остаётся умеренным
(`coil` — около 65 тыс.). После тесселяции сетка нормализуется (`normalize_mesh`): вершины
свариваются по координатам (квантование `1e-6` от габарита), вырожденные треугольники и
дубликаты (в том числе с противоположным обходом) удаляются, обход согласуется по общим
рёбрам и разворачивается наружу. Тот же путь используют экспорт STL/3MF и preflight, поэтому
`qc check-print` проверяет ровно ту сетку, которая уходит в файл.

Флаг `--dfm` добавляет анализ технологичности (DFM):

- **Нависания.** По треугольникам меша считается площадь граней, нормаль которых смотрит вниз
  круче порога: `n.z < -cos(angle)` (`--overhang-angle`, по умолчанию 45°). Грани, лежащие на
  столе (`max z ≤ min z + 0.05`), игнорируются; доля считается от площади граней над столом.
  В отчёте: `overhang_area_mm2`, `overhang_percent`. Предупреждение — при доле > 5 %.
- **Ориентация.** Перебираются 6 осей печати (`+Z`, `-Z`, `+X`, `-X`, `+Y`, `-Y` — какая ось
  смотрит вверх): для каждой пересчитываются проекция нормалей на ось, площадь нависаний,
  высота по оси и площадь касания стола. Выбирается минимум нависаний, при равенстве — максимум
  касания стола. В JSON: `orientation.best_axis`, `best_overhang_percent`,
  `current_overhang_percent` и массив `candidates` по всем 6 осям; в тексте — рекомендация
  «печатать гранью … вниз».
- **Тонкие стенки (оценка по срезам).** Сетка пересекается с 8 уровнями на каждую из осей X/Y/Z;
  из середины каждого отрезка контура среза лучом по нормали в обе стороны ищется ближайшее
  пересечение — это и есть оценка толщины. В отчёте: `thin_walls.min_thickness_mm`,
  `segments_below_min` (замеров меньше `--min-wall`, по умолчанию 0.8 мм — два периметра сопла
  0.4), `measured_segments`. Это **грубая эвристика**: наклонные и диагональные стенки, а также
  элементы меньше шага срезов оцениваются неточно; для сложных деталей смотрите превью слайсера.
- **Мелкие отверстия/детали (< 2 мм)** пока не анализируются — ограничение явно указано в
  `small_holes` и `limitations`.

`--min-wall MM` без `--dfm` тоже включает DFM (удобно для скриптов). Предупреждения DFM дают
вердикт `warning` и код `0`; с `--strict` они становятся ошибками (вердикт `fail`, код `5`).
Текстовый вывод добавляет блок «Технологичность (DFM)», `--json` — объект `dfm`:

```json
"dfm": {
  "overhang_angle_deg": 45.0,
  "overhang_area_mm2": 1200.0,
  "overhang_percent": 27.27,
  "total_area_mm2": 4800.0,
  "area_above_bed_mm2": 4400.0,
  "orientation": {
    "best_axis": "-Z", "best_overhang_percent": 0.0,
    "current_overhang_percent": 27.27,
    "best_overhang_area_mm2": 0.0, "current_overhang_area_mm2": 1200.0,
    "current_axis": "+Z", "current_height_mm": 15.0, "best_height_mm": 15.0,
    "candidates": [{"axis": "+Z", "overhang_area_mm2": 1200.0, "overhang_percent": 27.27,
                    "bed_contact_area_mm2": 400.0, "height_mm": 15.0}]
  },
  "thin_walls": {"min_wall_mm": 0.8, "min_thickness_mm": 20.0,
                 "segments_below_min": 0, "measured_segments": 192,
                 "slices_per_axis": 8, "note": "оценка по 8 срезам …"},
  "small_holes": {"implemented": false, "note": "…"},
  "limitations": ["…"]
}
```

```bash
qc check-print examples/parts/cube.json --dfm
qc check-print деталь.json --dfm --overhang-angle 50 --min-wall 1.2 --json
qc check-print деталь.json --dfm --strict   # предупреждения DFM → код 5
```

### 2.2.3 Мастер профилей печати: `qc profile`

`qc profile` находит профили установленного OrcaSlicer и записывает выбранные
принтер/процесс/филамент в `~/.config/qubite-cad/slicer.json` (путь можно
переопределить `QC_SLICER_CONFIG`/`QUBITE_CAD_CONFIG_DIR`), чтобы `qc slice`,
`qc print` и кнопка «Нарезать» в GUI сразу их подхватывали.

Каталог профилей ищется автоматически: `QC_PROFILES_DIR`, затем
`<каталог бинаря Orca>/resources/profiles` (для бинаря из `orca_path`,
`QC_ORCA_SLICER`, `PATH`), `/usr/share/OrcaSlicer/resources/profiles`,
`/usr/share/orcaslicer/resources/profiles`, `/opt/orcaslicer/resources/profiles`,
`~/.config/OrcaSlicer/...` и Flatpak-пути; либо явно `--profiles-dir DIR`
(обычно `/usr/share/OrcaSlicer/resources/profiles` или каталог `resources/profiles`
из AppImage). Внутри каталога рекурсивно читаются `*.json` и классифицируются по
полю `type` (`machine` → принтер, `process`, `filament`) или по имени
файла/подкаталога; вендор-индексы и неразборчивые файлы пропускаются.

```bash
qc profile list                                  # авто-поиск каталога OrcaSlicer
qc profile list --profiles-dir /usr/share/OrcaSlicer/resources/profiles
qc profile list --profiles-dir DIR --json        # {command, action, profiles_dir, counts, profiles}
qc profile set --printer "Prusa MK4 0.4 nozzle" \
               --process "0.20mm Standard @MK4" \
               --filament "PLA @MK4"
qc profile set --printer /path/to/machine.json --process fast --json
```

Правила выбора в `qc profile set`: `--printer/--process/--filament` принимают
имя профиля (`name` из JSON или имя файла без расширения) или путь к JSON.
Сначала ищется точное совпадение без учёта регистра, затем подстрока; если
подходят несколько профилей — ошибка со списком кандидатов, если ни одного —
ошибка с доступными именами. Можно указать только часть профилей (например,
только `--printer` и `--process`) — остальные поля `slicer.json` сохраняются.
Пути записываются абсолютными и канонизированными, атомарно. Если в профиле
принтера есть `printable_area`/`bed_shape` и `max_print_height`, размер стола
`WxDxH` сохраняется в поле `bed` (`slicer.json`) для preflight-проверки
габаритов; иначе выводится предупреждение «стол не задан», а старое значение
`bed` очищается. Неизвестный каталог/имя/неоднозначность — код возврата `2`.

В GUI панель «Печать (OrcaSlicer)» показывает найденные профили в выпадающих
списках «Принтер/Процесс/Филамент» с кнопкой «Применить профили в slicer.json»
(тот же путь, что `qc profile set`, включая `bed`) и кнопкой «Обновить»; если
OrcaSlicer не найден — выводится сообщение, а пути можно ввести вручную.

### 2.3 Пакетная обработка и CSV

`qc batch` принимает список файлов и/или каталогов (каталоги обходятся рекурсивно по всем `*.json`) и
для каждого файла выполняет `Part::from_file` → сборку, печатая таблицу «Имя | Материал | Фич | Объём см³ |
Масса г | Цена ₽ | Статус» и итог «N деталей, M с ошибками». Масса и справочная стоимость считаются по
материалу каждой детали из `part.json` (`material.id`; без материала — PLA 1.24 г/см³, 1200 ₽/кг).
Ошибка одной детали не останавливает остальные, а код возврата становится `5`, если есть ошибки. `--json`
выводит массив записей `{path, name, material, status, features, volume_mm3, mass_pla_g, mass_g, cost_rub,
bbox, error}` (`mass_pla_g` оставлено для совместимости и равно `mass_g`), `--csv` — CSV-строки с заголовком
`path,name,status,features,volume_mm3,mass_pla_g,error,material,mass_g,cost_rub`, `--through N` ограничивает
сборку первыми N фичами, `--strict` считает файлы «не part.json» (JSON без поля `features`) ошибками, а не
просто пропускает их со статусом `not_part`, `--report FILE.md` пишет тот же отчёт в Markdown. Примеры:

```bash
qc batch examples/parts
qc batch examples/parts --json
qc batch parts/ --csv --strict
qc batch examples/parts/cube.json --through 1 --report out/batch.md
```

`qc csv` берёт базовый `part.json` и CSV-таблицу, где первая строка — имена параметров, а каждая следующая —
один вариант детали. Для каждой строки параметры из базовой детали переопределяются значениями колонок
(число или строка-выражение), результат через `set_parameters` и `to_json` записывается в
`OUTDIR/<name|row-i>.json` (по умолчанию `OUTDIR` — `out`, каталог создаётся), затем собирается и попадает в
отчёт. Материал базовой детали (`material`) наследуется в каждый созданный `part.json`, а `mass_g` в строке
отчёта считается по его плотности (PETG 1.27, PLA 1.24 и т. д.). Колонка `name` (или указанная через
`--name-col`) задаёт имя файла; без неё имена — `row-1`, `row-2`, …; `--json` выводит массив `{row, name,
material, out_path, volume_mm3, mass_g, status, error}`. Ошибка
значения в строке (например, неизвестное имя или нечисловое выражение) даёт статус `error` этой строке и
код `5`, остальные строки продолжают собираться; структурные ошибки CSV (пустой файл, нет колонки,
несовпадает число колонок) — ошибка ввода с кодом `2`. Пример:

```bash
cat > variants.csv <<'EOF'
name,width
small,80
big,120
EOF
qc csv base.json variants.csv -o out --json
# out/small.json, out/big.json; объёмы и отчёт в stdout
```

### 2.4 Диагностика: `qc doctor`

`qc doctor [--json] [--fix]` — одна команда, которая показывает, что не так с окружением и
установкой. Сеть не используется, файлы пользователя не изменяются (кроме явного `--fix`).

Проверки (каждая со статусом `ok`/`warn`/`fail`, понятным текстом и подсказкой):

- версия `qc` и путь к бинарю;
- чтение и запись в текущий каталог (пробный временный файл удаляется);
- наличие `examples/parts` рядом с бинарём (`/usr/share/qubite-cad/examples/parts` у `.deb`,
  `../examples/parts` в репозитории) или в текущем каталоге — иначе `warn` с подсказкой;
- наличие `examples/templates` там же (у `.deb` — `/usr/share/qubite-cad/examples/templates`) — иначе `warn`;
- каталог конфига (`~/.config/qubite-cad`, можно переопределить `QUBITE_CAD_CONFIG_DIR`
  или `QC_CONFIG_DIR`, а сам файл — `QC_SLICER_CONFIG`): существует ли и доступен ли на запись;
- `slicer.json`: нет / валиден / повреждён;
- поиск OrcaSlicer (`--orca`, `QC_ORCA_SLICER`, `slicer.json`, `PATH`, типовые места) — нет
  OrcaSlicer → `warn`, нарезка недоступна;
- версия glibc (`ldd --version`, требуется ≥ 2.35);
- свободное место на диске с текущим каталогом (порог 500 МБ, меньше — `warn`);
- `qc`/`qubite-cad` в `PATH`.

Текстовый вывод — строки `[OK]`/`[WARN]`/`[FAIL]` и итог «N проверок, OK …, WARN …, FAIL …».
Код возврата: `0` если `fail` нет, `5` если есть хотя бы один `fail`.
`--json` печатает массив объектов `{id, status, title, detail, hint}`, где `status` —
`ok`/`warn`/`fail`, а `hint` — строка или `null`.

`--fix` делает только безопасные починки: создаёт каталог конфига с правами `700`, если его
нет, и удаляет осиротевший `part.json.lock` в текущем каталоге (PID владельца не жив) или
пустой lock старше 60 секунд. Живой lock и пользовательские файлы не трогаются; действия
печатаются отдельным блоком «Починка» (в `--json` — в stderr, чтобы stdout оставался JSON).

```bash
qc doctor
qc doctor --json | jq -e 'all(.status != "fail")'
qc doctor --fix
```

### 2.5 Пакет `.deb`

`scripts/build-deb.sh` собирает `qubite-cad_<версия>_amd64.deb` из уже собранных
release-бинарей без внешних зависимостей (нужны только `bash`, `tar`, `ar` из coreutils):

```bash
cargo build --release --features gui,mcp
bash scripts/build-deb.sh
# target/qubite-cad_0.10.0_amd64.deb
sudo apt install ./target/qubite-cad_0.10.0_amd64.deb
```

Раскладка пакета: `/usr/bin/qubite-cad`, симлинк `/usr/bin/qc -> qubite-cad`, `/usr/bin/qc-gui`,
`/usr/bin/qc-mcp`, примеры в `/usr/share/qubite-cad/examples/parts/`, шаблоны печати в
`/usr/share/qubite-cad/examples/templates/`, документация в
`/usr/share/doc/qubite-cad/` (`README.md`, `USAGE.md`, `LICENSE`, `copyright`).
`Depends: libc6 (>= 2.35), libgcc-s1, libstdc++6` (см. `ldd` бинарей), `Recommends:
mesa-vulkan-drivers` для Vulkan-рендера GUI. Другой каталог бинарей задаётся `BIN_DIR=...`,
куда положить `.deb` — `OUT_DIR=...`. Проверить пакет можно через `dpkg-deb -I/-c` или
`ar t` (члены `debian-binary`, `control.tar.gz`, `data.tar.gz`). В релизном workflow
`.deb` собирается автоматически и прикладывается к GitHub Release.

### 2.6 Шаблоны печати и плита

`qc template` работает с каталогом `examples/templates`: два встроенных шаблона — `enclosure`
(корпус с крышкой под винты M2/M3) и `gridfinity-box` (бокс Gridfinity 42 мм / 7U).

Каталог ищется по порядку: `--dir DIR`, `examples/templates` в текущем каталоге,
`<каталог бинаря>/examples/templates` (распакованный tar), `<каталог бинаря>/../share/qubite-cad/examples/templates`
и `/usr/share/qubite-cad/examples/templates` (`.deb`). Путь машины сборки в бинарь не зашивается.

```bash
qc template list
qc template info enclosure
qc template expand enclosure --param length=120 --variant variant=plain -o out/enclosure
qc template check
```

`expand` пишет `part.json` по частям (`body.json`, `lid.json` или `box.json`) и `manifest.json`
с итоговыми параметрами, объёмами и путями; `check` собирает все части и сверяет эталонные объёмы
и стол. `qc plate` собирает несколько разных деталей в один 3MF, раскладывает их полками с зазором
`--spacing` и проверяет габарит по `--bed` (если не влезает — exit `5`, файл не пишется):

```bash
qc plate examples/parts/cube.json examples/parts/flange.json -o out/plate.3mf --place-on-bed
qc plate examples/parts/cube.json -o out/copies.3mf --copies 4 --bed 250x210x210
```

### 2.7 История, параметры и таймлайн

`qc timeline <part.json>` печатает фичи и их статусы (`ok`, `подавлена`, `ОШИБКА: …`,
`за маркером`); код `3` при геометрической ошибке. `qc feature` меняет историю по `--index`
(1-based) или `--id`: `add`, `edit`, `remove` (последнюю нельзя), `move --to-index K`,
`enable`, `disable`, `rename`, `duplicate`; правка идёт через общий `history::apply` с проверкой
собираемости и блокировкой файла `part.json.lock`. Тот же `part.json.lock` берёт MCP-инструмент
`save_part` (взаимное исключение CLI↔MCP), а `expected_revision` и `apply_edits` дают
транзакции MCP — см. `docs/MCP.md`. `qc rollback <part.json> N` ставит маркер
(строятся первые N фич), `--end` снимает его. `qc params list|set|eval` работают с `parameters`
(см. §3.3):

```bash
qc timeline part.json
qc feature disable part.json --id 5
qc rollback part.json 2
qc rollback part.json --end
qc params list part.json
qc params set part.json width=120 --geometry
```

### 2.8 Починка модели: `qc repair`

`qc repair <part.json> [--write] [--json] [--strict]` — аналог `qc doctor` для файла модели:
читает сырой JSON (даже если `Part::from_json` его не принимает), находит нарушения инвариантов
и по `--write` применяет только безопасные починки. Без `--write` команда только печатает отчёт
и ничего не меняет.

Диагностируются:

- дубли `id` фич, `id <= 0`/отсутствующий `id` в v2;
- `next_feature_id == 0` или `<= max(id)`;
- `rollback` больше числа фич или отрицательный;
- устаревшая `schema_version: 1` (нужна миграция в v2);
- битые выражения в `parameters` и числовых полях фич (синтаксис, неизвестный параметр, цикл) —
  через публичные средства `expr`/`Part`, без паники;
- осиротевшие `step.path` (файла нет рядом с `part.json` или по абсолютному пути);
- недопустимые параметры фич (`invalid_feature`), пустое `name`, неизвестные поля верхнего
  уровня (предупреждения).

`--write` безопасно чинит: переназначает дубли/невалидные `id` новыми последовательными,
ставит `next_feature_id = max(id) + 1`, приводит `rollback` к `min(rollback, len)` (отрицательный —
к `0`), мигрирует `schema_version: 1 → 2` (с `id`, `enabled`, `next_feature_id` как в
`Part::from_json`). Перед записью создаётся резервная копия `<file>.bak`, запись атомарная; после
починки файл проверяется через `Part::from_json`. Битые выражения, отсутствующие STEP-файлы и
недопустимые параметры фич **не** чинятся молча — они остаются в списке проблем, а команда
возвращает код `5` (безопасные починки при этом применяются и бэкап создаётся).

`--json` печатает отчёт:

```json
{
  "ok": false,
  "problems": [
    {"code": "step_path", "severity": "error", "message": "файл STEP не найден: …", "path": "/features[0].path"}
  ],
  "fixed": ["features[1]: id 1 → 2", "next_feature_id: 0 → 3"]
}
```

- `ok` — `true`, если не осталось ошибок (`warning` допустимы без `--strict`);
- `problems` — оставшиеся проблемы `{code, severity, message, path}` (`severity`: `error` или
  `warning`; `--strict` превращает предупреждения в ошибки);
- `fixed` — список применённых починок (пуст без `--write` или когда чинить нечего).

Коды возврата: `0` — проблем нет или все найденные исправлены; `5` — есть проблемы без
`--write`, остались неустранимые проблемы после `--write` или есть предупреждения при `--strict`.
Ошибка разбора JSON — код `2`, отсутствие файла — `4`.

```bash
qc repair part.json
qc repair part.json --json
qc repair part.json --write
qc repair part.json --write --strict --json
```

### 2.9 Чертёж: `qc drawing`

`qc drawing <part.json> [-o FILE.svg] [--views front,top,right|iso|all] [--scale N] [--hidden] [--json]`
строит 2D-чертёж детали в SVG: лист A4 горизонтально (297×210 мм), рамка (слева 20 мм,
остальные поля 5 мм), три ортографических вида по ГОСТ-подобной раскладке (спереди —
слева-сверху, сверху — под ним, справа — справа; изометрия по флагу — справа-снизу) и
штамп-таблица в правом нижнем углу: название детали, габариты, масса, материал, масштаб и
дата.

- `-o FILE.svg` — куда писать (по умолчанию `<имя>.svg` рядом в текущем каталоге); каталог
  создаётся автоматически, запись атомарная.
- `--views` — виды через запятую: `front`, `top`, `right` (синоним `side`), `iso`, `all`
  (= все четыре); по умолчанию `front,top,right`.
- `--scale N` — явный масштаб (мм листа на мм детали, например `2` — 2:1, `0.5` — 1:2).
  Без флага берётся 1:1, если виды влезают в поле листа; иначе подбирается ближайший
  стандартный масштаб уменьшения (1:2, 1:5, 1:10, 1:20, 1:50, 1:100), а для очень
  крупных деталей — минимально достаточный вписывающий масштаб.
- `--hidden` — рисовать скрытые линии штриховыми (`stroke-dasharray`, серым, элементы
  `<path class="hidden">`). Без флага остаются только видимые контуры.
- `--json` — метаданные: `part`, `name`, `file`/`output{path,bytes}`, `format`, `sheet`,
  `scale`/`scale_label`, `hidden`, `method`/`method_note`, `views[{name,visible_lines,
  hidden_lines,lines}]`, `visible_lines`, `hidden_lines`, `lines`, `triangles`, `bbox`,
  `size_mm`, `mass_g`, `material{id,name}`.

**Как строятся проекции (важно).** В `cadrum 0.9.3` нет публичного API OCCT HLR
(`HLRBRep_Algo` / `HLRToShape`): есть только проекция точки на грань/ребро и 2D-сцена по
сетке. Поэтому используется честная сеточная альтернатива: тело тесселируется и
нормализуется, затем для каждого вида рисуются sharp-рёбра сетки (двугранный угол > 20° и
граничные рёбра) и силуэтные рёбра (соседние грани смотрят в разные стороны); видимость
каждого отрезка определяется тестом перекрытия по глубине против фронтальных
треугольников. Коллинеарные перекрывающиеся отрезки склеиваются (круг «с ребра» —
одна линия), для тяжёлых деталей сетка адаптивно упрощается (не более 8 тыс. отрезков на
листе). Режим явно помечается в выводе: `"method": "mesh-silhouette"` и
`"method_note"` в JSON, строка «Метод: сетка …» в текстовом выводе.

**Ограничения.** Размерные линии, осевые/центровые линии, шероховатость, допуски,
обозначения резьб и разрезов не рисуются; круглые контуры — ломаные по тесселяции;
скрытые линии — эвристика (проверка середины отрезка), возможны неточности на тонких
стенках и самоперекрытиях; PDF не поддерживается (см. `docs/ideas/ROADMAP.md`, T-609/T-610).

```bash
qc drawing examples/parts/cube.json -o out/cube.svg
qc drawing examples/parts/flange.json --hidden --json -o out/flange.svg
qc drawing examples/parts/plate_hole.json --views front,top,iso --scale 2 -o out/plate.svg
```

---

## 3. Формат `part.json`

Деталь — декларативный список фич и таблица именованных параметров `parameters`. В числовых полях
фич допустимы числа и строки-выражения (`"width / 2"`, `"sqrt(2) * 10"`): при загрузке они
подставляются, а исходные строки сохраняются при записи (см. §3.3). Фичи применяются строго по
порядку, поэтому перестановка двух строк меняет результат — это и есть параметрика.

```json
{
  "schema_version": 2,
  "name": "flange",
  "units": "mm",
  "parameters": {"outer": 40, "bore": 10, "height": 10},
  "material": {"density_g_cm3": 7.85},
  "features": [
    {"id": 1, "type": "cylinder", "mode": "add", "name": "base", "radius": "outer", "height": "height", "at": [0.0, 0.0, 0.0]},
    {"id": 2, "type": "cylinder", "mode": "cut", "name": "bore", "radius": "bore", "height": "height + 2", "at": [0.0, 0.0, -1.0]}
  ]
}
```

Старые файлы `schema_version: 1` (без `id`/`enabled`/`parameters`) читаются и мигрируют в v2;
при следующей записи файл получает `schema_version: 2`.

Минимум, который соберётся, — одна фича:

```json
{"schema_version": 2, "name": "box", "features": [{"id": 1, "type": "box", "size": [20, 20, 20]}]}
```

### 3.1 Где стоит примитив: поле `at`

`at` — точка привязки примитива, по умолчанию `[0, 0, 0]`. Смысл зависит от типа:

| Тип | Что задаёт `at` | Куда растёт тело |
|---|---|---|
| `box` | центр параллелепипеда | симметрично во все стороны от `at` |
| `cylinder` | центр **нижнего** основания | вверх по `+Z` на `height` |
| `cone` | центр нижнего основания | вверх по `+Z`, вершина в `at + (0, 0, height)` |
| `sphere` | центр сферы | во все стороны на `radius` |
| `extrude` | начало координат 2D-профиля в плоскости `XY`; `z` — из `at[2]` | вверх по `+Z` на `height` |

У `fillet_all`/`chamfer_all` поля `at` нет — это операции над уже построенным телом.

Ось у цилиндра, конуса, сферы и `hole` всегда `Z` (у `coil`/`thread`/спирали `sweep` ось задаётся
полем `axis`, у `extrude` — `on_plane`). Поворотов произвольного тела нет; «отверстие в бок» —
это `extrude` профиля на плоскости `xz`/`yz` с `mode: "cut"`.

Куб 20 стоит в начале координат и занимает `[-10..10]` по каждой оси — это осознанное решение:
габариты симметричны, а «поставить на стол» — одна координата в `at` (`"at": [0, 0, 10]`).

### 3.2 Режимы `mode`

| `mode` | Что делает |
|---|---|
| `add` (по умолчанию) | объединение с телом; для первой фичи — просто построение |
| `cut` | вычитание из тела |
| `intersect` | пересечение с телом (оставить общий объём) |

Первая фича обязана быть `add` — иначе `E010`: вычитать из пустоты нечего.

`fillet_all` и `chamfer_all` — не примитивы, а операции над текущим телом: у них нет `mode`,
и они **не могут быть первой фичей** (деталь ещё не из чего строить). Ошибка `E010`.

### 3.3 Параметры и выражения

`parameters` — объект «имя → число или строка-выражение». На параметры можно ссылаться в других
параметрах и в числовых полях фич (`size`, `at`, `radius`, `height`, углы, координаты профилей и
т.п.): строка `"width / 2"` в таком поле означает выражение, а не текст. Имена — ASCII
`[A-Za-z_][A-Za-z0-9_]*` до 64 символов, не `pi` и не имена функций; зависимости могут идти
в любом порядке (вперёд тоже). Циклы и ошибки ловятся при загрузке: `E030` неизвестный параметр,
`E031` цикл, `E032` арифметика (деление на 0, `sqrt(-1)`), `E033` зарезервированное имя,
`E034` недопустимое имя, `E035` пустое выражение, `E036` синтаксис.

Грамматика: `+ - * / ^`, скобки, унарные `+/-`; функции `sqrt`, `abs`, `min`, `max`, `floor`,
`ceil`, `round`, `sin`, `cos`, `tan`, `atan2` (тригонометрия в градусах, как в CAD); константа
`pi`. Ограничения: длина выражения 512 символов, глубина вложенности 32.

```json
{
  "schema_version": 2,
  "name": "plate",
  "units": "mm",
  "parameters": {"width": 80, "hole": "width / 4", "wall": 2.0},
  "features": [
    {"id": 1, "type": "box", "size": ["width", "width * 0.75", "wall"], "at": [0, 0, "wall / 2"]},
    {"id": 2, "type": "cylinder", "mode": "cut", "radius": "hole", "height": "wall + 2", "at": [0, 0, -1]}
  ]
}
```

CLI: `qc params list part.json` (выражения и значения), `qc params eval part.json hole` (одно
значение), `qc params set part.json width=120` (правка с пересчётом выражений; `--geometry`
дополнительно проверяет сборку). При сохранении строки-выражения в полях фич не теряются —
они хранятся в `expression_sources` и восстанавливаются в JSON.

---

## 4. Таблица полей

### 4.1 Верхний уровень

| Поле | Тип | Обяз. | По умолчанию | Смысл |
|---|---|---|---|---|
| `schema_version` | int | нет | `2` | версия схемы: `2` — актуальная (читается и пишется); `1` — старые файлы читаются и мигрируют в `2` |
| `name` | string | да | — | имя для логов, отчётов и заголовка STEP (пустое допустимо, но `validate` даёт предупреждение) |
| `units` | `mm` | нет | `"mm"` | единицы всех длин файла; поддерживаются только миллиметры, другие значения — ошибка |
| `parameters` | object | нет | `{}` | именованные параметры: число или строка-выражение (см. §3.3) |
| `rollback` | int | нет | — | сколько первых фич строить (`0..=len`); маркер конца истории |
| `next_feature_id` | int | нет | `max(id)+1` | следующий свободный `id` фичи (монотонно растёт) |
| `material` | object | нет | PLA 1.24 г/см³ | `material.id` (`pla`/`petg`/…) и необязательные переопределения `density_g_cm3`/`price_per_kg_rub` — для массы/стоимости в `measure`/`report`/`diff` и метаданных 3MF; задаётся `qc set-material`, наследуется в `qc csv`, учитывается в `qc batch` |
| `features` | array | да | — | минимум одна фича, порядок = порядок применения |

### 4.2 Фича

| Поле | Тип | Обяз. | По умолчанию | Смысл |
|---|---|---|---|---|
| `id` | int > 0 | v2: да | `index + 1` для v1 | стабильный идентификатор записи истории, уникален |
| `type` | см. §4.3–4.6 (28 типов) | да | — | примитив, операция над телом или импорт |
| `mode` | `add`/`cut`/`intersect` | нет | `"add"` | как соединить с телом (у операций над телом поля нет) |
| `name` | string | нет | — | подпись фичи; попадает в сообщения об ошибках и таймлайн |
| `enabled` | bool | нет | `true` | `false` — фича подавлена (не строится и не проверяется) |
| `at` | `[x, y, z]` | нет | `[0, 0, 0]` | привязка (см. §3.1); у операций над телом может отсутствовать |

### 4.3 Параметры примитивов (на верхнем уровне фичи, рядом с `at`)

| `type` | Поля | Геометрия |
|---|---|---|
| `box` | `size: [w, h, d]`, все > 0 | рёбра вдоль X, Y, Z; `d` — высота по Z |
| `cylinder` | `radius > 0`, `height > 0`, `segments` (опц.) | ось Z, от `at` вверх |
| `sphere` | `radius > 0`, `segments` (опц.) | центр в `at` |
| `cone` | `radius > 0`, `height > 0`, `segments` (опц.) | основание в `at`, вершина сверху |
| `extrude` | `profile` (объект, см. §4.4), `height > 0`, `at` (опц.), `on_plane` (`xy`/`xz`/`yz`), `symmetric` | выдавливание 2D-контура (по умолчанию вдоль `+Z`) |
| `face_sketch_boss` | `support:{source_feature_id, side}`, `profile` типа `sketch_v1` без `plane`, `height` | наружный выступ внутри одной проверенной грани исходной прямоугольной заготовки, следующий за изменениями её размеров; [границы и пример](EXACT-SKETCH.md#эскиз-с-привязкой-к-грани) |
| `through_all_cut` | `profile`, `direction` (`forward`/`reverse`/`both`), опционально `at` и `on_plane` | вырез по текущему телу: при изменении заготовки длина пересчитывается. Для `sketch_v1` используется собственная плоскость, без `on_plane`. См. [пример](EXACT-SKETCH.md#адаптивный-вырез-сквозь-всё) |
| `sketch_extrude` | `sketch` (`points`, `lines`, `constraints`), `height > 0`, `at` (опц.) | выдавливание замкнутого контура 2D-скетча вдоль `+Z` |
| `revolve` | `profile` (`polygon`), `angle_deg` (0…360], `at` (опц.) | тело вращения вокруг Z |
| `hole` | `radius > 0`, `at`, `depth` (опц.; нет — насквозь), `mode` (по умолчанию `cut`) | отверстие по оси Z вниз от `at` |
| `shell` | `thickness > 0`, `open_top` (по умолчанию `true`) | тонкостенная оболочка тела; без `mode` |
| `fillet_all` | `radius > 0` | скругление всех рёбер текущего тела; без `mode` |
| `chamfer_all` | `distance > 0` | фаска со всех рёбер текущего тела; без `mode` |
| `fillet_edges` / `chamfer_edges` | `radius` / `distance`, `edges` (`indices`, `at`+`tol` или `dir`+`tol`) | скругление/фаска выбранных рёбер |
| `linear_pattern` | `of` (0-based индекс фичи), `dx`, `dy`, `dz`, `count` | линейный массив того же инструмента |
| `circular_pattern` | `of`, `count` (2…1000), `axis` (`x`/`y`/`z`), `at`, `angle_deg` (0…360] | круговой массив инструмента фичи `of` вокруг оси `axis` через `at` |
| `mirror` | `of`, `plane` (`yz`/`xz`/`xy`), `offset` | зеркальная копия инструмента фичи `of` |

`segments` — необязательное целое ≥ 3, **проверяется и игнорируется** (см. §7). В примерах он не
указан именно поэтому: на геометрию не влияет, а глаза в JSON занимает.

Полный список типов: `box`, `cylinder`, `sphere`, `cone`, `extrude`, `sketch_extrude`, `through_all_cut`, `face_sketch_boss`, `revolve`,
`loft`, `sweep`, `coil`, `thread`, `scale`, `split`, `offset`, `step`, `text`, `rib`, `hole`, `shell`,
`fillet_all`, `chamfer_all`, `fillet_edges`, `chamfer_edges`, `linear_pattern`, `circular_pattern`,
`mirror` (28 типов).
`loft`/`sweep`/`coil`/`thread` описаны в §4.5, `scale`/`split`/`offset` и `text`/`rib` — в §4.6;
`text`, `rib`, `thread` через `qc feature add` задаются `--feature-json` (см. `qc feature add --help`).
Неизвестный `type` — ошибка разбора JSON. У операции `through_all_cut` посторонние поля (например, `height`, `mode` или `symmetric`) тоже отклоняются, а не игнорируются.

### 4.4 Профиль выдавливания (`profile` у `extrude`)

| `type` | Поля | Геометрия |
|---|---|---|
| `circle` | `radius > 0` | круг с центром в начале координат профиля |
| `polygon` | `points: [[x, y], …]`, ≥ 3 точек | замкнутый многоугольник, порядок — обход контура |
| `plate` | `outer` (≥ 3 точек), `holes` (опц.) | внешний контур + круглые отверстия `{radius, center: [x, y]}` |

Координаты профиля локальные: `(at[0], at[1])` — его начало в плоскости `XY`, `z` — из `at[2]`.
Выдавливание всегда вдоль `+Z`. Отверстие `plate` должно целиком лежать внутри `outer` (проверяется
при разборе). Примеры — `plate_hole.json` и `l_beam.json` в §6.

### 4.5 Loft, sweep, coil и резьба

**`loft`** — тело по сечениям (`sections`, не меньше двух). Каждая секция — `circle` или `polygon`
в плоскости `z = at[2]`; для polygon-секций число точек одинаковое, вершины автоматически
выравниваются по минимальной сумме квадратов (анти-twist). `ruled: false` — гладкая поверхность,
`true` — линейчатая. `plate` в секциях не поддержан.

```json
{ "type": "loft", "mode": "add", "ruled": false, "sections": [
  { "profile": { "type": "circle", "radius": 20 }, "at": [0, 0, 0] },
  { "profile": { "type": "circle", "radius": 20 }, "at": [0, 0, 30] } ] }
```

**`sweep`** — профиль (`circle`/`polygon`) вдоль траектории `path`: `polyline` (`points`,
`corner_radius` скругляет углы; `0`/нет допустимо только для прямой — изломы требуют
`corner_radius > 0`), `helix` (`radius`, `pitch`, `height`, `at?`, `axis?`, `handedness?`) или
`spline` (`points`, `closed?`). `frame`: `auto` (по умолчанию — `up` по нормали плоскости),
`fixed`, `torsion`, `up` (`axis`). `plate`-профиль не поддержан.

```json
{ "type": "sweep", "mode": "add", "profile": { "type": "circle", "radius": 3 },
  "path": { "type": "polyline", "points": [[0,0,0],[0,20,0],[10,20,0]], "corner_radius": 5 },
  "frame": { "type": "up", "axis": [0, 0, 1] } }
```

**`coil`** — пружина: круглый профиль `wire_radius` по спирали радиуса `radius` с шагом `pitch`
на `turns` витков (`height = pitch * turns`). `at` — начало, `axis` — `x|y|z`, `handedness` —
`right|left`. Если `pitch < 2 * wire_radius`, витки самопересекаются — ошибка.

```json
{ "type": "coil", "mode": "add", "radius": 10, "wire_radius": 1.0, "pitch": 3.0,
  "turns": 6.0, "at": [0, 0, 0], "axis": "z", "handedness": "right" }
```

**`circular_pattern`** — круговой массив: инструмент фичи `of` (примитив или `hole`, 0-based
индекс предыдущей фичи; режим берётся у неё же) копируется поворотом вокруг оси `axis`
(`x`/`y`/`z`, по умолчанию `z`) через центр вращения `at` (`[0, 0, 0]` по умолчанию) на
`k * шаг` для `k = 1..count − 1`. `count` — общее число вхождений вместе с исходным
(`2…1000`). `angle_deg` — полный угол распределения `(0, 360]` (по умолчанию 360): при 360°
шаг = `360 / count` (равномерно по кругу), при меньшем угле шаг = `angle_deg / (count − 1)`
(последняя копия на полном угле). Поворот — против часовой стрелки при взгляде с конца оси.
`at` (центр вращения) не путать с `at` исходной фичи `of` — он остаётся у исходного инструмента.

```json
{ "type": "circular_pattern", "of": 2, "count": 6, "axis": "z", "at": [0, 0, 0], "angle_deg": 360 }
```

### 4.6 Операции над телом, резьба, текст и ребро

Эти фичи применяются к уже построенному телу, `mode` у них нет (как у `fillet_all`/`shell`).

**`scale`** — равномерное масштабирование тела: `factor > 0`, `center` (опц.) — центр масштабирования,
по умолчанию центр габарита тела. `factor <= 0` — ошибка `InvalidParameter`.

```json
{ "type": "scale", "factor": 2.0, "center": [0, 0, 0] }
```

**`split`** — разрез тела плоскостью `(point, normal)` с сохранением одной стороны:
`keep: "positive"` оставляет часть, где `(p − point)·normal > 0`, `keep: "negative"` — где `< 0`.
Нормаль не должна быть нулевой. Плоскость обязана разрезать габарит тела на две непустые части:
плоскость мимо тела или совпадающая с гранью даёт `InvalidParameter` (касание вырождено).

```json
{ "type": "split", "point": [0, 0, 0], "normal": [0, 0, 1], "keep": "positive" }
```

**`offset`** — отступ всех граней тела: `distance > 0` наружу, `distance < 0` внутрь (ненулевое число).
Самопересечение (например, внутрь больше полутолщины) даёт `BooleanFailed`.

```json
{ "type": "offset", "distance": 1.0 }
```

**Резьба `thread`** — `kind: "external"` (наружная, всегда `add`, может быть первой фичей) или
`kind: "internal"` (внутренняя, всегда `cut`, требует уже построенного тела). Размер задаётся
`standard` (`M3`…`M20` — шаг из таблицы, или `M10x1.5`) либо `diameter`+`pitch`; длина `length`,
начало `at`, ось `axis` (`z|x|y`), навивка `handedness` (`right|left`), у внутренней — `clearance`
(по умолчанию 0.1 мм; для FDM 0.2–0.3). Профиль — треугольник ISO 68-1 по спирали с шагом `pitch`.

```json
{ "type": "thread", "kind": "external", "standard": "M10x1.5", "length": 12,
  "at": [0, 0, 0], "axis": "z", "handedness": "right" }
```

**`text`** — плоская 3D-надпись встроенным сегментным шрифтом 5×7: заглавные латиница `A–Z`,
цифры `0–9`, кириллица `А–Я`/`Ё`, пробел и знаки `- _ . , : / ! ?`; строчные приводятся к заглавным.
`height` — высота заглавных (клетка = `height / 7`), `depth` — глубина выдавливания вдоль `+Z` от
`at[2]`; `at` — центр нижней грани текста (низ — `at[1]`, выравнивание по центру по X). `mode: add` —
выступ, `cut` — гравировка (на верхней грани берите `at[2] = верх − depth`). Отдельным телом
строится только одна связная буква; несколько букв набирайте на пластине; `intersect` не поддержан.

```json
{ "type": "text", "text": "ABC", "height": 10, "depth": 1.2, "at": [0, 0, 3.8], "mode": "cut" }
```

**`rib`** — ребро жёсткости: пластина толщиной `thickness` вокруг горизонтального отрезка
`start`→`end` в плоскости XY (`start[2] == end[2]`, длина по XY > 0), поднятая на `height` вдоль `+Z`.
В плане это прямоугольник ±`thickness / 2` перпендикулярно отрезку; строится выдавливанием.

```json
{ "type": "rib", "start": [-25, 0, 5], "end": [25, 0, 5], "thickness": 4, "height": 12, "mode": "add" }
```

---

## 5. Три примера запуска

**1. Куб → STEP, затем метрики.** Самая короткая проверка, что всё работает.

```bash
qc build examples/parts/cube.json -o out/cube.stp
qc info examples/parts/cube.json
```

Ожидается: `V=8000.000 мм³`, габарит `[-10,-10,-10] … [10,10,10]`, exit 0.
Тот же результат в STL через явный формат:

```bash
qc export examples/parts/cube.json -f stl -o out/cube.stl
```

**2. Фланец → STL с мелкой тесселяцией.** Тесселяция влияет только на STL/3MF, STEP всегда точный.

```bash
qc build examples/parts/flange.json -o out/flange.stp --stl out/flange.stl --stl-tolerance 0.02
```

Ожидается: `V=44861.943 мм³`, габарит `[-40,-40,0] … [40,40,10]`, непустой бинарный STL.
`--stl-tolerance` — максимальное отклонение хорды от поверхности в мм (по умолчанию `0.02`);
угловой допуск тесселяции фиксирован (`0.15` рад), а сетка перед записью нормализуется
(сварка вершин, удаление вырожденных и дубликатов, согласование обхода) — STL и 3MF всегда
замкнутые и манифолдные. При уменьшении допуска вдвое число треугольников растёт примерно как
корень из допуска (≈ в 1.4 раза). На STEP ни этот флаг, ни выбор STL не влияют.

**3. Проверка всех примеров одной командой (CI).** `qc validate` всегда строит тело; `--geometry` оставлен для совместимости.

```bash
for f in examples/parts/*.json; do
  qc validate "$f" --geometry --json | jq -e '.ok' >/dev/null || echo "FAIL: $f"
done
```

Ожидается: ни одной строки `FAIL`, exit 0. Строгий вариант для линта — `qc validate --strict --geometry --json "$f"`:
предупреждения (пустое имя, маркер `rollback`) становятся ошибками с exit `2`.

### Импорт STEP (без истории)

`qc import` открывает STEP как **готовое тело** (Solid без истории) и создаёт `part.json`
с одной фичей `step`:

```bash
qc import bracket.stp -o out/part.json --name bracket
qc info out/part.json
qc build out/part.json -o out/bracket.stp
```

STEP-файл кладётся рядом с `part.json` (если он был в другом каталоге — копируется),
а в фиче путь записывается относительно каталога `part.json`:

```json
{
  "schema_version": 2,
  "name": "bracket",
  "units": "mm",
  "features": [
    { "id": 1, "type": "step", "path": "bracket.stp", "at": [0, 0, 0], "mode": "add" }
  ]
}
```

Поля фичи: `path` (обязателен; пустой — ошибка), `at` (сдвиг после импорта),
`scale` (необязательный положительный масштаб от начала координат), `mode` (`add`/`cut`/`intersect`).
Если в STEP несколько тел, они объединяются булевым `union`. Если файл не найден или
битый — понятная ошибка `StepImport` с путём. Поверх импортированного тела можно
добавлять обычные фичи (например, `cylinder` с `mode: "cut"`) и снова экспортировать
STEP/STL; история внутри самого импортированного тела не раскрывается. `qc info`
для такой детали помечает «импорт STEP, без истории».

### Инспекция и отчёты

`qc measure` показывает объём (мм³ и см³), площадь поверхности (мм² и см²), центр масс,
габариты и массу детали. Плотность берётся из `material` в `part.json` (`material.id` из
таблицы `qc materials` или старая числовая `material.density_g_cm3`), иначе — PLA 1.24 г/см³;
флаг `--material ID` переопределяет материал (и его плотность/цену), `--density` — только
плотность, `--through N` строит только первые `N+1` фич (0-based, как в MCP). С `--json` вывод
содержит те же поля с единицами в именах (`volume_mm3`, `area_mm2`, `center_of_mass_mm`, `mass_g`,
`bbox`, `size_mm`, `units`):

```bash
qc measure examples/parts/cube.json
qc measure examples/parts/cube.json --material petg --json
qc measure examples/parts/cube.json --density 7.85 --json
```

`qc materials` печатает справочную таблицу материалов (PLA, PETG, ABS, ASA, TPU, Nylon/PA,
PC, Resin) с плотностью и ориентировочной ценой ₽/кг; `--json` отдаёт `{materials: [...]}`.
Цены помечены как справочные.

Материал детали — первоклассное поле `part.json`: его можно задать, сменить или убрать командой
`qc set-material <part.json> <ID|none> [--density Г/СМ3] [--price ₽/КГ] [--clear] [--json]`.
ID проверяется по таблице `qc materials` (неизвестный — ошибка модели, код 2), запись атомарная
и не теряет остальные поля детали; `--density`/`--price` задают переопределения, `--clear` или
`none` удаляют блок `material` (масса снова считается как PLA). Материал переживает `qc feature`,
`qc rollback` и `qc csv`, попадает в отчёт и метаданные 3MF:

```bash
qc set-material out/part.json petg
qc set-material out/part.json petg --density 1.3 --price 2000 --json
qc set-material out/part.json --clear
```

`qc report <part.json>` собирает единый отчёт: имя, SHA-256
файла, материал (из `material` в `part.json` или флага `--material`), объём/площадь/массу, стоимость материала (`масса / 1000 × цена за кг`),
габариты, грани/рёбра, число треугольников тесселяции, число фич, оценку времени печати
`V / 8.5 мм³/с + 8 мин` (слой 0.2 мм, верхняя оценка по объёму) и оценку длины прутка Ø1.75 мм
при 100 % заполнении. По умолчанию это Markdown в stdout; `--json` — JSON, `--out FILE.md`
пишет файл (`--out -` — снова stdout, `--out FILE.json` выбирает JSON по расширению),
`--material petg` / `--density` переопределяют материал:

```bash
qc report examples/parts/cube.json --material petg
qc report examples/parts/cube.json --json --out out/cube.report.json
```

`qc diff old.json new.json` сравнивает вычисленные свойства двух деталей: объём, площадь,
массу, габариты (абсолютные и процентные изменения), материал, фичи по `id`
(`added`/`removed`/`changed` со списком изменившихся ключей) и вычисленные значения
параметров. Допуск сравнения чисел — 0.1 %, перестановка фич с теми же `id` изменением не
считается; при изменении объёма больше 5 % вердикт `warning`. По умолчанию команда
возвращает код `0` даже при различиях — для CI есть `--exit-code` (код `1`, если детали
различаются); ошибки файлов/модели используют обычные коды `qc` (`4` — ввод-вывод, `2` — модель).

```bash
qc diff examples/parts/cube.json out/cube_v2.json
qc diff examples/parts/cube.json out/cube_v2.json --json --exit-code
```

---

## 6. Библиотека примеров `examples/parts/`

| Файл | Что это | Фич | Габарит, мм | Объём, мм³ | Масса, г |
|---|---|---|---|---|---|
| `cube.json` | куб 20×20×20 | 1 | `±10` | 8 000.000 | 8.000 |
| `flange.json` | фланец Ø80×10, центральное Ø20, 8 отверстий Ø6 на Ø60 | 10 | `[-40,-40,0] … [40,40,10]` | 44 861.943 | 352.166 |
| `bracket.json` | кронштейн: плита 60×40×8, стенка 8×40×50, 2 отверстия Ø8 | 4 | `[-30,-20,0] … [30,20,57]` | 34 075.752 | 267.495 |
| `rounded_block.json` | куб 30 со сквозным Ø12 | 2 | `±15` | 23 607.080 | 185.316 |
| `l_beam.json` | L-балка: extrude полигона (площадь 6 мм²) × 120 | 1 | `[0,0,0] … [4,3,120]` | 720.000 | — |
| `plate_hole.json` | пластина 80×60×2 с отверстием Ø30 (Profile::Plate) | 1 | `[-40,-30,0] … [40,30,2]` | 8 186.283 | — |
| `rounded_plate.json` | пластина 100×60×10, скругление всех рёбер r=3 | 2 | `[-50,-30,-5] … [50,30,5]` | 58 722.796 | — |
| `flange_rounded.json` | фланец `flange.json` + скругление всех рёбер r=1.5 | 11 | `[-40,-40,0] … [40,40,10]` | < 44 861.943* | — |
| `loft.json` | loft: круг r=20 → круг r=20 на z=30 | 1 | `[-20,-20,0] … [20,20,30]` | 37 699.112 | — |
| `sweep_u.json` | sweep: U-труба Ø6 по ломаной со скруглением R5 | 1 | `[-3,0,-3] … [10,23,3]` | 787.553 | — |
| `coil.json` | coil: пружина r=10, провод Ø2, шаг 3, 6 витков | 1 | `[-11,-11,-1] … [11,11,19]` | 1 185.701 | — |
| `split_half.json` | split: куб 20×20×20, плоскость z=0, keep positive | 2 | `[-10,-10,0] … [10,10,10]` | 4 000.000 | — |
| `scale_double.json` | scale ×2: куб 20×20×20 → 40×40×40 | 2 | `±20` | 64 000.000 | — |
| `thread_m10.json` | thread: наружная резьба M10×1.5, длина 12 | 1 | `[-5,-5,0] … [5,5,12]` | 779.975 | — |
| `text_plate.json` | пластина 60×20×5 с гравировкой «ABC» (шрифт 5×7, h=10, depth=1.2) | 2 | `[-30,-10,0] … [30,10,5]` | 5 875.102 | — |
| `rib_bracket.json` | пластина 60×40×5 + ребро жёсткости 50×4×12 | 2 | `[-30,-20,0] … [30,20,17]` | 14 400.000 | — |

Масса — при плотности из `material`: 7.85 г/см³ (сталь) у трёх деталей, у куба материал не задан
и берётся `1.0`, поэтому 8 000 мм³ дают 8.000 г. У новых примеров `material` не задан (`—` = масса
не считается по умолчанию).

`*` — объём после скругления всех рёбер посчитан приближённо: скругление снимает материал, точное
значение зависит от геометрии рёбер и проверяется через `qc info --json`. Для `flange_rounded.json`
в таблице указан объём исходного фланца как верхняя граница.
Объёмы в таблице — аналитические (по формулам), они же контрольные: `qc info --json` должен
сходиться с ними в пределах 0.1 %. Расхождение больше — сигнал, что фича не применилась.
У `sweep_u.json`, `coil.json` и `thread_m10.json` в таблице — фактические габариты по тесселяции; `qc info` печатает
габарит с запасом (OpenCASCADE оценивает B-spline поверхности по полюсам, у coil это ±14.37 и
z от −1.90 до 19.90 вместо ±11 и −1…19).

Как устроен фланец: восемь отверстий стоят на окружности Ø60 с шагом 45°,
`x = 30·cos θ`, `y = 30·sin θ`; для диагоналей это `±21.213203` мм (30/√2, шесть знаков).
Координаты посчитаны, а не вписаны на глаз: расстояние от центра у всех восьми равно 30.000 мм
с точностью 6·10⁻⁷. Режущие цилиндры (`height: 12`) начинаются на `z = -1` и выходят на 1 мм выше
плиты — так отверстие гарантированно сквозное.

Кронштейн: стенка стоит на плите с перехлёстом 1 мм (`z` от 7 до 57 при плите до 8) — объединять
встык двумя касающимися гранями хуже, чем с перехлёстом. Крепёжные отверстия `Ø8` в плите отстоят
от стенки на 2 мм.

### 6.1 Новые JSON: extrude и скругления

**L-балка** — выдавливание полигона (6 точек, площадь 6 мм²) на высоту 120:

```json
{
  "schema_version": 2,
  "name": "l_beam",
  "units": "mm",
  "features": [
    { "id": 1, "type": "extrude", "mode": "add",
      "profile": { "type": "polygon", "points": [[0,0],[4,0],[4,1],[1,1],[1,3],[0,3]] },
      "height": 120, "at": [0,0,0] }
  ]
}
```

Объём аналитически: площадь контура 6 мм² (12 − 6 выреза) × 120 = **720 мм³**.

**Пластина с отверстием** — профиль `plate`, внешний контур 80×60, отверстие Ø30:

```json
{
  "schema_version": 2,
  "name": "plate_hole",
  "units": "mm",
  "features": [
    { "id": 1, "type": "extrude", "height": 2, "at": [0,0,0],
      "profile": { "type": "plate",
        "outer": [[-40,-30],[40,-30],[40,30],[-40,30]],
        "holes": [{ "radius": 15, "center": [0,0] }] } }
  ]
}
```

Объём: (80·60 − π·15²)·2 = (4800 − 706.858)·2 = **8186.283 мм³**.

**Скруглённая пластина** — box 100×60×10 и `fillet_all` в конце:

```json
{
  "schema_version": 2,
  "name": "rounded_plate",
  "units": "mm",
  "features": [
    { "id": 1, "type": "box", "size": [100, 60, 10], "at": [0,0,0], "mode": "add" },
    { "id": 2, "type": "fillet_all", "radius": 3 }
  ]
}
```

Объём без скругления — 60 000 мм³; после скругления всех рёбер r=3 — **58 722.796 мм³**
(радиус больше половины толщины 10 мм OCCT отвергает: `fillet_all r=5` на такой пластине
возвращает ошибку построения — это ограничение геометрии, а не баг модели).

**Скруглённый фланец** — все фичи `flange.json` плюс `fillet_all` последней:

```json
{ "type": "fillet_all", "radius": 1.5 }
```

`mode` у `fillet_all` нет, и он стоит последним — после того как тело уже построено. Объём
уменьшается относительно 44 861.943 мм³, точное значение — `qc info`.

---

## 7. Ограничения

**Параметры, которые принимаются, но ни на что не влияют**

- `segments` (цилиндр, сфера, конус). Проверяется только `>= 3`, дальше игнорируется: в OpenCASCADE
  круг, сфера и конус — точные поверхности вращения, «число сегментов» у B-rep отсутствует.
  Гладкость задаётся при экспорте: `--stl-tolerance` для STL.
- `tol` булевых операций (параметр библиотеки, в JSON его нет). Валидируется (`> 0`, конечное число)
  и не используется: точность задаёт сам OCCT (`Precision::Confusion`, 1e-7 мм).

**Геометрия**

- У цилиндра, конуса, сферы и `hole` ось Z; у `coil`/`thread` и спирали `sweep` ось задаётся `axis`
  (`x|y|z`), у `extrude` — плоскость `on_plane` (`xy|xz|yz`) и `symmetric`. Произвольного поворота
  (`transform`/`rotate_deg`) в схеме нет — позиционирование через `at`/`axis`/`on_plane`.
- Скругления и фаски: `fillet_all`/`chamfer_all` по всем рёбрам и `fillet_edges`/`chamfer_edges` по
  выбранным (`edges`: `indices`, `at`+`tol` или `dir`+`tol`). Отверстия `hole` — круглые по Z;
  сложные контуры — через `extrude`/`sketch_extrude` с `cut`. Направление —
  [`docs/research/fillet-design.md`](research/fillet-design.md).
- `extrude` выдавливает профиль (`circle`/`polygon`/`plate`) вдоль нормали плоскости (`xy` по умолчанию);
  `sketch_extrude` — контур 2D-скетча с ограничениями (`coincident`, `horizontal`, `vertical`, `distance`,
  `fixed_point`). `plate` в `loft`/`sweep` не поддержан. Направление —
  [`docs/research/sketch-design.md`](research/sketch-design.md).
- Ядро `SketchV1` поддерживает управляющий `R` малой трёхточечной дуги: обе вершины
  хорды должны быть закреплены сохранёнными связями X/Y, а независимая третья точка
  не должна использоваться другой геометрией или формулой. Радиус не фиксирует
  положение этой точки вдоль дуги. При одной свободной координате точка должна быть
  явно привязана к серединному перпендикуляру горизонтальной или вертикальной хорды.
  Полукруги, большие дуги и почти прямые дуги нельзя редактировать этим способом;
  их обычная геометрия сохраняется. Для изменения закреплённой хорды нужно сначала
  удалить её связь радиуса. На рабочем столе выберите **D → дуга → R**. Веб-редактор дуги этого профиля не поддерживает.
- `scale` только равномерный (неравномерных `factors` нет); `split` только плоскостью и с сохранением
  одной стороны (`keep`: `positive`/`negative`); `offset` смещает все грани сразу. `linear_pattern`,
  `circular_pattern` и `mirror` повторяют инструмент предыдущей фичи `of`. См. §4.6.
- Результат каждой булевой операции должен быть **одним связным телом**. Разность, разрезающая деталь
  на две части, и объединение непересекающихся тел возвращают ошибку, а не два тела.

**Формат**

- Параметры и выражения поддержаны (см. §3.3): `parameters` — числа или строки-выражения, ссылки в
  числовых полях фич; длина выражения ≤ 512 символов, глубина ≤ 32, тригонометрия в градусах.
  Неизвестные имена, циклы и арифметические ошибки — `E030`–`E036`.
- `units` — только `mm`; длины всегда в миллиметрах, `material.density_g_cm3` — в г/см³.
- Импорт STEP поддерживается как готового тела без истории (фича `step`, `qc import`,
  MCP `import_step`); редактировать внутреннюю историю импортированного тела нельзя —
  только добавлять фичи поверх. Импорт STL не поддерживается: STL→STEP не конвертируется
  (сетка не восстанавливается в B-rep).

---

## 8. Правила, которые экономят время

1. **`cut` длиннее материала.** Режущий цилиндр должен выходить за тело на 0.5–1 мм с каждой стороны.
   Инструмент ровно по толщине оставляет совпадающие грани — на них булева операция вырождается.
2. **Отверстие не должно надкусывать грань.** Если диск выходит за край тела, вместо отверстия
   получается вырез с касанием — частый источник сбоя. Держите отступ ≥ 1 мм от края.
3. **`add` лучше с перехлёстом, чем встык.** Два тела, касающиеся гранью в грань, объединяются хуже,
   чем перекрывающиеся на 0.5–1 мм.
4. **Проверяйте до сборки.** `qc validate f.json` ловит опечатки, ошибки схемы/параметров и собирает
   тело (без записи файлов); `--strict` считает предупреждения (пустое имя, маркер `rollback`)
   ошибками, `--json` даёт машинный отчёт `{ok, verdict, problems}`.
5. **История и массивы.** Одна деталь — один `part.json`; вместо ручного копирования фич есть
   `linear_pattern`, `circular_pattern` и `mirror` (повторяют инструмент предыдущей фичи `of`).
6. **Первая фича — `add`** (и не операция над телом: `fillet_all`/`chamfer_all`/`shell`/`scale`/
   `split`/`offset`/`linear_pattern`/`circular_pattern`/`mirror` не могут быть первой), иначе `E010`.

### 8.1 Быстрая проверка без `qc`

JSON можно проверить и стандартным парсером (без ядра и сборки):

```bash
for f in examples/parts/*.json; do
  python3 -c 'import json,sys; json.load(open(sys.argv[1]))' "$f" && echo "ok: $f"
done
```

Это ловит синтаксис, но не схему: опечатку в имени поля (`"radus"`) увидит только `qc validate`.

### 8.2 Кэш префиксов и скорость повторного `evaluate`

Для библиотеки и GUI есть `qubite_cad::cache::EvalCache` (`src/cache.rs`):
он запоминает тела-чекпоинты после фич и при повторной сборке пересчитывает
только суффикс истории после изменившейся фичи. Один экземпляр на документ (кэш
не глобальный, `Send`, не `Sync`; `Part` и `Part::evaluate` не меняются).
В GUI (`QcApp`) кэш подключён: правка параметра или последней фичи, смена режима,
добавление фичи и undo/redo пересчитывают только изменившийся суффикс, а
повторный отчёт берётся из кэша целиком; при загрузке/открытии другой детали
кэш очищается. `EvalCache::evaluate_report(&part)` возвращает `EvalReport` с
точными статусами фич, а при ошибке построения очищает кэш и строит отчёт без
кэша.

```rust
use qubite_cad::cache::EvalCache;

let mut cache = EvalCache::new();
let body = cache.evaluate(&part)?;          // холодная сборка + чекпоинты
let again = cache.evaluate(&part)?;         // повторно — почти мгновенно
let s = cache.stats();                      // features_built / features_reused / hits / misses
```

Ключ — точное состояние `features[0..=i]`, таблица `parameters` и `base_dir`
(хэш только для поиска; при совпадении префикс сверяется целиком, поэтому
устаревшее тело не подставится). Хранится до 8 тел-чекпоинтов (LRU, настраивается
`EvalCache::with_capacity`). `Solid` в cadrum 0.9.3 отдаётся из кэша через
`shallow()` — общая геометрия без глубокого копирования.

Замер: `cargo run --release --example bench_cache [-- файл.json ...]`. Ориентиры
на корпусе `examples/parts`: повторный `evaluate` `thread_m10`/`coil` ≈0 мс вместо
~590/~95 мс; у `flange` (10 фич) правка последней фичи пересчитывает 1 фичу из
10 — ~5 мс вместо ~30 мс (ускорение ~5–6×).

---

## 9. Что дальше

- `docs/research/cli-and-part-format.md` — полный контракт CLI и схемы, коды ошибок `E001`–`E100`;
- `docs/DECISIONS.md` — ADR-001: почему ядро cadrum/OCCT, а не truck;
- `docs/SPEC.md` — границы MVP;
- `docs/research/fillet-design.md`, `docs/research/sketch-design.md` — следующие шаги по геометрии.
