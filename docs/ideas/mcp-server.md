# MCP-сервер qubite-cad

Статус: идея/план, не реализовано. `qc-mcp` даёт ИИ-агенту (Hermes и любому MCP-клиенту)
нативно строить и править модели теми же средствами, что и `qc`: `Part`/`part.json`, ядро
`cadrum`/OCCT, `boolean`, `fillet`, `io`, offscreen `viewport`. Источник правды — `part.json`,
сервер — сессионная оболочка над `qubite_cad`: агент добавляет фичу, сразу видит объём,
габариты или ошибку с номером фичи, при необходимости смотрит PNG и правит параметры.

## 1. Архитектура

### 1.1 Где живёт

Отдельный бинарь `qc-mcp` в том же крейте: типы `Part`, `Feature`, `CadError` не дублируются,
семантика совпадает с CLI. Feature `mcp` включает `viewport` (для `render_snapshot`).

```toml
[features]
mcp = ["viewport"]
mcp-http = ["mcp"]          # опциональный HTTP, без tokio/hyper

[[bin]]
name = "qc-mcp"
path = "src/bin/qc-mcp.rs"
required-features = ["mcp"]
```

Новых тяжёлых зависимостей нет: `serde`, `serde_json`, `clap`, `thiserror` уже есть, PNG даёт
`viewport`, base64/SHA-256 при необходимости пишутся локально (~50 строк). HTTP — `std::net`
и один поток, не async-рантайм. `cadrum`/OCCT линкуется статически, как у `qc`.

```
src/bin/qc-mcp.rs / src/mcp/mod.rs    запуск, feature-gate, run()
src/mcp/protocol.rs / server.rs      JSON-RPC 2.0, lifecycle, цикл stdio, catch_unwind
src/mcp/tools.rs / model.rs          tools и схемы, PartDoc, revision, кэш, rollback
src/mcp/sandbox.rs / resources.rs    пути, лимиты, запись; qubite://-ресурсы
src/mcp/prompts.rs / render.rs       сценарии; Camera + MeshData → PNG
src/mcp/http.rs                      feature mcp-http: POST /mcp на 127.0.0.1
```

### 1.2 Потоки и состояние

- Один worker-поток владеет всеми `PartDoc`/`Solid` (объекты OCCT не обязаны быть `Send`), поэтому запросы сериализуются; HTTP-потоки шлют запрос через `mpsc`, stdio вызывает worker напрямую.
- `PartDoc`: `id` (`p1`, `p2`, …), `path: Option<PathBuf>`, `Part`, `rollback: Option<usize>` (сколько фич активно), `revision`, `dirty`, `last_report`, `cached: Option<Solid>`.
- Мутация увеличивает `revision` и сбрасывает кэш; `evaluate` ленивый, строит тело по активному префиксу, повтор без изменений — `cached:true`.
- `part.json` — единственный персистентный формат; rollback и скетчи живут в сессии, `save_part` пишет полную историю. Открыто ≤16 документов (LRU), грязный не вытесняется — `E_STATE`.

### 1.3 Транспорты

- **stdio (основной):** JSON-RPC 2.0, одно сообщение на строку UTF-8; stdout — только протокол, логи — stderr; сообщения >8 МиБ отклоняются.
- **HTTP (опция, P2):** Streamable HTTP `POST /mcp` с ответом `application/json`; GET/SSE — 405; только `127.0.0.1:8787`; `Mcp-Session-Id` опционален.
- При `QC_MCP_TOKEN` нужен заголовок `Authorization` со схемой `Bearer` и токеном; TLS сервер не терминирует — только reverse proxy.
- Версии: `2025-06-18` (основная) и `2025-03-26` (fallback); capabilities — `tools` (static), `resources` (listChanged), `prompts`; `sampling`/`roots`/`elicitation` не используются.

### 1.4 Запуск

```bash
qc-mcp [--root DIR] [--http 127.0.0.1:8787] [--max-docs 16] [--log-level info]
qc-mcp --root ~/qubite-workspace --dump-tools   # диагностика: список tools и выход
```

`--root` — sandbox-каталог; создаётся при старте с правами 0755, если его нет. Без `--root`
сервер не стартует (нельзя случайно открыть весь `$HOME`). `--dump-tools` печатает имена,
версии и схемы, не поднимая транспорт — удобно для smoke-теста.

## 2. Протокол, результаты и ошибки

- `tools/list` отдаёт только реализованные tools (в MVP — подмножество; каталог ниже — целевой).
  У каждого: `name`, `title`, `description`, `inputSchema`, `outputSchema`, `annotations`
  (`readOnlyHint`, `destructiveHint`, `idempotentHint`).
- Успешный `tools/call`: `{"content":[{"type":"text","text":"…"}],"structuredContent":{…},
  "isError":false}`. Для `render_snapshot` в `content` добавляется
  `{"type":"image","data":"<base64>","mimeType":"image/png"}`.
- Доменные ошибки — не JSON-RPC error, а `isError:true` с `structuredContent`:

```json
{"error":{"code":"E_KERNEL","message":"chamfer 5 мм не вмещается в тело",
 "path":"/feature/distance","feature_index":4,
 "hint":"уменьшите distance до 2–2.5 мм","retryable":true}}
```

- Коды: `E_ARG` (поле/тип), `E_SCHEMA` (JSON/модель/ключ), `E_NOT_FOUND`, `E_PATH` (путь вне
  root, симлинк, абсолютный), `E_LIMIT`, `E_IO`, `E_MODEL` (`InvalidParameter`/`Json`),
  `E_KERNEL` (`BooleanFailed`/`StepValidation`), `E_SKETCH`, `E_RENDER`, `E_CONFLICT` (грязный
  `reload`), `E_STATE`, `E_INTERNAL`. Поле `kind` повторяет категории CLI (`model`, `kernel`,
  `io`, `other`) плюс `path`, `limit`. JSON-RPC-ошибки (`-32601`, `-32602`, `-32603`) — только
  для битого конверта/неизвестного метода/паники; паника ловится `catch_unwind` → `E_INTERNAL`.
