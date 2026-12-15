# Экспорт и 3D-печать: от модели до принтера

Главный сценарий — «смоделировал → распечатал». Сейчас цепочка обрывается на STL:
нет 3MF, нет проверки перед печатью, нет картинки для превью, нет связи со слайсером.

Факты по коду (проверено, не догадки):

- `src/io.rs`: `export_step` (запись + обратный разбор `Solid::read_step`), `export_stl` (бинарный
  STL, `Tessellation { deflection_linear: tolerance, relative_linear: false }`).
- `cadrum 0.9.3` (`common/mesh.rs`): `Mesh::write_stl` (только бинарный), `Mesh::write_gltf_binary`
  (GLB: треугольники, рёбра, материалы), `Mesh::scene(SceneOption)` → `Scene2D::write_svg` /
  `write_png` (фича `png` по умолчанию), `Mesh::write_multiview_png` (2×2 ISO/TOP/FRONT/RIGHT,
  гномон и линейка). **3MF и OBJ в cadrum нет.**
- `Solid`: `write_step`/`read_step`, `write_brep`, `mesh`, `bounding_box`, `volume`, `iter_face`.
  Толщины стенки, нависаний и замкнутости в API нет.
- CLI `qc`: `build`, `export` (`-f step|stl`), `info`, `validate`, `demo`, глобальный `--json`;
  GUI — Export STEP/STL, вьюпорт `OffscreenRenderer` (`viewport`, wgpu), без адаптера не работает.
- `part.rs` пока принимает только `units: "mm"` (хотя USAGE обещает mm/cm/m/in).

---

## 1. Форматы

| Формат | Для чего | Кто читает | Статус |
|---|---|---|---|
| STEP | точный обмен с CAD, архив исходника | Fusion, FreeCAD, SolidWorks | есть |
| STL binary | печать, старые слайсеры | все слайсеры | есть |
| 3MF | **основной формат печати** | PrusaSlicer, OrcaSlicer, Cura, Bambu Studio | P0, пишем сами |
| STL ASCII | legacy-инструменты | часть CAD/ЧПУ | P1, `--ascii` |
| glTF/GLB | превью в браузере, просмотр агентом | браузеры, Three.js | P1, есть в cadrum |
| OBJ | Blender/DCC | Blender | P2, своего writer'а нет |

### 1.1 3MF — пишем сами

3MF — OPC-архив (zip) из трёх обязательных файлов; спецификация ядра маленькая, библиотека не
нужна (достаточно `zip` + ручной XML, как cadrum пишет GLB):

```
[Content_Types].xml
_rels/.rels
3D/3dmodel.model
```

```xml
<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xml:lang="en-US"
       xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
  <metadata name="Application">Qubite CAD</metadata>
  <resources>
    <object id="1" type="model" name="bracket">
      <mesh>
        <vertices><vertex x="-30" y="-20" z="0"/><!-- ... --></vertices>
        <triangles><triangle v1="0" v2="1" v3="2"/><!-- ... --></triangles>
      </mesh>
    </object>
  </resources>
  <build><item objectid="1"/></build>
</model>
```

Правила, которые важно не перепутать:

- **Единицы:** `unit="millimeter"`, координаты в мм. Если в схеме появятся `in`/`cm`/`m` —
  writer всё равно пересчитывает в мм.
- **Обход вершин:** треугольники против часовой стрелки, если смотреть снаружи (нормаль
  наружу). Вершины cadrum не общие между гранями B-rep — 3MF допускает дубликаты координат;
  главное — направление обхода. В тесте сверяем знаковый объём сетки (`Σ v0·(v1×v2)/6`) с
  `Solid::volume()`: расхождение < 1 %, знак > 0.
- **Несколько тел/копий:** каждое тело — свой `<object id="N">` (с 1), в `<build>` —
  `<item objectid="N" transform="…">`; `transform` — 12 чисел (4×3, «точка-строка»:
  `m00 m01 m02 m10 m11 m12 m20 m21 m22 m30 m31 m32`, последние три — перенос).
- **Имя:** `name` из `part.name` (в `--parts N` — `bracket`, `bracket_2`, …); слайсеры показывают
  его в списке объектов.
