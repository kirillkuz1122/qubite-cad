//! Fuzz/property-тесты устойчивости `part.json`.
//!
//! Два слоя проверок:
//! 1. Детерминированный генератор (xorshift64, фиксированный seed) собирает
//!    случайные и «дикие» `part.json`: все 15 типов фич, отрицательные/нулевые/
//!    огромные числа, NaN/Infinity-литералы, строки вместо чисел, битые
//!    индексы `of`/`indices`, `count = 0` и `count` за пределом, дубли `id`,
//!    `rollback > len`, пустой `features`, неизвестные `type`, лишние поля,
//!    глубоко вложенный JSON-мусор и обрезанные документы. Каждый вход обязан
//!    дать `Result` (Ok или Err), но не панику. `evaluate()` вызывается только
//!    для безопасного подмножества (мало фич, разумные числа, `count <= 4`
//!    или заведомо отвергаемый лимитом), чтобы прогон оставался быстрым.
//! 2. Явные регрессии на граничные входы `from_json`/`evaluate` и round-trip
//!    всех примеров `examples/parts/*.json` (объём до/после с допуском 1e-9).

use std::any::Any;
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use qubite_cad::error::CadError;
use qubite_cad::part::{EdgeSelector, FeatureKind, MAX_PATTERN_COUNT, Part, Profile};
use serde_json::{Map, Value, json};

/// Детерминированный seed прогона (менять только осознанно: входы должны
/// воспроизводиться один в один).
const SEED: u64 = 0x5155_4249_5445_4655;
/// Число сгенерированных деталей за прогон (в границах 200..500).
const FUZZ_CASES: usize = 400;

/// Простой детерминированный PRNG xorshift64 (без внешних зависимостей).
struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9e37_79b9_7f4a_7c15
            } else {
                seed
            },
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    fn below(&mut self, bound: usize) -> usize {
        assert!(bound > 0, "bound must be positive");
        (self.next_u64() % bound as u64) as usize
    }

    /// `true` примерно в одном случае из `one_in`.
    fn chance(&mut self, one_in: usize) -> bool {
        self.below(one_in) == 0
    }

    /// Равномерное число в `[0, 1)`.
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "паника без текстового сообщения".to_string()
    }
}

fn run_no_panic<T>(what: &str, input: &str, f: impl FnOnce() -> T) -> T {
    match panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(payload) => panic!(
            "{what} запаниковал: {}\nвход: {input}",
            panic_message(payload)
        ),
    }
}

fn parse_no_panic(json: &str) -> Result<Part, CadError> {
    run_no_panic("Part::from_json", json, || Part::from_json(json))
}

fn evaluate_no_panic(part: &Part, input: &str) -> Result<qubite_cad::Solid, CadError> {
    run_no_panic("Part::evaluate", input, || part.evaluate())
}

const NAMES: &[&str] = &[
    "fuzz",
    "part",
    "widget",
    "bracket",
    "flange",
    "plate",
    "boxy",
    "x",
    "",
    "with space",
];

fn random_name(rng: &mut Rng) -> String {
    (*rng.pick(NAMES)).to_string()
}

/// Числа, которыми «дикий» генератор заполняет параметры.
const WILD_NUMS: &[f64] = &[
    0.0,
    -0.0,
    -1.0,
    0.5,
    1.0,
    2.0,
    5.0,
    10.0,
    -10.0,
    100.0,
    -100.0,
    1e-9,
    -1e-9,
    1e9,
    1e15,
    1e300,
    -1e300,
    1e-300,
    12345.678,
    f64::MAX,
    f64::MIN_POSITIVE,
];

/// Случайное значение для числового поля: валидное «дикое» число, метка
/// NaN/Infinity/переполнения (подставляется сырым токеном после сериализации)
/// или заведомо неверный тип.
fn wild_num(rng: &mut Rng) -> Value {
    match rng.below(40) {
        0 => Value::String("__NAN__".to_string()),
        1 => Value::String("__INF__".to_string()),
        2 => Value::String("__NINF__".to_string()),
        3 => Value::String("__BIGNUM__".to_string()),
        4 => Value::String("not_a_number".to_string()),
        5 => Value::Null,
        6 => Value::Bool(true),
        7 => json!([1, 2, 3]),
        _ => json!(*rng.pick(WILD_NUMS)),
    }
}

/// Заменяет строковые метки на сырые (в том числе невалидные для JSON) токены.
fn materialize(text: String) -> String {
    text.replace("\"__NAN__\"", "NaN")
        .replace("\"__INF__\"", "Infinity")
        .replace("\"__NINF__\"", "-Infinity")
        .replace("\"__BIGNUM__\"", "1e400")
}

fn wild_arr3(rng: &mut Rng) -> Value {
    let a = wild_num(rng);
    let b = wild_num(rng);
    let c = wild_num(rng);
    Value::Array(vec![a, b, c])
}

fn wild_pair2(rng: &mut Rng) -> Value {
    let a = wild_num(rng);
    let b = wild_num(rng);
    Value::Array(vec![a, b])
}

fn wild_mode(rng: &mut Rng) -> Value {
    match rng.below(8) {
        0 => json!("cut"),
        1 => json!("intersect"),
        2 => json!("bogus"),
        3 => json!("ADD"),
        4 => wild_num(rng),
        _ => json!("add"),
    }
}

fn wild_index(rng: &mut Rng) -> Value {
    match rng.below(14) {
        0 => json!(-1),
        1 => json!(u64::MAX),
        2 => json!(1_000_000_000u64),
        3 => Value::String("idx".to_string()),
        4 => Value::Null,
        5 => json!(rng.below(100)),
        _ => json!(rng.below(8)),
    }
}

fn wild_u32(rng: &mut Rng) -> Value {
    match rng.below(14) {
        0 => json!(0u32),
        1 => json!(1u32),
        2 => json!(2u32),
        3 => json!(MAX_PATTERN_COUNT),
        4 => json!(4_000_000_000u64),
        5 => json!(u32::MAX),
        6 => json!(5_000_000_000u64),
        7 => json!(-1),
        8 => Value::String("many".to_string()),
        _ => json!(rng.below(8) as u32),
    }
}

fn wrong_type_value(rng: &mut Rng) -> Value {
    match rng.below(6) {
        0 => json!("not-a-value"),
        1 => json!([1, 2, 3]),
        2 => json!({"wrong": true}),
        3 => Value::Null,
        4 => json!(-1),
        _ => Value::Bool(true),
    }
}

