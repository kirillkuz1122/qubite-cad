# Свежее независимое ревью Qubite CAD (v0.10.0)

Дата: 2026-12-15. Ветка `feat/review2`, HEAD `4dde7ba` (тег `v0.10.0`). Прочитаны `README.md`,
`docs/USAGE.md`, `docs/MCP.md`, `CHANGELOG.md`, `docs/REVIEW.md` (старый срез v0.2.0),
`Cargo.toml`, `scripts/build-deb.sh`, CI-workflow, `src/` (выборочно: `part.rs`, `expr.rs`,
`mcp/*`, `commands/*`, `gui.rs`, `history.rs`, `slicer.rs`, `template.rs`, `threemf.rs`), `tests/`.

Код не менялся. Собран release-бинарь 0.10.0 (52 с, `CARGO_TARGET_DIR=/home/kirill/projects/.qc-target2`,
`CARGO_BUILD_JOBS=1`); гипотезы проверялись запуском `qubite-cad` и `qc-mcp` (JSON-RPC через stdio).
Все 14 примеров `examples/parts` собираются (`qc batch examples/parts` → «14 деталей, 0 с ошибками»).
Старые находки не пересказываю; то, что уже исправлено, в список не входит.
Отдельно: ветки `feat/clip-plane` и `feat/text-rib` созданы (worktrees `qc-clip`, `qc-text`), но
коммитов в них нет — в v0.10.0 этих возможностей нет.

## 1. Краткое состояние

- В `src/` 31 664 строки Rust: `gui.rs` 6724, `part.rs` 4414, `mcp/tools.rs` 2339, `mcp/model.rs` 1779,
  `template.rs` 1948, `slicer.rs` 1074, `expr.rs` 1043. Тесты: 26 файлов, 12 780 строк, 333 `#[test]`.
- 23 типа фич (примитивы, булевы, extrude/sketch_extrude/revolve, loft/sweep/coil/thread, hole/shell,
  fillet/chamfer всех рёбер и выбранных, линейный массив, зеркало, scale/split/offset, импорт STEP),
  22 подкоманды `qc`, 22 MCP-инструмента, 8 материалов, 2 шаблона печати.
- Свежие волны: параметры и выражения (`expr.rs`), schema v2 с таймлайном/rollback, 3MF/`check-print`/
  `slice`/`gcode-info`, `measure`/`materials`/`report`/`diff`, `batch`/`csv`, `doctor`/`.deb`,
  GUI (скетчер, палитра команд, мастер отверстий, undo/redo, автосохранение), MCP sandbox и кэш.
- Сильные места: единый `CadError`, атомарная запись (`atomic.rs`), `history::apply`, JSON-вывод и коды
  возврата CLI, реальные интеграционные тесты CLI/MCP/GUI, релиз на Ubuntu 22.04 ради glibc 2.35.
- Главные риски v0.10.0: молчаливая потеря данных при сохранении, обход песочницы MCP через `step.path`,
  падение на больших цепочках параметров, рассогласование GUI с инвариантами истории, дрейф документации.

## 2. Находки

### P0

**P0-1. Любое сохранение из CLI/GUI выбрасывает блок `material` из `part.json`.**
`Part` (`src/part.rs:1347-1375`) не хранит `material`; он читается отдельно из сырого JSON только в
`commands/mod.rs:72-80` и в MCP (`PartDoc.material`). Все мутации CLI идут через
`mutate_and_report_locked` → `write_part_atomic(path, &part)` (`src/commands/mod.rs:430-458`), то есть
сериализуют `Part` без `material`. GUI `save_part` (`src/gui.rs:3028-3049`) и автосохранение
(`src/gui.rs:162-181`) делают то же через `part.to_json()` (`src/part.rs:1528-1551`). `qc csv` клонирует
базовый `Part` и пишет `to_json()` (`src/commands/csv.rs:216-228`) — материал теряется и в сгенерированных
деталях. Материал используется в массе/стоимости (`qc measure`/`qc report`/`qc diff`) и в метаданных 3MF
(v0.10.0), поэтому потеря меняет цифры и молча портит проект.
*Воспроизведение (подтверждено на 0.10.0):* взять `examples/parts/flange.json`, добавить
`"material":{"id":"petg"}`, выполнить `qc feature rename mat.json --id 1 --name "Фланец"` (а также
`qc rollback mat.json 2` или любое `qc feature ...`) — в файле `material` нет. В GUI: открыть такой файл и
нажать «Сохранить» — `material` исчезает. `qc params set` материал сохраняет (пишет сырой JSON), то есть
поведение непоследовательно. *Лечение:* сделать `material` типизированным полем `Part` (или хранить
исходный JSON и мержить) и закрыть round-trip-тестом «CLI/GUI/MCP/csv сохраняют все поля».