- **zip:** `[Content_Types].xml` первым; пути только с `/`; сжатие Deflate допустимо. Цвета в
  ядре 3MF отсутствуют (extension `materials`) — пока без цвета, это P2.

### 1.2 STL: ASCII и пресеты

Бинарный STL уже пишется `Mesh::write_stl`. Добавить:

- `--ascii` (формат `stl-ascii`): `solid <name>` / `facet normal … outer loop … endloop endfacet`.
- Имя детали в 80-байтный заголовок бинарного STL (обрезать до 80 байт, без `\0`); сейчас он нулевой.
- Пресеты `--preset draft|normal|fine` → `deflection_linear` 0.2 / 0.05 / 0.02 мм; точечный
  `--tolerance` (алиас `--stl-tolerance`). При `tolerance < 0.005` — предупреждение: число
  треугольников растёт как 1/√tolerance (на 0.001 легко получить миллионы и минуты).

### 1.3 glTF/GLB и OBJ

- **GLB:** `qc export part.json -f glb -o out/bracket.glb` — один вызов
  `Mesh::write_gltf_binary`; внутри уже нормали, материалы по цветам и рёбра (`mode: LINES`,
  `extras: {"cadrum":"edges"}`). Оговорка: glTF по спецификации Y-up, cadrum пишет Z-up как
  есть — в браузерном вьюере деталь ляжет на бок; `--y-up` (P2) поворачивает −90° вокруг X.
- **OBJ:** в cadrum нет; свой writer 60–80 строк (`v`, `vn`, `f v//vn`) — P2. Для «отдал агенту»
  хватает GLB и PNG.

---

## 2. Проверка перед печатью — `qc check-print`

Собирает деталь, тесселирует тем же допуском, что экспорт, и проверяет то, на чём печать
ломается. На диск ничего не пишет.

```
qc check-print part.json
  [--min-wall 0.8]        # мм, порог тонкой стенки
  [--overhang-deg 45]     # градусов от вертикали
  [--bed 250x210x210]     # стол XxYxZ, мм (или --printer mk3s|voron|bambu)
  [--max-triangles 2000000] [--tolerance 0.05] [--strict]
```

Проверки:

1. **Замкнутость/манифолд.** `Solid` — корректный B-rep, но проверяем именно сетку, которая
   уйдёт в принтер. Вершины cadrum не общие между гранями, поэтому сначала **сварка по
   координатам** (квантование 1e-5 мм), затем: каждое неориентированное ребро ровно у 2
   треугольников (`open_edges = 0`, `non_manifold_edges = 0`); обходы ребра в двух
   треугольниках противоположны, знаковый объём > 0 (`winding: "outward"`); нет вырожденных
   (`площадь < 1e-12 мм²`); объём сетки против `Solid::volume()` — `< 1 %`.
2. **Размеры и стол.** Габариты в мм и дюймах (`size_in`, 1 in = 25.4 мм); `fits_bed` против
   `--bed`; `on_bed` — `min_z ≥ -1e-6`; `below_bed_mm` — насколько деталь утоплена под стол.
3. **Толщина стенки** (P1). Готовой операции нет — по сетке: BVH, из центра треугольника луч
   вдоль `−нормаль` до следующего пересечения (пропуск попаданий < 0.05 мм и самого
   треугольника). По всем замерам — `min_wall_mm`, `p5_mm` (5-й процентиль, чтобы углы не
   давали ложный минимум), `thin_area_percent`. Это оценка, а не гарантия — так и пишем.
4. **Нависания** (P1). Нормаль треугольника `n` (нормализуем, считаем по вершинам): нависание,
   если `n.z < -cos(overhang_deg)` (45° → `n.z < -0.7071`), грань не лежит на столе
   (`z_max > min_z + 0.05`), площадь > 0.01 мм². Отчёт: `area_mm2`, `percent` от площади
   граней над столом. Нижняя грань на столе нависанием не считается.
5. **Ориентация** (P1). Перебираем 6 осевых ориентаций (`Rx(a)·Ry(b)`, `a,b ∈ {0,90,180,270}`):
   для каждой — процент нависаний и площадь касания стола; рекомендуем минимум нависаний.
   В JSON — `suggested_rotation: {"x_deg": …, "y_deg": …}`; `qc export --orient auto` применяет
   поворот к сетке и ставит на стол.