- Мутации атомарны при `check:true`: тело строится до применения, ошибка откатывает изменение и
  не увеличивает `revision`. `check:false` разрешает временно некорректную модель для серии
  правок; ошибку покажет `evaluate`.

## 3. Tools

### 3.1 Общие схемы

Индексы фич — 0-based. Длины — мм. Пути — относительные от `--root` (кроме возвращённых сервером).

```text
Feature = {"type":"box","size":[x,y,z],"at":[x,y,z]?,"mode":"add|cut|intersect"?,"name":str?}
        | {"type":"cylinder","radius":r,"height":h,"at":[...]?,"mode":...?,"segments":64?}
        | {"type":"sphere","radius":r,"at":[...]?,"mode":...?,"segments":64?}
        | {"type":"cone","radius":r,"height":h,"at":[...]?,"mode":...?,"segments":64?}
        | {"type":"extrude","profile":Profile,"height":h,"at":[...]?,"mode":...?}
        | {"type":"sketch_extrude","sketch":SketchSpec,"height":h,"at":[...]?,"mode":...?}
        | {"type":"revolve","profile":Polygon,"angle_deg":a,"at":[...]?,"mode":...?}
        | {"type":"fillet_all","radius":r} | {"type":"chamfer_all","distance":d}
Profile = {"type":"circle","radius":r} | {"type":"polygon","points":[[x,y],...]}
        | {"type":"plate","outer":[[x,y],...],"holes":[{"radius":r,"center":[x,y]},...]?}
SketchSpec = {"points":[[x,y],...],"lines":[[p0,p1],...],"constraints":[
  {"type":"coincident","a":i,"b":j} | {"type":"horizontal","line":i}
  | {"type":"vertical","line":i} | {"type":"distance","a":i,"b":j,"d":v}
  | {"type":"fixed_point","p":i}]}
Geometry = {"volume_mm3":v,"surface_area_mm2":a,"bbox":{"min":[x,y,z],"max":[x,y,z]},
            "size_mm":[dx,dy,dz],"faces":n,"edges":n}
```

`at`: box — центр, cylinder/cone/extrude — центр основания (ось `+Z`), sphere — центр.
`fillet_all`/`chamfer_all` не имеют `mode` и не могут быть первой фичей. `SketchExtrude`/`Revolve`
уже есть в модели; sketch-инструменты дают к ним вход.

### 3.2 Каталог
- **`new_part`** — начать новую пустую деталь в памяти; файл ещё не создаётся.
  Вход: `{"name":str="untitled","path":str?}`. Результат: `{part_id,name,path,feature_count:0,revision:0}`. Пример: `new_part {"name":"bracket_80x40x6","path":"work/bracket.json"}`.
- **`open_part`** — открыть существующий `part.json` из sandbox и получить `part_id`.
  Вход: `{"path":str,"reload":bool=false}`. Результат: `{part_id,path,name,units,feature_count,active_through,dirty,revision}`. Пример: `open_part {"path":"examples/parts/flange.json"}`. Тот же путь → тот же `part_id`; грязный документ с `reload:true` — `E_CONFLICT`, пока не сохранён.
- **`save_part`** — атомарно записать текущую модель (полную историю) в `part.json`.
  Вход: `{"part_id":str,"path":str?,"overwrite":bool=false}`. Результат: `{path,bytes,revision,dirty:false,full_model_valid,inactive_features}`. Пример: `save_part {"part_id":"p1"}`. Свой прежний путь перезаписывается без `overwrite`; чужой существующий файл — только с `overwrite:true`.
- **`add_feature`** — добавить фичу и сразу проверить, что тело строится.
  Вход: `{"part_id":str,"feature":Feature,"index":int?,"check":bool=true,"sketch_id":str?}`. Результат: `{index,feature_count,active_through,revision,evaluation:{ok,geometry?}|ошибка}`. Пример: `add_feature {"part_id":"p1","feature":{"type":"box","name":"plate","size":[80,40,6],"at":[0,0,3]}}`. `sketch_id` подставляет `SketchSpec` в `sketch_extrude` и избавляет агента от копирования точек.
- **`update_feature`** — точечно изменить параметры существующей фичи (merge patch).
  Вход: `{"part_id":str,"index":int,"patch":object,"check":bool=true,"sketch_id":str?}`. Результат: `{index,feature,evaluation,revision}`. `type` менять нельзя (delete + add). Пример: `update_feature {"part_id":"p1","index":4,"patch":{"distance":2}}`.
- **`delete_feature`** — удалить фичу; при `check:true` первая фича не должна стать cut/fillet.
  Вход: `{"part_id":str,"index":int,"check":bool=true}`. Результат: `{removed:Feature,feature_count,active_through,evaluation}`. Пример: `delete_feature {"part_id":"p1","index":2}`. Ошибка — фича остаётся на месте.
- **`reorder_feature`** — переставить фичи; порядок применения и есть параметрика.
  Вход: `{"part_id":str,"from":int,"to":int,"check":bool=true}`. Результат: `{order:[type…],active_through,evaluation}`. Пример: `reorder_feature {"part_id":"p1","from":4,"to":2}`. Перестановка проверяется на «первая фича — add, не fillet/chamfer»; при ошибке массив не меняется.