### P1

**P1-1. Песочница MCP обходится через путь STEP-файла в фиче `step`.**
`validate_feature_value` для `step` проверяет только, что `path` — непустая строка
(`src/mcp/model.rs:1187-1217`). `Part::build_step` разрешает абсолютный путь как есть, а относительный
склеивает с `base_dir` без проверки песочницы (`src/part.rs:3835-3847`, `3851-3886`). Значит
`add_feature {"type":"step","path":"/home/kirill/.../box.stp"}` или `open_part` файла внутри `--root` с
таким путём читает STEP вне `--root`; ошибки `StepImport` дополнительно работают как оракул существования
файлов (`файл STEP не найден: <путь>` / `не удалось разобрать STEP <путь>`). `tool_import_step` при этом
корректно проверяет путь через `sandbox.resolve` и лимит 64 МБ (`src/mcp/tools.rs:998-1025`) — дыра
именно в фиче `step`.
*Воспроизведение (подтверждено):* `qc-mcp --root <пустой каталог>`; `new_part`, затем
`add_feature {"part_id":"p1","feature":{"type":"step","path":"/home/kirill/projects/qubite-cad/examples_output/box.stp"}}`
→ `ok:true`, `volume_mm3: 2.4`, габарит 2×1.5×0.8 (файл вне sandbox). *Лечение:* при `add_feature`/
`update_feature`/`open_part` проверять `step.path` через тот же `sandbox`-резолвер (канонизировать от
`base_dir` и требовать `starts_with(root)`), плюс лимит размера STEP и для `add_feature`; тест с абсолютным
путём и `../`.

**P1-2. Падение (stack overflow, SIGABRT) на длинных цепочках параметров.**
Разрешение параметров рекурсивно обходит зависимости (`visit` в `src/expr.rs:958-1013`), лимитов на число
параметров и глубину цепочки нет (ограничены только длина выражения 512 символов и глубина парсинга 32,
`src/expr.rs:43-48`). `Part::from_json` вызывает `resolve_parameters` сразу при загрузке
(`src/part.rs:1491-1496`), поэтому падает любой вход: `qc ...`, `qc-mcp open_part/set_parameters`
(переполнение стека не ловится `catch_unwind` — процесс завершается).
*Воспроизведение (подтверждено):* сгенерировать `part.json` с `parameters: {"p0":1, "p1":"p0+1", …}` на
150 000 звеньев (3,38 МБ — меньше лимита MCP `MAX_MODEL_BYTES` 4 МБ, `src/mcp/sandbox.rs:15`) и выполнить
`qc params eval deep.json p0` → `thread 'main' has overflowed its stack`, exit 134. *Лечение:*
итеративная топологическая сортировка/обход вместо рекурсии + лимит числа параметров/длины цепочки;
fuzz-тест на цепочку.

**P1-3. MCP `update_feature` строит лишнюю фичу за маркером rollback и отклоняет корректную правку.**
В `tool_update_feature` `check_count` считается как `Some(active) => active + 1`
(`src/mcp/tools.rs:1290-1295`) — формула от `add_feature` (там вставка увеличивает число активных фич), но
при обновлении число фич не меняется. Если `rollback = Some(1)` и в детали есть сломанная фича №2,
правка фичи №0 проверяет 2 фичи вместо 1 и падает на фиче за маркером.
*Воспроизведение (подтверждено через JSON-RPC):* `new_part`; `add_feature box 20×20×20`; `add_feature
{"type":"fillet_all","radius":100},"check":false`; `freeze_feature {"through":1}` (rollback=1, evaluate ok);
`update_feature {"index":0,"patch":{"size":[21,20,20]},"check":true}` → ошибка
«геометрическая операция не удалась…» (это фича №2 за маркером), хотя она не активна. *Лечение:*
`check_count = active` для `update_feature` во всех случаях; регрессионный тест. Заодно стоит перевести
MCP-мутации на общий `history::apply`/`Part`-API — ручные копии уже дают расхождения.