6. **Треугольники и допуск.** `triangles`, `vertices`, `welded_vertices`; превышение
   `--max-triangles` — предупреждение (слайсеры переварят, но готовка станет медленной).

Вердикт: `ok` / `warning` (печатать можно) / `fail` (манифолд, не влезает в стол, вырожденная
геометрия). Коды возврата: `0` — `ok`/`warning`, `5` — `fail` (новый код; дописать в
`docs/research/cli-and-part-format.md`), `2` — модель/JSON, `3` — ядро, `4` — I/O.

```json
{
  "command": "check-print",
  "name": "bracket",
  "verdict": "warning",
  "ok": true,
  "units": "mm",
  "checks": {
    "mesh": {
      "ok": true, "triangles": 4896, "vertices": 2311, "welded_vertices": 412,
      "edges": 7344, "open_edges": 0, "non_manifold_edges": 0,
      "degenerate_triangles": 0, "winding": "outward",
      "mesh_volume_mm3": 34067.12, "brep_volume_mm3": 34075.75, "volume_error_percent": 0.025
    },
    "size": {
      "min_mm": [-30.0, -20.0, 0.0], "max_mm": [30.0, 20.0, 57.0],
      "size_mm": [60.0, 40.0, 57.0], "size_in": [2.362, 1.575, 2.244],
      "bed_mm": [250, 210, 210], "fits_bed": true, "on_bed": true, "below_bed_mm": 0.0
    },
    "walls": {"ok": true, "threshold_mm": 0.8, "min_wall_mm": 2.0,
              "p5_mm": 7.8, "thin_area_percent": 0.0},
    "overhang": {"ok": true, "threshold_deg": 45.0, "area_mm2": 0.0, "percent": 0.0},
    "orientation": {"suggested_rotation": {"x_deg": 0, "y_deg": 0},
                    "overhang_percent_as_is": 0.0, "overhang_percent_best": 0.0}
  },
  "warnings": [],
  "errors": []
}
```

Человекочитаемый вывод:

```
bracket: OK (с замечаниями)
  сетка: 4896 треугольников, манифолд, объём сходится (0.03 %)
  габарит: 60 × 40 × 57 мм (2.36 × 1.58 × 2.24″), в стол 250×210×210 помещается
  стенки: минимум ~2.0 мм (порог 0.8) — ок;  нависания >45°: 0 % — ок
  предупреждение: min_z = -5.0, деталь под столом; используйте --place-on-bed при экспорте
```

Позже (P2) — `qc check-print model.stl|model.3mf` для чужих файлов: те же проверки по сетке, без B-rep.

---

## 3. Предпросмотр и снапшоты — `qc render`

Картинки «вот как выглядит» без окна и GPU: документация, агент, быстрая проверка после правки
фич. Опора — CPU-рендер cadrum (`Mesh::scene` → `Scene2D::write_png/svg`), он детерминирован и
работает в CI; `OffscreenRenderer` (wgpu) — опция при наличии адаптера.

```
qc render part.json -o out/bracket.png
  [--view iso|front|top|right|left|back|bottom]   # дефолт iso
  [--width 1200 --height 900] [--shading] [--no-hidden-edges]
  [--scale-bar 20 | --scale-bar auto]             # длина отрезка, мм; auto — 1/2/5×10^n
  [--dims]                                        # габаритные линии с подписями (SVG; PNG — P2)
  [--sheet]                                       # 2×2 ISO/TOP/FRONT/RIGHT + гномон + линейка, 1024 px
  [--tolerance 0.05] [--renderer cpu|gpu]
```

| view | view (куда смотрит камера) | up | Примечание |
|---|---|---|---|
| `iso` | (1, 1, 1) | Z | дефолт cadrum, Z-up CAD-вид |
| `front` | (0, −1, 0) | Z | вид на XZ |
| `back` | (0, 1, 0) | Z | обратная сторона |
| `right` | (1, 0, 0) | Z | вид на YZ |
| `left` | (−1, 0, 0) | Z | |
| `top` | (0, 0, 1) | +Y | `up = Z` **паникует** — параллелен view |
| `bottom` | (0, 0, −1) | +Y | |

