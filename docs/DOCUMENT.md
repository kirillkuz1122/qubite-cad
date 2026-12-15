# Документ, детали и сборки

Модуль document добавляет слой проекта **над существующим Part**. Он не меняет формат детали и не требует переписывать OpenCASCADE: каждая деталь по-прежнему строится из своей параметрической истории.

Пример с полкой и двумя экземплярами одной опоры (синтетический, без внешних ресурсов):

    cargo run --example document_inspect -- examples/documents/wall-shelf.qcad.json

Пример печатает объём и положение каждого тела; две опоры имеют разные пути размещения, но один ID определения. Это проверяемый библиотечный сценарий, не новый пункт меню или команда установленного qc.

## Что сохраняется

- Верхний уровень: format = qubite-cad-document, schema_version = 1, имя, единица mm, корневое определение, глобальные параметры и счётчики ID. Неизвестный формат или версия отклоняются, а не угадываются.
- Определение (component) хранит либо вложенный part.json v2, либо упорядоченный список размещений. Несколько экземпляров могут ссылаться на него, в том числе через повторно используемые подсборки. Ссылки по ID, не по имени, позиции списка или указателю на объект ядра.
- Поза экземпляра задаёт локальное положение: translation_mm, затем ориентация в quaternion rotation_xyzw. Геометрически q и −q эквивалентны. Преобразование точки применяет вращение, затем перенос; мировой результат получается композицией от корня.
- ID определения и ID экземпляра принадлежат разным пространствам, ограниченным документом, и не переиспользуются при удалении. Путь экземпляра — список ID от корня; он отличает одинаковую дочернюю деталь в двух экземплярах одной подсборки. У корневой детали путь пуст.
- Именованный параметр проекта явно привязывается к существующему параметру детали. Локальные исходные значения и формулы сохраняются; вычисленная копия получает числовые подстановки. Транзакционный set_parameters_checked дополнительно пересчитывает размещённую геометрию и принимает таблицу только при успехе.
- Ни тесселяция, ни B-rep, ни кеш не записываются в документ. Сборка выполняет каждое использованное определение один раз на вызов и применяет позу к его экземплярам, не сливая тела и не меняя детали.

## Совместимость и безопасность записи

Document::from_file распознаёт отдельно сохранённый Part (v2, а также v1 через существующую миграцию Part) и оборачивает его в проект. Это чтение: файл пользователя остаётся без изменений. Document::save_new атомарно создаёт **новый** файл; существующий файл не заменяет. Готовая CAD-геометрия и STEP-ресурсы не открываются в момент разбора документа. Если старый STEP указан относительным путём, сохранение в другой каталог перепривязывает путь к тому же исходному ресурсу. Это **ссылка**, не переносимая упаковка; ссылочные файлы нужно передавать отдельно. Для доступа к недоверенному документу клиент по-прежнему должен ограничивать чтение внешних ресурсов при явной геометрической сборке.

Проверки отделены: ошибочные ID, ссылки, циклы, параметры, позы и чрезмерные графы отклоняются независимо от OCCT. Ошибка построения тела помечается ID определения, а повреждённый или отсутствующий STEP обнаруживается при сборке, не при открытии метаданных. Итоговый граф ограничен 1024 определениями и 16384 уникальными размещениями; при развёртке повторов действует отдельный лимит 16384 размещений и глубина 64.

## Контракт для дальнейшей интеграции

- Редактор сборки должен менять определения и размещения по ID. Выбор в дереве сцены хранит путь экземпляра, а редактирование общей детали сохраняет её ID и сообщает, что изменение затронет все её экземпляры.
- Действия пользователя со ссылками на геометрию не должны сохранять индекс грани OCCT (он не стабилен при перестроении). Для устойчивой ссылки потребуется отдельная реализованная система происхождения топологии: локальный ID фичи, класс сущности, семантическая роль и разрешение в текущей ревизии, с явной ошибкой неоднозначности. Текущий документ стабилизирует **определения, экземпляры и существующие ID фич**, но не отдельные грани, рёбра и вершины.
- Сопряжения и решатель ограничений сборки, контекстное проектирование деталей, изменение действующего файла с контролем его ревизии, переносимый архив ассетов и проектные UI/CLI/MCP-адаптеры не входят в этот слой. Их следует проверять поверх него отдельно и не объявлять реализованными.

## Assembly authoring

Use `qc --json assembly examples/documents/wall-shelf.qcad.json` to discover
component definition IDs, each assembly's local instances, the next instance ID,
and root-relative leaf occurrence paths/transforms. A placement is not a new
part definition. Editing an instance inside a reused subassembly changes the
definition-local placement and therefore all occurrences of that subassembly.

