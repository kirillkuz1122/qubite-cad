# Changelog

Все заметные изменения проекта. Формат — [Keep a Changelog](https://keepachangelog.com/ru/1.1.0/),
версии — [SemVer](https://semver.org/lang/ru/).

## [0.19.0] — 2026-12-15

### Changed
- **GUI: правки пересчитываются инкрементально через `EvalCache`:** `QcApp` держит один кэш префиксов на документ; пересборка при правке параметров/фичи, смене режима, добавлении фичи, undo/redo и завершении эскиза идёт через `EvalCache::evaluate_report()` — повторный отчёт и правка последней фичи пересчитывают только изменившийся суффикс (у `flange` — 1 фича из 10 вместо полной сборки). При ошибке построения кэш очищается и отчёт строится без кэша с точными статусами; при загрузке/открытии новой детали кэш очищается. Публичные методы `QcApp::eval_report()`, `QcApp::eval_cache_stats()`, `EvalCache::evaluate_report(&part)`; тесты `tests/gui.rs`; `docs/USAGE.md` §8.2.

## [0.18.0] — 2026-12-15

### Added
- **Кэш префиксов `evaluate` (QP-107):** `qubite_cad::cache::EvalCache` (`src/cache.rs`) хранит тела-чекпоинты после фич с точным ключом (разрешённые `Feature`, таблица `parameters` и `base_dir`; хэш только для поиска, при совпадении префикс сверяется целиком) и при повторной сборке пересчитывает только суффикс после изменившейся фичи (LRU до 8 тел). `Solid` в cadrum 0.9.3 отдаётся из кэша через дешёвый `shallow()` (общая геометрия). Публичный API: `EvalCache::new()`, `with_capacity()`, `evaluate_prefix(&part, n)`, `evaluate(&part)`, `stats() -> CacheStats`, `clear()`; `Part` и `Part::evaluate` не меняются (кэш — отдельный объект на документ, `Send`, не глобальный). Тесты `tests/cache.rs`; бенчмарк `examples/bench_cache.rs` (повторный `evaluate` `thread_m10`/`coil` ≈0 мс; `flange`: правка последней фичи — пересчёт 1 из 10, ~5 мс вместо ~30 мс); `docs/USAGE.md` §8.2; в ROADMAP QP-107 отмечен ✅.
- **`qc drawing` — 2D-чертёж детали в SVG:** `qc drawing <part.json> [-o FILE.svg] [--views front,top,right|iso|all] [--scale N] [--hidden] [--json]` рисует лист A4 горизонтально (297×210 мм) с рамкой, тремя ортографическими видами по ГОСТ-подобной раскладке (спереди слева-сверху, сверху под ним, справа справа; изометрия по флагу) и штампом (название, габариты, масса, материал, масштаб, дата). Масштаб 1:1, если виды влезают, иначе стандартный 1:2…1:100 или явный `--scale`; `--hidden` добавляет скрытые линии штриховыми; `--json` отдаёт метаданные (файл, виды, число линий, масштаб, `bbox`, треугольники, метод). В `cadrum 0.9.3` нет публичного OCCT HLR (`HLRBRep_Algo`/`HLRToShape`), поэтому используется честная сеточная альтернатива: sharp-рёбра (угол > 20°) + силуэт по нормализованной тесселяции, видимость по глубине фронтальных треугольников, склейка коллинеарных отрезков и адаптивное упрощение тяжёлых сеток; режим помечается `"method": "mesh-silhouette"`. Модуль `src/drawing.rs`, команда `src/commands/drawing.rs`, тесты `tests/drawing.rs` (валидный XML, 3 вида, квадрат 20×20, `--hidden`, `--views`/`--scale`, `--json`, ошибки), раздел §2.9 в `docs/USAGE.md`, README, сверка подкоманд в `tests/docs.rs` (27 подкоманд). Ограничения: без размерных/осевых линий, допусков и PDF (T-609/T-610).

## [0.17.0] — 2026-12-15

### Added
- **GUI: шаблоны как продукт:** окно «Шаблоны печати» (меню «Файл», стартовый экран) с карточками из каталога `examples/templates`: название, тип, описание частей, миниатюра-заглушка (контур детали/крышки), поля числовых параметров с дефолтами и диапазонами из `template.json`, переключатели вариантов. **Создать** раскрывает шаблон в отдельный temp-каталог (`<tmp>/qubite-cad-templates/`) и открывает первую часть (`body`/`box`) как текущую деталь; **На плиту** добавляет все части шаблона на плиту с автораскладкой (`plate_add` + `plate_auto_layout`), не меняя текущую деталь. Публичные методы `QcApp::templates_list`, `template_create`, `template_create_with`, `template_plate_add`, `template_plate_add_with`, `set_templates_directory`, `set_template_output_dir`, `open_templates_dialog`; типы `TemplateCard`, `TemplateParamField`, `TemplateVariantField`. Ошибки неизвестного шаблона/параметра возвращают `Err` и не меняют деталь и плиту. Тесты `tests/gui.rs`; `docs/USAGE.md` §1.7, README шаблонов.

## [0.16.0] — 2026-12-15

### Added
- **GUI: плита — несколько деталей на одном столе:** окно «Плита…» (меню «Печать», тулбар, стартовый экран): добавление `part.json` (путь или пример), список деталей с габаритами, удаление/очистка, стол X×Y (по умолчанию `bed` из `slicer.json` или 250×210 мм) и зазор, автоматическая полочная раскладка с поворотом на 90° и проверкой стола, показ всех деталей во вьюпорте (объединённая сетка со смещениями; при пустой плите режим одной детали не меняется) и экспорт 3MF по раскладке. Чистая функция `qubite_cad::pack::pack_plate` (`src/pack.rs`, без фичи `gui`), методы `QcApp::plate_add/plate_remove/plate_auto_layout/plate_clear/plate_export_3mf/plate_items/plate_bounds/plate_mesh`, экспорт `threemf::export_3mf_meshes_placed`; ошибки выводятся в строку статуса окна. Тесты `tests/pack.rs` и `tests/gui.rs`; `docs/USAGE.md` §1.6, README.

## [0.15.0] — 2026-12-15

### Added
- **MCP `apply_edits` — атомарный пакет правок:** `{"part_id", "expected_revision"?, "idempotency_key"?, "edits": [{op: add_feature|update_feature|delete_feature|reorder_feature|freeze_feature|set_parameters, ...}]}` применяет правки по порядку; при ошибке любой из них модель откатывается к исходной, файл не пишется, ошибка содержит путь `/edits/<i>/...`; успешный пакет поднимает ревизию ровно на 1 и возвращает `{revision, applied, results}`. Инструментов MCP стало 23 (`TOOL_NAMES`, `docs/MCP.md`, `README.md`, тесты `tests/mcp.rs`/`tests/docs.rs`).
- **MCP `expected_revision` (синоним `if_revision`):** опциональное поле у `add_feature`/`update_feature`/`delete_feature`/`reorder_feature`/`freeze_feature`/`set_parameters`/`save_part`/`apply_edits`; при расхождении с текущей ревизией — `E_CONFLICT` с текстом «файл изменён другим процессом — перечитайте» без изменения модели/файла. `save_part` теперь тоже поднимает `revision`.
- **MCP `idempotency_key`** у `apply_edits` и `add_feature`: повторный вызов с тем же ключом в сессии возвращает сохранённый ответ без повторного применения (память сервера, до перезапуска).
- **Общий lock `part.json.lock` для MCP и CLI:** `qubite_cad::atomic::PartLock` (тот же формат `O_EXCL` + PID, что у CLI); `save_part` берёт lock перед записью, при живом владельце — `E_CONFLICT` с PID, осиротевший lock от мёртвого процесса (или пустой старше 60 с) удаляется автоматически. Под lock MCP сверяет хеш файла с последним открытым/сохранённым состоянием и при внешней правке (CLI/другой процесс) возвращает `E_CONFLICT` вместо перезаписи; после `open_part reload:true` сохранение снова проходит.
- Тесты `tests/mcp.rs`: конфликт/успех `expected_revision` для всех мутаций, атомарность и откат `apply_edits`, идемпотентность, живой/мёртвый lock, внешняя правка файла, пакет со всеми операциями.

### Changed
- `docs/MCP.md` — 23 инструмента, раздел «Транзакции и блокировки»; `docs/USAGE.md` — упоминание общего lock и транзакций MCP; `README.md` — 23 инструмента.
- **Мастер профилей печати для OrcaSlicer:** `qc profile list [--profiles-dir DIR] [--json]` находит каталог профилей установленного OrcaSlicer (рядом с бинарём, `/usr/share/OrcaSlicer/resources/profiles`, `/opt/...`, `~/.config/OrcaSlicer/...`, Flatpak; или явно `--profiles-dir`) и показывает принтеры/процессы/филаменты (классификация по `type` в JSON или по имени файла/подкаталога, читаются `name`, `vendor`, `nozzle_diameter`, `inherits`, стол из `printable_area`/`bed_shape` + `max_print_height`). `qc profile set` выбирает профили по имени (точное совпадение `name`/имени файла, затем подстрока; неоднозначность и неизвестное имя — ошибка со списком, код `2`) или пути и атомарно пишет абсолютные пути в `slicer.json`, сохраняя остальные поля; стол принтера сохраняется в `bed` (или предупреждение «стол не задан»). В GUI панель «Печать» получила выпадающие списки найденных профилей с кнопкой «Применить профили в slicer.json» (тот же код, что CLI). Модуль `src/slicer.rs` (поиск/список/выбор), команда `src/commands/profile.rs`, тесты `tests/profile.rs` (фейковый каталог профилей, `list`/`set`, `--json`, ошибки, подхват профилей `qc slice` из `slicer.json`) и тест GUI, раздел §2.2.3 в `docs/USAGE.md`, README, сверка подкоманд в `tests/docs.rs` (26 подкоманд).

## [0.14.0] — 2026-12-15

### Fixed
- **Замкнутая манифолдная сетка для печати:** тесселяция теперь идёт с угловым допуском `0.15` рад (вместо значения OCCT по умолчанию `0.5`), а линейный допуск по умолчанию снижен с `0.05` до `0.02` мм — объём `coil` сходится с B-rep на 0.42 % (было 3.82 %), `sweep_u` — 0.12 % (было 1.09 %), при ~65 тыс. треугольников у `coil`. После тесселяции `normalize_mesh` (`src/io.rs`) сваривает вершины, удаляет вырожденные и дублирующиеся треугольники, согласует обход и разворачивает сетку наружу; этим путём пользуются `qc check-print`, экспорт STL (бинарный/ASCII) и 3MF, поэтому `qc check-print` проверяет ровно ту сетку, что уходит в файл. Все 16 примеров `examples/parts/*.json` проходят `qc check-print` без `FAIL`: у `rounded_plate` устранены 8 вырожденных/8 открытых/8 неманифолдных рёбер, у `text_plate` — 10 неманифолдных рёбер (клетки глифа с микроперекрытием `1e-4` мм, чтобы касание углом не оставляло ребро с четырьмя гранями). Тесты `tests/mesh.rs`, документация `docs/USAGE.md` §2.2.2 и `README.md`.

## [0.13.0] — 2026-12-15

### Added
- **GUI: защита несохранённого и недавние файлы:** в заголовке окна и статус-баре индикатор `* (не сохранено)`; при закрытии окна, открытии файла/примера или создании новой детали с несохранёнными правками — диалог «Сохранить и …» / «Не сохранять» / «Отмена» (`QcApp::request_open`, `request_new_part`, `request_close`, `confirm_unsaved`, `UnsavedDecision`); список недавних файлов до 10 в `~/.config/qubite-cad/recent.json` (`RecentFiles`, `recent_files_add/get`) с фильтром отсутствующих в меню «Файл → Недавние» и на стартовом экране; тесты в `tests/gui.rs`, `docs/USAGE.md` §1.5.
- **`qc set-material`:** `qc set-material <part.json> <ID|none> [--density Г/СМ3] [--price ₽/КГ] [--clear] [--json]` задаёт, меняет или убирает материал детали в `part.json` атомарно через типизированное поле `Part` (остальные поля и выражения сохраняются); неизвестный ID — ошибка модели с подсказкой доступных материалов, `--clear`/`none` удаляют блок. Материал переживает `qc feature`/`qc rollback` и попадает в `qc report` и метаданные 3MF.
- **`qc measure --material ID`:** переопределяет материал (плотность и справочную цену) для расчёта массы; `--density` по-прежнему сильнее.
- **Материал в `qc batch` и `qc csv`:** `qc batch` считает массу и справочную цену по материалу каждой детали из `part.json` (по умолчанию PLA), в таблицу/JSON/CSV/Markdown добавлены `material`, `mass_g`/`mass_pla_g`, `cost_rub`; `qc csv` наследует `material` базовой детали в каждый созданный `part.json` и считает `mass_g` в отчёте по его плотности.
- `qc batch --csv`: колонки `material,mass_g,cost_rub` добавлены в конец заголовка, прежние колонки не менялись; поле `mass_pla_g` теперь равно массе по материалу детали (для PLA совпадает).
- Документация: `docs/USAGE.md` (команды `set-material`, `measure --material`, материал в `batch`/`csv`/`report`), `README.md`, сверка списка команд в `tests/docs.rs` (24 подкоманды); тесты в `tests/material.rs`.
- **DFM в `qc check-print`:** флаг `--dfm` (а также `--min-wall MM`, который его включает) добавляет анализ технологичности для 3D-печати: площадь нависаний `n.z < -cos(angle)` и доля от площади граней над столом (`--overhang-angle`, по умолчанию 45°; грани на столе игнорируются), перебор 6 осей печати (±X/±Y/±Z) с рекомендацией лучшей ориентации (`best_axis`, `best_overhang_percent`, `current_overhang_percent`, `candidates`), оценку тонких стенок по 8 срезам на каждую ось (`min_thickness_mm`, `segments_below_min`, порог `--min-wall`, по умолчанию 0.8 мм). В текстовом выводе — блок «Технологичность (DFM)», в `--json` — объект `dfm` со схемой и списком `limitations` (мелкие отверстия < 2 мм не анализируются). Предупреждения DFM — вердикт `warning`, код `0`; с `--strict` — `fail`, код `5`. Ядро — `analyze_dfm` в `src/check.rs`, CLI — `src/commands/check_print.rs`, тесты `tests/dfm.rs`, раздел §2.2.2 в `docs/USAGE.md`.
- **`qc repair <part.json> [--write] [--json] [--strict]` — диагностика и безопасная починка модели:** находит дубли `id` и `id <= 0`/отсутствующий `id`, `next_feature_id == 0` или `<= max(id)`, `rollback` больше длины истории или отрицательный, устаревшую `schema_version: 1`, битые выражения в `parameters` и числовых полях фич (синтаксис, неизвестный параметр, цикл — через публичные `expr`/`Part`, без паники), осиротевшие `step.path`, недопустимые параметры фич, пустое `name` и неизвестные поля верхнего уровня. `--write` применяет только безопасные починки (последовательные `id`, `next_feature_id = max(id) + 1`, `rollback = min(rollback, len)`, миграция v1→v2), пишет файл атомарно с резервной копией `<file>.bak` и проверяет результат через `Part::from_json`; битые выражения и отсутствующие STEP-файлы не чинятся молча и дают код `5`. `--json` печатает `{ok, problems: [{code, severity, message, path}], fixed}`; без `--write` — только отчёт. Модуль `src/commands/repair.rs`, тесты `tests/repair.rs`, раздел §2.8 в `docs/USAGE.md`, README и сверка подкоманд в `tests/docs.rs` (24 подкоманды).

## [0.12.0] — 2026-12-15

### Added
- **`qc print` — печатный пакет одной командой:** `qc print <part.json> [-o DIR] [--material ID] [--name ИМЯ] [--through N] [--no-slice] [--json] [--strict]` выполняет preflight → 3MF → нарезку через OrcaSlicer → `gcode-info` → `report.json` (SHA-256 `part.json` и 3MF, материал, объём/масса/габариты/треугольники, путь и версия слайсера, профили, время/грамм/слои, цена, статус). Имя по умолчанию — stem, каталог — `<stem>_print/` рядом с деталью. Без OrcaSlicer или настроенного `slicer.json` пакет всё равно создаётся со статусом `no_slicer` (код 0; `--strict` → код 5), ошибки геометрии/валидации — код 5 без записи файлов, ошибка слайсера — статус `error` и код 6. Модуль `src/commands/print.rs`, тесты `tests/print.rs`, раздел §2.2.1 в `docs/USAGE.md`.
- **Preflight перед нарезкой:** `qc slice`, кнопка «Нарезать» в GUI и `qc print` до запуска OrcaSlicer проверяют сетку (`check_mesh`: замкнутость, манифолд, вырожденные, ориентация, сходимость объёма), габариты против `bed` из `slicer.json` (если поле задано) и существование файлов профилей; ошибки дают код 5 с понятным текстом (JSON с `problems` при `--json`), OrcaSlicer не запускается. Общий модуль `src/preflight.rs`; у `qc slice` флаг `--skip-preflight`; тесты в `tests/slicer.rs`.

### Changed
- `qc slice`: отсутствующий/не настроенный профиль теперь ловится preflight-ом (код 5 вместо 2) до запуска OrcaSlicer; в JSON-вывод добавлены предупреждения preflight (`warnings`).
- Документация: README, `docs/USAGE.md` (preflight в §2.2, `qc print` в §2.2.1, коды возврата), сверка списка команд в `tests/docs.rs` (23 подкоманды).
- **GUI: окно «Параметры» и выражения в полях фич:** «Правка → Параметры…» открывает таблицу параметров (изменить значение числом или выражением, добавить, удалить) с проверкой имени/выражения по `expr` и немедленным пересчётом тела; ошибка показывается в окне и статусе и не меняет модель, используемый параметр не удаляется. Числовые поля редактора фичи принимают строки-выражения (`width/2`), выражение сохраняется в `part.json` через `expression_sources` и переживает сохранение/перечитывание, числовая правка заменяет его числом. Публичные `QcApp::set_parameter`, `remove_parameter`, `set_feature_expression`; тесты в `tests/gui.rs`; подраздел `docs/USAGE.md` §1.4.

## [0.11.0] — 2026-12-15

### Added
- **GUI: разрез вьюпорта по плоскости Z:** в меню «Вид» и над вьюпортом — чекбокс «Разрез», ползунок уровня `z` (диапазон габарита детали, по умолчанию середина), подпись `z = X.X мм` и кнопка «Середина»; сетка режется полупространством `z <= clip` с интерполяцией вершин и кэшируется до смены уровня или детали (`clip_triangles_by_z`, `clip_mesh_by_z`, `default_section_z`), тесты в `tests/gui.rs`.
- **3D-надпись `text`:** плоский текст в плоскости XY встроенным сегментным шрифтом 5×7 (заглавные латиница `A–Z`, цифры `0–9`, кириллица `А–Я`/`Ё`, пробел и `- _ . , : / ! ?`; строчные приводятся к заглавным), `height` — высота заглавных, `depth` — выдавливание вдоль `+Z`, `at` — центр нижней грани, режимы `add`/`cut`. Клетки глифов собираются в горизонтальные серии и применяются одной булевой операцией. Модуль `src/font5x7.rs`, пример `examples/parts/text_plate.json`.
- **Ребро жёсткости `rib`:** пластина толщиной `thickness` вокруг горизонтального отрезка `start`→`end` в плоскости XY высотой `height`; прямоугольный профиль + выдавливание, режимы `add`/`cut`/`intersect`. Пример `examples/parts/rib_bracket.json`.
- **CLI/MCP/GUI:** `text` и `rib` в `--type`, `set_param` (`height`, `depth`, `at_*`, `thickness`, `start_*`, `end_*`), схеме MCP и списках типов; строки/иконки в GUI. Тесты `tests/text_rib.rs`, документация `docs/USAGE.md` §4.5 и `docs/MCP.md`.

### Fixed
- **P0: `material` терялся при любом сохранении** (`qc feature`, `qc rollback`, `qc csv`, сохранение из GUI и автосохранение): теперь `PartMaterial` — типизированное поле `Part` (`src/part.rs`), блок `material` проходит round-trip во всех путях сохранения; регрессионные тесты в `tests/part.rs`, `tests/inspect.rs`, `tests/mcp.rs`, `tests/step_import.rs`.
- **MCP-песочница обходилась через `step.path`:** путь фичи `step` и при `add_feature`, и при `open_part` обязан лежать внутри `--root` (с канонизацией), иначе ошибка; тесты в `tests/mcp.rs`.
- **Параметры: stack overflow на длинных цепочках:** `resolve_parameters` переписан итеративно (топологический обход), добавлены лимиты (`MAX_PARAMETERS`, глубина цепочки) — 150k-цепочек больше не роняют процесс, а дают понятную ошибку.
- **MCP `update_feature` при активном `rollback`:** проверка строит только активные фичи (`active`, а не `active+1`) — корректная правка больше не отклоняется из-за сломанной фичи за маркером.
- **MCP `freeze_feature`** теперь поднимает ревизию (`mark_dirty`).
- **GUI: правка числового поля** очищает источник выражения фичи — старое выражение больше не перетирает введённое число при сохранении.
- **GUI: действия (скетч, отверстие, фичи тела)** добавляют фичу через историю с учётом `rollback` — фича не остаётся `AfterRollback` при сообщении об успехе.
- **GUI `set_feature_mode`** не даёт перевести первую фичу в `cut`/`intersect` и не портит деталь.
- **`qc batch`** больше не берёт `*.autosave.json` за отдельные детали.
- **`qc import`** не перезаписывает существующий STEP с другим содержимым (ошибка с подсказкой), совпадающее содержимое допускается.
- **`Cargo.lock`** синхронизирован с версией пакета.

### Changed
- **`qc validate`:** флаги `--geometry` (построить тело), `--strict` (предупреждения → ошибка), `--json` (`{ok, verdict, problems}`); тест в `tests/docs.rs`/`tests/cli.rs`.
- **`--through N`** во всех командах имеет единую семантику: последняя активная фича с индексом `N` (0-based).
- **Шаблоны `qc template`:** поиск `examples/templates` в cwd, рядом с бинарём, в `../share/qubite-cad/examples/templates` и `/usr/share/qubite-cad/examples/templates` — без пути сборочной машины (`CARGO_MANIFEST_DIR`); шаблоны входят в `.deb`; `qc doctor` проверяет каталог шаблонов.
- **Документация:** README, `docs/USAGE.md`, `docs/MCP.md` приведены в соответствие с v0.11.0 (22 инструмента MCP, 25 типов фич, expressions/schema v2, коды возврата, validate-флаги, шаблоны/разрез/`text`/`rib`).
- **CI:** `cargo --locked` в шагах сборки/тестов/clippy и `cargo fmt --all -- --check`.

## [0.10.0] — 2026-12-14

### Added
- **`--verbose`:** глобальный флаг — измерение времени команд (сообщение вида `[qc] команда info: 8.2 мс (evaluate 0.7 мс)` в stderr, JSON-вывод не ломается).
- **Бенчмарк-корпус:** `tests/bench.rs` (14 примеров, мягкие пороги для CI) и `examples/bench.rs` (`cargo run --release --example bench` — точные тайминги, медиана/макс).
- **Метаданные материала в 3MF:** `<metadata name="Material">pla</metadata>` и `Density` (из `--material` у `qc export -f 3mf` и из материала детали в MCP `export_3mf`); тесты `tests/meta.rs`, сценарий MCP.

## [0.9.0] — 2026-12-14

### Added
- **GUI: автосохранение и восстановление после краша:** при наличии правок деталь каждые 60 с атомарно пишется в `<stem>.autosave.json` рядом с текущим файлом (для несохранённых — в `~/.cache/qubite-cad/autosave/untitled.autosave.json`); после успешного «Сохранить» файл автосохранения удаляется. Если при открытии файла автосохранение новее `part.json` (или в кэше найден слот несохранённой детали), сверху показывается баннер «Найдено автосохранение от …: Восстановить / Удалить»; восстановление загружает снимок как текущую деталь с пометкой изменённой и путём основного файла. Публичные функции `autosave_path_for`, `should_restore`, `needs_autosave`, `write_autosave`, `load_autosave`, `remove_autosave`; тесты в `tests/gui.rs`.
- **Качество и поставка (волна 8):**
  - `qc doctor [--json] [--fix]` — самодиагностика окружения и установки: версия `qc`, чтение/запись в текущий каталог, наличие `examples/parts`, каталог конфига и `slicer.json` (есть/нет/валиден), поиск OrcaSlicer, версия glibc (≥ 2.35), свободное место на диске (порог 500 МБ), `qc` в `PATH`; вывод `[OK]`/`[WARN]`/`[FAIL]` с итогом и подсказками, `--json` — массив `{id, status, title, detail, hint}`, код возврата `0` без `fail` и `5` при `fail`. `--fix` безопасно создаёт каталог конфига с правами 700 и удаляет осиротевший/устаревший `part.json.lock`, не трогая живой lock и пользовательские файлы.
  - Переменная `QC_CONFIG_DIR` как короткий алиас каталога конфига (в `slicer::config_dir`, используется `qc doctor` и нарезкой).
  - `scripts/build-deb.sh` — сборка `qubite-cad_<версия>_amd64.deb` из release-бинарей без внешних зависимостей (`ar`/`tar`): `/usr/bin/{qubite-cad,qc -> qubite-cad,qc-gui,qc-mcp}`, примеры в `/usr/share/qubite-cad/examples/parts`, документация и лицензия в `/usr/share/doc/qubite-cad`, `Depends: libc6 (>= 2.35), libgcc-s1, libstdc++6`, `Recommends: mesa-vulkan-drivers`.
  - Шаг сборки `.deb` и загрузка его в релиз в `.github/workflows/release.yml`; тесты `tests/doctor.rs` (JSON-схема, текст, конфиг, `--fix` и коды возврата); разделы «Диагностика: qc doctor» и «Пакет .deb» в `docs/USAGE.md`.

## [0.8.0] — 2026-12-14

### Added
- **Пакетная обработка и CSV (волна 6):** `qc batch <PATH...> [--json] [--csv] [--through N] [--strict] [--report FILE.md]` — рекурсивный обход каталогов с `part.json`, таблица/JSON/CSV-отчёт с объёмом, массой PLA (1.24 г/см³), габаритами и статусом каждой детали; ошибка одной детали не останавливает остальные, итог «N деталей, M с ошибками» и код возврата `5`; `--strict` считает «не part.json» ошибкой, `--through N` ограничивает число активных фич, `--report` пишет Markdown.
- `qc csv <base.json> <params.csv> [-o DIR] [--name-col COL] [--json]` — CSV-матрица параметров (заголовок — имена параметров, опциональная колонка `name`) → N `part.json` в `out/` через `Part::set_parameters`; отчёт `{row, name, out_path, volume_mm3, mass_g, status, error}`, ошибка строки — статус `error` и код `5`, структурные ошибки CSV — код `2`.
- Тесты `tests/batch.rs` (каталог с битой деталью, все 14 примеров, `not_part`/`--strict`, `--through`, `--report`, CSV-матрица и объёмы, ошибки значений и структуры CSV); раздел «Пакетная обработка и CSV» в `docs/USAGE.md`.
- **Инспекция и отчёты (волна 7):**
  - `qc measure <part.json> [--density] [--through N] [--json]` — объём (мм³/см³), площадь поверхности (мм²/см²), центр масс, масса, габариты, грани/рёбра; плотность из материала `part.json` или PLA 1.24 г/см³ по умолчанию.
  - `qc materials [--json]` — справочная таблица 8 материалов (PLA, PETG, ABS, ASA, TPU, Nylon/PA, PC, Resin) с плотностью и ориентировочной ценой ₽/кг.
  - `qc report <part.json> [--material] [--density] [--out FILE.md|-] [--json]` — отчёт в Markdown/JSON: SHA-256, материал, объём, масса, стоимость, габариты, треугольники, оценка времени печати `V/8.5+8` мин и длины прутка.
  - `qc diff <a.json> <b.json> [--exit-code] [--json]` — сравнение объёма/площади/массы/габаритов, материалов, фич по `id` и параметров; вердикт `warning` при изменении объёма > 5 %.
  - Модуль `src/materials.rs` (таблица материалов, разрешение `material.id`/`density_g_cm3`/`price_per_kg_rub`, неизвестный id — ошибка модели); тесты `tests/inspect.rs` (13 тестов) и раздел «Инспекция и отчёты» в `docs/USAGE.md`.

## [0.7.0] — 2026-12-14

### Added
- **Трансформации тела (волна 5):** фичи `scale` (равномерный масштаб `factor > 0`, `center?` — по умолчанию центр габарита), `split` (разрез плоскостью `point`/`normal`, `keep: positive|negative`; плоскость мимо тела или по грани — `InvalidParameter`) и `offset` (отступ всех граней `distance > 0` наружу / `< 0` внутрь; самопересечение — `BooleanFailed`). Операции над текущим телом без `mode`; доступны в CLI и MCP.
- Примеры `examples/parts/{split_half,scale_double}.json`; тесты `tests/transform.rs` (объёмы/габариты, ошибки валидации, STEP и JSON round-trip).
- **GUI:** редактор и таймлайн понимают `thread`, `scale`, `split`, `offset` (иконка, параметры строкой, поля at/режим).
- **Резьба `thread`:** внешняя (`kind: "external"` — первая фича или `union`) и внутренняя (`kind: "internal"` — только `cut` по уже построенному телу, `clearance` по умолчанию 0.1 мм; для FDM 0.2–0.3). Размер задаётся `standard` (`M3`…`M20` — шаг из таблицы ISO 261, или `M10x1.5`) либо парой `diameter` + `pitch`; поддерживаются `length`, `at`, `axis` (`x|y|z`) и `handedness` (`right|left`). Геометрия — винтовой sweep треугольника ISO 68-1 (`H = √3/2·P`) со стержнем и срезом по наружному диаметру; валидация параметров и невалидного `standard` при чтении JSON. Пример `examples/parts/thread_m10.json`, тесты `tests/thread.rs` (объём/габариты, стандарты, внутренняя резьба, STEP и JSON round-trip).

## [0.6.0] — 2026-12-14

### Added
- **Палитра команд (клавиша S, как в Fusion):** окно поиска с фильтром (регистр не важен, «skr»/«скруг» → «Скругление всех рёбер»), ↑/↓, Enter — выполнить, Esc — закрыть; все команды GUI (открыть/сохранить/экспорт/нарезка/эскиз/отверстие/скругление/фаска/undo/redo/вписать/импорт STEP/примеры).
- **Мастер отверстий:** диалог под стандартный крепёж M2…M10 (clearance-диаметры для печати), сквозное/глухое, координаты X/Y → фича `hole` с undo-снимком; кнопка в меню/тулбаре. Тесты GUI 22 → 26.
- **Продвинутая геометрия (волна 5):** фичи `loft` (тело по сечениям, `ruled`, анти-twist для polygon-секций), `sweep` (профиль по траектории `polyline`/`helix`/`spline`, скругление углов `corner_radius`, ориентация `frame`: `auto`/`fixed`/`torsion`/`up`) и `coil` (пружина: `radius`, `wire_radius`, `pitch`, `turns`, `at`, `axis`, `handedness`). Валидация параметров (`InvalidParameter`), объёмы совпадают с аналитикой; `loft`/`sweep`/`coil` доступны в CLI и MCP. Резкие изломы polyline без `corner_radius` отклоняются (OCCT строит их с самопересечением).
- Примеры `examples/parts/{loft,sweep_u,coil}.json`; тесты `tests/advanced.rs` (объёмы, ошибки, анти-twist, STEP round-trip, JSON round-trip) и MCP-сценарий.

## [0.5.0] — 2026-12-14

### Added
- **Интерактивный 2D-скетч в GUI:** кнопка «Эскиз» → полотно с сеткой 1/10 мм, пан/зум/«вписать» (F), инструменты — линия (L), прямоугольник (R), окружность (C), дуга (A), выбор/удаление (Esc); привязки к точкам/центрам/сетке (≤10 px), маркер привязки, координаты курсора в мм; undo внутри скетча; «Готово» → фича `extrude`: замкнутый контур → `polygon`, контур + окружности внутри → `plate` с отверстиями, одна окружность → `circle`; подсказки в статусе.
- **Импорт STEP без истории:** фича `step` в `part.json` (`path`, `at`, `scale`, `mode`); путь — относительно каталога `part.json`; несколько тел STEP объединяются булевым `union`; ошибки `StepImport` с путём для отсутствующего/битого файла.
- **CLI:** `qc import <file.stp> [-o out.json] [--name NAME]` — копирует STEP рядом с `part.json`, создаёт фичу `step` и печатает объём/габариты/грани; `qc info` работает как обычно и помечает импорт STEP.
- **MCP:** 22-й инструмент `import_step` (`path`, `name?`) — импорт STEP внутри sandbox, возвращает `part_id`, объём и габариты; фича `step` доступна и в `add_feature`.
- Тесты: `tests/step_import.rs` (объём/габариты, фичи поверх, ошибки, относительный путь, `qc import`) и MCP-сценарий `import_step`.

## [0.4.0] — 2026-12-14

### Added
- **Параметры и выражения.** В `part.json`: `parameters: {width: 80, hole: "width/4"}`, в размерах фич можно писать выражения (`"width/2 + wall"`, `sqrt(2)*10`, `min(width, 50)`; операции `+ - * / ^`, скобки, унарный минус, функции `sqrt/min/max/abs`), циклы и неизвестные имена ловятся с кодами `E030`/`E031` и путём до поля (`features[0].size[0]`). Значения выражений сохраняются при сохранении детали.
- **CLI:** `qc params list|set|eval` — таблица параметров, правка (`qc params set part.json width=120`), вычисленные значения.
- **MCP:** инструмент `set_parameters` (21-й) — поменять параметры детали одной командой, с пересчётом и проверкой.
- **GUI-оболочка:** главное меню (Файл / Правка / Вид / Печать / Справка), тулбар (Открыть, Сохранить, Экспорт, Нарезать, Отменить/Повторить, Вписать), undo/redo (Ctrl+Z / Ctrl+Y, стек до 64 снимков), стартовый экран с примерами, горячие клавиши (F, Ctrl+S, Ctrl+O, Ctrl+Z/Y, Ctrl+E), drag&drop `.json` в окно, статус-бар.
- Тесты: `tests/params.rs` (9), GUI-тесты 14 (undo/redo, стартовый экран, горячие клавиши).

### Fixed
- `qc params`/выражения: `id = u32::MAX` больше не вызывает переполнение; лимиты и валидаторы учитывают выражения.

## [0.3.0] — 2026-12-14

### Added
- **Шаблоны печати:** `enclosure` (корпус + крышка, 36.4 + 17.5 см³), `gridfinity-box`; `qc template list|info|expand|check`; `qc plate` — несколько разных деталей в один 3MF.
- **OrcaSlicer:** `qc slice` (внешний процесс OrcaSlicer CLI), `qc gcode-info` (слои/время/пластик/цена), панель «Печать» в GUI.
- **MCP:** ещё 5 инструментов — `update_feature`, `delete_feature`, `reorder_feature`, `freeze_feature`, `export_3mf` (всего 20).
- **Тесты устойчивости:** `tests/fuzz_part.rs` — 500 случайных/граничных входов без паник, регрессии, round-trip примеров.
- `CHANGELOG.md`, `docs/REVIEW.md` (независимое ревью), `docs/MCP.md`, `examples/mcp_demo.py`.
- CI: джобы `viewport`, `gui`, `mcp`.

### Changed
- `src/cli.rs` разнесён по `src/commands/*.rs` (14 файлов; 2328 → 138 строк) — параллельные агенты больше не конфликтуют в одном файле.

### Fixed (по итогам ревью)
- 3MF `--place-on-bed` сдвигал деталь по X (должна только по Z) — исправлено + регрессионный тест.
- MCP терял `rollback` и `next_feature_id` при сохранении, держал дубли имён/rollback — исправлено, round-trip тест MCP↔CLI.
- MCP запрещает сохранение пустой детали; `find_failing_index` заменён на `evaluate_report().failed_at`.
- Атомарная и конкурентная запись: `src/atomic.rs` (lock через `create_new`, уникальные temp, `tmp+rename` для STEP/STL/GUI/MCP), тест параллельных мутаций.
- Лимиты: `linear_pattern.count`, 3MF `parts`, sketch в MCP, `MAX_FEATURES` на `open_part`, ограниченное чтение строки stdin в MCP.
- Паники на пустых/невалидных входах (`check_mesh`, `mesh_bounds`, `point_in_polygon`).
- GUI: убран двойной пересчёт геометрии (rename/enable без пересборки).

## [0.2.0] — 2026-12-14

### Added
- **MCP-сервер `qc-mcp`** (feature `mcp`): stdio JSON-RPC 2.0, песочница `--root`, 20 инструментов —
  `new_part`, `open_part`, `save_part`, `add_feature`, `update_feature`, `delete_feature`,
  `reorder_feature`, `freeze_feature`, `list_features`, `get_feature`, `evaluate`, `info`,
  `validate`, `export_step`, `export_stl`, `export_3mf`, `measure`, `render_snapshot`,
  `list_examples`, `get_example`. Подключается в Hermes как `qubite-cad`.
- **Таймлайн (schema v2)**: у фич `id`, `name`, `enabled`, `folder`; `Part.rollback`;
  `evaluate_report` со статусами фич; `qc timeline`, `qc feature add|edit|remove|move|enable|disable|rename|duplicate`,
  `qc rollback N|--end`; в GUI — таймлайн с подавлением, переименованием, удалением и маркером отката.
- **Фичи печати**: `hole` (сквозное/глухое), `shell` (оболочка), `fillet_edges`/`chamfer_edges`
  с выбором рёбер (`indices`/`at`/`dir`), `linear_pattern`, `mirror`, `extrude` с `symmetric` и
  `on_plane` (`xy`/`xz`/`yz`).
- **Эскиз → 3D**: `sketch_extrude` (LM-решатель ограничений), `revolve` (тело вращения).
- **3MF**: `qc export -f 3mf`, `--parts N`, `--place-on-bed`, свой OPC/ZIP-writer без зависимостей.
- **`qc check-print`**: манифолд, объём, габариты, стол, треугольники; exit 5 при провале.
- **OrcaSlicer**: `qc slice` (внешний процесс OrcaSlicer CLI), `qc gcode-info` (слои/время/пластик/цена),
  панель «Печать» в GUI.
- `docs/ideas/` — план развития (204 задачи, 12 файлов, `ROADMAP.md`), `docs/REVIEW.md` — независимое ревью.
- `examples/mcp_demo.py` — демо сборки кронштейна через MCP.
- CI: джоб MCP; релиз собирается на Ubuntu 22.04 (glibc 2.35), в архив входят `qubite-cad`, `qc-gui`, `qc-mcp`.

### Fixed
- Релизный бинарник запускается на Debian 13 / Ubuntu 22.04 / Arch (сборка на glibc 2.35 вместо 2.43).
- Два новых линта Rust 1.99 в `viewport.rs`.

## [0.1.0] — 2026-12-14

### Added
- Первый вертикальный срез: `qubite-cad` (CLI `qc`) и `qc-gui` (eframe/egui); ядро `cadrum`/OCCT 8.0.2.
- Примитивы (`box`, `cylinder`, `sphere`, `cone`), булевы операции, `fillet_all`/`chamfer_all`.
- `extrude` из 2D-профилей (`circle`, `polygon`, `plate`), `fillet`/`chamfer` в `part.json`.
- Экспорт STEP (с обратной проверкой) и STL; `qc demo/build/export/info/validate`.
- 2D-скетчер с ограничениями, offscreen-рендер вьюпорта (wgpu/egui), редактируемый GUI.
- CI в GitHub Actions, релиз `v0.1.0`.