**P1-4. GUI молча отбрасывает числовые правки фич, заданных выражениями.**
`set_feature_param` (`src/gui.rs:2643-2670`) и `apply_feature_edit` (`src/gui.rs:2726-2755`) меняют
`feature.kind`, но не вызывают `clear_feature_expression_source` (как это делает `history::Update`,
`src/history.rs:225`). При сохранении `Part::to_value` накладывает старые строки-выражения из
`expression_sources` поверх чисел (`src/part.rs:1528-1542`), и пользовательская правка не попадает в файл.
*Воспроизведение (по коду; GUI-тесты этот путь не покрывают):* `part.json` с `parameters:{"width":80}` и
`box.size:[80,"width/2",20]`; в GUI изменить `size y` на 50 и нажать «Сохранить» → в файле снова
`"width/2"`. *Лечение:* очищать источник выражения при ручной правке поля (как в CLI) или явно
поддерживать ввод выражений в GUI; тест «правка → save → reload».

**P1-5. GUI добавляет фичи в конец истории, не учитывая маркер rollback.**
`finish_sketch` (`src/gui.rs:3224-3251`), `add_bolt_hole` (`src/gui.rs:2801-2816`) и
`append_body_feature` (`src/gui.rs:2832-2866`) делают `features.push(...)` и проверяют только
`report.failed_at == Some(index)`. Если `rollback < len`, новая фича получает статус `AfterRollback`
(не строится), `failed_at` остаётся `None`, и GUI сообщает успех (для скетча/отверстия — даже со старым
объёмом тела). В отличие от `history::Add`/MCP `add_feature`, маркер не сдвигается.
*Воспроизведение:* открыть куб, поставить маркер rollback после 1-й фичи, нажать мастер отверстий M3 —
фича появляется в списке, тело не меняется, статус «Отверстие M3 … объём 8000 мм³»; при сохранении
отверстие остаётся за маркером. *Лечение:* добавлять через `apply_history(HistoryCommand::Add)` (он сам
двигает rollback) либо явно снимать/сдвигать маркер и проверять статус `AfterRollback`.

**P1-6. Документация описывает несуществующий интерфейс; README/USAGE/MCP.md отстали от v0.10.0.**
- `docs/USAGE.md:56` обещает `qc validate <part.json> [--strict] [--geometry]`, а `ValidateArgs`
  (`src/commands/validate.rs:14-20`) принимает только путь: `qc validate examples/parts/cube.json --geometry --json`
  падает с `error: unexpected argument '--geometry'` (exit 2). Пример CI в `USAGE.md:436-445` использует
  именно этот вызов. `USAGE.md:93-94` обещает JSON `{ok, verdict, problems}`, а CLI печатает
  `{command, valid, name, units, features, faces}` (это схема MCP `validate`, не CLI).
- `USAGE.md:660-662` («Никаких выражений, переменных и ссылок: только литеральные числа») противоречит
  `expr.rs`/v0.4.0; `USAGE.md:283` пишет «schema_version — только 1» (уже v2); `USAGE.md:285` обещает
  `units` cm/m/in (код принимает только `mm`); `USAGE.md:80-91` путает коды 1 и 4 (в коде IO = 4, прочее = 1,
  `src/commands/mod.rs:149-158`).