```sh
qc --json assembly examples/documents/wall-shelf.qcad.json --out edited.qcad.json --edits '[
  {"op":"insert","parent":1,"component":2,"name":"Extra shelf"},
  {"op":"insert","parent":1,"component":3,"name":"Extra support"},
  {"op":"set_pose","parent":1,"instance":5,
   "pose":{"translation_mm":[90,0,-18],"rotation_xyzw":[0,0,0,1]}},
  {"op":"undo"},
  {"op":"redo"}
]'
qc --json assembly edited.qcad.json
```

Local placement operations are `insert` (identity pose if omitted) and
`set_pose` (both parent definition and stable instance IDs required), plus
`undo`/`redo`. Up to 64 edits per transaction. An invalid edit cancels the
whole batch; errors include its zero-based index. Undoing an insertion does not
reuse its ID, even after saving/reopening, and redo restores the original ID.
A new edit clears redo. Undo history is **not** persisted. CLI invocations and
MCP calls each start a new session. Repository-local Rust clients can use
`AssemblySession` to preserve up to 64 changes across multiple transactions.
The CLI publishes only to a new file, never overwriting the input or another
file. Skip both `--edits` and `--out` for inspection alone.

For an agent, call MCP `assembly_edit` with `{"document": <parsed .qcad.json>,
"edits": [ ... ]}`. Omit `edits` for read-only inspection. The tool returns the
new `document` object, `assembly` inspection, and per-edit results with IDs.
Keep the document's original directory if persisting MCP JSON with relative
STEP references; for a different directory use the file-aware CLI, which
rebases references. MCP does not accept paths or touch the filesystem and may
reject snapshots/responses beyond its model size budget. Neither transport
builds geometry, computes collisions or solves joints; these are rigid
placement transforms only.

### Native placement workspace

Open an assembly-root `.qcad.json` in the desktop app (Open, drag-and-drop, or
`qc-gui examples/documents/wall-shelf.qcad.json`). The viewport shows the
complete set of built bodies, and rows identify leaf occurrences by their
stable instance paths. Select a row to outline that placement and edit X/Y/Z
in its parent frame. The existing quaternion is preserved. Use placement
Undo/Redo or the corresponding shortcuts, then **Save a new copy** to an
unused `.qcad.json` path. Reopen the copy to verify its placements; the
original file is never overwritten. Relative STEP references are rebased by
the document writer when saving into another directory. Open/reload/close
use the usual unsaved-changes guard.

This is a placement workspace: it does not author component definitions,
rotate instances, resolve joints/collisions, or offer part printing/export.
A failed body build or viewport-size limit leaves the previous complete scene
in place and shows an error. This native slice supports up to 64 leaf
placements and 500,000 combined preview vertices; larger documents can still
be inspected with the CLI.

Use **Вставить деталь…** to place another instance of an existing part definition
at the assembly root. Select the definition by name and component ID (even if
already used), optionally name the instance, and enter XYZ in millimeters.
Blank coordinates mean zero. The definition remains shared, but each occurrence
gets a separate stable ID and its own translation. An insertion is undoable,
redo restores the original ID, and the next Save New writes the new occurrence.
A failed geometry build leaves both the previous scene and placement history
untouched. This workflow does not import files, add new definitions, or insert
subassemblies.


### Native part-document exchange

A canonical `.qcad.json` project with exactly one root part and no document
parameter bindings opens in the regular desktop Part workspace. The document
wrapper, component and feature IDs, local parameter expressions, and exact
sketch frames remain in the file. The viewport requires a complete initial
build; invalid geometry does not replace the currently open model. Projects
with multiple definitions or document parameter bindings are not editable in
this Part workflow. Assembly-root projects still open in the Assembly workspace.

**Save** updates the open canonical file atomically and refuses if it has
changed on disk. **Save As** can create a fresh `.qcad.json` copy, retaining
the wrapper and resolving existing relative STEP links to the same assets.
It cannot overwrite another document or flatten the project to `part.json`.
This exchange workflow does not use legacy part autosave/recovery. Plain
`part.json` files continue to use their existing storage format.

Independently verify the saved geometry with `qc --json measure edited.qcad.json`.
This is a read-only check for the same singleton part-document scope.

### Start a native assembly

Choose **Файл → Новая сборка** to create an unsaved canonical assembly, then
**Встроить деталь…** to embed a regular standalone schema-v2 .json file up to
1 MiB. One undoable operation creates the reusable definition and its first
root occurrence at XYZ zero. Use the existing placement editor to move it.
The source is neither overwritten nor linked: reopening the saved assembly
does not require the original file. Linked STEP features (even disabled),
legacy JSON, other projects and metadata the writer cannot preserve are
refused before the model changes. **Сохранить новую копию…** publishes to a
new .qcad.json name; the common unsaved guard applies when leaving the assembly.