- `--sheet` — вызов `Mesh::write_multiview_png` как есть: фиксированный «протокол для LLM»
  (2×2, общий масштаб, гномон, линейка {1,2,5}×10^n). Один файл — и агенту, и в отчёт.
- Один ракурс — `Mesh::scene(SceneOption { view, up, hidden_edges, shading })`, затем
  `Scene2D::write_png`/`write_svg`; по умолчанию скрытые рёбра on, `shading` off (CAD-стиль).
- **Линейка/масштаб:** у tiny-skia нет текста, поэтому в PNG рисуем отрезок длины
  `scale_bar_mm` в углу, а значение — в `--json` и stderr. В SVG подпись — обычный `<text>`,
  там же `--dims` рисует выносные линии габаритов. Фон PNG прозрачный (белый — P2, `--bg`).
- `--json`: `{"command":"render","output":{"path":"…","bytes":12345,"width":1200,
  "height":900,"view":"iso","scale_bar_mm":20}}`.

GUI: кнопка «Снимок» (F12) сохраняет текущий кадр `OffscreenRenderer` (RGBA) в PNG рядом с
`part.json` (`<name>.png`), путь в статус-бар; без рендерера — сообщение. В меню Export —
пункты 3MF (P0) и GLB (P1); поле `stl_path` → выбор формата + путь.

---

## 4. Печать из CLI

### 4.1 `qc print-info` — сводка для слайсера

```
qc print-info part.json [--material pla|petg|abs|resin] [--infill 0.2] [--filament 1.75] [--json]
```

Одна строка-сводка: габариты, объём, оценка массы/прутка (`m = ρ·V·infill`, без оболочки —
помечено «оценка»; PLA 1.24, PETG 1.27, ABS 1.04, resin 1.1 г/см³; длина `m / (ρ·π·(d/2)²)`),
доля нависаний, сколько копий влезает в стол (сетка с зазором 3 мм). JSON — поля `check-print`
+ `print_estimate: {"material":"pla","infill":0.2,"mass_g":8.5,"filament_mm":2880,"copies_per_bed":12}`.

### 4.2 `qc export` и `--parts`

```
qc export part.json -f 3mf -o out/bracket.3mf [--parts 1] [--spacing 3] [--place-on-bed] [--orient auto] [--tolerance 0.05]
qc export part.json -f stl -o out/bracket.stl [--ascii] [--preset normal] [--place-on-bed]
qc export part.json -f glb -o out/bracket.glb
```

- `--parts N` (дефолт 1): N копий в одном 3MF, сетка на столе (`cols = ceil(sqrt(N))`), зазор
  `--spacing`, все `min_z = 0`; каждая копия — свой `<object>`/`<item>`, имена `name`, `name_2`, …
  Для STL `--parts > 1` — ошибка («STL — один объект, используйте 3MF»).
- `--place-on-bed`: сдвиг так, что `min_z = 0`, центр XY в (0,0); по умолчанию координаты как
  в модели (слайсеры сами кладут на стол, но предсказуемее флагом).
- `--orient auto`: поворот из `check-print` (`suggested_rotation`), затем постановка на стол.
- JSON экспорта: `"format":"3mf","objects":1,"place_on_bed":true`.

### 4.3 Отправка на принтер — P2

Слайсинга нет (это отдельный продукт), поэтому отправляем готовый 3MF/STL в веб-интерфейс
принтера:

```
qc printers list
qc print part.json --printer office -f 3mf [--upload-only] [--start]
```

`~/.config/qubite-cad/printers.toml`:

```toml
[printers.office]
kind = "octoprint"                  # POST /api/files/local (multipart: file, select=true)
url = "http://192.168.1.42"
api_key_env = "OCTOPRINT_KEY"       # ключ только из окружения, не из файла

[printers.voron]
kind = "moonraker"                  # POST /server/files/upload (print=false|true)
url = "http://voron.local:7125"
```