fn insert_at(rng: &mut Rng, obj: &mut Map<String, Value>, key: &str) {
    if rng.chance(6) {
        return;
    }
    let value = match rng.below(10) {
        0 => json!([0.0, 0.0]),
        1 => Value::String("at".to_string()),
        2 => wild_num(rng),
        _ => wild_arr3(rng),
    };
    obj.insert(key.to_string(), value);
}

fn insert_on_plane(rng: &mut Rng, obj: &mut Map<String, Value>) {
    if rng.chance(3) {
        return;
    }
    let value = match rng.below(8) {
        0 => json!("xy"),
        1 => json!("xz"),
        2 => json!("yz"),
        3 => json!("bogus"),
        4 => wild_num(rng),
        _ => json!(*rng.pick(&["xy", "xz", "yz"])),
    };
    obj.insert("on_plane".to_string(), value);
}

fn wild_profile(rng: &mut Rng) -> Value {
    let mut obj = Map::new();
    match rng.below(6) {
        0 => {
            obj.insert("type".to_string(), json!("circle"));
            obj.insert("radius".to_string(), wild_num(rng));
        }
        1 => {
            obj.insert("type".to_string(), json!("polygon"));
            let n = rng.below(6);
            let points: Vec<Value> = (0..n).map(|_| wild_pair2(rng)).collect();
            obj.insert("points".to_string(), Value::Array(points));
        }
        2 => {
            obj.insert("type".to_string(), json!("plate"));
            let n = rng.below(5);
            let outer: Vec<Value> = (0..n).map(|_| wild_pair2(rng)).collect();
            obj.insert("outer".to_string(), Value::Array(outer));
            let nh = rng.below(3);
            let holes: Vec<Value> = (0..nh)
                .map(|_| {
                    let radius = wild_num(rng);
                    let center = wild_pair2(rng);
                    json!({"radius": radius, "center": center})
                })
                .collect();
            obj.insert("holes".to_string(), Value::Array(holes));
        }
        3 => {
            obj.insert("type".to_string(), json!("unknown_profile"));
            obj.insert("foo".to_string(), wild_num(rng));
        }
        4 => {
            obj.insert("type".to_string(), wild_num(rng));
        }
        _ => {}
    }
    Value::Object(obj)
}

fn wild_edges(rng: &mut Rng) -> Value {
    match rng.below(8) {
        0 => json!({"indices": []}),
        1 => {
            let a = rng.below(1000);
            let b = wild_index(rng);
            json!({"indices": [a, b]})
        }
        2 => {
            let at = wild_arr3(rng);
            let tol = wild_num(rng);
            json!({"at": at, "tol": tol})
        }
        3 => {
            let dir = wild_arr3(rng);
            let tol = wild_num(rng);
            json!({"dir": dir, "tol": tol})
        }
        4 => json!({"dir": [0, 0, 0], "tol": 0.05}),
        5 => Value::String("edges".to_string()),
        6 => json!({}),
        _ => {
            let indices = wild_num(rng);
            json!({"indices": indices})
        }
    }
}

fn wild_constraint(rng: &mut Rng) -> Value {
    let mut obj = Map::new();
    let kind = *rng.pick(&[
        "coincident",
        "horizontal",
        "vertical",
        "distance",
        "fixed_point",
        "bogus",
    ]);
    obj.insert("type".to_string(), json!(kind));
    match kind {
        "coincident" => {
            let a = wild_index(rng);
            let b = wild_index(rng);
            obj.insert("a".to_string(), a);
            obj.insert("b".to_string(), b);
        }
        "horizontal" | "vertical" => {
            let line = wild_index(rng);
            obj.insert("line".to_string(), line);
        }
        "distance" => {
            let a = wild_index(rng);
            let b = wild_index(rng);
            let d = wild_num(rng);
            obj.insert("a".to_string(), a);
            obj.insert("b".to_string(), b);
            obj.insert("d".to_string(), d);
        }
        "fixed_point" => {
            let p = wild_index(rng);
            obj.insert("p".to_string(), p);
        }
        _ => {
            obj.insert("foo".to_string(), wild_num(rng));
        }
    }
    Value::Object(obj)
}

fn wild_sketch(rng: &mut Rng) -> Value {
    let npoints = rng.below(6);
    let points: Vec<Value> = (0..npoints).map(|_| wild_pair2(rng)).collect();
    let nlines = rng.below(6);
    let lines: Vec<Value> = (0..nlines)
        .map(|_| {
            let a = wild_index(rng);
            let b = wild_index(rng);
            Value::Array(vec![a, b])
        })
        .collect();
    let ncons = rng.below(4);
    let constraints: Vec<Value> = (0..ncons).map(|_| wild_constraint(rng)).collect();
    json!({"points": points, "lines": lines, "constraints": constraints})
}

