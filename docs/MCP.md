# qc-mcp — MCP-сервер Qubite CAD

`qc-mcp` — это MCP-сервер (Model Context Protocol), через который ИИ-агент строит и правит модели
теми же средствами, что и человек в GUI: `part.json`, фичи, ядро OCCT, экспорт и PNG-превью.

Полный дизайн и дорожная карта — [docs/ideas/mcp-server.md](ideas/mcp-server.md).

Структурированный каталог существующих команд: [COMMAND-CATALOG.md](COMMAND-CATALOG.md).

## Быстрый старт

```bash
# сборка
cargo build --release --features mcp --bin qc-mcp

# список инструментов (без запуска транспорта)
./target/release/qc-mcp --dump-tools

# запуск (stdio; stdout — только протокол, логи в stderr)
./target/release/qc-mcp --root ~/qubite-workspace
```

`--root` — песочница: открывать и сохранять можно только файлы внутри неё. Без `--root`
сервер не стартует (защита от случайного доступа ко всему `$HOME`).

## Подключение к Hermes

```bash
hermes mcp add qubite-cad --command /path/to/qc-mcp --args --root ~/qubite-workspace
hermes mcp test qubite-cad
```

В `~/.hermes-agent/config.yaml` это выглядит так:

```yaml
mcp_servers:
  qubite-cad:
    command: /path/to/qc-mcp
    args: ["--root", "/home/kirill/qubite-workspace"]
    timeout: 120
```

Для других MCP-клиентов (Claude Desktop и т.п.) — тот же блок `command` + `args`.

## Инструменты (24)

| Инструмент | Что делает |
|---|---|
| `new_part` | новая деталь в памяти (`name`, `path`) |
| `open_part` | открыть `part.json` из песочницы |
| `save_part` | атомарно сохранить (v2, с `id`/`name`); уважает `part.json.lock` и внешние правки файла |
| `import_step` | импортировать STEP из sandbox как готовое тело без истории (`path`, `name?`) |
| `add_feature` | добавить фичу + сразу проверить, что тело строится (откат при ошибке) |
| `update_feature` | изменить параметры фичи (merge patch, `type` менять нельзя), с проверкой и откатом |
| `delete_feature` | удалить фичу (нельзя последнюю) |
| `reorder_feature` | переставить фичу (`from` → `to`) с проверкой истории |
| `freeze_feature` | rollback-бар: считать активными первые N фич (`through: null` — снять) |
| `set_parameters` | задать именованные параметры (`parameters`) и пересчитать выражения фич |
| `apply_edits` | атомарный пакет правок (`add_feature`/`update_feature`/`delete_feature`/`reorder_feature`/`freeze_feature`/`set_parameters`): всё или ничего |
| `assembly_edit` | инспекция и атомарные правки размещений по ID из переданного JSON сборки, без чтения файлов |
| `list_features` | компактный список истории; `include_sketch_supports:true` дополнительно выдаёт проверенные роли граней текущей опоры, локальные системы координат и границы UV |
| `get_feature` | полный JSON одной фичи |
| `evaluate` | построить тело → объём, габариты, грани, рёбра |
| `info` | метаданные, статус и геометрия активной истории, если она построена |
| `validate` | проверка схемы и геометрии |
| `export_step` | STEP (с обратным разбором) |
| `export_stl` | бинарный STL |
| `export_3mf` | 3MF для слайсеров (в т.ч. несколько копий: `parts`, `place_on_bed`) |
| `measure` | геометрия, масса по плотности, расстояние между точками |
| `render_snapshot` | PNG-превью (iso/front/top/right) — картинка возвращается в `content` как base64 |
| `list_examples` | встроенные примеры |
| `get_example` | JSON примера (опционально сразу открыть) |