Ключи только из env (или `*_key_file` с правами 600), в репозиторий не попадают. По умолчанию —
только загрузка; `--start` явно запускает печать. `--json` → `{"printer":"office",
"uploaded":"bracket.3mf","job":"…"}`. PrusaLink/USB — после того, как эти два заработают.

---

## 5. Совместимость со слайсерами

| Слайсер | 3MF | STL | Что учесть |
|---|---|---|---|
| PrusaSlicer 2.7+ | да, объекты и единицы | да | несколько `<object>` импортируются отдельными объектами, имя видно в списке |
| OrcaSlicer | да (предпочитает 3MF) | да | 3MF из CAD — «geometries only», без профиля печати; это нормально |
| Bambu Studio | да | да | проектный 3MF Bambu (с профилями) — не наш случай; геометрию из нашего берёт |
| Cura 5.x | да (ядро 3MF) | да | STL без единиц — считает мм; `unit` в 3MF уважает |
| SuperSlicer | да | да | как PrusaSlicer |

Общее для всех: Z вверх, миллиметры, треугольники против часовой стрелки (нормаль наружу);
у 3MF единицы в `unit="millimeter"`, у STL единиц нет — «мм» подразумевается. STL — одна деталь
на файл, несколько тел — только 3MF. Пересечений нет: у нас одна деталь = один `Solid`,
`--parts` раскладывает копии без наложений.

---

## 6. Тачки

Оценки — дни работы одного субагента.

### T-501 · 3MF: экспорт одной детали
> **Статус (v0.17.0):** ✅ v0.17.0 — qc export -f 3mf
- **Приоритет:** P0 · **Оценка:** 1.5 · **Зависит от:** —
- **Зачем:** 3MF — стандарт печати (единицы, имена, несколько объектов); без него «напечатать» — только STL.
- **Что:** `src/threemf.rs` (zip + XML ядра 2015/02), `export_3mf(solid, mesh, meta, path)`; формат `3mf` в `qc export` и `-f` у `build`.
- **Как:** тесселяция как в STL; проверить знаковый объём сетки (при отрицательном развернуть обход); собрать `[Content_Types].xml`, `_rels/.rels`, `3D/3dmodel.model`; zip через `zip` crate, `[Content_Types].xml` первым; `unit="millimeter"`, `name` из `part.name`; атомарная запись (`.tmp` + rename) как в `io.rs`.
- **Критерий приёмки:** `qc export examples/parts/flange.json -f 3mf -o out/flange.3mf` → exit 0; `unzip -l` — 3 файла; XML валиден, число `<triangle>` равно STL; объём сетки сходится с `Solid::volume()` < 1 %; файл открывается в PrusaSlicer/Orca/Cura (проверить вручную один раз); тест в `tests/` на `cube`/`flange`.

### T-502 · 3MF: `--parts N`, `--place-on-bed`, `--orient`
> **Статус (v0.17.0):** ✅ v0.17.0 — --parts/--place-on-bed/--spacing
- **Приоритет:** P0 · **Оценка:** 1.0 · **Зависит от:** T-501
- **Зачем:** печать нескольких копий одной деталью в 3MF — частая задача; постановка на стол убирает сюрпризы.
- **Что:** `--parts N`, `--spacing 3`, `--place-on-bed`, `--orient auto` (после T-508), отдельные `<object>`/`<item>` с transform, имена `name`, `name_2`, …; сдвиг/поворот сетки.
- **Как:** сетка `cols = ceil(sqrt(N))` по габаритным рамкам + зазор; трансляция либо в `item transform` (последние 3 числа), либо в вершинах — выбрать одно и покрыть тестом; для STL `--parts > 1` — ошибка.
- **Критерий приёмки:** `qc export cube.json -f 3mf --parts 4 --place-on-bed -o out/cube4.3mf`: 4 объекта, bbox ≈ 2×2 сетки, копии не пересекаются, `min_z = 0`; `--place-on-bed` на `bracket.json` даёт `min_z = 0`, центр XY = 0; в JSON `objects: 4`.