fn wild_feature(rng: &mut Rng) -> Value {
    const TYPES: &[&str] = &[
        "box",
        "cylinder",
        "sphere",
        "cone",
        "extrude",
        "sketch_extrude",
        "revolve",
        "hole",
        "shell",
        "fillet_all",
        "chamfer_all",
        "fillet_edges",
        "chamfer_edges",
        "linear_pattern",
        "mirror",
        "circular_pattern",
        "unknown_type",
        "box",
        "cylinder",
    ];
    let type_name = *rng.pick(TYPES);
    let mut obj = Map::new();
    obj.insert("type".to_string(), json!(type_name));

    if rng.chance(6) {
        let id = match rng.below(7) {
            0 => json!(0),
            1 => json!(1),
            2 => json!(2),
            3 => json!(u32::MAX),
            4 => json!(4_294_967_294u32),
            _ => json!(rng.below(10) as u32),
        };
        obj.insert("id".to_string(), id);
    }
    if rng.chance(4) {
        obj.insert("name".to_string(), json!(random_name(rng)));
    }
    if rng.chance(6) {
        obj.insert("enabled".to_string(), json!(rng.chance(2)));
    }
    if rng.chance(3) {
        obj.insert("mode".to_string(), wild_mode(rng));
    }

    match type_name {
        "box" => {
            let size = if rng.chance(8) {
                wild_num(rng)
            } else if rng.chance(8) {
                let a = wild_num(rng);
                let b = wild_num(rng);
                json!([a, b])
            } else {
                wild_arr3(rng)
            };
            obj.insert("size".to_string(), size);
            insert_at(rng, &mut obj, "at");
        }
        "cylinder" | "cone" => {
            obj.insert("radius".to_string(), wild_num(rng));
            obj.insert("height".to_string(), wild_num(rng));
            let segments = if rng.chance(4) {
                wild_num(rng)
            } else {
                json!(*rng.pick(&[0u32, 2, 3, 64, u32::MAX]))
            };
            obj.insert("segments".to_string(), segments);
            insert_at(rng, &mut obj, "at");
        }
        "sphere" => {
            obj.insert("radius".to_string(), wild_num(rng));
            let segments = if rng.chance(4) {
                wild_num(rng)
            } else {
                json!(*rng.pick(&[0u32, 2, 3, 64, u32::MAX]))
            };
            obj.insert("segments".to_string(), segments);
            insert_at(rng, &mut obj, "at");
        }
        "extrude" => {
            let profile = wild_profile(rng);
            obj.insert("profile".to_string(), profile);
            obj.insert("height".to_string(), wild_num(rng));
            if rng.chance(3) {
                obj.insert("symmetric".to_string(), json!(rng.chance(2)));
            }
            insert_on_plane(rng, &mut obj);
            insert_at(rng, &mut obj, "at");
        }
        "sketch_extrude" => {
            let sketch = wild_sketch(rng);
            obj.insert("sketch".to_string(), sketch);
            obj.insert("height".to_string(), wild_num(rng));
            insert_at(rng, &mut obj, "at");
        }
        "revolve" => {
            let profile = wild_profile(rng);
            obj.insert("profile".to_string(), profile);
            obj.insert("angle_deg".to_string(), wild_num(rng));
            insert_at(rng, &mut obj, "at");
        }
        "hole" => {
            obj.insert("radius".to_string(), wild_num(rng));
            if !rng.chance(3) {
                let depth = if rng.chance(2) {
                    Value::Null
                } else {
                    wild_num(rng)
                };
                obj.insert("depth".to_string(), depth);
            }
            insert_at(rng, &mut obj, "at");
        }
        "shell" => {
            obj.insert("thickness".to_string(), wild_num(rng));
            if !rng.chance(4) {
                let open_top = if rng.chance(2) {
                    json!(rng.chance(2))
                } else {
                    wild_num(rng)
                };
                obj.insert("open_top".to_string(), open_top);
            }
        }
        "fillet_all" => {
            obj.insert("radius".to_string(), wild_num(rng));
        }
        "chamfer_all" => {
            obj.insert("distance".to_string(), wild_num(rng));
        }
        "fillet_edges" => {
            obj.insert("radius".to_string(), wild_num(rng));
            let edges = wild_edges(rng);
            obj.insert("edges".to_string(), edges);
        }
        "chamfer_edges" => {
            obj.insert("distance".to_string(), wild_num(rng));
            let edges = wild_edges(rng);
            obj.insert("edges".to_string(), edges);
        }
        "linear_pattern" => {
            let of = wild_index(rng);
            obj.insert("of".to_string(), of);
            obj.insert("dx".to_string(), wild_num(rng));
            obj.insert("dy".to_string(), wild_num(rng));
            obj.insert("dz".to_string(), wild_num(rng));
            if !rng.chance(4) {
                let count = wild_u32(rng);
                obj.insert("count".to_string(), count);
            }
        }
        "circular_pattern" => {
            let of = wild_index(rng);
            obj.insert("of".to_string(), of);
            obj.insert(
                "axis".to_string(),
                json!(*rng.pick(&["x", "y", "z", "bogus"])),
            );
            obj.insert("angle_deg".to_string(), wild_num(rng));
            obj.insert("at".to_string(), wild_arr3(rng));
            if !rng.chance(4) {
                let count = wild_u32(rng);
                obj.insert("count".to_string(), count);
            }
        }
        "mirror" => {
            let of = wild_index(rng);
            obj.insert("of".to_string(), of);
            if !rng.chance(4) {
                let plane = if rng.chance(3) {
                    wild_num(rng)
                } else {
                    json!(*rng.pick(&["yz", "xz", "xy", "bogus", "", "YZ"]))
                };
                obj.insert("plane".to_string(), plane);
            }
            obj.insert("offset".to_string(), wild_num(rng));
        }
        _ => {
            obj.insert("radius".to_string(), wild_num(rng));
            obj.insert("size".to_string(), wild_arr3(rng));
        }
    }

    if rng.chance(4) {
        obj.insert(
            "extra_field".to_string(),
            json!({"nested": [1, 2, 3], "more": {"a": null}}),
        );
    }
    if rng.chance(6) {
        let keys: Vec<String> = obj.keys().cloned().collect();
        if !keys.is_empty() {
            let key = keys[rng.below(keys.len())].clone();
            obj.insert(key, wrong_type_value(rng));
        }
    }
    Value::Object(obj)
}

fn force_duplicate_ids(features: &mut [Value]) {
    if features.len() < 2 {
        return;
    }
    let (first, rest) = features.split_at_mut(1);
    if let (Some(a), Some(b)) = (first[0].as_object_mut(), rest[0].as_object_mut()) {
        a.insert("id".to_string(), json!(1u32));
        b.insert("id".to_string(), json!(1u32));
    }
}

fn deep_nested_json(depth: usize) -> String {
    let mut nested = String::with_capacity(depth * 2 + 1);
    for _ in 0..depth {
        nested.push('[');
    }
    nested.push('0');
    for _ in 0..depth {
        nested.push(']');
    }
    format!("{{\"schema_version\":2,\"name\":\"deep\",\"units\":\"mm\",\"features\":[{nested}]}}")
}