- Явные следы слияний: дубль абзаца `USAGE.md:313-318`; в `§4.6` не закрыт блок ``` после `offset`
  (`USAGE.md:391-393`), из-за чего «Резьба thread» съезжает в код; в `docs/MCP.md:43` заявлено 22
  инструмента, в таблице 21 (нет `set_parameters`); в `docs/MCP.md:69-80` два списка типов фич (22 и 20) и
  в первом потерян `thread` (фактически 23 типа); `README.md:17` говорит про 20 MCP-инструментов.
- `README.md:9-20` не упоминает параметры/выражения, шаблоны/`qc plate`, measure/materials/report/diff,
  batch/csv, doctor, автосохранение и половину новых фич; `template`/`plate` не описаны в USAGE вообще.
*Лечение:* либо реализовать `qc validate --strict --geometry` с `{ok,verdict,problems}` (лучше — это
полезный lint), либо переписать доки; добавить тест сверки `--help`/`--dump-tools` с документацией.

### P2

**P2-1. `qc batch` подхватывает файлы автосохранения GUI как отдельные детали.**
`autosave_path_for` пишет `<stem>.autosave.json` рядом с деталью (`src/gui.rs:90-104`); `qc batch`
рекурсивно берёт все `*.json` (`src/commands/batch.rs:156-187`) и считает part-ом любой JSON с ключом
`features` (`batch.rs:225-236`). *Воспроизведение (подтверждено):* в каталоге `cube.json` и его копия
`cube.autosave.json` → `qc batch dir` печатает две строки `cube … ok`, «2 деталей». То же будет с
`--json`/`--csv`/`--report` и массовыми прогонами. *Лечение:* исключать `*.autosave.json` и скрытые
`.qc-mcp/` (или писать в автосохранение явный маркер и пропускать его); заодно не следовать симлинк-
каталогам в `collect_json_files` (сейчас `fs::metadata` следует ссылкам — возможен цикл).

**P2-2. `qc template` зашивает путь сборочной машины в бинарь; `.deb` не содержит шаблонов.**
`resolve_catalog_dir` ищет `examples/templates` в cwd, затем — по `env!("CARGO_MANIFEST_DIR")`
(`src/template.rs:1422-1438`). Это абсолютный путь машины сборки, и он попадает в релизный бинарь:
запуск `qc template list` из пустого каталога на 0.10.0 печатает
`Шаблоны печати: /home/kirill/projects/qc-review2/examples/templates`. На другой машине/в `.deb` каталога
нет: `scripts/build-deb.sh:58` кладёт только `examples/parts/*.json`, `qc doctor` проверяет только
`examples/parts`. *Лечение:* искать `examples/templates` рядом с бинарём, в
`../share/qubite-cad/examples/templates` и `/usr/share/...`, убрать `CARGO_MANIFEST_DIR` из продакшн-кода,
добавить шаблоны в `.deb` и проверку в `doctor`.

**P2-3. MCP `freeze_feature` не увеличивает `revision`.**
`tool_freeze_feature` ставит `doc.dirty = true` напрямую (`src/mcp/tools.rs:1561-1565`) вместо
`mark_dirty()` (который делает `revision += 1` и сбрасывает кэш, `src/mcp/model.rs:1658-1664`).
*Воспроизведение (подтверждено):* после `add_feature` (revision 2) вызов `freeze_feature {"through":1}`
возвращает `"revision":2` и не меняет ревизию документа, хотя `rollback` изменён; клиент, отслеживающий
ревизию для конфликтов, пропускает мутацию. *Лечение:* `mark_dirty()`; тест «freeze увеличивает revision».

**P2-4. `qc import` молча перезаписывает существующий STEP с тем же именем.**
Если в целевом каталоге уже лежит `<имя>.stp` от другой детали, `qc import` копирует входной файл поверх
него без проверки (`src/commands/import.rs:81-95`). *Воспроизведение:* `qc import a/part.stp -o b/out.json`,
когда `b/part.stp` существует и отличается, — `b/part.stp` заменяется. *Лечение:* ошибка с подсказкой
`--name`/другой каталог или сравнение содержимого/hash перед копированием.

**P2-5. Флаг `--through` в разных командах значит разное.**
`qc batch --through N` — «первые N фич» (`src/commands/batch.rs:242-244`), `qc measure --through N` —
«последняя активная фича N (0-based, N+1 фич)» (`src/commands/measure.rs:107-120`), в MCP `through` — тоже
0-based. Одинаковое имя флага с разной семантикой легко даёт тихую ошибку в скриптах. *Лечение:*
единое правило (лучше 0-based inclusive, как в MCP) для batch/measure/отчётов; или явные имена
`--last`/`--limit`.

**P2-6. GUI `set_feature_mode` нарушает собственный контракт и оставляет модель в ошибке.**
Док-комментарий (`src/gui.rs:2673-2679`) обещает «недопустимый режим… даёт ошибку, не меняя тело», но код
(`src/gui.rs:2680-2697`) просто вызывает `feature.set_mode(mode)` и коммитит деталь. Перевод первой фичи
в `cut`/`intersect` не отклоняется: `evaluate_report` возвращает ошибку на фиче 0, `solid = None` → вьюпорт
пустеет, а в модели остаётся невалидная история. *Лечение:* проверять `check_first_feature`/валидировать
до `commit_part` и не применять команду при ошибке инварианта.

**P2-7. В теге `v0.10.0` `Cargo.lock` остался от 0.9.0.**
`Cargo.toml` поднят до 0.10.0, а пакет `qubite-cad` в `Cargo.lock` — `version = "0.9.0"` (видно в
`git show v0.10.0:Cargo.lock`). Любая сборка обновляет lock в рабочем дереве (у нас `cargo build` так и
сделал), а `cargo build --locked` в CI/релизе упал бы с «lock file needs to be updated». Причина —
версия меняется вручную в `Cargo.toml` без `cargo update -p qubite-cad`/скрипта. *Лечение:* релизный скрипт
поднимает версию в `Cargo.toml` и `Cargo.lock`, в CI добавить `--locked`.

*Проверенные гипотезы, которые не подтвердились:* `reorder_feature` с `check:false` не отдаёт устаревший
кэш — после перестановки `evaluate` пересчитывает геометрию корректно (`mark_dirty` вызывается,
`tools.rs:1492`); `qc params set` сохраняет `material` и выражения; `atomic::write_bytes`/`TempFile`
оставляют корректный `fsync + rename` без temp-хвостов.

## 3. Что бы я добавил (ближе к «готовому продукту для 3D-печати»)

| # | Предложение | Польза | Сложность |
|---:|---|---|---|
| 1 | **`qc print` — печатный пакет одной командой:** preflight → 3MF → `slice` → `gcode-info` → `report.json` (SHA-256 модели, профили, версия Orca, время/пластик/цена) в каталог проекта. Сейчас цепочка из 4 команд и ручного копирования файлов. | высокая | 2–3 дн |
| 2 | **Preflight перед нарезкой:** `qc slice` и кнопка GUI «Нарезать» сначала гоняют `check_mesh`/габариты стола/наличие профилей и показывают ошибки до запуска Orca (сейчас `slice` валидирует только JSON/геометрию, `check-print` живёт отдельно). | высокая | 0.5–1 дн |
| 3 | **Мастер профилей печати:** выбор принтера/сопла/материала/слоя из установленного OrcaSlicer, сохранение в `slicer.json`; сейчас пользователь вручную ищет 3 JSON-профиля и вводит пути в GUI. | высокая | 2–3 дн |
| 4 | **Анализ технологичности:** тонкие стенки (`--min-wall` пока заглушка), нависания/необходимость поддержек, минимальные отверстия, рекомендуемая ориентация на столе — расширение `check-print`. | высокая | 4–6 дн |
| 5 | **Параметры и выражения в GUI:** таблица параметров, ввод выражений в поля, пересчёт без потери строк-выражений (сейчас GUI умеет только числа и теряет выражения — см. P1-4). | высокая | 2–3 дн |
| 6 | **Материал как первоклассное поле:** выбор материала в GUI/CLI, наследование в `qc csv`/`batch` (масса не всегда PLA), `report`/3MF; закрывает и P0-1. | средне-высокая | 1 дн |
| 7 | **Плита в GUI:** добавить несколько деталей на стол, автораскладка, проверка стола, экспорт 3MF и нарезка (аналог `qc plate`, но интерактивно). | высокая | 3–4 дн |
| 8 | **Транзакции и блокировки MCP↔CLI↔GUI:** `apply_edits` с `expected_revision`, общий `part.json.lock` для `save_part` (сейчас MCP не уважает CLI-lock, параллельные агенты перетирают файл), idempotency-key. | средняя | 1.5–2 дн |
| 9 | **`qc doctor --fix` для модели:** дубли `id`, `rollback`/`next_feature_id`, осиротевшие `step.path`, битые выражения, миграция v1→v2 с бэкапом — это уже ловит часть багов при чтении, но не чинит. | средняя | 1 дн |
| 10 | **Единый lint `qc check`:** `qc validate --strict --geometry --json` с кодами/путями/подсказками, как уже обещано в USAGE, и проверка печатности в одном вызове. | средняя | 0.5–1 дн |
| 11 | **GUI: защита несохранённого:** индикатор изменений, подтверждение при закрытии/открытии другого файла, список недавних; сейчас изменения отслеживаются только для автосохранения. | средняя | 0.5–1 дн |
| 12 | **Шаблоны как продукт:** каталог шаблонов с README/превью в GUI (стартовый экран уже есть), `qc template` в `.deb`, экспорт готового набора на плиту. | средняя | 1.5–2 дн |

## 4. Как улучшить процесс

**Ветки и worktree.** 74 коммита и 10 релизов (v0.1.0→v0.10.0) за один день — слишком частые минорные
релизы: версии обесцениваются, пользователь не понимает, что стабильно. Перейти на «поезд»: feat-ветки
в `master`, тег и CHANGELOG раз в итерацию, когда зелёные тесты и обновлены доки. Ветки `feat/clip-plane`
и `feat/text-rib` висят пустыми worktree на том же коммите — либо коммитить в них, либо закрывать и делать
`git worktree prune`. Горячие файлы (`gui.rs`, `part.rs`, `mcp/tools.rs`, `mcp/model.rs`, `template.rs`)
до следующей волны разбить на модули (`part/{validate,build,advanced,expr}.rs`, `gui/{sketch,editor,panels}.rs`,
`mcp/tools/{features,export,render}.rs`) — иначе параллельные агенты снова будут конфликтовать.

**Ревью-чеклист (в каждый PR).**
- [ ] Round-trip `part.json` через CLI/GUI/MCP/csv сохраняет все поля (`material`, `parameters`,
      выражения, `rollback`, `next_feature_id`, `folder`, `name`); тест на новое поле.
- [ ] Новые поля модели — типизированно в `Part`, а не сырым JSON; ручная правка очищает
      `expression_sources`; `to_json` не перетирает числа старыми выражениями.
- [ ] Инварианты истории: `add`/вставка двигает `rollback`, `update` не строит фичи за маркером,
      GUI-действия идут через `history::apply`; первая фича всегда `add`.
- [ ] Лимиты и рекурсия: верхние пределы на `count`, число параметров/длину цепочки, `sections`, `turns`,
      размер STEP; нет рекурсии без ограничения глубины; fuzz на это.
- [ ] Песочница MCP: любой путь (в аргументах и внутри `part.json`: `step.path`, `path` шаблонов,
      превью) проходит `sandbox.resolve`/канонизацию; тест с абсолютным путём и `..`.
- [ ] Доки как код: `--help`, `--dump-tools` и список типов фич сверяются тестом с `README`/`USAGE`/`MCP.md`;
      markdown без дублей и незакрытых блоков.
- [ ] Тест на найденный баг (negative case) в том же коммите; прогнаны тесты затронутых фич, не только дефолт.
- [ ] Упаковка: бинарь не содержит `CARGO_MANIFEST_DIR`/путей сборочной машины; `.deb`/tar содержат
      примеры, шаблоны и актуальные доки; `qc doctor` их находит.

**CI.** PR-джоб сейчас гоняет дефолтные фичи, а `gui`/`mcp`/`viewport` — отдельными джобами и только
свой тест-файл (`ci.yml`); к тому же без `--locked` (иначе P2-7 был бы пойман сразу). Добавить обязательный `cargo test --locked --features gui,mcp` (или
`--all-features`) на PR, clippy по тем же фичам, `cargo fmt --all --check`; отдельный job «docs»:
сравнить `qc --help`/подкоманды, `qc-mcp --dump-tools` с доками, проверить markdown (fences/ссылки);
smoke `.deb` в контейнере (`dpkg-deb -c`, установка, `qc doctor`, `qc template list`). Сохранить
релизную сборку на Ubuntu 22.04 и `--locked`.

**Релиз.** Поднимать версию одним скриптом с проверкой `Cargo.toml == Cargo.lock == qc --version ==
qc-mcp initialize.serverInfo.version`; тег только с зелёного `master`, CHANGELOG и доки — обязательный
пункт релизного PR; в release tar класть `docs/USAGE.md` (сейчас только `MCP.md`), в `.deb` — шаблоны;
проверять `sha256sum` и распаковку. `CHANGELOG.md` уже хорошего формата — не отставать от него.

**Тесты.** 333 теста — сильная база; добавить регрессии на P0/P1 (material round-trip, sandbox step-path,
rollback+update, цепочка параметров, GUI save после правки выражения, GUI после rollback), golden-эталоны
объёмов/bbox/треугольников для всех `examples/parts` (сейчас пороги в `bench.rs` мягкие), property/fuzz
для `expr.rs` и MCP-негативы (битый JSON, огромные строки, пути наружу). Для GUI — headless-сценарии
«открыть → правка → сохранить → перечитать» и «rollback → добавить фичу», а не только логические юнит-тесты.

**Документация.** Один источник правды: `README` — кратко и ссылками; `USAGE` — актуальные схема v2,
выражения, `units: mm`, коды возврата, `--through`, шаблоны/`plate`, без дублей и битых блоков; `MCP.md`
генерировать из `TOOL_NAMES`/реестра типов (22 инструмента и 23 типа фич, `set_parameters` в таблице).
Пока `qc validate` не умеет `--strict/--geometry`, убрать эти флаги из примеров (или реализовать — см. §3.10).

## 5. Топ-7 действий по приоритету

| # | Действие | Дни | Где / результат |
|---:|---|---:|---|
| 1 | **Вернуть `material` в модель и сохранение:** типизированное поле `Part` (или мерж сырого JSON) для CLI `feature`/`rollback`, GUI save/autosave, `qc csv`; round-trip-тесты. Закрывает P0-1. | 1.0 | `src/part.rs`, `commands/mod.rs`, `gui.rs`, `commands/csv.rs` |
| 2 | **Закрыть обход песочницы MCP:** проверка `step.path` через `sandbox` при `add/update/open_part` + лимит размера; тест с абсолютным путём/`..`; заодно проверка симлинков для `.qc-mcp/previews`. | 1.0 | `mcp/model.rs`, `mcp/tools.rs`, `part.rs` (P1-1) |
| 3 | **Починить MCP-редактирование:** `check_count = active` в `update_feature`; `mark_dirty()` в `freeze_feature`; тесты rollback→update и revision. | 0.5 | `src/mcp/tools.rs` (P1-3, P2-3) |
| 4 | **Убрать stack overflow на параметрах:** итеративное разрешение/лимит цепочки и числа параметров, fuzz-тест на 100k+ цепочку. | 0.5–1.0 | `src/expr.rs`, `src/part.rs` (P1-2) |
| 5 | **Привести GUI к инвариантам истории:** очищать `expression_sources` при правке, добавление фич/скетча/отверстий через `history::apply` с учётом rollback, отклонять невалидный режим первой фичи; headless-тесты save/rollback. | 1.5 | `src/gui.rs` (P1-4, P1-5, P2-6) |
| 6 | **Синхронизировать CLI и документацию:** реализовать `qc validate --strict --geometry --json` (или исправить USAGE), обновить README/USAGE/MCP.md, убрать дубли/битый fence, тест сверки `--help`/`--dump-tools` с доками. | 1.5 | `commands/validate.rs`, `docs/*`, `README.md` (P1-6) |
| 7 | **Довести печатный сценарий и упаковку:** `qc print` (пакет), preflight перед `qc slice`, исправить `CARGO_MANIFEST_DIR`/шаблоны в `.deb`, исключить `*.autosave.json` в `batch`. | 2.5–3.0 | `commands/*`, `template.rs`, `scripts/build-deb.sh`, `commands/batch.rs` (P2-1, P2-2, §3.1–3.2) |

Итого ≈ 8–9.5 человеко-дня. Дешёвые хвосты вне топ-7: `qc import` без молчаливой перезаписи STEP
(P2-4), единая семантика `--through` (P2-5), тест на все 14 примеров в CI — ещё ~0.5–1 день.