- **`freeze_feature`** — rollback-бар: временно считать активными только первые N фич.
  Вход: `{"part_id":str,"through":int|null,"evaluate":bool=true}`. `through:null` — снять rollback. Результат: `{active_through,active_features:[...],inactive_features,evaluation|null}`. Пример: `freeze_feature {"part_id":"p1","through":3}`. Файл и история не меняются; экспорт и рендер по умолчанию используют активный префикс, `through` в них может переопределить.
- **`list_features`** — компактный список истории для планирования правок.
  Вход: `{"part_id":str}`. Результат: `{part_id,active_through,features:[{index,type,name,mode,active,summary}]}`. Пример: `list_features {"part_id":"p1"}`. `summary` — одна строка с ключевыми размерами.
- **`get_feature`** — полный JSON одной фичи, чтобы патчить точно, а не по памяти.
  Вход: `{"part_id":str,"index":int}`. Результат: `{index,active,feature:Feature}`. Пример: `get_feature {"part_id":"p1","index":4}`.
- **`evaluate`** — построить тело и вернуть геометрию; главный инструмент проверки.
  Вход: `{"part_id":str,"through":int?}`. Результат: `{ok:true,part_id,revision,active_features,geometry:Geometry,cached:bool}`; при ошибке — structured error с `feature_index`/`invalid_feature`. Пример: `evaluate {"part_id":"p1"}`. `through` не меняет rollback, только этот вызов.
- **`info`** — метаданные и последний известный статус без обязательного пересчёта.
  Вход: `{"part_id":str}`. Результат: `{name,path,units,schema_version,feature_count,active_through,dirty,revision,evaluated,geometry?,last_error?}`. Пример: `info {"part_id":"p1"}`.
- **`validate`** — строгая проверка схемы и (опционально) геометрии, с списком проблем.
  Вход: `{"part_id":str,"geometry":bool=true,"strict":bool=false}`. Результат: `{ok,verdict:"ok"|"warning"|"fail",problems:[{code,severity,path,message,hint?}],checked:{schema,geometry}}`. Пример: `validate {"part_id":"p1","strict":true}`.
- **`export_step`** — записать STEP активного префикса (обратная проверка `io::export_step`).
  Вход: `{"part_id":str,"path":str,"through":int?,"overwrite":bool=false}`. Результат: `{format:"step",path,bytes,geometry}`. Пример: `export_step {"part_id":"p1","path":"out/bracket.step"}`.
- **`export_stl`** — бинарный STL с допуском триангуляции; для печати/просмотра.
  Вход: `{"part_id":str,"path":str,"tolerance_mm":0.05,"binary":true,"through":int?,"overwrite":false}`. Результат: `{format:"stl",path,bytes,triangles,tolerance_mm,geometry}`. Пример: `export_stl {"part_id":"p1","path":"out/bracket.stl","tolerance_mm":0.02}`.
- **`export_3mf`** — 3MF для слайсеров; P2, пока `io.rs` умеет только STEP/STL.
  Вход: `{"part_id":str,"path":str,"tolerance_mm":0.05,"units":"millimeter","through":int?}`. Результат: `{format:"3mf",path,bytes,objects:1,triangles,geometry}`. Пример: `export_3mf {"part_id":"p1","path":"out/bracket.3mf"}`.
- **`render_snapshot`** — PNG-превью с камеры; агент «видит» форму, а не только числа.
  Вход: `{"part_id":str,"view":"iso"|"front"|"top"|"right"|{"azimuth_deg":f,"elevation_deg":f}, "width":800,"height":600,"fit":true,"through":int?}`. Результат: `{mime:"image/png",path,width,height,bytes,camera:{eye,target,up},part_id}` + `content[type=image]` с base64. Пример: `render_snapshot {"part_id":"p1","view":"iso","width":900,"height":700}`. Лимит — 1600×1600 и 2 Мпикс; PNG кэшируется в `<root>/.qc-mcp/previews/`.
- **`measure`** — размеры и масса без экспорта; удобно для проверки задания.
  Вход: `{"part_id":str,"density_g_cm3":float?,"between":[[x,y,z],[x,y,z]]?,"through":int?}`. Результат: `{geometry,mass_g?,density_g_cm3?,distance_mm?}`. Пример: `measure {"part_id":"p1","density_g_cm3":7.85}`. `between` — расстояние между двумя точками.
- **`sketch_new`** — создать 2D-скетч для будущего `sketch_extrude`.
  Вход: `{"part_id":str,"name":str?,"from_feature":int?}`. Результат: `{sketch_id,part_id,point_count,line_count,circle_count,attached_feature?}`. Пример: `sketch_new {"part_id":"p1","name":"profile"}`. `from_feature` открывает скетч, уже встроенный в `sketch_extrude`, для правки.
- **`sketch_add_line`** — добавить отрезок; концы автоматически переиспользуют близкие точки.
  Вход: `{"sketch_id":str,"from":[x,y],"to":[x,y],"snap_tol_mm":0.001}`. Результат: `{line,p0,p1,point_count,closed_loop}`. Пример: `sketch_add_line {"sketch_id":"s1","from":[0,0],"to":[80,0]}`.
- **`sketch_add_circle`** — аналитическая окружность (центр + радиус), не полигональная аппроксимация.
  Вход: `{"sketch_id":str,"center":[x,y],"radius":r}`. Результат: `{circle,center_point,radius,circle_count}`. Пример: `sketch_add_circle {"sketch_id":"s1","center":[25,0],"radius":3}`. Зависит от поддержки окружностей в `sketch.rs` (сейчас там только точки/линии; см. T-011).
- **`sketch_add_constraint`** — добавить ограничение; решатель сам двигает точки.
  Вход: `{"sketch_id":str,"constraint":{"type":"coincident|horizontal|vertical|distance|fixed_point|radius|equal_radius",...}}`. Результат: `{constraint_index,constraint_count}`. Пример: `sketch_add_constraint {"sketch_id":"s1","constraint":{"type":"distance","a":0,"b":1,"d":80}}`.