fn wild_part_json(rng: &mut Rng) -> String {
    match rng.below(14) {
        0 => r#"{"schema_version":2,"name":"empty","units":"mm","features":[]}"#.to_string(),
        1 => deep_nested_json(140 + rng.below(80)),
        2 => {
            let base = bounded_part_json(rng);
            let cut = rng.below(base.len());
            base[..cut].to_string()
        }
        3 => {
            let cases = [
                r#"{"schema_version":"2","name":"x","units":"mm","features":[{"id":1,"type":"box","size":[1,1,1]}]}"#,
                r#"{"schema_version":2,"name":"x","units":"mm","features":{}}"#,
                r#"{"schema_version":2,"name":"x","units":"mm","features":[null]}"#,
                r#"{"schema_version":2,"name":"x","units":"mm","features":[{"id":1,"type":"wormhole","size":[1,1,1]}]}"#,
                r#"{"schema_version":2,"name":"x","units":"mm","features":[{"id":1,"size":[1,1,1]}]}"#,
                r#"{"schema_version":2,"name":[1,2],"units":"mm","features":[]}"#,
                r#"{"schema_version":2,"name":"x","units":"mm","features":[{"id":1,"type":"box","size":"10x10x10"}]}"#,
            ];
            cases[rng.below(cases.len())].to_string()
        }
        _ => {
            let n = rng.below(6);
            let mut features: Vec<Value> = (0..n).map(|_| wild_feature(rng)).collect();
            if features.len() >= 2 && rng.chance(3) {
                force_duplicate_ids(&mut features);
            }
            let mut root = Map::new();
            match rng.below(12) {
                0 => {
                    let version = wild_num(rng);
                    root.insert("schema_version".to_string(), version);
                }
                1 => {
                    let version = *rng.pick(&[0u32, 3, 99]);
                    root.insert("schema_version".to_string(), json!(version));
                }
                2 => {
                    root.insert("schema_version".to_string(), json!("2"));
                }
                _ => {
                    let version: u32 = if rng.chance(2) { 1 } else { 2 };
                    root.insert("schema_version".to_string(), json!(version));
                }
            }
            if !rng.chance(8) {
                root.insert("name".to_string(), json!(random_name(rng)));
            }
            if !rng.chance(8) {
                let units = if rng.chance(10) {
                    json!(*rng.pick(&["inch", "", "MM"]))
                } else {
                    json!("mm")
                };
                root.insert("units".to_string(), units);
            }
            if rng.chance(3) {
                let rollback = *rng.pick(&[0usize, 1, 2, 99, 1000]);
                root.insert("rollback".to_string(), json!(rollback));
            }
            if rng.chance(3) {
                let next = *rng.pick(&[0u32, 1, 2, u32::MAX, 502]);
                root.insert("next_feature_id".to_string(), json!(next));
            }
            if rng.chance(5) {
                root.insert("material".to_string(), json!({"density_g_cm3": 7.85}));
            }
            if rng.chance(6) {
                root.insert("junk".to_string(), json!([[[]], {"x": [null]}]));
            }
            root.insert("features".to_string(), Value::Array(features));
            materialize(serde_json::to_string(&Value::Object(root)).expect("value → json"))
        }
    }
}

fn bounded_f64(rng: &mut Rng, lo: f64, hi: f64) -> f64 {
    let raw = lo + rng.unit() * (hi - lo);
    (raw * 1000.0).round() / 1000.0
}

fn bounded_at(rng: &mut Rng) -> Value {
    let x = bounded_f64(rng, -3.0, 3.0);
    let y = bounded_f64(rng, -3.0, 3.0);
    let z = bounded_f64(rng, 0.0, 4.0);
    json!([x, y, z])
}

fn bounded_polygon(rng: &mut Rng) -> Value {
    match rng.below(4) {
        0 => {
            let w = bounded_f64(rng, 2.0, 10.0);
            let d = bounded_f64(rng, 2.0, 10.0);
            json!([[0.0, 0.0], [w, 0.0], [w, d], [0.0, d]])
        }
        1 => {
            let w = bounded_f64(rng, 3.0, 10.0);
            let h = bounded_f64(rng, 3.0, 10.0);
            json!([[0.0, 0.0], [w, 0.0], [w / 2.0, h]])
        }
        _ => {
            let w = bounded_f64(rng, 2.0, 10.0);
            let d = bounded_f64(rng, 2.0, 10.0);
            json!([[0.0, 0.0], [w, 0.0], [w, d], [0.0, d]])
        }
    }
}

fn bounded_profile(rng: &mut Rng) -> Value {
    match rng.below(6) {
        0 | 1 => {
            let radius = bounded_f64(rng, 1.0, 5.0);
            json!({"type": "circle", "radius": radius})
        }
        2 | 3 => {
            let points = bounded_polygon(rng);
            json!({"type": "polygon", "points": points})
        }
        _ => {
            let hole_radius = bounded_f64(rng, 0.5, 2.0);
            json!({
                "type": "plate",
                "outer": [[-6.0, -6.0], [6.0, -6.0], [6.0, 6.0], [-6.0, 6.0]],
                "holes": [{"radius": hole_radius, "center": [0.0, 0.0]}]
            })
        }
    }
}

fn bounded_edges(rng: &mut Rng) -> Value {
    match rng.below(10) {
        0..=5 => json!({"indices": [0]}),
        6 => json!({"indices": []}),
        7 => json!({"indices": [999]}),
        8 => json!({"at": [0.0, 0.0, 0.0], "tol": 100.0}),
        _ => json!({"dir": [0.0, 0.0, 1.0], "tol": 0.05}),
    }
}

