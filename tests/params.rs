//! Тесты именованных параметров и выражений: парсер/вычислитель, `Part`,
//! MCP-инструмент `set_parameters` и CLI `qc params`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use qubite_cad::error::CadError;
use qubite_cad::expr::{
    self, MAX_PARAMETER_DEPTH, MAX_PARAMETERS, ParamValue, resolve_parameters,
    resolve_parameters_detailed,
};
use qubite_cad::part::Part;
use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_qubite-cad");

fn no_vars() -> BTreeMap<String, f64> {
    BTreeMap::new()
}

fn vars(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
    pairs
        .iter()
        .map(|(name, value)| (name.to_string(), *value))
        .collect()
}

fn eval(source: &str) -> f64 {
    expr::evaluate(source, &no_vars()).unwrap_or_else(|err| panic!("{source}: {err}"))
}

fn eval_vars(source: &str, pairs: &[(&str, f64)]) -> f64 {
    expr::evaluate(source, &vars(pairs)).unwrap_or_else(|err| panic!("{source}: {err}"))
}

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("qc-params-{}-{tag}-{n}", std::process::id()));
    fs::create_dir_all(&dir).expect("создать временный каталог");
    dir
}

fn run(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .output()
        .expect("запустить бинарь qc")
}

fn assert_exit(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn as_arg(path: &Path) -> &str {
    path.to_str().expect("путь — валидный UTF-8")
}

// ==================== Движок выражений ====================

#[test]
fn expr_numbers_operators_precedence() {
    assert!((eval("40") - 40.0).abs() < 1e-12);
    assert!((eval("2.5") - 2.5).abs() < 1e-12);
    assert!((eval(".5") - 0.5).abs() < 1e-12);
    assert!((eval("1e-3") - 0.001).abs() < 1e-15);
    assert!((eval("2 + 3 * 4") - 14.0).abs() < 1e-12);
    assert!((eval("(2 + 3) * 4") - 20.0).abs() < 1e-12);
    assert!((eval("10 - 3 - 2") - 5.0).abs() < 1e-12);
    assert!((eval("12 / 4 / 3") - 1.0).abs() < 1e-12);
    assert!((eval("2 ^ 3 ^ 2") - 512.0).abs() < 1e-9);
    assert!((eval("-2^2") + 4.0).abs() < 1e-12);
    assert!((eval("(-2)^2") - 4.0).abs() < 1e-12);
    assert!((eval("2^-2") - 0.25).abs() < 1e-12);
    assert!((eval("+5") - 5.0).abs() < 1e-12);
    assert!((eval("--5") - 5.0).abs() < 1e-12);
}

#[test]
fn expr_functions_and_constants() {
    assert!((eval("sqrt(16)") - 4.0).abs() < 1e-12);
    assert!((eval("sqrt(2)") - std::f64::consts::SQRT_2).abs() < 1e-12);
    assert!((eval("abs(-7.5)") - 7.5).abs() < 1e-12);
    assert!((eval("min(3, 7, 5)") - 3.0).abs() < 1e-12);
    assert!((eval("max(3, 7, 5)") - 7.0).abs() < 1e-12);
    assert!((eval("floor(2.9)") - 2.0).abs() < 1e-12);
    assert!((eval("ceil(2.1)") - 3.0).abs() < 1e-12);
    assert!((eval("round(2.5)") - 3.0).abs() < 1e-12);
    // Тригонометрия в градусах.
    assert!((eval("sin(30)") - 0.5).abs() < 1e-12);
    assert!((eval("cos(60)") - 0.5).abs() < 1e-12);
    assert!((eval("tan(45)") - 1.0).abs() < 1e-12);
    assert!((eval("atan2(1, 1)") - 45.0).abs() < 1e-12);
    assert!((eval("pi") - std::f64::consts::PI).abs() < 1e-12);
    assert!((eval("2 * pi") - 2.0 * std::f64::consts::PI).abs() < 1e-12);
}

#[test]
fn expr_variables_and_combinations() {
    assert!(
        (eval_vars("width / 2 + wall", &[("width", 40.0), ("wall", 2.5)]) - 22.5).abs() < 1e-12
    );
    assert!((eval_vars("sqrt(2) * 10", &[]) - 14.142135623730951).abs() < 1e-12);
    assert!((eval_vars("min(width, 50)", &[("width", 80.0)]) - 50.0).abs() < 1e-12);
    assert!((eval_vars("max(width, 50)", &[("width", 80.0)]) - 80.0).abs() < 1e-12);
}

#[test]
fn expr_errors_have_codes_and_positions() {
    let err = expr::evaluate("widht / 2", &vars(&[("width", 10.0)])).unwrap_err();
    assert_eq!(err.code, "E030", "{err}");
    assert!(err.to_string().contains("колонка 1"), "{err}");
    assert!(err.to_string().contains("width"), "{err}");

    let err = expr::evaluate("1 / (2 - 2)", &no_vars()).unwrap_err();
    assert_eq!(err.code, "E032", "{err}");
    assert!(err.to_string().contains("деление на ноль"), "{err}");

    let err = expr::evaluate("sqrt(-1)", &no_vars()).unwrap_err();
    assert_eq!(err.code, "E032", "{err}");

    let err = expr::evaluate("2 +", &no_vars()).unwrap_err();
    assert_eq!(err.code, "E036", "{err}");
    assert!(err.to_string().contains("колонка"), "{err}");

    let err = expr::evaluate("   ", &no_vars()).unwrap_err();
    assert_eq!(err.code, "E035", "{err}");

    let err = expr::evaluate("foo(2)", &no_vars()).unwrap_err();
    assert_eq!(err.code, "E036", "{err}");

    let err = expr::evaluate("sqrt(1, 2)", &no_vars()).unwrap_err();
    assert_eq!(err.code, "E036", "{err}");

    let err = expr::evaluate("1/0", &no_vars()).unwrap_err();
    assert_eq!(err.code, "E032", "{err}");

    // Мусор не паникует.
    for garbage in ["(((", "1 + * 2", "@", "1..2", "2^", "min(", "1e", ")", "'"] {
        let result = expr::parse(garbage);
        if let Ok(ast) = result {
            let _ = ast.evaluate(&no_vars());
        } else {
            assert_eq!(result.unwrap_err().code, "E036", "{garbage}");
        }
    }
}

#[test]
fn resolve_parameters_handles_dependencies_and_errors() {
    let params: BTreeMap<String, ParamValue> = [
        ("width".to_string(), ParamValue::Number(80.0)),
        (
            "hole".to_string(),
            ParamValue::Text("width / 4".to_string()),
        ),
        ("boss".to_string(), ParamValue::Text("hole + 2".to_string())),
    ]
    .into_iter()
    .collect();
    let resolved = resolve_parameters(&params).expect("таблица разрешается");
    assert_eq!(resolved["width"], 80.0);
    assert_eq!(resolved["hole"], 20.0);
    assert_eq!(resolved["boss"], 22.0);

    // Вперёд по ссылке и порядок объявления не важны.
    let forward: BTreeMap<String, ParamValue> = [
        ("a".to_string(), ParamValue::Text("b * 2".to_string())),
        ("b".to_string(), ParamValue::Text("c + 1".to_string())),
        ("c".to_string(), ParamValue::Number(4.0)),
    ]
    .into_iter()
    .collect();
    let resolved = resolve_parameters(&forward).expect("ссылки вперёд разрешены");
    assert_eq!(resolved["a"], 10.0);
    assert_eq!(resolved["b"], 5.0);

    // Цикл A = B + 1, B = A + 1.
    let cycle: BTreeMap<String, ParamValue> = [
        ("A".to_string(), ParamValue::Text("B + 1".to_string())),
        ("B".to_string(), ParamValue::Text("A + 1".to_string())),
    ]
    .into_iter()
    .collect();
    let err = resolve_parameters(&cycle).expect_err("цикл обязан быть ошибкой");
    assert_eq!(err.code, "E031", "{err}");
    assert!(err.to_string().contains("→"), "{err}");
    assert!(
        err.to_string().contains('A') && err.to_string().contains('B'),
        "{err}"
    );
    let detailed = resolve_parameters_detailed(&cycle);
    assert!(detailed.values.is_empty());
    assert_eq!(detailed.errors.len(), 2);
    assert!(detailed.errors.values().all(|e| e.code == "E031"));

    // Неизвестный параметр в таблице.
    let unknown: BTreeMap<String, ParamValue> = [
        ("width".to_string(), ParamValue::Number(10.0)),
        (
            "hole".to_string(),
            ParamValue::Text("widht / 2".to_string()),
        ),
    ]
    .into_iter()
    .collect();
    let err = resolve_parameters(&unknown).unwrap_err();
    assert_eq!(err.code, "E030", "{err}");
    assert!(err.to_string().contains("widht"), "{err}");

    // Деление на ноль в параметре.
    let div0: BTreeMap<String, ParamValue> = [
        ("t".to_string(), ParamValue::Number(6.0)),
        (
            "d".to_string(),
            ParamValue::Text("width / (t - 6)".to_string()),
        ),
        ("width".to_string(), ParamValue::Number(10.0)),
    ]
    .into_iter()
    .collect();
    let err = resolve_parameters(&div0).unwrap_err();
    assert_eq!(err.code, "E032", "{err}");

    // Недопустимое/зарезервированное/пустое.
    let bad_name: BTreeMap<String, ParamValue> = [("2x".to_string(), ParamValue::Number(1.0))]
        .into_iter()
        .collect();
    assert_eq!(resolve_parameters(&bad_name).unwrap_err().code, "E034");
    let reserved: BTreeMap<String, ParamValue> = [("pi".to_string(), ParamValue::Number(1.0))]
        .into_iter()
        .collect();
    assert_eq!(resolve_parameters(&reserved).unwrap_err().code, "E033");
    let empty: BTreeMap<String, ParamValue> =
        [("width".to_string(), ParamValue::Text("  ".to_string()))]
            .into_iter()
            .collect();
    assert_eq!(resolve_parameters(&empty).unwrap_err().code, "E035");
}

fn chain_params(len: usize) -> BTreeMap<String, ParamValue> {
    (0..len)
        .map(|i| {
            let name = format!("p{i:05}");
            let value = if i + 1 == len {
                ParamValue::Number(0.0)
            } else {
                ParamValue::Text(format!("p{:05} + 1", i + 1))
            };
            (name, value)
        })
        .collect()
}

#[test]
fn param_chain_within_limit_resolves() {
    let mut params = BTreeMap::new();
    params.insert("p0".to_string(), ParamValue::Number(1.0));
    for i in 1..=MAX_PARAMETER_DEPTH {
        params.insert(format!("p{i}"), ParamValue::Text(format!("p{} + 1", i - 1)));
    }
    let resolved = resolve_parameters(&params).expect("цепочка длиной в предел разрешается");
    assert_eq!(
        resolved[&format!("p{MAX_PARAMETER_DEPTH}")],
        1.0 + MAX_PARAMETER_DEPTH as f64
    );
}

#[test]
fn param_chain_depth_limit_rejects_without_panic() {
    // Зависимости идут «вперёд» по алфавиту: первый параметр тянет всю
    // цепочку и упирается в предел глубины, а не в мемоизацию соседей.
    let params = chain_params(MAX_PARAMETER_DEPTH + 50);
    let err = resolve_parameters(&params).expect_err("цепочка длиннее предела");
    assert_eq!(err.code, "E037", "{err}");
    assert!(err.message.contains("цепочка"), "{err}");
    let detailed = resolve_parameters_detailed(&params);
    assert!(detailed.fatal.is_none());
    assert!(!detailed.errors.is_empty());
    assert!(detailed.errors.values().all(|err| err.code == "E037"));
    assert_eq!(detailed.errors[&"p00000".to_string()].code, "E037");
}

#[test]
fn param_chain_1000_and_20k_do_not_overflow_stack() {
    // 1000 звеньев: отказ по глубине (256), но без stack overflow/паники.
    let chain_1000 = chain_params(1000);
    let err = resolve_parameters(&chain_1000).expect_err("глубокая цепочка отклоняется");
    assert_eq!(err.code, "E037", "{err}");

    // 20 000 звеньев: отказ по пределу числа параметров, без паники.
    let chain_20k = chain_params(20_000);
    let err = resolve_parameters(&chain_20k).expect_err("слишком большая таблица отклоняется");
    assert_eq!(err.code, "E037", "{err}");
    assert!(err.message.contains("предел"), "{err}");
    assert!(err.message.contains("параметров"), "{err}");
    let detailed = resolve_parameters_detailed(&chain_20k);
    assert!(detailed.values.is_empty());
    assert!(detailed.errors.is_empty());
    assert!(detailed.fatal.is_some());
}

#[test]
fn param_table_limit_is_exact_and_does_not_break_existing_tables() {
    let mut params: BTreeMap<String, ParamValue> = (0..MAX_PARAMETERS)
        .map(|i| (format!("v{i}"), ParamValue::Number(i as f64)))
        .collect();
    let resolved = resolve_parameters(&params).expect("ровно предел параметров допустим");
    assert_eq!(resolved.len(), MAX_PARAMETERS);
    assert_eq!(
        resolved[&format!("v{}", MAX_PARAMETERS - 1)],
        (MAX_PARAMETERS - 1) as f64
    );

    params.insert("extra".to_string(), ParamValue::Number(1.0));
    let err = resolve_parameters(&params).expect_err("предел + 1 параметр обязан упасть");
    assert_eq!(err.code, "E037", "{err}");
}

// ==================== Part ====================

const PARAMETRIC_PART: &str = r#"{
  "schema_version": 2,
  "name": "plate",
  "units": "mm",
  "parameters": {
    "wall": 2.5,
    "width": 80,
    "hole": "width/4"
  },
  "features": [
    {"id": 1, "name": "plate", "type": "box", "size": ["width", "width", 6], "at": [0, 0, 3], "mode": "add"},
    {"id": 2, "name": "bore", "type": "cylinder", "radius": "hole", "height": 8, "at": [0, 0, 0], "mode": "cut"}
  ]
}"#;

