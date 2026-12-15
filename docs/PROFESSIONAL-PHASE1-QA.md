# Проверка профессиональной рабочей среды Qubite CAD

Это кандидат для проверки первой профессиональной рабочей среды, не релиз
и не полная замена Fusion. Используйте копии рабочих деталей. Ветка не
ставит приложение в систему и не публикует его куда-либо.

## Linux: открыть настоящее окно

Нужны Rust stable с поддержкой edition 2024, нативные инструменты сборки
`cadrum`/OCCT и рабочая графическая сессия X11 или Wayland с WGPU.
Первая сборка может потребовать загрузки зависимостей.

```sh
cargo build --locked --features gui,mcp --bin qc-gui --bin qubite-cad --bin qc-mcp
./target/debug/qc-gui
```

Начните пустой проект: создайте эскиз прямоугольника, нажмите E, задайте
толщину и примените операцию. Через S найдите `solid.hole`, задайте размер,
проверьте предпросмотр, нажмите «Применить», затем проверьте Undo/Redo.
Сохраните редактируемый `part.json`, выполните проверку печати и экспорт 3MF.
См. [управление в рабочей среде](NATIVE-WORKBENCH.md).

Для диагностики драйвера сравните с `QUBITE_CAD_VIEWPORT_READBACK=1
./target/debug/qc-gui`. Обычное окно использует общую WGPU-текстуру без
синхронного чтения кадра на CPU, но сохраняет такой резервный путь. Это не
заявление о скорости на конкретном физическом ПК.

## Проверить ту же деталь из CLI и обнаружить команды

```sh
./target/debug/qubite-cad --json catalog
./target/debug/qubite-cad --json measure /path/to/part.json
./target/debug/qubite-cad --json check-print /path/to/part.json
```

Для MCP запустите `./target/debug/qc-mcp --root /absolute/path/to/scratch`
как процесс stdio в клиенте; команды доступны через
[единый каталог](COMMAND-CATALOG.md). Выбирайте отдельный рабочий корень;
доступ вне него не нужен и не предоставляется.

## Воспроизводимая проверка без оконного дисплея

```sh
export EGL_PLATFORM=surfaceless LIBGL_ALWAYS_SOFTWARE=1 LP_NUM_THREADS=2
export QUBITE_CAD_REQUIRE_WGPU_TEST=1
export XDG_RUNTIME_DIR="$(mktemp -d)"
cargo test --locked --all-features
QUBITE_CAD_TEST_SCREENSHOTS="$(mktemp -d)" \
  cargo test --locked --features gui --lib workbench_screenshots_and_exports -- --ignored --nocapture
```

Графический тест использует реальные события мыши и клавиатуры egui,
ядро OCCT и программный WGPU-адаптер. Он экспортирует PNG, редактируемый
`part.json` и 3MF. Отдельная проверка отрисовывает незакоммиченный
предпросмотр в общей GPU-текстуре и скрывает его после отмены. Это
headless-свидетельство, не проверка физического экрана, печати, слайсера
или графических драйверов конкретного пользователя.

## Браузерная рабочая среда

Для проверяемого локального запуска есть
[тест рабочего пространства](../web/README.md) с реальным worker:
нужны Node, Chromium и тестовые зависимости `playwright` и `pngjs`.

```sh
cargo build --locked --example web_command
QUBITE_WEB_COMMAND="$PWD/target/debug/examples/web_command" \
  CHROMIUM=/absolute/path/to/chromium node web/test/workbench.mjs
```

Тест поднимает временный сервер только на 127.0.0.1. Проверяет построение
детали, изменение числовой высоты, Undo/Redo, сохранение/повторное открытие
`*.qcad.json` и STL. Высота с выражением сохраняется без потери формулы,
но не редактируется числовым полем браузера. Это не публичный сервер и не
полный браузерный редактор CAD. STEP и 3MF в браузерном потоке не заявлены.

Родное рабочее окно оперирует деталями; сборочный UI с кинематическими
связями, ассоциативный выбор отдельных рёбер/граней и полноценное
редактирование сборок в браузере пока не входят в этот кандидат.
