# Замеры ресурсов (BENCHMARKS)

Требование продукта: потребление заметно ниже Fusion 360, размер поставки — меньше 1 ГБ.
Этот файл фиксирует, **как** мерить и **что уже намерено**, чтобы цифры не терялись между сессиями.

Железо для замеров из истории: 4 vCPU, 11 ГБ RAM, Linux x86_64, Rust stable (см. `docs/DECISIONS.md`, ADR-001).

## Как мерить

Нужны `/usr/bin/time` (пакет `time`) и, для времени старта, `hyperfine` (опционально).

```bash
# 1. Холодная сборка: с нуля, вместе со всеми зависимостями
cargo clean
/usr/bin/time -v cargo build --release

# 2. Инкрементальная сборка: меняем один файл и пересобираем
touch src/main.rs
/usr/bin/time -v cargo build --release

# 3. Размер релизного бинарника
ls -lh target/release/qubite-cad
du -h target/release/qubite-cad
stat -c %s target/release/qubite-cad   # точный размер в байтах

# 4. Время старта и полный прогон демо (куб 20×20×20 с отверстием r=5)
/usr/bin/time -v target/release/qubite-cad
hyperfine 'target/release/qubite-cad'  # аккуратнее: несколько прогонов, вычитает прогрев

# 5. Пик RSS при сборке демо-детали
/usr/bin/time -v target/release/qubite-cad 2>&1 | grep "Maximum resident set size"

# 6. Внутренние тайминги геометрии (куб / цилиндр / булева разность)
target/release/qubite-cad | grep -E "Геометрия|Готово за"

# 7. Число тестов
cargo test 2>&1 | grep "test result"
grep -rc '#\[test\]' tests/ src/
```

Правила: мерить на незагруженной машине, писать дату и коммит, холодную сборку не смешивать с инкрементальной.
Пик RSS смотреть по строке `Maximum resident set size (kbytes)` из `/usr/bin/time -v`.

## Известные значения

| Параметр | Значение | Как получено |
|---|---|---|
| Холодная сборка (с нуля, с зависимостями cadrum/OCCT) | **2 мин 13 с** | `/usr/bin/time -v cargo build --release` после `cargo clean`; 4 vCPU, 11 ГБ RAM (ADR-001) |
| Инкрементальная сборка (правка одного `.rs`) | не измерялось | `touch src/main.rs && /usr/bin/time -v cargo build --release` |
| Размер release-бинарника | **~27 МиБ** | `ls -lh target/release/qubite-cad` |
| Время старта (демо до вывода результата) | не измерялось | `hyperfine 'target/release/qubite-cad'` |
| Пик RSS при сборке демо-детали (куб 20³ + отверстие r=5) | не измерялось | `/usr/bin/time -v target/release/qubite-cad` |
| Булева разность куб − цилиндр (демо) | **~4.5 мс** | строка `Геометрия: … разность …` в выводе `target/release/qubite-cad` |
| Число тестов | **36** (33 интеграционных + 3 юнит) | `cargo test`, `grep -rc '#\[test\]' tests/ src/` |

## Целевые значения

| Требование | Цель | Источник |
|---|---|---|
| Размер поставки | **< 1 ГБ** | требование продукта |
| Размер release-бинарника | ≤ 25 МБ (цель ~15 МБ) — **сейчас ~27 МиБ, не выполнено** | `docs/SPEC.md`, N3 |
| Пик RSS на box→STEP | ≤ 150 МБ; целая деталь ≤ 512 МБ | `docs/SPEC.md`, N4 |
| Время старта до результата | ≤ 1 с | `docs/SPEC.md`, N5 |
| Булева разность примитивов | < 5 мс | `docs/SPEC.md`, N6 |

## Шаблон для нового замера

Копировать при каждом релизе или крупной смене ядра; дата и коммит обязательны.

**Дата:** YYYY-MM-DD · **Коммит:** `<sha>` · **Железо:** `<CPU/RAM>`

| Параметр | Значение | Как получено |
|---|---|---|
| Холодная сборка | | `cargo clean && /usr/bin/time -v cargo build --release` |
| Инкрементальная сборка | | `touch src/main.rs && /usr/bin/time -v cargo build --release` |
| Размер бинарника | | `ls -lh target/release/qubite-cad` |
| Время старта | | `hyperfine 'target/release/qubite-cad'` |
| Пик RSS (демо-деталь) | | `/usr/bin/time -v target/release/qubite-cad` |
| Булева разность куб − цилиндр | | `target/release/qubite-cad \| grep Геометрия` |
| Число тестов | | `cargo test \| grep "test result"` |

## Что меряется в CI автоматически

- `ci.yml`: размер релизного бинарника (`ls -lh`, `du -h`, байты) и прогон `cargo test --release -- --test-threads=1` с временем и пиком RSS через `/usr/bin/time -v`.
- `release.yml` (тег `v*` / вручную): релизная сборка, тесты, `strip`, `ls -lh` / `du -h` / `sha256sum` и артефакт `qubite-cad-linux-x86_64`.