fn bounded_feature(rng: &mut Rng, index: usize) -> Value {
    const FIRST_TYPES: &[&str] = &[
        "box",
        "cylinder",
        "sphere",
        "cone",
        "extrude",
        "sketch_extrude",
        "revolve",
    ];
    const ALL_TYPES: &[&str] = &[
        "box",
        "cylinder",
        "sphere",
        "cone",
        "extrude",
        "sketch_extrude",
        "revolve",
        "hole",
        "shell",
        "fillet_all",
        "chamfer_all",
        "fillet_edges",
        "chamfer_edges",
        "linear_pattern",
        "mirror",
        "circular_pattern",
    ];
    let type_name = if index == 0 {
        *rng.pick(FIRST_TYPES)
    } else {
        *rng.pick(ALL_TYPES)
    };
    let mut obj = Map::new();
    obj.insert("id".to_string(), json!((index + 1) as u32));
    if rng.chance(2) {
        obj.insert("name".to_string(), json!(random_name(rng)));
    }
    if rng.chance(12) {
        obj.insert("enabled".to_string(), json!(false));
    }
    obj.insert("type".to_string(), json!(type_name));

    let has_mode = !matches!(
        type_name,
        "shell"
            | "fillet_all"
            | "chamfer_all"
            | "fillet_edges"
            | "chamfer_edges"
            | "linear_pattern"
            | "mirror"
            | "circular_pattern"
    );
    if has_mode {
        let mode = if index == 0 {
            "add"
        } else if rng.chance(12) {
            "cut"
        } else {
            *rng.pick(&["add", "cut", "intersect"])
        };
        obj.insert("mode".to_string(), json!(mode));
    }

    match type_name {
        "box" => {
            let size = [
                bounded_f64(rng, 2.0, 10.0),
                bounded_f64(rng, 2.0, 10.0),
                bounded_f64(rng, 2.0, 10.0),
            ];
            let at = bounded_at(rng);
            obj.insert("size".to_string(), json!(size));
            obj.insert("at".to_string(), at);
        }
        "cylinder" | "cone" => {
            let radius = bounded_f64(rng, 1.0, 5.0);
            let height = bounded_f64(rng, 2.0, 10.0);
            let segments: u32 = *rng.pick(&[8u32, 16, 32, 64]);
            let at = bounded_at(rng);
            obj.insert("radius".to_string(), json!(radius));
            obj.insert("height".to_string(), json!(height));
            obj.insert("segments".to_string(), json!(segments));
            obj.insert("at".to_string(), at);
        }
        "sphere" => {
            let radius = bounded_f64(rng, 1.0, 5.0);
            let segments: u32 = *rng.pick(&[8u32, 16, 32, 64]);
            let at = bounded_at(rng);
            obj.insert("radius".to_string(), json!(radius));
            obj.insert("segments".to_string(), json!(segments));
            obj.insert("at".to_string(), at);
        }
        "extrude" => {
            let profile = bounded_profile(rng);
            let height = bounded_f64(rng, 2.0, 10.0);
            let symmetric = rng.chance(3);
            let on_plane = *rng.pick(&["xy", "xz", "yz"]);
            let at = bounded_at(rng);
            obj.insert("profile".to_string(), profile);
            obj.insert("height".to_string(), json!(height));
            obj.insert("symmetric".to_string(), json!(symmetric));
            obj.insert("on_plane".to_string(), json!(on_plane));
            obj.insert("at".to_string(), at);
        }
        "sketch_extrude" => {
            let (points, lines) = if rng.chance(10) {
                (
                    json!([[0.0, 0.0], [4.0, 0.0], [4.0, 4.0]]),
                    json!([[0, 1], [1, 99], [2, 0]]),
                )
            } else {
                (
                    json!([[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]]),
                    json!([[0, 1], [1, 2], [2, 3], [3, 0]]),
                )
            };
            let sketch = json!({"points": points, "lines": lines, "constraints": []});
            let height = bounded_f64(rng, 2.0, 10.0);
            let at = bounded_at(rng);
            obj.insert("sketch".to_string(), sketch);
            obj.insert("height".to_string(), json!(height));
            obj.insert("at".to_string(), at);
        }
        "revolve" => {
            let r0 = bounded_f64(rng, 1.0, 2.0);
            let r1 = bounded_f64(rng, 3.0, 5.0);
            let h = bounded_f64(rng, 2.0, 6.0);
            let profile = json!({
                "type": "polygon",
                "points": [[r0, 0.0], [r1, 0.0], [r1, h], [r0, h]]
            });
            let angle = bounded_f64(rng, 45.0, 360.0);
            let at = bounded_at(rng);
            obj.insert("profile".to_string(), profile);
            obj.insert("angle_deg".to_string(), json!(angle));
            obj.insert("at".to_string(), at);
        }
        "hole" => {
            let radius = bounded_f64(rng, 0.5, 2.5);
            let depth = if index == 0 {
                json!(bounded_f64(rng, 2.0, 8.0))
            } else if rng.chance(2) {
                Value::Null
            } else {
                json!(bounded_f64(rng, 2.0, 8.0))
            };
            let at = bounded_at(rng);
            obj.insert("radius".to_string(), json!(radius));
            obj.insert("depth".to_string(), depth);
            obj.insert("at".to_string(), at);
            if index > 0 {
                obj.insert("mode".to_string(), json!("cut"));
            }
        }
        "shell" => {
            let thickness = bounded_f64(rng, 0.3, 0.8);
            let open_top = rng.chance(2);
            obj.insert("thickness".to_string(), json!(thickness));
            obj.insert("open_top".to_string(), json!(open_top));
        }
        "fillet_all" => {
            let radius = bounded_f64(rng, 0.2, 0.8);
            obj.insert("radius".to_string(), json!(radius));
        }
        "chamfer_all" => {
            let distance = bounded_f64(rng, 0.2, 0.8);
            obj.insert("distance".to_string(), json!(distance));
        }
        "fillet_edges" => {
            let radius = bounded_f64(rng, 0.2, 0.8);
            let edges = bounded_edges(rng);
            obj.insert("radius".to_string(), json!(radius));
            obj.insert("edges".to_string(), edges);
        }
        "chamfer_edges" => {
            let distance = bounded_f64(rng, 0.2, 0.8);
            let edges = bounded_edges(rng);
            obj.insert("distance".to_string(), json!(distance));
            obj.insert("edges".to_string(), edges);
        }
        "linear_pattern" => {
            let of = match rng.below(12) {
                0 if index > 0 => index,
                1 if index > 0 => index + rng.below(4) + 1,
                2 if index > 1 => rng.below(index),
                _ => index.saturating_sub(1),
            };
            let count = match rng.below(10) {
                0 => json!(0u32),
                1 => json!(1u32),
                2 | 3 => json!(4_000_000_000u64),
                4 => json!(4u32),
                _ => json!((2 + rng.below(2)) as u32),
            };
            let (dx, dy, dz) = match rng.below(3) {
                0 => (bounded_f64(rng, 1.0, 4.0), 0.0, 0.0),
                1 => (0.0, bounded_f64(rng, 1.0, 4.0), 0.0),
                _ => (0.0, 0.0, bounded_f64(rng, 1.0, 4.0)),
            };
            obj.insert("of".to_string(), json!(of));
            obj.insert("dx".to_string(), json!(dx));
            obj.insert("dy".to_string(), json!(dy));
            obj.insert("dz".to_string(), json!(dz));
            obj.insert("count".to_string(), count);
        }
        "circular_pattern" => {
            let of = match rng.below(12) {
                0 if index > 0 => index,
                1 if index > 0 => index + rng.below(4) + 1,
                2 if index > 1 => rng.below(index),
                _ => index.saturating_sub(1),
            };
            let count = match rng.below(10) {
                0 => json!(0u32),
                1 => json!(1u32),
                2 | 3 => json!(4_000_000_000u64),
                4 => json!(4u32),
                _ => json!((2 + rng.below(2)) as u32),
            };
            let angle = *rng.pick(&[0.0, 420.0, 90.0, 180.0, 360.0]);
            let at = bounded_at(rng);
            obj.insert("of".to_string(), json!(of));
            obj.insert("count".to_string(), count);
            obj.insert("axis".to_string(), json!(*rng.pick(&["x", "y", "z"])));
            obj.insert("angle_deg".to_string(), json!(angle));
            obj.insert("at".to_string(), at);
        }
        "mirror" => {
            let of = match rng.below(12) {
                0 if index > 0 => index,
                1 if index > 0 => index + rng.below(4) + 1,
                2 if index > 1 => rng.below(index),
                _ => index.saturating_sub(1),
            };
            let plane = *rng.pick(&["yz", "xz", "xy"]);
            let offset = bounded_f64(rng, -2.0, 2.0);
            obj.insert("of".to_string(), json!(of));
            obj.insert("plane".to_string(), json!(plane));
            obj.insert("offset".to_string(), json!(offset));
        }
        _ => unreachable!("all bounded types handled"),
    }
    Value::Object(obj)
}