- **`sketch_solve`** — решить систему и сказать, готов ли замкнутый профиль.
  Вход: `{"sketch_id":str,"apply":bool=false}`. Результат: `{ok,converged,iterations,residual,dof,points,lines,circles,constraints,closed_loops,profile_ready,applied_feature?}`. Пример: `sketch_solve {"sketch_id":"s1","apply":true}`. При `apply` обновляет привязанную `sketch_extrude` атомарно; `E_SKETCH` содержит `dof` и остаток, по ним агент добавляет `fixed_point`/`distance`.
- **`import_step`** — загрузить готовый STEP как базу и наращивать её фичами; P2.
  Вход: `{"path":str,"name":str?,"merge":"reject"|"union"="reject"}`. Результат: `{part_id,name,base_step,solids,geometry}`. Пример: `import_step {"path":"in/motor.step","merge":"union"}`. База хранится отдельно от `features`; в `part.json` пишется `"base":{"type":"step","path":"in/motor.step"}` и `schema_version:2` (v1-файлы читаются без изменений).
- **`list_examples`** — встроенные примеры как стартовые точки и эталоны объёма.
  Вход: `{"tag":str?}`. Результат: `{examples:[{name,title,description,feature_count,tags}]}`. Пример: `list_examples {"tag":"flange"}`.
- **`get_example`** — получить JSON примера; опционально сразу открыть его как деталь.
  Вход: `{"name":str,"open":bool=false}`. Результат: `{name,part:Part,part_id?}`. Пример: `get_example {"name":"bracket","open":true}`. Примеры вкомпилированы через `include_str!`, поэтому работают при любом `--root`.

## 4. Resources и Prompts

### 4.1 Resources

| URI | MIME | Что отдаёт |
|---|---|---|
| `qubite://parts` | `application/json` | Открытые документы: id, имя, путь, dirty, revision |
| `qubite://parts/{id}/model` | `application/json` | Текущий `part.json` (полная история, pretty) |
| `qubite://parts/{id}/history` | `application/json` | Индексы, типы, active/rollback, revision, dirty |
| `qubite://parts/{id}/report` | `application/json` | Последний `evaluate`/`validate`: geometry, problems |
| `qubite://parts/{id}/preview.png` | `image/png` | Последний `render_snapshot` (blob/base64) |
| `qubite://parts/{id}/sketches/{sid}` | `application/json` | Точки, линии, окружности, ограничения, dof |
| `qubite://examples` | `application/json` | Каталог встроенных примеров |
| `qubite://examples/{name}` | `application/json` | `part.json` примера |
| `qubite://workspace/tree?depth=2` | `application/json` | Имена/размеры файлов внутри root, без содержимого |

Ресурсные шаблоны объявляются в `resources/templates/list`; `resources/read` проверяет
`part_id`/`sketch_id` и лимит размера. `preview.png` доступен только после рендера; иначе
`E_NOT_FOUND` с подсказкой вызвать `render_snapshot`. Подписки (`subscribe`) не поддерживаются —
агент читает ресурс после мутации сам.

### 4.2 Prompts

- **`build_flange`** — «построй фланец с 4 отверстиями». Аргументы:
  `outer_diameter=80`, `thickness=10`, `bore_diameter=20`, `bolt_count=4`,
  `bolt_circle_diameter=60`, `bolt_diameter=6`, `chamfer=1`.
  Текст: «Создай `new_part`, затем цилиндр-основу, вырежи центральное отверстие и N отверстий
  на PCD. Координаты считай по формуле `x=PCD/2·cos(360°·i/N)`, `y=PCD/2·sin(...)`, режь
  цилиндром выше толщины на 2 мм. После каждой пары отверстий вызови `evaluate`; в конце —
  `validate`, `render_snapshot` iso и `measure`. Проверь внешний диаметр и что число отверстий
  равно N».
- **`build_bracket_plate`** — «плита L×W×T с двумя отверстиями ØD и фаской C»; аргументы
  `length,width,thickness,hole_diameter,hole_spacing,chamfer`; задаёт позиции отверстий,
  ожидаемый объём и порядок `box → cut → chamfer_all`.
- **`fix_model`** — аргумент `part_id`; «прочитай `report`, объясни ошибку, исправь минимальным
  `update_feature`, не пересоздавай деталь; после правки снова `evaluate` и `validate`».
- **`sketch_closed_profile`** — «построй прямоугольник 60×40 со скруглением R5 через скетч»;
  задаёт последовательность `sketch_new → add_line ×4 → add_circle? → add_constraint →
  sketch_solve(apply) → evaluate`.

Prompt возвращает `messages` с текстом и, при необходимости, ссылками на ресурсы; он не
выполняет tools сам — это делает агент.

## 5. Сценарий работы агента

Задача: «построй кронштейн 80×40×6 с двумя отверстиями Ø6 и фасками 2 мм».
Ниже — реальная последовательность вызовов (аргументы, не полный JSON-RPC).

1. `new_part {"name":"bracket_80x40x6","path":"work/bracket.json"}` → `p1`, 0 фич.
2. `add_feature {"part_id":"p1","feature":{"type":"box","name":"plate","size":[80,40,6],"at":[0,0,3]}}`
   → `ok`, объём `19200 мм³`, габарит `80×40×6`, `z=0..6`. Если объём другой — агент видит
   расхождение сразу, до отверстий.
3. Два `add_feature` с `cylinder`, `mode:"cut"`, `radius:3`, `height:10` и `at:[-25,0,-2]` / `[25,0,-2]`:
   объёмы `19030.35` и `18860.71 мм³` (запас по `z` даёт сквозные отверстия).