### T-503 · `qc check-print`: манифолд, размеры, треугольники
> **Статус (v0.17.0):** ✅ v0.17.0 — qc check-print
- **Приоритет:** P0 · **Оценка:** 1.5 · **Зависит от:** —
- **Зачем:** до открытия слайсера нужно знать, что файл вообще пригоден.
- **Что:** `qc check-print part.json [--bed 250x210x210] [--max-triangles 2000000] [--tolerance 0.05] [--strict]`; mesh (сварка вершин, open/non-manifold edges, ориентация, вырожденные, объём сетки vs B-rep), size (мм + дюймы, `fits_bed`, `on_bed`, `below_bed_mm`), triangles; JSON по §2; exit 5 на `fail`.
- **Как:** новый `src/check.rs`; сварка через HashMap по квантованным координатам (1e-5 мм); рёбра — (min,max) + направление; вердикт `ok|warning|fail`; вывод в стиле `qc info`; обновить `docs/USAGE.md` и контракт CLI (код 5).
- **Критерий приёмки:** на всех `examples/parts/*.json` — `verdict` ∈ {ok, warning}, `open_edges = 0`, `non_manifold_edges = 0`, `volume_error_percent < 1`; `bracket` с `--bed 50x50x50` → `fits_bed: false`, exit 5; unit-тест с удалённым треугольником ловит `open_edges = 3`; `--json | jq -e '.ok'`.

### T-504 · STL: ASCII, имя в заголовке, пресеты
> **Статус (v0.17.0):** ✅ v0.17.0 — бинарный/ASCII STL
- **Приоритет:** P0 · **Оценка:** 0.5 · **Зависит от:** —
- **Зачем:** legacy-инструменты и читаемый заголовок; пресеты избавляют от подбора допуска.
- **Что:** `--ascii` (writer в `io.rs`), `--preset draft|normal|fine`, `--tolerance` (алиас `--stl-tolerance`), имя детали в 80-байтном заголовке бинарного STL.
- **Как:** ASCII по спеке (`solid name` / `facet normal … outer loop … endloop endfacet` / `endsolid`), нормали f32; `part.name` обрезать до 80 байт без `\0`.
- **Критерий приёмки:** `--preset fine` даёт больше треугольников, чем `draft`; ASCII читается обратно тестовым парсером с тем же числом треугольников; заголовок начинается с имени; старые тесты STL не меняются.

### T-505 · GUI: экспорт 3MF и панель проверки
> **Статус (v0.17.0):** ✅ v0.17.0 — GUI экспорт 3MF + «Плита»
- **Приоритет:** P0 · **Оценка:** 1.0 · **Зависит от:** T-501, T-503
- **Зачем:** пользователь в GUI должен печатать, а не искать CLI; предупреждения — до экспорта.
- **Что:** пункт Export 3MF, выбор формата (`step|stl|3mf|glb`) и пути; блок «Печать»: вердикт `check-print`, замечания, габариты в мм; кнопка «Экспорт для печати» (3MF + `--place-on-bed`).
- **Как:** вызывать `io::export_3mf` и `check::check_print` из GUI-слоя (как сейчас `export_step/export_stl`), без дублирования логики; предупреждения в панели/статус-баре, экспорт не блокируют.
- **Критерий приёмки:** в GUI деталь → Export 3MF создаёт читаемый `.3mf`; панель показывает вердикт и габариты; при `fits_bed=false` экспорт доступен с предупреждением.

### T-506 · check-print: минимальная толщина стенки
> **Статус (v0.17.0):** ✅ v0.17.0 — check-print --dfm --min-wall
- **Приоритет:** P1 · **Оценка:** 2.0 · **Зависит от:** T-503
- **Зачем:** тонкая стенка — самая частая причина брака; в B-rep это не видно глазом.
- **Что:** `--min-wall 0.8`, блок `walls` (`min_wall_mm`, `p5_mm`, `thin_area_percent`), предупреждение при `min_wall_mm < threshold` или `thin_area_percent > 0.1`.
- **Как:** BVH по треугольникам; из центроида каждого треугольника площадью > 0.01 мм² луч вдоль `−n`; ближайшее пересечение с `t > 0.05` мм; лучи без попадания отбрасывать; статистика по всем замерам.
- **Критерий приёмки:** `plate_hole.json` (толщина 2 мм) → `min_wall_mm ≈ 2.0`, `ok: true`; пластина 0.5 мм (временный JSON в тесте) → `ok: false`; `cube.json` → ~20 мм; `flange.json` < 1 с.