Фичи (`type` в `add_feature`): `box`, `cylinder`, `sphere`, `cone`, `extrude`, `sketch_extrude`, `through_all_cut`, `face_sketch_boss`,
`revolve`, `loft`, `sweep`, `coil`, `thread`, `scale`, `split`, `offset`, `step`, `text`, `rib`,
`hole`, `shell`, `fillet_all`, `chamfer_all`, `fillet_edges`, `chamfer_edges`, `linear_pattern`,
`circular_pattern`, `mirror` (28 типов).
У адаптивного выреза `through_all_cut` укажите `profile` и `direction`: `forward`, `reverse` или `both`. Глубина пересчитывается по активному телу; `height` не задаётся.
Для выступа `face_sketch_boss` передайте `support:{source_feature_id, side}` из `list_features`, положительную `height` и локальный `profile:{type:"sketch_v1", sketch:…}` без `plane`. Связь со стороной перестраивается при изменении размеров исходной заготовки. Это не ссылка по индексу грани; подробности и ограничения — в [Exact Sketch](EXACT-SKETCH.md#эскиз-с-привязкой-к-грани).
Новые `loft` (`sections: [{profile, at}]`, `ruled?`), `sweep` (`profile`, `path`, `frame?`),
`coil` (`radius`, `wire_radius`, `pitch`, `turns`, `at?`, `axis?`, `handedness?`) и `thread`
(`kind: external|internal`, `standard` или `diameter`+`pitch`, `length`, `at?`, `axis?`,
`handedness?`, `clearance?`) описаны в `docs/USAGE.md` §4.5; `text` (`text`, `height`, `depth`,
`at?`, `mode`) и `rib` (`start`, `end`, `thickness`, `height`, `mode`) — там же;
`scale` (`factor`, `center?`), `split` (`point`, `normal`, `keep`) и `offset` (`distance`) — в §4.6.

## Транзакции и блокировки

- **`revision`** — счётчик ревизий документа в сессии: растёт на каждой мутации
  (`add_feature`, `update_feature`, `delete_feature`, `reorder_feature`,
  `freeze_feature`, `set_parameters`, `save_part`, `apply_edits`) и возвращается в
  ответе. `open_part`/`reload` тоже увеличивают его.
- **`expected_revision`** (синоним `if_revision`) — необязательное поле у всех
  мутирующих инструментов. Если ревизия не совпадает с текущей, инструмент
  возвращает `E_CONFLICT` с текстом «файл изменён другим процессом — перечитайте»
  и ничего не меняет. Сначала получите актуальную ревизию (`info` или ответ
  предыдущей операции), затем передайте её.
- **`apply_edits`** — пакетная атомарная правка:
  `{"part_id": "p1", "expected_revision": 3, "idempotency_key": "tx-1",
  "edits": [{"op": "add_feature", "feature": {...}},
  {"op": "update_feature", "index": 0, "patch": {...}}]}`.
  Правки применяются по порядку; при ошибке любой из них модель откатывается к
  исходной (файл не пишется), возвращается ошибка с путём `/edits/<i>/...`.
  Успешный пакет поднимает ревизию ровно на 1 и возвращает
  `{"revision": N, "applied": k, "results": [...]}`.
- **`idempotency_key`** — необязательный ключ у `apply_edits` и `add_feature`.
  Повторный вызов с тем же ключом в этой сессии возвращает сохранённый ответ
  (тот же `revision` и `results`) без повторного применения правок; ключи
  хранятся в памяти сервера до перезапуска.
- **Общий lock с CLI:** `save_part` перед записью берёт тот же
  `part.json.lock` (`O_EXCL`, внутри PID), что и `qc feature`/`qc rollback`.
  Если lock держит живой процесс — `E_CONFLICT` с PID владельца; осиротевший
  lock от мёртвого PID (или пустой старше 60 с) удаляется автоматически, как в
  CLI/`qc doctor`. Под lock MCP также сверяет хеш файла с последним
  открытым/сохранённым состоянием: если файл изменил другой процесс (CLI,
  другой агент), `save_part` вернёт `E_CONFLICT` и не перезапишет правку —
  перечитайте файл через `open_part` с `reload:true`.

## Пример сессии

```text
→ new_part {"name":"bracket","path":"work/bracket.json"}          ← p1
→ add_feature {"part_id":"p1","feature":{"type":"box","name":"plate",
               "size":[80,40,6],"at":[0,0,3]}}                     ← 19200 мм³
→ add_feature {"part_id":"p1","feature":{"type":"cylinder","radius":3,
               "height":10,"at":[-25,0,-2],"mode":"cut"}}          ← 19030.35 мм³
→ add_feature {"part_id":"p1","feature":{"type":"cylinder","radius":3,
               "height":10,"at":[25,0,-2],"mode":"cut"}}           ← 18860.71 мм³
→ render_snapshot {"part_id":"p1","view":"iso"}                   ← PNG 800×600
→ export_step {"part_id":"p1","path":"out/bracket.step"}          ← 15 КБ
```

Ошибка одной фичи не убивает модель: `add_feature` с `check:true` откатывает изменение,
`evaluate` показывает, на какой фиче сломалось, и агент правит параметры.

## Безопасность

- Песочница `--root`: только относительные пути, запрет `..`, абсолютных путей и симлинков наружу.
- Лимиты размера файлов, числа фич и документов (`--max-docs`, по умолчанию 16).
- stdout — только протокол; всё остальное в stderr.

### Размещения сборки: `assembly_edit`

`document` — готовый JSON-объект сборки, не имя файла. Необязательный массив
`edits` содержит до 64 операций `insert`, `set_pose`, `undo`, `redo`. Результат
содержит обновлённый документ, ID и мировые трансформации размещений; сервер не
читает STEP/файлы и не строит геометрию. История только в рамках вызова, ошибка
отклоняет весь пакет. См. [формат и полный пример](DOCUMENT.md#assembly-authoring).