fn expected_volume(width: f64, height: f64, thickness: f64) -> f64 {
    let radius = width / 4.0;
    width * height * thickness - std::f64::consts::PI * radius * radius * thickness
}

#[test]
fn part_with_parameters_evaluates_and_preserves_expressions() {
    let part = Part::from_json(PARAMETRIC_PART).expect("деталь с выражениями разбирается");
    assert_eq!(part.parameters.len(), 3);
    assert_eq!(
        part.parameters["hole"],
        ParamValue::Text("width/4".to_string())
    );

    let solid = part.evaluate().expect("деталь строится");
    let expected = expected_volume(80.0, 80.0, 6.0);
    assert!(
        (solid.volume() - expected).abs() < 0.5,
        "объём {} ≠ {expected}",
        solid.volume()
    );

    // to_json сохраняет выражения и параметры, повторная загрузка даёт ту же деталь.
    let encoded = part.to_json().expect("сериализация");
    let value: Value = serde_json::from_str(&encoded).expect("валидный JSON");
    assert_eq!(value["parameters"]["hole"], "width/4");
    assert_eq!(value["features"][0]["size"][0], "width");
    assert_eq!(value["features"][1]["radius"], "hole");
    let decoded = Part::from_json(&encoded).expect("повторный разбор");
    assert_eq!(part, decoded);
    let volume2 = decoded.evaluate().expect("повторная сборка").volume();
    assert!((volume2 - expected).abs() < 0.5);
}