fn bounded_part_json(rng: &mut Rng) -> String {
    let n = 1 + rng.below(4);
    let mut features: Vec<Value> = (0..n).map(|i| bounded_feature(rng, i)).collect();
    let mut root = Map::new();
    root.insert("schema_version".to_string(), json!(2u32));
    root.insert("name".to_string(), json!(random_name(rng)));
    root.insert("units".to_string(), json!("mm"));
    root.insert("next_feature_id".to_string(), json!((n + 1) as u32));
    if rng.chance(6) {
        let rollback = rng.below(n + 1);
        root.insert("rollback".to_string(), json!(rollback));
    }
    match rng.below(24) {
        0 => {
            if features.len() >= 2 {
                force_duplicate_ids(&mut features);
            }
        }
        1 => {
            root.insert("rollback".to_string(), json!((n + 5) as u32));
        }
        2 => {
            if let Some(first) = features[0].as_object_mut() {
                first.insert("id".to_string(), json!(0u32));
            }
        }
        _ => {}
    }
    root.insert("features".to_string(), Value::Array(features));
    serde_json::to_string(&Value::Object(root)).expect("value → json")
}

fn finite_in(value: f64, lo: f64, hi: f64) -> bool {
    value.is_finite() && (lo..=hi).contains(&value)
}

fn at_safe(at: [f64; 3]) -> bool {
    at.iter().all(|&v| finite_in(v, -1000.0, 1000.0))
}

fn positive_safe(value: f64) -> bool {
    finite_in(value, 0.001, 100.0)
}

fn points_safe(points: &[[f64; 2]], max_points: usize) -> bool {
    points.len() <= max_points
        && points
            .iter()
            .all(|point| point.iter().all(|&v| finite_in(v, -1000.0, 1000.0)))
}

fn profile_safe(profile: &Profile) -> bool {
    match profile {
        Profile::Circle { radius } => positive_safe(*radius),
        Profile::Polygon { points } => points_safe(points, 20),
        Profile::Plate { outer, holes } => {
            points_safe(outer, 20)
                && holes.len() <= 10
                && holes.iter().all(|hole| {
                    positive_safe(hole.radius)
                        && hole.center.iter().all(|&v| finite_in(v, -1000.0, 1000.0))
                })
        }
        Profile::SketchV1 { sketch } => {
            sketch.points.len() <= 20 && sketch.holes.len() <= 10 && sketch.resolve().is_ok()
        }
    }
}

fn selector_safe(selector: &EdgeSelector) -> bool {
    match selector {
        EdgeSelector::Indices { indices } => indices.len() <= 8,
        EdgeSelector::At { at, tol } => at_safe(*at) && finite_in(*tol, 1.0e-9, 1000.0),
        EdgeSelector::Dir { dir, tol } => {
            dir.iter().all(|&v| finite_in(v, -1000.0, 1000.0)) && finite_in(*tol, 1.0e-9, 1000.0)
        }
    }
}

/// Пропускает в `evaluate()` только заведомо дешёвые и численно безопасные
/// детали: иначе «дикие» размеры/координаты и `count = 1000` могут занять
/// секунды в OpenCASCADE.
fn is_eval_safe(part: &Part) -> bool {
    if part.features.len() > 5 {
        return false;
    }
    part.features.iter().all(|feature| match &feature.kind {
        FeatureKind::Box { size, at, .. } => {
            size.iter().all(|&v| finite_in(v, 0.01, 100.0)) && at_safe(*at)
        }
        FeatureKind::Cylinder {
            radius,
            height,
            segments,
            at,
            ..
        }
        | FeatureKind::Cone {
            radius,
            height,
            segments,
            at,
            ..
        } => positive_safe(*radius) && positive_safe(*height) && *segments >= 3 && at_safe(*at),
        FeatureKind::Sphere {
            radius,
            segments,
            at,
            ..
        } => positive_safe(*radius) && *segments >= 3 && at_safe(*at),
        FeatureKind::Extrude {
            profile,
            height,
            on_plane,
            at,
            ..
        } => {
            positive_safe(*height)
                && at_safe(*at)
                && profile_safe(profile)
                && on_plane.as_deref().is_none_or(|plane| {
                    matches!(
                        plane.trim().to_ascii_lowercase().as_str(),
                        "xy" | "xz" | "yz"
                    )
                })
        }
        FeatureKind::SketchExtrude {
            sketch, height, at, ..
        } => {
            positive_safe(*height)
                && at_safe(*at)
                && sketch.points.len() <= 12
                && sketch.lines.len() <= 20
                && sketch.constraints.len() <= 8
                && points_safe(&sketch.points, 12)
        }
        FeatureKind::Revolve {
            profile,
            angle_deg,
            at,
            ..
        } => {
            finite_in(*angle_deg, 0.01, 360.0)
                && at_safe(*at)
                && match profile {
                    Profile::Polygon { points } => points_safe(points, 20),
                    Profile::Circle { radius } => positive_safe(*radius),
                    Profile::Plate { outer, holes } => points_safe(outer, 20) && holes.len() <= 10,
                    Profile::SketchV1 { .. } => false,
                }
        }
        FeatureKind::Hole {
            radius, depth, at, ..
        } => {
            positive_safe(*radius)
                && depth.is_none_or(|d| finite_in(d, 0.01, 1000.0))
                && at_safe(*at)
        }
        FeatureKind::Shell { thickness, .. } => positive_safe(*thickness),
        FeatureKind::FilletAll { radius } => positive_safe(*radius),
        FeatureKind::ChamferAll { distance } => positive_safe(*distance),
        FeatureKind::FilletEdges { radius, edges } => {
            positive_safe(*radius) && selector_safe(edges)
        }
        FeatureKind::ChamferEdges { distance, edges } => {
            positive_safe(*distance) && selector_safe(edges)
        }
        FeatureKind::LinearPattern {
            dx, dy, dz, count, ..
        } => {
            [dx, dy, dz].iter().all(|&&v| finite_in(v, -1000.0, 1000.0))
                && (*count == 0 || *count <= 4 || *count > MAX_PATTERN_COUNT)
        }
        FeatureKind::CircularPattern {
            count,
            at,
            angle_deg,
            ..
        } => {
            at_safe(*at)
                && finite_in(*angle_deg, 0.0, 361.0)
                && (*count == 0 || *count <= 4 || *count > MAX_PATTERN_COUNT)
        }
        FeatureKind::Mirror { plane, offset, .. } => {
            finite_in(*offset, -1000.0, 1000.0)
                && matches!(
                    plane.trim().to_ascii_lowercase().as_str(),
                    "xy" | "xz" | "yz"
                )
        }
        FeatureKind::FaceSketchBoss(boss) => {
            positive_safe(boss.height) && profile_safe(&boss.profile)
        }
        FeatureKind::ThroughAllCut(cut) => {
            at_safe(cut.at)
                && profile_safe(&cut.profile)
                && cut
                    .on_plane
                    .as_deref()
                    .is_none_or(|p| matches!(p, "xy" | "xz" | "yz"))
        }
        FeatureKind::Step { .. } => false,
        FeatureKind::Loft { .. }
        | FeatureKind::Sweep { .. }
        | FeatureKind::Coil { .. }
        | FeatureKind::Thread { .. }
        | FeatureKind::Text { .. }
        | FeatureKind::Rib { .. } => false,
        FeatureKind::Scale { .. } | FeatureKind::Split { .. } | FeatureKind::Offset { .. } => false,
    })
}