4. `render_snapshot {"part_id":"p1","view":"iso"}` → PNG; агент проверяет, что оба отверстия
   на месте и деталь не перевёрнута.
5. Первая попытка фаски: `add_feature {"part_id":"p1","feature":{"type":"chamfer_all","distance":5}}`.
   Ответ — `isError:true`:

   ```json
   {"error":{"code":"E_KERNEL","message":"chamfer: фаска не вмещается в тело",
    "feature_index":4,"path":"/feature/distance","hint":"для плиты 6 мм distance ≤ 2.5",
    "retryable":true}}
   ```

   При `check:true` фича не добавилась, `revision` не вырос: агент повторяет `add_feature` с
   `distance:2`. Если он работал с `check:false`, фича уже на индексе 4 — её правит `update_feature`.
   Главное: ошибка содержит индекс и подсказку, а не просто текст.
6. `evaluate {"part_id":"p1"}` → `{ok:true, geometry:{volume_mm3:…, bbox:…, faces:…, edges:…},
   cached:false}`. Агент сверяет габарит: он не должен измениться из-за фаски.
7. `validate {"part_id":"p1","strict":true}` → `verdict:"ok"`, `problems:[]`. Если бы остались
   неизвестные ключи или пустой профиль — здесь были бы `W_*`/`E_*` с путями.
8. `measure {"part_id":"p1","density_g_cm3":7.85}` → масса; `render_snapshot` top/front для
   контроля осей.
9. `save_part {"part_id":"p1"}` → файл `work/bracket.json`; `export_step {"path":"out/bracket.step"}`;
    при необходимости `export_stl` и `export_3mf`.

Типичные ошибки и реакция агента:

| Ответ | Что делает агент |
|---|---|
| `E_ARG`/`E_SCHEMA` с `path:"/feature/size/2"` | `get_feature`, исправляет поле, повторяет `update_feature` |
| `E_KERNEL` с `feature_index` | уменьшает/сдвигает фичу; при сомнении `freeze_feature` до неё и `evaluate` префикса |
| `E_SKETCH` с `dof>0` | добавляет `fixed_point`/`distance`, снова `sketch_solve` |
| `E_RENDER` (нет адаптера) | продолжает без картинки, использует `measure`/`evaluate`; сообщает причину |
| `E_PATH` | заменяет абсолютный путь на относительный внутри root |

Если агент делает серию правок и не хочет платить за пересчёт после каждой, он ставит
`check:false` у `add_feature`/`update_feature`, затем один `evaluate`. При ошибке в этом режиме
модель остаётся невалидной — `freeze_feature` помогает изолировать проблемный участок, а
`delete_feature`/`update_feature` — исправить.

## 6. Интеграция в Hermes

Сборка (сервер появляется только с feature `mcp`, потому что тянет `viewport`/wgpu):

```bash
cd /home/kirill/projects/qubite-cad
cargo build --release --features mcp
mkdir -p /home/kirill/qubite-workspace
```

Добавление (предпочтительно командой, чтобы не править YAML руками):

```bash
hermes mcp add qubite-cad -- \
  /home/kirill/projects/qubite-cad/target/release/qc-mcp \
  --root /home/kirill/qubite-workspace
```

Эквивалентный блок в `$HERMES_HOME/config.yaml` (у Кирилла — `~/.hermes-agent/config.yaml`),
без секретов:

```yaml
mcp_servers:
  qubite-cad:
    command: "/home/kirill/projects/qubite-cad/target/release/qc-mcp"
    args: ["--root", "/home/kirill/qubite-workspace"]
    timeout: 120          # булевы операции и рендер бывают секундами
    connect_timeout: 30
```

HTTP-вариант (P2): `url: "http://127.0.0.1:8787/mcp"` и заголовок `Authorization` со значением `Bearer ${QC_MCP_TOKEN}`; токен только в окружении Hermes, не в `config.yaml`.

Проверка:

```bash
hermes mcp list                 # qubite-cad в списке
hermes mcp test qubite-cad      # initialize + tools/list; видно имена и схемы
qc-mcp --root ~/qubite-workspace --dump-tools | jq '.tools[].name'
```

После перезапуска Hermes инструменты доступны как `mcp_qubite_cad_open_part`,
`mcp_qubite_cad_add_feature`, `mcp_qubite_cad_render_snapshot` и т.д. (префикс
`mcp_{server}_{tool}`, дефисы заменяются на `_`). Для первого запуска достаточно P0-набора:
`open_part`, `new_part`, `save_part`, `add_feature`, `list_features`, `get_feature`, `evaluate`,
`export_step`, `render_snapshot`. Если сервер не появился — смотреть stderr процесса и
`hermes mcp get qubite-cad --probe`; типичная причина — неверный `--root` или сборка без `mcp`.

## 7. Безопасность

- **Sandbox.** `--root` канонизируется при старте. Любой входной путь: только относительный,
  без `..`, `~`, NUL и абсолютных компонент; после соединения с root и `canonicalize` родителя
  проверяется `starts_with(root)`; симлинк, ведущий наружу, отклоняется (`E_PATH`). Для записи
  проверяется `symlink_metadata` цели: каталог/устройство/симлинк не перезаписываются.
- **Атомарность.** Запись — `.tmp` в том же каталоге + `rename`; при ошибке целевой файл не
  повреждается. Существующий файл перезаписывается только с `overwrite:true` (кроме своего).
- **Лимиты.** Файл модели ≤ 4 МиБ; фич ≤ 500; точек скетча ≤ 2000; линий ≤ 4000; имя ≤ 128
  символов; путь ≤ 512; координаты/размеры — конечные, `|x| ≤ 1e6 мм`; PNG ≤ 1600×1600 и
  2 Мпикс; экспорт ≤ 512 МиБ; запрос ≤ 8 МиБ; одновременно ≤ 16 документов, очередь ≤ 8.
  Превышение — `E_LIMIT` до выполнения операции, а не OOM.