### T-507 · check-print: нависания >45°
> **Статус (v0.17.0):** ✅ v0.17.0 — check-print --dfm --overhang-angle
- **Приоритет:** P1 · **Оценка:** 1.0 · **Зависит от:** T-503
- **Зачем:** нависания определяют поддержки, качество и время печати — видно до слайсера.
- **Что:** `--overhang-deg 45`, блок `overhang` (`threshold_deg`, `area_mm2`, `percent`), предупреждение при `percent > 5`.
- **Как:** фильтр: `n.z < -cos(threshold)`, `z_max > min_z + 0.05`, площадь > 0.01 мм²; нормали считать по вершинам (не из поля `normals` — оно для затенения); `percent` от площади граней над столом.
- **Критерий приёмки:** `cube.json` на столе — 0 %; сфера r=10 (в тесте) — ненулевой процент; наклон 30° к столу считается, 60° — нет; тест на граничный 45°.

### T-508 · check-print: ориентация и стол
> **Статус (v0.17.0):** ✅ v0.17.0 — best_axis + стол bed
- **Приоритет:** P1 · **Оценка:** 1.5 · **Зависит от:** T-507
- **Зачем:** правильная ориентация убирает поддержки и даёт ровный низ; сейчас это считают в голове.
- **Что:** блок `orientation` (`suggested_rotation`, `overhang_percent_as_is`, `overhang_percent_best`), `--bed` и пресеты `--printer mk3s|voron|bambu` (250×210×210, 350×350×350, 256×256×256), `on_bed`/`below_bed_mm`.
- **Как:** 6 кандидатов `Rx(a)·Ry(b)`; для каждого — нависания T-507 и площадь касания стола; минимум нависаний, при равенстве — максимум касания; в JSON — `x_deg`/`y_deg`.
- **Критерий приёмки:** `bracket.json` получает рекомендацию с меньшими нависаниями, чем «как есть» (плитой вниз); `cube.json` → `{0,0}`; тест, что поворот применяется к сетке и `size_mm` соответствует повёрнутым габаритам; `--bed 50x50x50` на кронштейне → `fits_bed: false`.

### T-509 · `qc render` (CLI) и снимок в GUI
> **Статус (v0.17.0):** 🟡 частично — render_snapshot в MCP; qc render CLI нет
- **Приоритет:** P1 · **Оценка:** 2.0 · **Зависит от:** —
- **Зачем:** «покажи, как выглядит» нужно для документации, пользователя без GUI и агента (LLM не читает `part.json` глазами).
- **Что:** `qc render part.json -o out.png|out.svg` — `--view`, `--width/--height`, `--shading`, `--no-hidden-edges`, `--scale-bar`, `--sheet`, `--dims` (SVG), `--tolerance`, `--renderer cpu|gpu`. Кнопка GUI «Снимок» (F12) — PNG текущего кадра `OffscreenRenderer` рядом с `part.json` (`<name>.png`).
- **Как:** `Solid::mesh` → `Mesh::scene(SceneOption { view, up, hidden_edges, shading })` → `Scene2D::write_png`/`write_svg`; таблица view/up из §3 (для `top`/`bottom` up = +Y, иначе паника cadrum); `--sheet` → `write_multiview_png`; шкала — длина 1/2/5×10^n мм ≈ 20–30 % ширины кадра, отрезком. В GUI — `png::Encoder` по RGBA-буферу.
- **Критерий приёмки:** `qc render examples/parts/flange.json -o out/flange.png` — PNG 1200×900, > 5 КБ; все 7 ракурсов не падают; `--sheet` → 1024×1024; `-o out.svg` — валидный SVG; `--json` отдаёт `width`, `height`, `view`; работает без GPU; GUI-снимок дополняет headless-тест `ui_pass_renders_texture_headlessly`.