#[test]
fn random_parts_never_panic() {
    let mut rng = Rng::new(SEED);
    let mut parsed_ok = 0usize;
    let mut evaluated = 0usize;
    let mut eval_ok = 0usize;
    let mut eval_err = 0usize;

    for case in 0..FUZZ_CASES {
        let json = if case % 2 == 0 || rng.chance(3) {
            wild_part_json(&mut rng)
        } else {
            bounded_part_json(&mut rng)
        };
        let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
            let parsed = Part::from_json(&json);
            if let Ok(part) = &parsed {
                let _ = part.to_json();
                if is_eval_safe(part) {
                    let result = part.evaluate();
                    return (true, true, result.is_ok());
                }
                return (true, false, false);
            }
            (false, false, false)
        }));
        match outcome {
            Ok((ok, did_eval, ok_eval)) => {
                if ok {
                    parsed_ok += 1;
                }
                if did_eval {
                    evaluated += 1;
                    if ok_eval {
                        eval_ok += 1;
                    } else {
                        eval_err += 1;
                    }
                }
            }
            Err(payload) => panic!(
                "паника на кейсе #{case} (seed {SEED:#x}): {}\nвход: {json}",
                panic_message(payload)
            ),
        }
    }

    eprintln!(
        "fuzz_part: кейсов {FUZZ_CASES}, from_json Ok {parsed_ok}, \
         evaluate выполнен {evaluated} (Ok {eval_ok}, Err {eval_err})"
    );
    assert!(parsed_ok >= 30, "слишком мало Ok от from_json: {parsed_ok}");
    assert!(
        evaluated >= 20,
        "слишком мало вызовов evaluate: {evaluated}"
    );
    assert!(eval_ok >= 5, "не встретилось успешных evaluate: {eval_ok}");
    assert!(eval_err >= 1, "не встретилось ошибок evaluate: {eval_err}");
}

#[test]
fn from_json_rejects_empty_features_without_panic() {
    let json = r#"{"schema_version":2,"name":"empty","units":"mm","features":[]}"#;
    let err = parse_no_panic(json).expect_err("пустой features должен отвергаться");
    assert!(
        matches!(err, CadError::InvalidParameter(_)),
        "unexpected error: {err:?}"
    );
}

#[test]
fn from_json_rejects_duplicate_ids_without_panic() {
    let json = r#"{
        "schema_version":2,"name":"dup","units":"mm","next_feature_id":3,
        "features":[
            {"id":1,"type":"box","size":[1,1,1]},
            {"id":1,"type":"box","size":[1,1,1]}
        ]
    }"#;
    let err = parse_no_panic(json).expect_err("дубли id должны отвергаться");
    assert!(
        matches!(err, CadError::InvalidParameter(_)),
        "unexpected error: {err:?}"
    );
}

#[test]
fn from_json_rejects_rollback_beyond_history_without_panic() {
    let json = r#"{
        "schema_version":2,"name":"rb","units":"mm","rollback":99,
        "features":[{"id":1,"type":"box","size":[1,1,1]}]
    }"#;
    let err = parse_no_panic(json).expect_err("rollback=99 должен отвергаться");
    assert!(
        matches!(err, CadError::InvalidParameter(_)),
        "unexpected error: {err:?}"
    );
}

#[test]
fn from_json_next_feature_id_zero_keeps_invariant_without_panic() {
    // Действующий контракт (docs/ideas/timeline.md, tests/timeline.rs):
    // next_feature_id меньше max(id)+1 не ошибка, а поднимается до max(id)+1
    // (поле необязательно в v1 и в старых v2-файлах). Проверяем, что нет
    // паники и инвариант восстановлен; жёсткое отвержение тоже принимаем.
    let json = r#"{
        "schema_version":2,"name":"n0","units":"mm","next_feature_id":0,
        "features":[{"id":5,"type":"box","size":[1,1,1]}]
    }"#;
    match parse_no_panic(json) {
        Ok(part) => assert_eq!(part.next_feature_id, 6),
        Err(CadError::InvalidParameter(_)) => {}
        Err(other) => panic!("неожиданная ошибка: {other:?}"),
    }
}

#[test]
fn from_json_rejects_nan_inf_and_overflow_in_size_without_panic() {
    let cases = [
        r#"{"schema_version":2,"name":"nan","units":"mm","features":[{"id":1,"type":"box","size":[NaN,1,1]}]}"#,
        r#"{"schema_version":2,"name":"nan","units":"mm","features":[{"id":1,"type":"box","size":["NaN",1,1]}]}"#,
        r#"{"schema_version":2,"name":"inf","units":"mm","features":[{"id":1,"type":"box","size":[Infinity,1,1]}]}"#,
        r#"{"schema_version":2,"name":"ninf","units":"mm","features":[{"id":1,"type":"box","size":[-Infinity,1,1]}]}"#,
        r#"{"schema_version":2,"name":"huge","units":"mm","features":[{"id":1,"type":"box","size":[1e400,1,1]}]}"#,
    ];
    for json in cases {
        assert!(
            parse_no_panic(json).is_err(),
            "NaN/Inf/переполнение в size должно отвергаться: {json}"
        );
    }
}

#[test]
fn from_json_rejects_max_u32_id_without_overflow() {
    // id = u32::MAX раньше переполнял max_id + 1 в validate_and_migrate.
    let json = r#"{
        "schema_version":2,"name":"maxid","units":"mm","next_feature_id":0,
        "features":[{"id":4294967295,"type":"box","size":[1,1,1]}]
    }"#;
    let err = parse_no_panic(json).expect_err("id u32::MAX должен отвергаться");
    assert!(
        matches!(err, CadError::InvalidParameter(_)),
        "unexpected error: {err:?}"
    );
}