#[test]
fn part_set_parameters_recomputes_features_and_is_transactional() {
    let mut part = Part::from_json(PARAMETRIC_PART).expect("разбор");
    let mut params = part.parameters.clone();
    params.insert("width".to_string(), ParamValue::Number(60.0));
    part.set_parameters(params).expect("пересчёт параметров");
    assert_eq!(part.resolved_parameters().unwrap()["hole"], 15.0);
    let solid = part.evaluate().expect("сборка после смены width");
    let expected = expected_volume(60.0, 60.0, 6.0);
    assert!(
        (solid.volume() - expected).abs() < 0.5,
        "объём {} ≠ {expected}",
        solid.volume()
    );

    // Ошибка цикла не меняет деталь.
    let before = part.clone();
    let mut bad = part.parameters.clone();
    bad.insert(
        "width".to_string(),
        ParamValue::Text("hole * 4".to_string()),
    );
    let err = part
        .set_parameters(bad)
        .expect_err("цикл должен отклоняться");
    assert!(
        matches!(err, CadError::InvalidParameter(ref message) if message.contains("E031")),
        "{err}"
    );
    assert_eq!(part, before);
}

#[test]
fn part_rejects_unknown_and_bad_expressions_with_path() {
    let unknown = PARAMETRIC_PART.replace("\"width\", \"width\"", "\"widht\", \"width\"");
    let err = Part::from_json(&unknown).expect_err("неизвестный параметр");
    let message = err.to_string();
    assert!(message.contains("E030"), "{message}");
    assert!(message.contains("features[0].size[0]"), "{message}");

    let cycle = r#"{
      "schema_version": 2, "name": "c", "units": "mm",
      "parameters": {"a": "b + 1", "b": "a + 1"},
      "features": [{"id": 1, "type": "box", "size": [10, 10, 10]}]
    }"#;
    let err = Part::from_json(cycle).expect_err("цикл параметров");
    assert!(err.to_string().contains("E031"), "{err}");

    // Старый файл без parameters читается и не приобретает поле parameters.
    let old = r#"{"schema_version": 1, "name": "old", "units": "mm",
        "features": [{"type": "box", "size": [10, 10, 10]}]}"#;
    let part = Part::from_json(old).expect("старый файл");
    assert!(part.parameters.is_empty());
    let encoded = part.to_json().expect("сериализация");
    assert!(!encoded.contains("parameters"), "{encoded}");
}