- **Только локальные данные.** Сервер не ходит в сеть, не запускает shell, не читает файлы
  вне root. `import_step` читает только путь внутри root; примеры вкомпилированы.
- **HTTP.** Bind только `127.0.0.1`; при `QC_MCP_TOKEN` обязателен Bearer; проверяется
  `Origin` (только локальные/`null`); CORS не включён; GET/SSE отключены. Наружу — только
  через reverse proxy с TLS и аутентификацией, не силами `qc-mcp`.
- **Вывод.** В stdout — только JSON-RPC. В stderr — логи без содержимого `.env`, токенов и
  полных путей за пределами root. Аргументы tools не логируются целиком на уровне `info`.
- **Аннотации.** `delete_feature`, `save_part`, `export_*`, `import_step` помечаются
  `destructiveHint:true`; read-only tools — `readOnlyHint:true`. Hermes может показывать
  подтверждение на опасные вызовы; сервер не обходит approval-политику клиента.

## 8. Тачки

Оценки — в днях одного разработчика, включая тесты. Зависимости — по именам задач.

### T-001 · Каркас qc-mcp и stdio-протокол
> **Статус (v0.17.0):** ✅ v0.17.0 — qc-mcp, stdio JSON-RPC
**Приоритет:** P0 · **Оценка:** 2 дня · **Зависит от:** —
**Зачем:** без транспорта и lifecycle остальные tools некуда подключить.
**Что:** feature `mcp`, бинарь `qc-mcp`, `initialize`/`initialized`/`ping`/`tools/list`, JSON-RPC 2.0, stderr-логи, `--dump-tools`.
**Как:** `src/mcp/protocol.rs` + `server.rs`; читать stdin построчно, писать stdout одной строкой; без async; неизвестный метод — `-32601`; panic — `E_INTERNAL` и продолжение цикла.
**Критерий приёмки:** `cargo build --release --features mcp`; ручной initialize + tools/list даёт валидный JSON; `--dump-tools` перечисляет P0-tools; в stdout нет ничего, кроме протокола.
### T-002 · Сессия документов и sandbox
> **Статус (v0.17.0):** ✅ v0.17.0 — сессия документов, --root
**Приоритет:** P0 · **Оценка:** 2 дня · **Зависит от:** T-001
**Зачем:** агенту нужны стабильные `part_id` и безопасные пути, а не работа с файлами напрямую.
**Что:** `PartDoc`, `PartId`, revision/dirty, `new_part`, `open_part`, `save_part`, проверка путей, атомарная запись, лимиты.
**Как:** `model.rs` + `sandbox.rs`; канонизация root, отказ от `..`/симлинков/абсолютных путей, `.tmp` + rename; `open_part` идемпотентен по пути; грязный `reload` — `E_CONFLICT`.
**Критерий приёмки:** open/save round-trip сохраняет фичи и имя; попытка `../../etc/passwd`, абсолютного пути и симлинка наружу даёт `E_PATH`; после ошибки файл не создан/не изменён.
### T-003 · Схемы tools и structured errors
> **Статус (v0.17.0):** ✅ v0.17.0 — схемы tools, E_* ошибки
**Приоритет:** P0 · **Оценка:** 1.5 дня · **Зависит от:** T-001
**Зачем:** агент должен получать машинно-читаемую ошибку с полем/индексом, а не текст.
**Что:** реестр tools с `inputSchema`/`outputSchema`, общий `Feature`/`Profile`/`SketchSpec`, маппинг `CadError` → `E_*`, валидация чисел и лимитов.
**Как:** ручные serde-структуры + `serde_json::Value` для patch; единая функция `tool_error(code, message, path, feature_index, hint)`; атомарный `check` через построение до мутации.
**Критерий приёмки:** каждый tool в `tools/list` имеет схемы; `add_feature` с NaN/отрицательным радиусом даёт `E_ARG` с `path`; `isError:true` содержит `code`, `message`, `hint`; успешный ответ содержит `structuredContent`.
### T-004 · add/list/get/evaluate
> **Статус (v0.17.0):** ✅ v0.17.0 — add/list/get/evaluate
**Приоритет:** P0 · **Оценка:** 2 дня · **Зависит от:** T-002, T-003
**Зачем:** это минимальный цикл «добавил фичу — увидел геометрию».
**Что:** `add_feature` (append/insert, `check`), `list_features`, `get_feature`, `evaluate`, кэш `Solid` по revision.
**Как:** `Feature` десериализуется в `qubite_cad::part::Feature`; `check` строит `Part::evaluate` на копии; геометрия — `volume()`, `area()`, `bounding_box()`, `iter_face()`, `iter_edge()`; ошибка отдаёт индекс фичи.
**Критерий приёмки:** cube 20³ → `volume_mm3=8000`, bbox `[-10..10]`; `cut`-цилиндр уменьшает объём; невалидный `fillet_all` первым — `E_MODEL` с `feature_index:0`; повторный `evaluate` — `cached:true`.
### T-005 · export_step, info, measure
> **Статус (v0.17.0):** ✅ v0.17.0 — export_step, info, measure
**Приоритет:** P0 · **Оценка:** 1 день · **Зависит от:** T-004
**Зачем:** агенту нужен готовый артефакт и проверка размеров/массы.
**Что:** `export_step` с `through`, `info`, `measure` (volume, area, bbox, faces, edges, масса по density, расстояние между точками).
**Как:** переиспользовать `io::export_step` (он уже делает обратную проверку) и `Solid::area/volume/bounding_box`; масса = `volume_mm3 / 1000 * density`; путь проверять sandbox-ом.
**Критерий приёмки:** STEP-файл читается обратно `cadrum`; `bytes>0`; `info` показывает `dirty`/`active_through`; `measure` на кубе 20³ даёт 8000 мм³ и 2400 мм²; путь вне root — `E_PATH`.
### T-006 · render_snapshot
> **Статус (v0.17.0):** ✅ v0.17.0 — render_snapshot PNG
**Приоритет:** P0 · **Оценка:** 2 дня · **Зависит от:** T-004
**Зачем:** числа не показывают, что отверстие попало в деталь; картинка показывает.
**Что:** `render_snapshot` с видами iso/front/top/right, кастомной камерой, `fit`, лимитом размера, PNG в `.qc-mcp/previews/`, image-content в ответе.
**Как:** `MeshData::from_solid(&solid, tolerance)`, `Camera::fit` по bbox, `OffscreenRenderer::save_png`; если wgpu-адаптера нет — `E_RENDER` с hint про Vulkan/lavapipe; кэш не дольше одной revision.
**Критерий приёмки:** PNG открывается, размер соответствует запросу; bbox детали целиком в кадре при `fit`; ответ содержит и `image`, и `path`; повторный вызов после мутации показывает новую геометрию.
### T-007 · Hermes E2E, примеры и smoke-тесты
> **Статус (v0.17.0):** ✅ v0.17.0 — Hermes, tests/mcp.rs, пример
**Приоритет:** P0 · **Оценка:** 1 день · **Зависит от:** T-005, T-006
**Зачем:** проверить, что агент реально может пройти сценарий из раздела 5, а не только unit-тесты.
**Что:** `list_examples`/`get_example` (встроенные JSON), интеграционный тест-сценарий кронштейна, документация по `hermes mcp add`, проверка tool-листинга.
**Как:** examples через `include_str!`; E2E — subprocess `qc-mcp` с JSON-RPC-скриптом (new → add box → 2 cut → chamfer → evaluate → export → render); в Hermes — `hermes mcp test qubite-cad`.
**Критерий приёмки:** сценарий кронштейна проходит без ручных правок; `hermes mcp list`/`test` видят сервер; в новой сессии доступны `mcp_qubite_cad_*`; экспорт и PNG создаются внутри root.
### T-008 · update/delete/reorder + freeze
> **Статус (v0.17.0):** ✅ v0.17.0 — update/delete/reorder/freeze
**Приоритет:** P1 · **Оценка:** 2.5 дня · **Зависит от:** T-004
**Зачем:** без правок и rollback агент вынужден пересоздавать деталь целиком.
**Что:** `update_feature` (merge patch, `type` immutable), `delete_feature`, `reorder_feature`, `freeze_feature`, проверка «первая фича — add/не fillet».
**Как:** мутации над копией `Part`, `check` — построение активного префикса; rollback хранится в `PartDoc` и не пишется в файл; неактивные фичи правятся без geometry-check; при ошибке массив и `revision` не меняются.
**Критерий приёмки:** patch радиуса меняет объём; delete первой фичи отклоняется, если следующая — cut; reorder fillet в начало даёт `E_MODEL`; `freeze_feature through:2` исключает хвост из `evaluate`/`export`, `null` возвращает всё.
### T-009 · validate, полный measure и export_stl
> **Статус (v0.17.0):** ✅ v0.17.0 — validate, measure, export_stl
**Приоритет:** P1 · **Оценка:** 2 дня · **Зависит от:** T-005, T-008
**Зачем:** агенту нужна строгая проверка модели и STL для печати.
**Что:** `validate` с `verdict`/`problems` и путями, `export_stl` (tolerance, binary), расширенный `measure` (area/edges/между точками), `info` с последним отчётом.
**Как:** ручная проверка неизвестных ключей (strict), `io::export_stl`; проблемы копить с кодами `E_*/W_*`, не останавливаться на первой; `problems` отсортировать по пути.
**Критерий приёмки:** битый JSON — `verdict:"fail"` и путь; лишний ключ в strict — warning/error по флагу; STL открывается слайсером; объём меша в пределах 1% от `evaluate`; `validate` не пишет файлов.
### T-010 · Sketch: линии, ограничения, solve
> **Статус (v0.17.0):** ❌ не сделано — нет MCP-инструментов скетча
**Приоритет:** P1 · **Оценка:** 3 дня · **Зависит от:** T-004
**Зачем:** агенту нужны профили, которые не выразить примитивами.
**Что:** `sketch_new`, `sketch_add_line` с авто-переиспользованием точек, `sketch_add_constraint` (coincident/horizontal/vertical/distance/fixed_point), `sketch_solve`, `dof`/`residual`, `apply` в `sketch_extrude`.
**Как:** обёртка над `qubite_cad::sketch::Sketch`; хранить скетчи в `PartDoc`; `snap_tol` для замыкания контура; `solve` → `SolveReport`; при `apply` обновлять `SketchSpec` фичи и пересчитывать тело.
**Критерий приёмки:** прямоугольник 60×40 из 4 линий замыкается и даёт `dof=0`; `distance` меняет размер; несовместная система — `E_SKETCH` с `dof`; `apply` обновляет `sketch_extrude` и объём; без `apply` файл не меняется.
### T-011 · Sketch: окружности и связка со SketchExtrude
> **Статус (v0.17.0):** ❌ не сделано — окружностей/sketch в MCP нет
**Приоритет:** P1 · **Оценка:** 3 дня · **Зависит от:** T-010, текущая работа по `SketchExtrude`
**Зачем:** `sketch_add_circle` и отверстия в профиле — обязательный сценарий; сейчас в `sketch.rs` только точки и линии.
**Что:** аналитическая `Circle` в `Sketch` (центр + радиус), ограничения `radius`/`equal_radius`, замкнутые контуры с окружностями, `SketchExtrude` строит профиль с отверстиями.
**Как:** расширить `qubite_cad::sketch` и `SketchSpec` (обратная совместимость: поле `circles` с `#[serde(default)]`); при конвертации в `Profile` внешний контур + внутренние окружности; не аппроксимировать окружность полигоном.
**Критерий приёмки:** `sketch_add_circle` + 4 линии дают пластину с круглым отверстием; `dof=0`; `sketch_extrude` даёт точное цилиндрическое отверстие (проверка площади/объёма); старые `part.json` без `circles` читаются.
### T-012 · Resources, Prompts и каталог примеров
> **Статус (v0.17.0):** 🟡 частично — list_examples/get_example есть; resources/prompts нет
**Приоритет:** P1 · **Оценка:** 2 дня · **Зависит от:** T-007, T-009
**Зачем:** агенту нужно видеть историю/отчёт/превью как ресурсы и стартовать с готовых сценариев.
**Что:** все URI из раздела 4.1, `resources/templates/list`, `resources/read`, prompts `build_flange`/`build_bracket_plate`/`fix_model`/`sketch_closed_profile`, `list_examples`/`get_example` с `open`.
**Как:** `resources.rs`/`prompts.rs`; ресурсы собираются из `PartDoc` на чтение; PNG — blob; ограничить глубину `workspace/tree` и размер; prompt-тексты хранить константами с подстановкой аргументов.
**Критерий приёмки:** `resources/read` отдаёт валидный JSON/PNG; после `render_snapshot` превью доступно; `get_example open:true` создаёт `part_id`; prompt с аргументами возвращает сообщение с числами и планом; неизвестный URI — `E_NOT_FOUND`.
### T-013 · export_3mf
> **Статус (v0.17.0):** ✅ v0.17.0 — export_3mf (parts, place_on_bed)
**Приоритет:** P2 · **Оценка:** 2 дня · **Зависит от:** T-009
**Зачем:** 3MF — формат слайсеров; STEP/STL не всегда удобны.
**Что:** `export_3mf`: один объект, миллиметры, треугольная сетка из `MeshData`, запись `.3mf`.
**Как:** 3MF — OPC ZIP; писать минимальный ZIP методом STORE (без сжатия) вручную, чтобы не тянуть `zip`; XML: `[Content_Types].xml`, `_rels/.rels`, `3D/3dmodel.model`; вершины/треугольники из меша; `tolerance_mm` как у STL.
**Критерий приёмки:** файл открывается PrusaSlicer/Bambu Studio; количество треугольников совпадает с `export_stl` при том же допуске; габарит и объём меша в пределах 1% от `evaluate`; путь вне root — `E_PATH`.
### T-014 · import_step и базовая геометрия
> **Статус (v0.17.0):** ✅ v0.17.0 — import_step
**Приоритет:** P2 · **Оценка:** 4 дня · **Зависит от:** T-013, T-008
**Зачем:** агент должен уметь дорабатывать готовые STEP, а не только строить с нуля.
**Что:** `import_step`, `base` в `PartDoc` и `part.json` (`schema_version:2`), булевы фичи поверх базы, сохранение/повторное открытие, `merge:"reject"|"union"`.
**Как:** `cadrum::Solid::read_step` (поддерживает несколько тел); при `union` — объединить; расширить `Part` опциональным `base`, v1-файлы читать без изменений; `evaluate` начинает с базы, затем применяет `features`; CLI `qc` тоже должен читать v2.
**Критерий приёмки:** импорт одного тела даёт `part_id` и геометрию; cut-фича поверх базы уменьшает объём; save/reopen сохраняет ссылку на STEP; несколько тел без `union` — `E_ARG`; v1-примеры по-прежнему проходят тесты.
### T-015 · HTTP-транспорт
> **Статус (v0.17.0):** ❌ не сделано — только stdio, HTTP нет
**Приоритет:** P2 · **Оценка:** 2 дня · **Зависит от:** T-001
**Зачем:** удалённые MCP-клиенты и несколько агентов на одном сервере.
**Что:** feature `mcp-http`, `POST /mcp`, `Mcp-Session-Id`, Bearer-токен из `QC_MCP_TOKEN`, bind только loopback, GET → 405.
**Как:** `std::net::TcpListener`, ручной разбор HTTP/1.1 (метод, путь, заголовки, Content-Length), JSON-RPC в общий worker; без chunked/keep-alive и SSE; лимит тела 8 МиБ; один запрос за соединение.
**Критерий приёмки:** `initialize`/`tools/list` по HTTP работают; без токена при заданном токене — 401; GET — 405; запрос с чужим `Origin` — 403; stdio-режим не затронут.
### T-016 · Упрочнение, тесты и производительность
> **Статус (v0.17.0):** ✅ v0.17.0 — tests/mcp.rs, sandbox, лимиты
**Приоритет:** P2 · **Оценка:** 2 дня · **Зависит от:** T-008–T-015
**Зачем:** сервер держит состояние и FFI-ядро; падать от одного плохого JSON он не должен.
**Что:** property/fuzz-тесты JSON-RPC и парсера фич, тесты лимитов, проверка утечек `PartDoc`, замер времени evaluate/render, финальная документация.
**Как:** fuzz на `tools/call` (cargo-fuzz или ручной генератор), 1000 случайных фич; бенч на flange/bracket; ограничить кэш mesh; прогнать `clippy -D warnings`; обновить этот документ статусами.
**Критерий приёмки:** 10 000 случайных запросов не роняют процесс; лимиты срабатывают до OOM; evaluate куба < 100 мс, фланца из 11 фич — разумно для интерактива; память после закрытия 100 документов возвращается к базовой; все P0/P1-сценарии проходят в CI.