#[test]
fn evaluate_linear_pattern_with_of_out_of_range_fails() {
    for of in [1u32, 5, 999] {
        let json = format!(
            r#"{{
                "schema_version":2,"name":"pat","units":"mm","next_feature_id":3,
                "features":[
                    {{"id":1,"type":"box","size":[10,10,10],"at":[0,0,0],"mode":"add"}},
                    {{"id":2,"type":"linear_pattern","of":{of},"dx":5.0,"dy":0.0,"dz":0.0,"count":2}}
                ]
            }}"#
        );
        let part = parse_no_panic(&json).expect("структурно валидный JSON");
        assert!(
            evaluate_no_panic(&part, &json).is_err(),
            "linear_pattern с of={of} должен отвергаться"
        );
    }
}

#[test]
fn evaluate_mirror_of_itself_fails() {
    let json = r#"{
        "schema_version":2,"name":"mir","units":"mm","next_feature_id":3,
        "features":[
            {"id":1,"type":"box","size":[10,10,10],"at":[0,0,0],"mode":"add"},
            {"id":2,"type":"mirror","of":1,"plane":"yz","offset":0.0}
        ]
    }"#;
    let part = parse_no_panic(json).expect("структурно валидный JSON");
    assert!(
        evaluate_no_panic(&part, json).is_err(),
        "mirror of=самого себя должен отвергаться"
    );
}

#[test]
fn evaluate_fillet_edges_empty_and_out_of_range_indices_fail() {
    let cases = [
        r#"{
            "schema_version":2,"name":"fe","units":"mm","next_feature_id":3,
            "features":[
                {"id":1,"type":"box","size":[10,10,10],"at":[0,0,0],"mode":"add"},
                {"id":2,"type":"fillet_edges","radius":1.0,"edges":{"indices":[]}}
            ]
        }"#,
        r#"{
            "schema_version":2,"name":"fe","units":"mm","next_feature_id":3,
            "features":[
                {"id":1,"type":"box","size":[10,10,10],"at":[0,0,0],"mode":"add"},
                {"id":2,"type":"fillet_edges","radius":1.0,"edges":{"indices":[999]}}
            ]
        }"#,
    ];
    for json in cases {
        let part = parse_no_panic(json).expect("структурно валидный JSON");
        assert!(
            evaluate_no_panic(&part, json).is_err(),
            "битые indices должны отвергаться: {json}"
        );
    }
}

#[test]
fn evaluate_shell_thicker_than_body_fails() {
    let json = r#"{
        "schema_version":2,"name":"sh","units":"mm","next_feature_id":3,
        "features":[
            {"id":1,"type":"box","size":[10,10,10],"at":[0,0,0],"mode":"add"},
            {"id":2,"type":"shell","thickness":20.0,"open_top":false}
        ]
    }"#;
    let part = parse_no_panic(json).expect("структурно валидный JSON");
    assert!(
        evaluate_no_panic(&part, json).is_err(),
        "shell толщиной больше тела (closed) должен отвергаться"
    );
}

#[test]
fn evaluate_hole_deeper_than_body_fails() {
    // Глубина 100 > высоты тела 10 (сквозной вырез), а радиус 5 на теле
    // 10×10 делит его на несвязные части — булева разность даёт Err.
    // Узкое глубокое отверстие — валидный сквозной вырез; паники нет в обоих.
    let json = r#"{
        "schema_version":2,"name":"hole","units":"mm","next_feature_id":3,
        "features":[
            {"id":1,"type":"box","size":[10,10,10],"at":[0,0,0],"mode":"add"},
            {"id":2,"type":"hole","radius":5.0,"depth":100.0,"at":[0,0,5],"mode":"cut"}
        ]
    }"#;
    let part = parse_no_panic(json).expect("структурно валидный JSON");
    assert!(
        evaluate_no_panic(&part, json).is_err(),
        "отверстие глубже тела, разрезающее тело, должно давать Err"
    );
}

#[test]
fn evaluate_huge_and_zero_pattern_count_fail_fast() {
    for count in [0u64, 4_000_000_000, 4_294_967_295] {
        let json = format!(
            r#"{{
                "schema_version":2,"name":"cnt","units":"mm","next_feature_id":3,
                "features":[
                    {{"id":1,"type":"box","size":[10,10,10],"at":[0,0,0],"mode":"add"}},
                    {{"id":2,"type":"linear_pattern","of":0,"dx":5.0,"dy":0.0,"dz":0.0,"count":{count}}}
                ]
            }}"#
        );
        let part = parse_no_panic(&json).expect("структурно валидный JSON");
        assert!(
            evaluate_no_panic(&part, &json).is_err(),
            "count={count} должен отвергаться до цикла"
        );
    }
}

#[test]
fn examples_roundtrip_preserves_volume() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/parts");
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("каталог examples/parts")
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension().and_then(|ext| ext.to_str()) == Some("json")).then_some(path)
        })
        .collect();
    files.sort();
    assert!(!files.is_empty(), "в examples/parts нет JSON-примеров");
    assert_eq!(
        files.len(),
        19,
        "ожидаются все 19 примеров из examples/parts"
    );

    for path in files {
        let json = fs::read_to_string(&path).expect("чтение примера");
        let original = parse_no_panic(&json)
            .unwrap_or_else(|err| panic!("{}: from_json: {err}", path.display()));
        let before = evaluate_no_panic(&original, &json)
            .unwrap_or_else(|err| panic!("{}: evaluate до round-trip: {err}", path.display()));

        let encoded = original
            .to_json()
            .unwrap_or_else(|err| panic!("{}: to_json: {err}", path.display()));
        let decoded = parse_no_panic(&encoded)
            .unwrap_or_else(|err| panic!("{}: from_json после to_json: {err}", path.display()));
        assert_eq!(
            original,
            decoded,
            "{}: to_json → from_json потерял данные",
            path.display()
        );
        let after = evaluate_no_panic(&decoded, &encoded)
            .unwrap_or_else(|err| panic!("{}: evaluate после round-trip: {err}", path.display()));

        let va = before.volume();
        let vb = after.volume();
        assert!(
            va.is_finite() && vb.is_finite(),
            "{}: неконечный объём {va} / {vb}",
            path.display()
        );
        let scale = va.abs().max(1.0);
        assert!(
            (va - vb).abs() <= 1.0e-9 * scale,
            "{}: объём изменился {va} → {vb}",
            path.display()
        );
    }
}