#[test]
fn part_from_json_deep_parameter_chain_returns_invalid_parameter() {
    let mut parameters = serde_json::Map::new();
    for i in 0..20_000 {
        let name = format!("p{i:05}");
        let value = if i == 19_999 {
            json!(0)
        } else {
            json!(format!("p{:05} + 1", i + 1))
        };
        parameters.insert(name, value);
    }
    let doc = json!({
        "schema_version": 2,
        "name": "deep",
        "units": "mm",
        "parameters": parameters,
        "features": [{"id": 1, "type": "box", "size": [10, 10, 10]}]
    });
    let text = serde_json::to_string(&doc).expect("сериализация");
    let err = Part::from_json(&text).expect_err("глубокая таблица параметров отклоняется");
    assert!(
        matches!(err, CadError::InvalidParameter(ref message) if message.contains("E037")),
        "{err}"
    );
}

// ==================== CLI qc params ====================

fn write_part_file(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).expect("записать part.json");
    path
}

#[test]
fn cli_params_list_set_eval() {
    let dir = temp_dir("cli");
    let path = write_part_file(&dir, "plate.json", PARAMETRIC_PART);
    let p = as_arg(&path);

    // list --json
    let output = run(&["params", "list", p, "--json"]);
    assert_exit(&output, 0);
    let value: Value = serde_json::from_slice(&output.stdout).expect("params list --json");
    assert_eq!(value["command"], "params");
    assert_eq!(value["action"], "list");
    assert_eq!(value["ok"], true);
    let rows = value["parameters"].as_array().expect("parameters");
    let row = |name: &str| {
        rows.iter()
            .find(|row| row["name"] == name)
            .unwrap_or_else(|| panic!("нет параметра {name}: {value}"))
    };
    assert!((row("width")["value"].as_f64().unwrap() - 80.0).abs() < 1e-9);
    assert!((row("hole")["value"].as_f64().unwrap() - 20.0).abs() < 1e-9);
    assert_eq!(row("hole")["expression"], "width/4");

    // list текстом
    let output = run(&["params", "list", p]);
    assert_exit(&output, 0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("width"), "{stdout}");
    assert!(stdout.contains("width/4"), "{stdout}");
    assert!(stdout.contains("20"), "{stdout}");

    // set обновляет параметр, сохраняя выражения и остальные поля.
    let output = run(&["params", "set", p, "width=60"]);
    assert_exit(&output, 0);
    let text = fs::read_to_string(&path).expect("прочитать part.json");
    let saved: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(saved["parameters"]["width"], json!(60.0));
    assert_eq!(saved["parameters"]["hole"], "width/4");
    assert_eq!(saved["features"][0]["size"][0], "width");
    assert_eq!(saved["features"][1]["radius"], "hole");

    // eval показывает пересчитанное значение.
    let output = run(&["params", "eval", p, "hole", "--json"]);
    assert_exit(&output, 0);
    let eval_value: Value = serde_json::from_slice(&output.stdout).expect("eval --json");
    assert_eq!(eval_value["name"], "hole");
    assert!((eval_value["value"].as_f64().unwrap() - 15.0).abs() < 1e-9);

    // set выражения
    let output = run(&["params", "set", p, "hole=width/3"]);
    assert_exit(&output, 0);
    let output = run(&["params", "eval", p, "hole"]);
    assert_exit(&output, 0);
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("20"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );

    // eval всех параметров
    let output = run(&["params", "eval", p, "--json"]);
    assert_exit(&output, 0);
    let all: Value = serde_json::from_slice(&output.stdout).expect("eval all");
    assert!((all["parameters"]["wall"].as_f64().unwrap() - 2.5).abs() < 1e-9);

    // set с циклом отклоняется и файл не меняется.
    let before = fs::read_to_string(&path).expect("прочитать");
    let output = run(&["params", "set", p, "width=hole*4"]);
    assert_exit(&output, 2);
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("E031"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read_to_string(&path).expect("прочитать"), before);

    // list с ошибкой возвращает код 2 и всё равно печатает строки.
    let bad_path = write_part_file(
        &dir,
        "bad.json",
        r#"{"schema_version": 2, "name": "bad", "units": "mm",
            "parameters": {"a": "b + 1", "b": "a + 1"},
            "features": [{"id": 1, "type": "box", "size": [10, 10, 10]}]}"#,
    );
    let output = run(&["params", "list", as_arg(&bad_path)]);
    assert_exit(&output, 2);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("E031"), "{stdout}");
    assert!(stdout.contains('a') && stdout.contains('b'), "{stdout}");

    let _ = fs::remove_dir_all(&dir);
}
