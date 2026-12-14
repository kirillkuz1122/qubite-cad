# qc-mcp — MCP-сервер Qubite CAD

`qc-mcp` — это MCP-сервер (Model Context Protocol), через который ИИ-агент строит и правит модели
теми же средствами, что и человек в GUI: `part.json`, фичи, ядро OCCT, экспорт и PNG-превью.

Полный дизайн и дорожная карта — [docs/ideas/mcp-server.md](ideas/mcp-server.md).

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

## Инструменты (22)

| Инструмент | Что делает |
|---|---|
| `new_part` | новая деталь в памяти (`name`, `path`) |
| `open_part` | открыть `part.json` из песочницы |
| `save_part` | атомарно сохранить (v2, с `id`/`name`) |
| `import_step` | импортировать STEP из sandbox как готовое тело без истории (`path`, `name?`) |
| `add_feature` | добавить фичу + сразу проверить, что тело строится (откат при ошибке) |
| `update_feature` | изменить параметры фичи (merge patch, `type` менять нельзя), с проверкой и откатом |
| `delete_feature` | удалить фичу (нельзя последнюю) |
| `reorder_feature` | переставить фичу (`from` → `to`) с проверкой истории |
| `freeze_feature` | rollback-бар: считать активными первые N фич (`through: null` — снять) |
| `list_features` | компактный список истории |
| `get_feature` | полный JSON одной фичи |
| `evaluate` | построить тело → объём, габариты, грани, рёбра |
| `info` | метаданные и последний статус |
| `validate` | проверка схемы и геометрии |
| `export_step` | STEP (с обратным разбором) |
| `export_stl` | бинарный STL |
| `export_3mf` | 3MF для слайсеров (в т.ч. несколько копий: `parts`, `place_on_bed`) |
| `measure` | геометрия, масса по плотности, расстояние между точками |
| `render_snapshot` | PNG-превью (iso/front/top/right) — картинка возвращается в `content` как base64 |
| `list_examples` | встроенные примеры |
| `get_example` | JSON примера (опционально сразу открыть) |

Фичи (`type` в `add_feature`): `box`, `cylinder`, `sphere`, `cone`, `extrude`, `sketch_extrude`,
`revolve`, `loft`, `sweep`, `coil`, `scale`, `split`, `offset`, `step`, `hole`, `shell`, `fillet_all`,
`chamfer_all`, `fillet_edges`, `chamfer_edges`, `linear_pattern`, `mirror` (22 типа).
Новые `loft` (`sections: [{profile, at}]`, `ruled?`), `sweep` (`profile`, `path`, `frame?`) и `coil`
(`radius`, `wire_radius`, `pitch`, `turns`, `at?`, `axis?`, `handedness?`) описаны в `docs/USAGE.md` §4.5;
`scale` (`factor`, `center?`), `split` (`point`, `normal`, `keep`) и `offset` (`distance`) — в §4.6.
`revolve`, `loft`, `sweep`, `coil`, `thread`, `step`, `hole`, `shell`, `fillet_all`, `chamfer_all`,
`fillet_edges`, `chamfer_edges`, `linear_pattern`, `mirror` (20 типов).
Новые `loft` (`sections: [{profile, at}]`, `ruled?`), `sweep` (`profile`, `path`, `frame?`),
`coil` (`radius`, `wire_radius`, `pitch`, `turns`, `at?`, `axis?`, `handedness?`) и `thread`
(`kind: external|internal`, `standard` или `diameter`+`pitch`, `length`, `at?`, `axis?`,
`handedness?`, `clearance?`) описаны в `docs/USAGE.md` §4.5.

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