### T-510 · `qc print-info`: сводка для печати
> **Статус (v0.17.0):** ❌ не сделано — print-info нет (есть qc print/report)
- **Приоритет:** P1 · **Оценка:** 1.0 · **Зависит от:** T-503
- **Зачем:** одна команда, которую можно скопировать в чат/заметку: размер, объём, масса прутка, нависания, копии в столе.
- **Что:** `qc print-info part.json [--material pla|petg|abs|resin] [--infill 0.2] [--filament 1.75] [--bed …] [--json]`; `print_estimate` (`mass_g`, `filament_mm`, `copies_per_bed`).
- **Как:** переиспользовать `check::check_print` и метаданные `part`; плотности PLA 1.24, PETG 1.27, ABS 1.04, resin 1.1 г/см³; `m = ρ·V·fill`, длина `m / (ρ·π·(d/2)²)`; в выводе честно писать «оценка».
- **Критерий приёмки:** на `bracket.json` (60×40×57 мм, 34.08 см³) PLA ~42 г при 100 %; `--infill 0.2` → ~8.5 г; `--json` содержит `mass_g`, `filament_mm`, `copies_per_bed`; без флагов работает.

### T-511 · GLB-экспорт (`-f glb`)
> **Статус (v0.17.0):** ❌ не сделано — GLB нет
- **Приоритет:** P1 · **Оценка:** 0.5 · **Зависит от:** —
- **Зачем:** превью в браузере/мессенджере и просмотр агентом одним файлом; в cadrum уже есть.
- **Что:** формат `glb` в `qc export`/`build`, пункт в GUI, `--tolerance` как у STL, JSON (`format: "glb"`, `objects: 1`). OBJ (`-f obj`, `v`/`vn`/`f v//vn`) — отдельная P2-задача после этой.
- **Как:** `Mesh::write_gltf_binary(&mut file)` + `flush`, атомарная запись; `--y-up` — P2 (поворот −90° вокруг X).
- **Критерий приёмки:** `qc export cube.json -f glb -o out/cube.glb` — файл начинается с магии `glTF`, открывается в веб-вьюере и Blender; число треугольников совпадает с STL.

### T-512 · Печать по сети: OctoPrint и Moonraker (Klipper)
> **Статус (v0.17.0):** ❌ не сделано — сетевой печати нет
- **Приоритет:** P2 · **Оценка:** 2.5 · **Зависит от:** T-501, T-510
- **Зачем:** последний шаг «смоделировал → распечатал» без ручного скачивания файла.
- **Что:** `qc printers list`, `qc print part.json --printer <имя> [-f 3mf|stl] [--upload-only] [--start] [--json]`; конфиг `~/.config/qubite-cad/printers.toml` (`kind`, `url`, `api_key_env`); OctoPrint `POST /api/files/local` (multipart, `select=true`, опц. `print=true`), Moonraker `POST /server/files/upload` (`print=true|false`).
- **Как:** минимальный HTTP-клиент (`ureq` или `reqwest` blocking) — новая опциональная зависимость; таймаут 30 с; ключи только из env или файла 600; ошибки сети — exit 4; секреты не логируются.
- **Критерий приёмки:** на тестовом OctoPrint/мок-сервере `--upload-only` загружает файл, `--json` возвращает имя задания; `--start` обязателен для запуска печати; без конфига/ключа — понятная ошибка.

### T-513 · check-print для чужих STL/3MF
> **Статус (v0.17.0):** 🟡 частично — preflight понимает .stl/.3mf; check-print — нет
- **Приоритет:** P2 · **Оценка:** 2.0 · **Зависит от:** T-503, T-506, T-507
- **Зачем:** проверить скачанный с Thingiverse/Printables файл перед печатью — та же боль.
- **Что:** `qc check-print model.stl|model.3mf [--min-wall …] [--overhang-deg …]` — разбор STL (binary/ASCII) и 3MF (zip+XML) в `Mesh`, дальше те же проверки; без B-rep (`volume_error_percent` не считается).
- **Как:** парсеры в `src/io.rs`/`src/mesh_io.rs`; STL — 50-байтные записи или текст; 3MF — `zip` + лёгкий XML-парсер; сварка вершин та же.
- **Критерий приёмки:** собственный STL/3MF из `qc export` проходит с теми же числами, что `part.json` (кроме B-rep-полей); обрезанный STL — ошибка разбора exit 2; не-манифолдный STL ловит `open_edges > 0`.

