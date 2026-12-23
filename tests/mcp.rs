//! Интеграционный тест MCP-сервера `qc-mcp` (feature `mcp`).
//!
//! Запускает бинарь с `--root <временный каталог>` и гоняет реальный JSON-RPC
//! по stdio: initialize → ping → tools/list → new_part → add_feature → evaluate →
//! list_features → export_step → export_stl → render_snapshot → ошибка и откат.
//! GUI не требуется; если wgpu-адаптера нет, шаг рендера честно пропускается.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use qubite_cad::Solid;
use qubite_cad::cadrum::DVec3;
use qubite_cad::io;
use qubite_cad::part::Part;

/// Уникальный временный каталог в `std::env::temp_dir()`.
fn scratch_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("время до эпохи")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("qc-mcp-{name}-{}-{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("создать временный каталог");
    dir
}

struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Client {
    fn spawn(root: &Path) -> Self {
        Self::spawn_with_limit(root, None)
    }

    fn spawn_with_limit(root: &Path, limit: Option<u64>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_qc-mcp"));
        command.arg("--root").arg(root);
        if let Some(limit) = limit {
            command.env("QC_MCP_MAX_MSG_BYTES", limit.to_string());
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("запустить qc-mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin: Some(stdin),
            stdout,
            next_id: 1,
        }
    }

    fn write_line(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin открыт");
        writeln!(stdin, "{line}").expect("записать запрос");
        stdin.flush().expect("flush stdin");
    }

    fn read_response(&mut self) -> Value {
        let mut line = String::new();
        let read = self.stdout.read_line(&mut line).expect("прочитать ответ");
        assert!(read > 0, "сервер закрыл stdout до ответа");
        serde_json::from_str(&line)
            .unwrap_or_else(|err| panic!("ответ не JSON: {err}; строка: {line}"))
    }

    fn send_raw(&mut self, request: &Value) -> Value {
        let line = serde_json::to_string(request).expect("сериализовать запрос");
        self.write_line(&line);
        self.read_response()
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
    }

    fn notify(&mut self, method: &str, params: Value) {
        let line = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .expect("сериализовать уведомление");
        self.write_line(&line);
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let response = self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        assert_eq!(
            response["jsonrpc"], "2.0",
            "ответ не JSON-RPC 2.0: {response}"
        );
        assert!(
            response.get("error").is_none(),
            "tools/call {name} вернул JSON-RPC-ошибку: {response}"
        );
        response["result"].clone()
    }

    fn shutdown(mut self) {
        self.stdin.take();
        let status = self.child.wait().expect("дождаться qc-mcp");
        assert!(status.success(), "qc-mcp завершился с ошибкой: {status}");
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn structured(result: &Value) -> &Value {
    result
        .get("structuredContent")
        .unwrap_or_else(|| panic!("нет structuredContent: {result}"))
}

fn volume_of(result: &Value) -> f64 {
    structured(result)["evaluation"]["geometry"]["volume_mm3"]
        .as_f64()
        .unwrap_or_else(|| panic!("нет evaluation.geometry.volume_mm3: {result}"))
}

fn revision_of(result: &Value) -> u64 {
    structured(result)["revision"]
        .as_u64()
        .unwrap_or_else(|| panic!("нет revision в ответе: {result}"))
}

fn feature_types(result: &Value) -> Vec<String> {
    structured(result)["features"]
        .as_array()
        .expect("features")
        .iter()
        .map(|feature| feature["type"].as_str().expect("тип фичи").to_string())
        .collect()
}

#[test]
fn mcp_advanced_features_loft_sweep_coil() {
    let root = scratch_dir("advanced");
    let mut client = Client::spawn(&root);

    let u_len = 15.0 + 5.0 * std::f64::consts::FRAC_PI_2 + 5.0;
    let coil_len = 6.0 * ((2.0 * std::f64::consts::PI * 10.0).powi(2) + 9.0).sqrt();
    let cases = [
        (
            "loft",
            json!({
                "type": "loft", "mode": "add", "ruled": false,
                "sections": [
                    { "profile": { "type": "circle", "radius": 20 }, "at": [0, 0, 0] },
                    { "profile": { "type": "circle", "radius": 20 }, "at": [0, 0, 30] }
                ]
            }),
            std::f64::consts::PI * 400.0 * 30.0,
            0.01,
        ),
        (
            "sweep",
            json!({
                "type": "sweep", "mode": "add",
                "profile": { "type": "circle", "radius": 3 },
                "path": {
                    "type": "polyline",
                    "points": [[0, 0, 0], [0, 20, 0], [10, 20, 0]],
                    "corner_radius": 5
                },
                "frame": { "type": "up", "axis": [0, 0, 1] }
            }),
            std::f64::consts::PI * 9.0 * u_len,
            0.05,
        ),
        (
            "coil",
            json!({
                "type": "coil", "mode": "add",
                "radius": 10, "wire_radius": 1.0, "pitch": 3.0, "turns": 6.0,
                "at": [0, 0, 0], "axis": "z", "handedness": "right"
            }),
            std::f64::consts::PI * coil_len,
            0.03,
        ),
    ];

    for (name, feature, expected, tol) in cases {
        let created = client.call("new_part", json!({ "name": name }));
        assert_eq!(created["isError"], false, "new_part {name}: {created}");
        let part_id = structured(&created)["part_id"]
            .as_str()
            .expect("part_id")
            .to_string();

        let added = client.call(
            "add_feature",
            json!({ "part_id": part_id, "feature": feature, "check": true }),
        );
        assert_eq!(added["isError"], false, "add_feature {name}: {added}");

        let evaluated = client.call("evaluate", json!({ "part_id": part_id }));
        assert_eq!(evaluated["isError"], false, "evaluate {name}: {evaluated}");
        let volume = structured(&evaluated)["geometry"]["volume_mm3"]
            .as_f64()
            .expect("volume_mm3");
        assert!(
            (volume - expected).abs() <= expected * tol,
            "{name}: объём {volume} != {expected} (±{}%)",
            tol * 100.0
        );

        let validated = client.call("validate", json!({ "part_id": part_id }));
        assert_eq!(validated["isError"], false, "validate {name}: {validated}");
        assert_eq!(
            structured(&validated)["verdict"],
            "ok",
            "validate {name}: {validated}"
        );
    }

    // Ошибка валидации новой фичи: шаг coil меньше диаметра провода.
    let created = client.call("new_part", json!({ "name": "bad-coil" }));
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();
    let bad = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": {
                "type": "coil", "radius": 10, "wire_radius": 1.0, "pitch": 1.5, "turns": 6
            }
        }),
    );
    assert_eq!(bad["isError"], true, "pitch < 2*wire_radius: {bad}");
    assert_eq!(structured(&bad)["error"]["code"], "E_ARG");

    client.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mcp_import_step_scenario() {
    let root = scratch_dir("import-step");
    fs::create_dir_all(root.join("in")).expect("создать in");
    let cube = Solid::cube(
        DVec3::new(-10.0, -10.0, -10.0),
        DVec3::new(10.0, 10.0, 10.0),
    );
    io::export_step(&cube, &root.join("in").join("block.stp")).expect("экспорт STEP");

    let mut client = Client::spawn(&root);
    let imported = client.call(
        "import_step",
        json!({ "path": "in/block.stp", "name": "imported" }),
    );
    assert_eq!(imported["isError"], false, "import_step: {imported}");
    let sc = structured(&imported);
    assert_eq!(sc["name"], "imported");
    let part_id = sc["part_id"].as_str().expect("part_id").to_string();
    let volume = sc["geometry"]["volume_mm3"].as_f64().expect("volume");
    assert!((volume - 8000.0).abs() < 1e-4, "объём импорта: {volume}");
    let size = sc["geometry"]["size_mm"].as_array().expect("size_mm");
    for value in size {
        assert!((value.as_f64().unwrap() - 20.0).abs() < 1e-6, "{sc}");
    }
    assert!((sc["volume_mm3"].as_f64().unwrap() - 8000.0).abs() < 1e-4);

    let listed = client.call("list_features", json!({ "part_id": part_id }));
    assert_eq!(feature_types(&listed), vec!["step".to_string()]);

    // Поверх импортированного тела можно добавить вырез и экспортировать.
    let cut = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": {
                "type": "cylinder",
                "radius": 4,
                "height": 30,
                "at": [0, 0, -15],
                "mode": "cut"
            }
        }),
    );
    assert_eq!(cut["isError"], false, "add_feature cut: {cut}");
    let expected = 8000.0 - std::f64::consts::PI * 16.0 * 20.0;
    let after = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(after["isError"], false, "evaluate: {after}");
    let after_volume = structured(&after)["geometry"]["volume_mm3"]
        .as_f64()
        .expect("volume");
    assert!((after_volume - expected).abs() < 0.5, "{after}");

    let exported_step = client.call(
        "export_step",
        json!({ "part_id": part_id, "path": "out/imported.step" }),
    );
    assert_eq!(exported_step["isError"], false, "{exported_step}");
    let step_text = fs::read_to_string(root.join("out").join("imported.step")).expect("STEP");
    assert!(step_text.starts_with("ISO-10303-21;"));
    let exported_stl = client.call(
        "export_stl",
        json!({ "part_id": part_id, "path": "out/imported.stl", "tolerance_mm": 0.1 }),
    );
    assert_eq!(exported_stl["isError"], false, "{exported_stl}");
    assert!(root.join("out").join("imported.stl").is_file());

    // Путь за пределы sandbox и отсутствующий файл — доменные ошибки.
    let escape = client.call("import_step", json!({ "path": "../outside.stp" }));
    assert_eq!(escape["isError"], true, "побег из sandbox: {escape}");
    assert_eq!(structured(&escape)["error"]["code"], "E_PATH");
    let missing = client.call("import_step", json!({ "path": "in/missing.stp" }));
    assert_eq!(missing["isError"], true, "нет файла: {missing}");
    assert_eq!(structured(&missing)["error"]["code"], "E_NOT_FOUND");

    // Сохранение в подкаталог пересчитывает относительный путь STEP,
    // повторное открытие с диска находит файл.
    let saved = client.call(
        "save_part",
        json!({ "part_id": part_id, "path": "out/nested/part.json" }),
    );
    assert_eq!(saved["isError"], false, "save_part: {saved}");
    let opened = client.call("open_part", json!({ "path": "out/nested/part.json" }));
    assert_eq!(opened["isError"], false, "open_part: {opened}");
    let evaluated = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(
        evaluated["isError"], false,
        "evaluate после открытия: {evaluated}"
    );
    let reopened = Part::from_file(&root.join("out").join("nested").join("part.json"))
        .expect("part.json читается с диска");
    let reopened_volume = reopened
        .evaluate()
        .expect("относительный путь STEP")
        .volume();
    assert!(
        (reopened_volume - expected).abs() < 0.5,
        "{reopened_volume}"
    );

    client.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mcp_step_feature_path_is_sandboxed() {
    let root = scratch_dir("step-sandbox");
    fs::create_dir_all(root.join("in")).expect("создать in");
    let cube = Solid::cube(
        DVec3::new(-10.0, -10.0, -10.0),
        DVec3::new(10.0, 10.0, 10.0),
    );
    io::export_step(&cube, &root.join("in").join("block.stp")).expect("экспорт STEP в root");

    let outside_dir = scratch_dir("step-outside");
    let outside_step = outside_dir.join("secret.stp");
    io::export_step(&cube, &outside_step).expect("экспорт STEP вне root");
    let outside_arg = outside_step.to_string_lossy().into_owned();

    let mut client = Client::spawn(&root);
    let created = client.call("new_part", json!({ "name": "sandbox" }));
    assert_eq!(created["isError"], false, "{created}");
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();

    // Абсолютный путь вне root — отказ без раскрытия существования файла.
    let absolute = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "step", "path": outside_arg }
        }),
    );
    assert_eq!(absolute["isError"], true, "абсолютный путь: {absolute}");
    let absolute_error = &structured(&absolute)["error"];
    assert_eq!(absolute_error["code"], "E_PATH");
    let absolute_message = absolute_error["message"].as_str().unwrap_or("");
    assert!(
        !absolute_message.contains("secret") && !absolute_message.contains("не найден"),
        "ошибка не должна раскрывать файл: {absolute_message}"
    );

    // «../» за пределы root — отказ.
    let escape = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "step", "path": "../secret.stp" }
        }),
    );
    assert_eq!(escape["isError"], true, "../ путь: {escape}");
    assert_eq!(structured(&escape)["error"]["code"], "E_PATH", "{escape}");

    // Несуществующий файл внутри root — тоже отказ (без паники).
    let missing = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "step", "path": "in/missing.stp" }
        }),
    );
    assert_eq!(missing["isError"], true, "{missing}");
    assert_eq!(
        structured(&missing)["error"]["code"],
        "E_NOT_FOUND",
        "{missing}"
    );

    // Симлинк наружу не обходит sandbox.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside_step, root.join("link.stp")).expect("создать симлинк");
        let symlink = client.call(
            "add_feature",
            json!({
                "part_id": part_id,
                "feature": { "type": "step", "path": "link.stp" }
            }),
        );
        assert_eq!(symlink["isError"], true, "симлинк: {symlink}");
        assert_eq!(structured(&symlink)["error"]["code"], "E_PATH", "{symlink}");
    }

    // Слишком большой STEP отклоняется по лимиту (64 МБ, файл разреженный).
    let big = fs::File::create(root.join("big.stp")).expect("создать big.stp");
    big.set_len(64 * 1024 * 1024 + 1).expect("размер big.stp");
    drop(big);
    let oversized = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "step", "path": "big.stp" }
        }),
    );
    assert_eq!(oversized["isError"], true, "{oversized}");
    assert_eq!(
        structured(&oversized)["error"]["code"],
        "E_LIMIT",
        "{oversized}"
    );

    // Корректный относительный путь внутри root работает.
    let valid = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "step", "path": "in/block.stp" }
        }),
    );
    assert_eq!(valid["isError"], false, "валидный STEP: {valid}");
    let volume = structured(&valid)["evaluation"]["geometry"]["volume_mm3"]
        .as_f64()
        .unwrap_or(0.0);
    assert!((volume - 8000.0).abs() < 1e-4, "объём: {valid}");

    // update_feature с побегом из sandbox тоже отклоняется.
    let patch_escape = client.call(
        "update_feature",
        json!({
            "part_id": part_id,
            "index": 0,
            "patch": { "path": "../secret.stp" }
        }),
    );
    assert_eq!(patch_escape["isError"], true, "{patch_escape}");
    assert_eq!(
        structured(&patch_escape)["error"]["code"],
        "E_PATH",
        "{patch_escape}"
    );

    // open_part: part.json с абсолютным или выходящим из root step.path — отказ.
    let absolute_part = json!({
        "schema_version": 2,
        "name": "abs",
        "units": "mm",
        "features": [{
            "id": 1,
            "type": "step",
            "path": outside_arg
        }]
    });
    fs::write(
        root.join("abs.json"),
        serde_json::to_string(&absolute_part).expect("JSON"),
    )
    .expect("записать abs.json");
    let opened_abs = client.call("open_part", json!({ "path": "abs.json" }));
    assert_eq!(opened_abs["isError"], true, "{opened_abs}");
    assert_eq!(
        structured(&opened_abs)["error"]["code"],
        "E_PATH",
        "{opened_abs}"
    );

    let escape_part = json!({
        "schema_version": 2,
        "name": "esc",
        "units": "mm",
        "features": [{
            "id": 1,
            "type": "step",
            "path": "../secret.stp"
        }]
    });
    fs::write(
        root.join("esc.json"),
        serde_json::to_string(&escape_part).expect("JSON"),
    )
    .expect("записать esc.json");
    let opened_escape = client.call("open_part", json!({ "path": "esc.json" }));
    assert_eq!(opened_escape["isError"], true, "{opened_escape}");
    assert_eq!(
        structured(&opened_escape)["error"]["code"],
        "E_PATH",
        "{opened_escape}"
    );

    // Корректный part.json с относительным путём внутри root открывается.
    let valid_part = json!({
        "schema_version": 2,
        "name": "valid",
        "units": "mm",
        "features": [{
            "id": 1,
            "type": "step",
            "path": "in/block.stp"
        }]
    });
    fs::write(
        root.join("valid.json"),
        serde_json::to_string(&valid_part).expect("JSON"),
    )
    .expect("записать valid.json");
    let opened_valid = client.call("open_part", json!({ "path": "valid.json" }));
    assert_eq!(opened_valid["isError"], false, "{opened_valid}");

    client.shutdown();
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&outside_dir);
}

#[test]
fn mcp_tools_cover_required_names() {
    let dir = scratch_dir("dump");
    let output = Command::new(env!("CARGO_BIN_EXE_qc-mcp"))
        .arg("--dump-tools")
        .output()
        .expect("запустить qc-mcp --dump-tools");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("--dump-tools печатает JSON");
    let tools = value["tools"].as_array().expect("tools — массив");
    assert!(
        tools.len() >= 24,
        "ожидалось >=24 tools, получено {}",
        tools.len()
    );
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for required in [
        "new_part",
        "open_part",
        "save_part",
        "add_feature",
        "update_feature",
        "delete_feature",
        "reorder_feature",
        "freeze_feature",
        "list_features",
        "get_feature",
        "evaluate",
        "info",
        "validate",
        "export_step",
        "export_stl",
        "export_3mf",
        "measure",
        "render_snapshot",
        "list_examples",
        "get_example",
        "import_step",
        "apply_edits",
    ] {
        assert!(names.contains(&required), "нет инструмента {required}");
    }
    for tool in tools {
        assert!(tool["title"].as_str().is_some(), "нет title: {tool}");
        assert!(
            tool["description"].as_str().is_some(),
            "нет description: {tool}"
        );
        assert!(tool["inputSchema"].is_object(), "нет inputSchema: {tool}");
        assert!(
            tool["inputSchema"]["required"].is_array(),
            "нет required в inputSchema: {tool}"
        );
        assert!(
            tool["annotations"]["readOnlyHint"].is_boolean(),
            "нет readOnlyHint: {tool}"
        );
        assert!(
            tool["annotations"]["destructiveHint"].is_boolean(),
            "нет destructiveHint: {tool}"
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mcp_stdio_full_cycle() {
    let root = scratch_dir("cycle");
    let mut client = Client::spawn(&root);

    // 1. initialize
    let init = client.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "qc-mcp-test", "version": "0.1" },
        }),
    );
    let result = &init["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18", "ответ: {init}");
    assert_eq!(result["serverInfo"]["name"], "qc-mcp");
    assert!(result["capabilities"]["tools"].is_object());
    assert!(result["capabilities"]["resources"].is_object());
    assert!(result["capabilities"]["prompts"].is_object());
    client.notify("notifications/initialized", json!({}));

    // 2. ping — после уведомления идёт первым ответом.
    let pong = client.request("ping", json!({}));
    assert!(pong["result"].is_object(), "ping вернул: {pong}");

    // 3. tools/list
    let list = client.request("tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().expect("tools — массив");
    assert!(tools.len() >= 15, "tools: {}", tools.len());
    for tool in tools {
        assert!(tool["name"].is_string());
        assert!(tool["inputSchema"].is_object());
        assert!(tool["annotations"]["readOnlyHint"].is_boolean());
        assert!(tool["annotations"]["destructiveHint"].is_boolean());
    }

    // 4. new_part
    let created = client.call("new_part", json!({ "name": "mcp_test" }));
    assert_eq!(created["isError"], false, "new_part: {created}");
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();
    assert_eq!(structured(&created)["feature_count"], 0);
    assert_eq!(structured(&created)["revision"], 0);

    // 5. add_feature: box 80×40×6 at [0,0,3] → 19200 мм³
    let added = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": {
                "type": "box",
                "name": "plate",
                "size": [80, 40, 6],
                "at": [0, 0, 3],
            },
        }),
    );
    assert_eq!(added["isError"], false, "add_feature: {added}");
    let added_sc = structured(&added);
    assert_eq!(added_sc["index"], 0);
    assert_eq!(added_sc["feature_count"], 1);
    assert_eq!(added_sc["evaluation"]["ok"], true);
    let volume = added_sc["evaluation"]["geometry"]["volume_mm3"]
        .as_f64()
        .expect("volume в evaluation");
    assert!((volume - 19200.0).abs() < 1e-3, "объём после box: {volume}");

    // 6. evaluate
    let evaluated = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(evaluated["isError"], false, "evaluate: {evaluated}");
    let eval_sc = structured(&evaluated);
    assert_eq!(eval_sc["ok"], true);
    assert_eq!(eval_sc["active_features"], 1);
    let volume = eval_sc["geometry"]["volume_mm3"].as_f64().expect("volume");
    assert!((volume - 19200.0).abs() < 1e-3, "объём evaluate: {volume}");
    let size = eval_sc["geometry"]["size_mm"].as_array().expect("size_mm");
    assert!((size[0].as_f64().unwrap() - 80.0).abs() < 1e-6);
    assert!((size[1].as_f64().unwrap() - 40.0).abs() < 1e-6);
    assert!((size[2].as_f64().unwrap() - 6.0).abs() < 1e-6);

    // 7. list_features
    let listed = client.call("list_features", json!({ "part_id": part_id }));
    assert_eq!(listed["isError"], false, "list_features: {listed}");
    let features = structured(&listed)["features"]
        .as_array()
        .expect("features");
    assert_eq!(features.len(), 1);
    assert_eq!(features[0]["type"], "box");
    assert_eq!(features[0]["active"], true);
    assert!(features[0]["summary"].as_str().is_some());

    // 8. export_step
    let step = client.call(
        "export_step",
        json!({ "part_id": part_id, "path": "out/a.step" }),
    );
    assert_eq!(step["isError"], false, "export_step: {step}");
    let step_sc = structured(&step);
    assert_eq!(step_sc["format"], "step");
    assert_eq!(step_sc["path"], "out/a.step");
    assert!(step_sc["bytes"].as_u64().unwrap_or(0) > 100);
    let step_path = root.join("out/a.step");
    let step_meta = std::fs::metadata(&step_path).expect("out/a.step существует");
    assert!(step_meta.len() > 100, "STEP подозрительно мал");
    assert_eq!(step_meta.len(), step_sc["bytes"].as_u64().unwrap());

    // 9. export_stl
    let stl = client.call(
        "export_stl",
        json!({ "part_id": part_id, "path": "out/a.stl" }),
    );
    assert_eq!(stl["isError"], false, "export_stl: {stl}");
    let stl_sc = structured(&stl);
    assert_eq!(stl_sc["format"], "stl");
    assert!(stl_sc["triangles"].as_u64().unwrap_or(0) > 0);
    let stl_path = root.join("out/a.stl");
    assert!(std::fs::metadata(&stl_path).expect("out/a.stl").len() > 84);

    // 10. render_snapshot (PNG); без wgpu-адаптера шаг пропускается.
    let render = client.call(
        "render_snapshot",
        json!({ "part_id": part_id, "view": "iso" }),
    );
    if render["isError"] == true {
        let error = &structured(&render)["error"];
        let message = error["message"].as_str().unwrap_or("");
        assert_eq!(
            error["code"], "E_RENDER",
            "render_snapshot упал не из-за рендера: {render}"
        );
        assert!(
            message.contains("no adapter") || message.contains("адаптер"),
            "неожиданная ошибка рендера: {render}"
        );
        eprintln!("skip render: {message}");
    } else {
        let render_sc = structured(&render);
        assert_eq!(render_sc["mime"], "image/png");
        assert_eq!(render_sc["width"], 800);
        assert_eq!(render_sc["height"], 600);
        let content = render["content"].as_array().expect("content");
        assert!(content.len() >= 2, "ожидался text + image: {render}");
        let image = content
            .iter()
            .find(|item| item["type"] == "image")
            .expect("image в content");
        assert_eq!(image["mimeType"], "image/png");
        let data = image["data"].as_str().expect("base64 data");
        assert!(
            data.starts_with("iVBORw0KGgo"),
            "base64 не PNG: {}",
            &data[..16.min(data.len())]
        );
        let preview = root.join(render_sc["path"].as_str().expect("path"));
        let bytes = std::fs::read(&preview).expect("PNG-файл существует");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "нет сигнатуры PNG");
        assert!(bytes.len() > 1000, "PNG подозрительно мал: {}", bytes.len());
        assert_eq!(bytes.len() as u64, render_sc["bytes"].as_u64().unwrap());
    }

    // 11. Невалидная фича: ошибка E_*, откат, evaluate всё ещё ok.
    let bad = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "box", "size": [80, -1, 6] },
        }),
    );
    assert_eq!(bad["isError"], true, "ожидалась ошибка: {bad}");
    let bad_error = &structured(&bad)["error"];
    let bad_code = bad_error["code"].as_str().expect("код ошибки");
    assert!(bad_code.starts_with("E_"), "код не E_*: {bad_code}");
    assert_eq!(bad_code, "E_ARG");
    assert!(bad_error["message"].as_str().is_some_and(|m| !m.is_empty()));
    assert!(bad_error["path"].is_string(), "нет пути поля: {bad_error}");

    // Ошибка ядра (фаска 5 мм на плите 6 мм) тоже откатывается.
    let chamfer = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "chamfer_all", "distance": 5 },
        }),
    );
    assert_eq!(
        chamfer["isError"], true,
        "chamfer 5 должен не влезать: {chamfer}"
    );
    let chamfer_error = &structured(&chamfer)["error"];
    let chamfer_code = chamfer_error["code"].as_str().expect("код ошибки");
    assert!(chamfer_code.starts_with("E_"), "код не E_*: {chamfer_code}");
    assert_eq!(
        chamfer_code, "E_KERNEL",
        "ожидалась E_KERNEL: {chamfer_error}"
    );
    assert_eq!(chamfer_error["feature_index"], 1);

    let after = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(after["isError"], false, "evaluate после ошибки: {after}");
    let after_sc = structured(&after);
    assert_eq!(after_sc["ok"], true);
    assert_eq!(after_sc["active_features"], 1);
    let volume = after_sc["geometry"]["volume_mm3"].as_f64().expect("volume");
    assert!(
        (volume - 19200.0).abs() < 1e-3,
        "объём после отката: {volume}"
    );
    let listed = client.call("list_features", json!({ "part_id": part_id }));
    assert_eq!(
        structured(&listed)["features"]
            .as_array()
            .expect("features")
            .len(),
        1,
        "откат не сработал: {listed}"
    );

    // 12. save_part + open_part (тот же путь — тот же part_id).
    let saved = client.call(
        "save_part",
        json!({ "part_id": part_id, "path": "saved/part.json" }),
    );
    assert_eq!(saved["isError"], false, "save_part: {saved}");
    let saved_sc = structured(&saved);
    assert_eq!(saved_sc["dirty"], false);
    assert_eq!(saved_sc["path"], "saved/part.json");
    assert!(root.join("saved/part.json").is_file());
    let opened = client.call("open_part", json!({ "path": "saved/part.json" }));
    assert_eq!(opened["isError"], false, "open_part: {opened}");
    assert_eq!(
        structured(&opened)["part_id"],
        part_id,
        "тот же путь должен давать тот же part_id"
    );
    assert_eq!(structured(&opened)["feature_count"], 1);
    assert_eq!(structured(&opened)["name"], "mcp_test");

    // 13. measure, info, validate, примеры.
    let measured = client.call(
        "measure",
        json!({
            "part_id": part_id,
            "density_g_cm3": 7.85,
            "between": [[0, 0, 0], [3, 4, 0]],
        }),
    );
    assert_eq!(measured["isError"], false, "measure: {measured}");
    let measured_sc = structured(&measured);
    let mass = measured_sc["mass_g"].as_f64().expect("mass_g");
    let expected_mass = 19200.0 / 1000.0 * 7.85;
    assert!((mass - expected_mass).abs() < 1e-6, "масса: {mass}");
    assert!((measured_sc["distance_mm"].as_f64().unwrap() - 5.0).abs() < 1e-9);

    let validated = client.call("validate", json!({ "part_id": part_id }));
    assert_eq!(validated["isError"], false, "validate: {validated}");
    assert_eq!(structured(&validated)["verdict"], "ok");

    let info = client.call("info", json!({ "part_id": part_id }));
    assert_eq!(info["isError"], false, "info: {info}");
    assert_eq!(structured(&info)["feature_count"], 1);

    let examples = client.call("list_examples", json!({ "tag": "flange" }));
    assert_eq!(examples["isError"], false, "list_examples: {examples}");
    let names: Vec<&str> = structured(&examples)["examples"]
        .as_array()
        .expect("examples")
        .iter()
        .filter_map(|example| example["name"].as_str())
        .collect();
    assert!(names.contains(&"flange"), "нет примера flange: {names:?}");
    assert!(
        names.contains(&"flange_rounded"),
        "нет flange_rounded: {names:?}"
    );
    let example = client.call("get_example", json!({ "name": "cube", "open": true }));
    assert_eq!(example["isError"], false, "get_example: {example}");
    assert!(structured(&example)["part_id"].is_string());

    // 14. Sandbox: путь наружу отклоняется.
    let escape = client.call("open_part", json!({ "path": "../../etc/passwd" }));
    assert_eq!(escape["isError"], true, "побег из sandbox: {escape}");
    assert_eq!(structured(&escape)["error"]["code"], "E_PATH");

    // 15. Протокольные ошибки.
    let broken = client.send_raw(&json!({
        "jsonrpc": "2.0",
        "id": 900,
        "method": "ping"
    }));
    assert_eq!(broken["result"], json!({}));
    let unknown = client.request("no/such/method", json!({}));
    assert_eq!(unknown["error"]["code"], -32601);
    let bad_params = client.request("tools/call", json!({ "arguments": {} }));
    assert_eq!(bad_params["error"]["code"], -32602);

    client.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mcp_edit_freeze_export_3mf_scenario() {
    let root = scratch_dir("edit");
    let mut client = Client::spawn(&root);

    // tools/list: ровно 24 инструмента, включая apply_edits, set_parameters и import_step.
    let listed = client.request("tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().expect("tools");
    assert_eq!(
        tools.len(),
        24,
        "ожидалось 24 tools, получено {}",
        tools.len()
    );
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for required in [
        "update_feature",
        "delete_feature",
        "reorder_feature",
        "freeze_feature",
        "export_3mf",
        "set_parameters",
        "apply_edits",
    ] {
        assert!(names.contains(&required), "нет инструмента {required}");
    }

    // new_part → box 40×40×10 @ [0,0,5] → 16000 мм³.
    let created = client.call("new_part", json!({ "name": "edit_test" }));
    assert_eq!(created["isError"], false, "new_part: {created}");
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();

    let added = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "box", "name": "base", "size": [40, 40, 10], "at": [0, 0, 5] },
        }),
    );
    assert_eq!(added["isError"], false, "add box: {added}");
    assert!((volume_of(&added) - 16000.0).abs() < 1e-3);

    // hole A: cut r=3 насквозь в [10,0,10].
    let added = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "hole", "name": "bore_a", "radius": 3, "at": [10, 0, 10] },
        }),
    );
    assert_eq!(added["isError"], false, "add hole A: {added}");
    let expected = 16000.0 - std::f64::consts::PI * 9.0 * 10.0;
    assert!(
        (volume_of(&added) - expected).abs() < 1e-2,
        "объём после hole r=3: {}",
        volume_of(&added)
    );

    // hole B: cut r=2 насквозь в [-10,0,10].
    let added = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "hole", "name": "bore_b", "radius": 2, "at": [-10, 0, 10] },
        }),
    );
    assert_eq!(added["isError"], false, "add hole B: {added}");
    assert_eq!(structured(&added)["feature_count"], 3);
    let expected = 16000.0 - std::f64::consts::PI * (90.0 + 40.0);
    assert!(
        (volume_of(&added) - expected).abs() < 1e-2,
        "объём после двух отверстий: {}",
        volume_of(&added)
    );

    // update_feature: radius 3 → 5 у hole A (index 1).
    let updated = client.call(
        "update_feature",
        json!({ "part_id": part_id, "index": 1, "patch": { "radius": 5 } }),
    );
    assert_eq!(updated["isError"], false, "update_feature: {updated}");
    let updated_sc = structured(&updated);
    assert_eq!(updated_sc["index"], 1);
    assert_eq!(updated_sc["feature"]["type"], "hole");
    assert_eq!(updated_sc["feature"]["radius"], 5.0);
    assert_eq!(updated_sc["feature"]["name"], "bore_a");
    assert_eq!(updated_sc["feature"]["mode"], "cut");
    assert!(updated_sc["revision"].as_u64().unwrap_or(0) >= 4);
    let expected_after_update = 16000.0 - std::f64::consts::PI * (250.0 + 40.0);
    assert!(
        (volume_of(&updated) - expected_after_update).abs() < 1e-2,
        "объём после update radius=5: {}",
        volume_of(&updated)
    );

    // update_feature: смена type запрещена (E_ARG), ревизия не растёт.
    let type_patch = client.call(
        "update_feature",
        json!({ "part_id": part_id, "index": 1, "patch": { "type": "cylinder", "radius": 5 } }),
    );
    assert_eq!(
        type_patch["isError"], true,
        "type менять нельзя: {type_patch}"
    );
    assert_eq!(structured(&type_patch)["error"]["code"], "E_ARG");
    // update_feature: первая фича не может стать cut — откат без роста ревизии.
    let before = client.call("info", json!({ "part_id": part_id }));
    let revision_before = structured(&before)["revision"].as_u64().expect("revision");
    let bad_first = client.call(
        "update_feature",
        json!({ "part_id": part_id, "index": 0, "patch": { "mode": "cut" } }),
    );
    assert_eq!(
        bad_first["isError"], true,
        "первая фича не add: {bad_first}"
    );
    let bad_code = structured(&bad_first)["error"]["code"]
        .as_str()
        .expect("код ошибки");
    assert!(bad_code.starts_with("E_"), "код не E_*: {bad_code}");
    let after = client.call("info", json!({ "part_id": part_id }));
    assert_eq!(
        structured(&after)["revision"].as_u64().expect("revision"),
        revision_before,
        "ревизия выросла после ошибки update_feature"
    );

    // evaluate: объём изменился и равен ожидаемому.
    let evaluated = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(evaluated["isError"], false, "evaluate: {evaluated}");
    let evaluated_sc = structured(&evaluated);
    assert_eq!(evaluated_sc["active_features"], 3);
    let volume = evaluated_sc["geometry"]["volume_mm3"]
        .as_f64()
        .expect("volume");
    assert!(
        (volume - expected_after_update).abs() < 1e-2,
        "объём evaluate после update: {volume} (ожидалось {expected_after_update})"
    );

    // reorder_feature: hole A (1) → 0 сделает первую фичу cut — ошибка, ничего не меняется.
    let reordered = client.call(
        "reorder_feature",
        json!({ "part_id": part_id, "from": 1, "to": 0 }),
    );
    assert_eq!(reordered["isError"], true, "cut первой фичей: {reordered}");
    let reorder_error = &structured(&reordered)["error"];
    let reorder_code = reorder_error["code"].as_str().expect("код ошибки");
    assert!(reorder_code.starts_with("E_"), "код не E_*: {reorder_code}");
    assert!(
        reorder_error["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty())
    );
    let listed = client.call("list_features", json!({ "part_id": part_id }));
    assert_eq!(
        feature_types(&listed),
        vec!["box", "hole", "hole"],
        "порядок изменился после ошибки reorder: {listed}"
    );
    let evaluated = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(
        evaluated["isError"], false,
        "evaluate после reorder: {evaluated}"
    );
    assert!(
        (structured(&evaluated)["geometry"]["volume_mm3"]
            .as_f64()
            .unwrap()
            - expected_after_update)
            .abs()
            < 1e-2
    );

    // delete_feature: удалить hole B (index 2).
    let deleted = client.call("delete_feature", json!({ "part_id": part_id, "index": 2 }));
    assert_eq!(deleted["isError"], false, "delete_feature: {deleted}");
    let deleted_sc = structured(&deleted);
    assert_eq!(deleted_sc["removed"]["type"], "hole");
    assert_eq!(deleted_sc["removed"]["name"], "bore_b");
    assert_eq!(deleted_sc["feature_count"], 2);
    assert_eq!(deleted_sc["active_through"], 1);
    let expected_two = 16000.0 - std::f64::consts::PI * 250.0;
    assert!(
        (volume_of(&deleted) - expected_two).abs() < 1e-2,
        "объём после delete: {}",
        volume_of(&deleted)
    );
    let evaluated = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(
        evaluated["isError"], false,
        "evaluate после delete: {evaluated}"
    );
    let evaluated_sc = structured(&evaluated);
    assert_eq!(evaluated_sc["active_features"], 2);
    assert!((evaluated_sc["geometry"]["volume_mm3"].as_f64().unwrap() - expected_two).abs() < 1e-2);

    // delete_feature: первая оставшаяся фича — hole (cut) → ошибка, фича на месте.
    let bad_delete = client.call("delete_feature", json!({ "part_id": part_id, "index": 0 }));
    assert_eq!(
        bad_delete["isError"], true,
        "cut не может стать первой: {bad_delete}"
    );
    let bad_delete_code = structured(&bad_delete)["error"]["code"]
        .as_str()
        .expect("код ошибки");
    assert!(
        bad_delete_code.starts_with("E_"),
        "код не E_*: {bad_delete_code}"
    );
    let listed = client.call("list_features", json!({ "part_id": part_id }));
    assert_eq!(
        feature_types(&listed),
        vec!["box", "hole"],
        "история изменилась после ошибки delete: {listed}"
    );

    // freeze_feature through=1: активен только box → 16000 мм³.
    let frozen = client.call(
        "freeze_feature",
        json!({ "part_id": part_id, "through": 1 }),
    );
    assert_eq!(frozen["isError"], false, "freeze_feature: {frozen}");
    let frozen_sc = structured(&frozen);
    assert_eq!(frozen_sc["active_through"], 0);
    assert_eq!(frozen_sc["active_features"], 1);
    assert_eq!(frozen_sc["inactive_features"], 1);
    let frozen_volume = frozen_sc["evaluation"]["geometry"]["volume_mm3"]
        .as_f64()
        .expect("volume freeze");
    assert!(
        (frozen_volume - 16000.0).abs() < 1e-3,
        "объём активного префикса: {frozen_volume}"
    );
    let evaluated = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(
        evaluated["isError"], false,
        "evaluate при freeze: {evaluated}"
    );
    let evaluated_sc = structured(&evaluated);
    assert_eq!(evaluated_sc["active_features"], 1);
    let frozen_eval_volume = evaluated_sc["geometry"]["volume_mm3"]
        .as_f64()
        .expect("volume");
    assert!(
        (frozen_eval_volume - 16000.0).abs() < 1e-3,
        "evaluate при freeze должен строить только box: {frozen_eval_volume}"
    );

    // freeze_feature through=null: снять ограничение, снова 2 фичи.
    let unfrozen = client.call(
        "freeze_feature",
        json!({ "part_id": part_id, "through": null }),
    );
    assert_eq!(unfrozen["isError"], false, "freeze null: {unfrozen}");
    let unfrozen_sc = structured(&unfrozen);
    assert_eq!(unfrozen_sc["active_through"], 1);
    assert_eq!(unfrozen_sc["active_features"], 2);
    assert_eq!(unfrozen_sc["inactive_features"], 0);
    let volume = unfrozen_sc["evaluation"]["geometry"]["volume_mm3"]
        .as_f64()
        .expect("volume");
    assert!(
        (volume - expected_two).abs() < 1e-2,
        "объём после freeze null: {volume}"
    );
    let evaluated = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(
        evaluated["isError"], false,
        "evaluate после freeze null: {evaluated}"
    );
    assert!(
        (structured(&evaluated)["geometry"]["volume_mm3"]
            .as_f64()
            .unwrap()
            - expected_two)
            .abs()
            < 1e-2
    );

    // export_3mf: файл начинается с PK и содержит <model.
    let exported = client.call(
        "export_3mf",
        json!({ "part_id": part_id, "path": "out/edit.3mf" }),
    );
    assert_eq!(exported["isError"], false, "export_3mf: {exported}");
    let exported_sc = structured(&exported);
    assert_eq!(exported_sc["format"], "3mf");
    assert_eq!(exported_sc["path"], "out/edit.3mf");
    assert!(exported_sc["bytes"].as_u64().unwrap_or(0) > 100);
    assert!(
        (exported_sc["geometry"]["volume_mm3"]
            .as_f64()
            .expect("volume")
            - expected_two)
            .abs()
            < 1e-2
    );
    let path = root.join("out/edit.3mf");
    let bytes = std::fs::read(&path).expect("out/edit.3mf существует");
    assert_eq!(
        bytes.len() as u64,
        exported_sc["bytes"].as_u64().expect("bytes"),
        "bytes не совпадает с размером файла"
    );
    assert!(bytes.starts_with(b"PK\x03\x04"), "3MF не начинается с PK");
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("<model"), "в 3MF нет <model");
    assert!(
        text.contains("3D/3dmodel.model"),
        "в 3MF нет модели 3D/3dmodel.model"
    );
    // Повторная запись без overwrite — E_STATE.
    let again = client.call(
        "export_3mf",
        json!({ "part_id": part_id, "path": "out/edit.3mf" }),
    );
    assert_eq!(
        again["isError"], true,
        "ожидалась защита от перезаписи: {again}"
    );
    assert_eq!(structured(&again)["error"]["code"], "E_STATE");

    // Нельзя удалить последнюю фичу (E_STATE).
    let single = client.call("new_part", json!({ "name": "single" }));
    let single_id = structured(&single)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();
    let added = client.call(
        "add_feature",
        json!({
            "part_id": single_id,
            "feature": { "type": "box", "size": [10, 10, 10] },
        }),
    );
    assert_eq!(added["isError"], false, "add box в single: {added}");
    let last = client.call(
        "delete_feature",
        json!({ "part_id": single_id, "index": 0 }),
    );
    assert_eq!(
        last["isError"], true,
        "последнюю фичу удалять нельзя: {last}"
    );
    assert_eq!(structured(&last)["error"]["code"], "E_STATE");

    client.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mcp_broken_json_returns_parse_error() {
    let root = scratch_dir("broken");
    let mut client = Client::spawn(&root);
    let response = {
        client.write_line("{ это не json");
        client.read_response()
    };
    assert_eq!(response["error"]["code"], -32700, "ответ: {response}");
    assert_eq!(response["jsonrpc"], "2.0");
    // Цикл продолжает работать.
    let pong = client.request("ping", json!({}));
    assert!(pong["result"].is_object());
    client.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mcp_part_roundtrip_keeps_rollback_names_enabled_next_id() {
    let root = scratch_dir("roundtrip");
    let source = json!({
        "schema_version": 2,
        "name": "roundtrip",
        "units": "mm",
        "rollback": 2,
        "next_feature_id": 9,
        "features": [
            { "id": 1, "name": "plate", "type": "box", "size": [20.0, 20.0, 10.0], "at": [0.0, 0.0, 5.0], "mode": "add" },
            { "id": 2, "name": "hole", "enabled": false, "type": "hole", "radius": 2.0, "at": [0.0, 0.0, 10.0], "mode": "cut" },
            { "id": 3, "name": "tower", "type": "box", "size": [5.0, 5.0, 5.0], "at": [0.0, 0.0, 12.5], "mode": "add" }
        ]
    });
    std::fs::write(
        root.join("rt.json"),
        serde_json::to_string_pretty(&source).expect("JSON"),
    )
    .expect("записать rt.json");

    let mut client = Client::spawn(&root);
    let opened = client.call("open_part", json!({ "path": "rt.json" }));
    assert_eq!(opened["isError"], false, "open_part: {opened}");
    assert_eq!(structured(&opened)["active_through"], 1);
    let part_id = structured(&opened)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();

    let evaluated = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(evaluated["isError"], false, "evaluate: {evaluated}");
    let eval_sc = structured(&evaluated);
    assert_eq!(eval_sc["active_features"], 2);
    let volume = eval_sc["geometry"]["volume_mm3"].as_f64().expect("volume");
    assert!(
        (volume - 4000.0).abs() < 1e-3,
        "rollback=2 должен строить только box 20×20×10: {volume}"
    );

    let saved = client.call(
        "save_part",
        json!({ "part_id": part_id, "path": "saved/rt.json" }),
    );
    assert_eq!(saved["isError"], false, "save_part: {saved}");

    let text = std::fs::read_to_string(root.join("saved/rt.json")).expect("saved/rt.json");
    let part = Part::from_json(&text).expect("CLI должен открыть сохранённый файл");
    assert_eq!(part.name, "roundtrip");
    assert_eq!(part.rollback, Some(2));
    assert_eq!(part.next_feature_id, 9);
    assert_eq!(part.features.len(), 3);
    assert_eq!(part.features[0].id, 1);
    assert_eq!(part.features[0].name.as_deref(), Some("plate"));
    assert_eq!(part.features[1].id, 2);
    assert_eq!(part.features[1].name.as_deref(), Some("hole"));
    assert!(!part.features[1].enabled);
    assert_eq!(part.features[2].name.as_deref(), Some("tower"));

    // Пустую деталь сохранять нельзя: CLI такой файл не откроет.
    let empty = client.call("new_part", json!({ "name": "empty" }));
    let empty_id = structured(&empty)["part_id"].as_str().expect("part_id");
    let rejected = client.call(
        "save_part",
        json!({ "part_id": empty_id, "path": "empty.json" }),
    );
    assert_eq!(rejected["isError"], true, "пустую деталь сохранять нельзя");
    assert_eq!(structured(&rejected)["error"]["code"], "E_STATE");
    assert!(structured(&rejected)["error"]["hint"].is_string());

    client.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mcp_error_on_last_feature_reports_feature_index() {
    let root = scratch_dir("last-error");
    let source = json!({
        "schema_version": 2,
        "name": "bad_last",
        "units": "mm",
        "next_feature_id": 3,
        "features": [
            { "id": 1, "name": "plate", "type": "box", "size": [20.0, 20.0, 10.0], "at": [0.0, 0.0, 5.0], "mode": "add" },
            { "id": 2, "name": "too_big_fillet", "type": "fillet_all", "radius": 100.0 }
        ]
    });
    std::fs::write(
        root.join("bad.json"),
        serde_json::to_string(&source).unwrap(),
    )
    .unwrap();

    let mut client = Client::spawn(&root);
    let opened = client.call("open_part", json!({ "path": "bad.json" }));
    assert_eq!(opened["isError"], false, "open_part: {opened}");
    let part_id = structured(&opened)["part_id"].as_str().expect("part_id");

    let evaluated = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(
        evaluated["isError"], true,
        "ошибка в последней фиче: {evaluated}"
    );
    let error = &structured(&evaluated)["error"];
    assert_eq!(error["code"], "E_KERNEL", "{error}");
    assert_eq!(error["feature_index"], 1, "индекс последней фичи: {error}");

    let validated = client.call("validate", json!({ "part_id": part_id }));
    assert_eq!(validated["isError"], false, "validate: {validated}");
    let problems = structured(&validated)["problems"]
        .as_array()
        .expect("problems");
    assert!(
        problems
            .iter()
            .any(|problem| problem["path"].as_str() == Some("/features/1")),
        "validate должен указать на /features/1: {problems:?}"
    );

    client.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mcp_circular_pattern_scenario_and_validation() {
    let root = scratch_dir("circular");
    let mut client = Client::spawn(&root);
    let created = client.call("new_part", json!({ "name": "circular" }));
    assert_eq!(created["isError"], false, "new_part: {created}");
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();

    for feature in [
        json!({ "type": "box", "size": [100, 100, 10], "at": [0, 0, 0], "mode": "add" }),
        json!({ "type": "hole", "radius": 2, "at": [20, 0, 0] }),
    ] {
        let added = client.call(
            "add_feature",
            json!({ "part_id": part_id, "feature": feature, "check": true }),
        );
        assert_eq!(added["isError"], false, "add {feature}: {added}");
    }

    let pattern = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": {
                "type": "circular_pattern", "of": 1, "count": 4,
                "axis": "z", "at": [0, 0, 0], "angle_deg": 360
            },
            "check": true
        }),
    );
    assert_eq!(pattern["isError"], false, "circular_pattern: {pattern}");
    let listed = client.call("list_features", json!({ "part_id": part_id }));
    assert_eq!(listed["isError"], false, "list_features: {listed}");
    assert_eq!(
        feature_types(&listed),
        vec![
            "box".to_string(),
            "hole".to_string(),
            "circular_pattern".to_string()
        ]
    );

    let evaluated = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(evaluated["isError"], false, "evaluate: {evaluated}");
    let volume = structured(&evaluated)["geometry"]["volume_mm3"]
        .as_f64()
        .expect("volume_mm3");
    let expected = 100_000.0 - 4.0 * std::f64::consts::PI * 4.0 * 10.0;
    assert!(
        (volume - expected).abs() <= expected * 1e-5,
        "объём {volume} != {expected}"
    );

    // Валидация MCP: count < 2, угол вне (0, 360], плохая ось.
    let bad_cases = [
        (
            json!({ "type": "circular_pattern", "of": 1, "count": 1 }),
            "E_ARG",
        ),
        (
            json!({ "type": "circular_pattern", "of": 1, "count": 2, "angle_deg": 400 }),
            "E_ARG",
        ),
        (
            json!({ "type": "circular_pattern", "of": 1, "count": 2, "axis": "w" }),
            "E_ARG",
        ),
        (
            json!({ "type": "circular_pattern", "of": 1, "count": 1001 }),
            "E_LIMIT",
        ),
    ];
    for (feature, code) in bad_cases {
        let response = client.call(
            "add_feature",
            json!({ "part_id": part_id, "feature": feature }),
        );
        assert_eq!(response["isError"], true, "должно быть ошибкой: {response}");
        assert_eq!(
            structured(&response)["error"]["code"],
            code,
            "код ошибки для {feature}: {response}"
        );
    }

    client.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mcp_limits_reject_huge_pattern_sketch_and_feature_count() {
    let root = scratch_dir("limits");
    let mut client = Client::spawn(&root);
    let created = client.call("new_part", json!({ "name": "limits" }));
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();
    let added = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "box", "size": [10, 10, 10], "at": [0, 0, 0] },
        }),
    );
    assert_eq!(added["isError"], false, "add box: {added}");

    let pattern = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "linear_pattern", "of": 0, "dx": 1, "count": 1001 },
        }),
    );
    assert_eq!(pattern["isError"], true, "count>1000: {pattern}");
    assert_eq!(structured(&pattern)["error"]["code"], "E_LIMIT");

    let mut points = Vec::new();
    for index in 0..301 {
        points.push(json!([index as f64, 0.0]));
    }
    let sketch = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": {
                "type": "sketch_extrude",
                "height": 5,
                "sketch": { "points": points, "lines": [[0, 1]] }
            },
        }),
    );
    assert_eq!(sketch["isError"], true, "301 точек: {sketch}");
    assert_eq!(structured(&sketch)["error"]["code"], "E_LIMIT");

    // open_part: деталь с > MAX_FEATURES фич отклоняется.
    let mut features = Vec::new();
    for id in 1..=501 {
        features.push(json!({
            "id": id,
            "type": "box",
            "size": [1.0, 1.0, 1.0],
            "at": [0.0, 0.0, 0.0],
            "mode": "add"
        }));
    }
    let huge = json!({
        "schema_version": 2,
        "name": "huge",
        "units": "mm",
        "next_feature_id": 502,
        "features": features
    });
    std::fs::write(
        root.join("huge.json"),
        serde_json::to_string(&huge).unwrap(),
    )
    .unwrap();
    let opened = client.call("open_part", json!({ "path": "huge.json" }));
    assert_eq!(opened["isError"], true, "501 фича: {opened}");
    assert_eq!(structured(&opened)["error"]["code"], "E_LIMIT");

    client.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mcp_rejects_oversized_stdin_line_without_oom() {
    let root = scratch_dir("oversized");
    let mut client = Client::spawn_with_limit(&root, Some(256));
    {
        let stdin = client.stdin.as_mut().expect("stdin открыт");
        // Строка без '\n' длиннее лимита — сервер должен дренировать её
        // до перевода строки и ответить ошибкой, не падая.
        stdin.write_all(&vec![b'x'; 600]).expect("записать начало");
        stdin.flush().expect("flush");
        stdin.write_all(&vec![b'y'; 600]).expect("записать хвост");
        stdin.write_all(b"\n").expect("перевод строки");
        stdin.flush().expect("flush");
    }
    let response = client.read_response();
    assert_eq!(response["error"]["code"], -32600, "ответ: {response}");
    let message = response["error"]["message"].as_str().unwrap_or("");
    assert!(message.contains("E_LIMIT"), "нет E_LIMIT: {response}");

    // После ошибки цикл продолжает работать.
    let pong = client.request("ping", json!({}));
    assert!(pong["result"].is_object());
    client.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mcp_export_3mf_includes_material_metadata() {
    let root = scratch_dir("meta");
    std::fs::write(
        root.join("petg.json"),
        json!({
            "schema_version": 1,
            "name": "petg_cube",
            "units": "mm",
            "features": [
                { "type": "box", "mode": "add", "name": "body", "size": [20, 20, 20], "at": [0, 0, 0] }
            ],
            "material": { "id": "petg" }
        })
        .to_string(),
    )
    .expect("записать petg.json");

    let mut client = Client::spawn(&root);
    let opened = client.call("open_part", json!({ "path": "petg.json" }));
    assert_eq!(opened["isError"], false, "open_part: {opened}");
    let part_id = structured(&opened)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();

    let exported = client.call(
        "export_3mf",
        json!({ "part_id": part_id, "path": "out/petg.3mf" }),
    );
    assert_eq!(exported["isError"], false, "export_3mf: {exported}");
    let bytes = std::fs::read(root.join("out/petg.3mf")).expect("petg.3mf");
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        text.contains("<metadata name=\"Material\">petg</metadata>"),
        "в 3MF нет Material: {text}"
    );
    assert!(
        text.contains("<metadata name=\"Density\">1.27</metadata>"),
        "в 3MF нет Density: {text}"
    );

    client.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mcp_save_and_export_atomic_without_temp_leftovers() {
    let root = scratch_dir("atomic-files");
    let mut client = Client::spawn(&root);
    let init = client.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "qc-mcp-test", "version": "0.1" },
        }),
    );
    assert!(init["result"].is_object(), "initialize: {init}");
    client.notify("notifications/initialized", json!({}));

    let opened = client.call("get_example", json!({ "name": "cube", "open": true }));
    assert_eq!(opened["isError"], false, "get_example: {opened}");
    let part_id = structured(&opened)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();

    // save_part создаёт валидный part.json внутри sandbox.
    let saved = client.call(
        "save_part",
        json!({ "part_id": part_id, "path": "out/part.json" }),
    );
    assert_eq!(saved["isError"], false, "save_part: {saved}");
    let part_path = root.join("out").join("part.json");
    let part_text = std::fs::read_to_string(&part_path).expect("part.json создан");
    let parsed: Value = serde_json::from_str(&part_text).expect("part.json — валидный JSON");
    assert_eq!(
        parsed["features"].as_array().map(|features| features.len()),
        Some(1)
    );

    // export_step: первый вызов пишет атомарно, повторный с overwrite:false
    // отклоняется и не трогает существующий файл.
    let step = client.call(
        "export_step",
        json!({ "part_id": part_id, "path": "out/cube.step" }),
    );
    assert_eq!(step["isError"], false, "export_step: {step}");
    let step_path = root.join("out").join("cube.step");
    let step_before = std::fs::read(&step_path).expect("step создан");
    assert!(step_before.starts_with(b"ISO-10303-21;"));

    let step_again = client.call(
        "export_step",
        json!({ "part_id": part_id, "path": "out/cube.step" }),
    );
    assert_eq!(
        step_again["isError"], true,
        "повторный экспорт без overwrite: {step_again}"
    );
    assert_eq!(structured(&step_again)["error"]["code"], "E_STATE");
    assert_eq!(
        std::fs::read(&step_path).expect("прочитать step"),
        step_before,
        "существующий STEP не должен меняться"
    );

    let stl = client.call(
        "export_stl",
        json!({ "part_id": part_id, "path": "out/cube.stl", "tolerance_mm": 0.1 }),
    );
    assert_eq!(stl["isError"], false, "export_stl: {stl}");
    let stl_path = root.join("out").join("cube.stl");
    let stl_before = std::fs::read(&stl_path).expect("stl создан");
    assert!(stl_before.len() > 84);

    let stl_again = client.call(
        "export_stl",
        json!({ "part_id": part_id, "path": "out/cube.stl", "tolerance_mm": 0.1 }),
    );
    assert_eq!(
        stl_again["isError"], true,
        "повторный экспорт без overwrite: {stl_again}"
    );
    assert_eq!(structured(&stl_again)["error"]["code"], "E_STATE");
    assert_eq!(
        std::fs::read(&stl_path).expect("прочитать stl"),
        stl_before,
        "существующий STL не должен меняться"
    );

    // Ни в одном каталоге sandbox не осталось temp-файлов.
    fn collect_temp(dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries {
            let entry = entry.expect("entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if path.is_dir() {
                collect_temp(&path, out);
            } else if name.contains(".tmp") {
                out.push(path.display().to_string());
            }
        }
    }
    let mut leftovers = Vec::new();
    collect_temp(&root, &mut leftovers);
    assert!(leftovers.is_empty(), "остались temp-файлы: {leftovers:?}");

    client.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mcp_text_and_rib_scenario() {
    let root = scratch_dir("text-rib");
    let mut client = Client::spawn(&root);

    let created = client.call("new_part", json!({ "name": "text-rib" }));
    assert_eq!(created["isError"], false, "new_part: {created}");
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();

    let base = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "box", "size": [60, 20, 5], "at": [0, 0, 2.5], "mode": "add" }
        }),
    );
    assert_eq!(base["isError"], false, "box: {base}");

    // AB = 38 клеток, клетка 1 мм, глубина 2 → вырезано 76 мм³.
    let text = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "text", "text": "AB", "height": 7, "depth": 2, "at": [0, 0, 3], "mode": "cut" }
        }),
    );
    assert_eq!(text["isError"], false, "text: {text}");
    let after_text = volume_of(&text);
    assert!(
        (after_text - (6000.0 - 76.0)).abs() < 0.05,
        "объём после text: {after_text}"
    );

    // Ребро 20×3×4 на пластине → +240 мм³.
    let rib = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": {
                "type": "rib", "start": [-10, -5, 5], "end": [10, -5, 5],
                "thickness": 3, "height": 4, "mode": "add"
            }
        }),
    );
    assert_eq!(rib["isError"], false, "rib: {rib}");
    assert!(
        (volume_of(&rib) - (6000.0 - 76.0 + 240.0)).abs() < 0.05,
        "объём после rib: {}",
        volume_of(&rib)
    );

    let listed = client.call("list_features", json!({ "part_id": part_id }));
    assert_eq!(
        feature_types(&listed),
        vec!["box".to_string(), "text".to_string(), "rib".to_string()]
    );
    assert!(
        structured(&listed)["features"][1]["summary"]
            .as_str()
            .is_some_and(|summary| summary.contains("text")),
        "{listed}"
    );

    // Неизвестный символ отвергается схемой с E_ARG до геометрии.
    let bad = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "text", "text": "A@", "height": 7, "depth": 1, "mode": "cut" }
        }),
    );
    assert_eq!(bad["isError"], true, "неизвестный символ: {bad}");
    assert_eq!(structured(&bad)["error"]["code"], "E_ARG");

    client.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mcp_update_feature_check_ignores_features_after_rollback_and_freeze_bumps_revision() {
    let root = scratch_dir("rollback-update");
    let mut client = Client::spawn(&root);

    let created = client.call("new_part", json!({ "name": "rollback_update" }));
    assert_eq!(created["isError"], false, "new_part: {created}");
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();

    let added = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "box", "size": [20, 20, 20], "at": [0, 0, 0] },
        }),
    );
    assert_eq!(added["isError"], false, "add box: {added}");

    // Сломанная фича №2: за маркером rollback она не должна мешать правке №0.
    let broken = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "fillet_all", "radius": 100 },
            "check": false,
        }),
    );
    assert_eq!(broken["isError"], false, "add broken fillet: {broken}");
    let revision_before_freeze = structured(&broken)["revision"]
        .as_u64()
        .expect("revision после add_feature");

    let frozen = client.call(
        "freeze_feature",
        json!({ "part_id": part_id, "through": 1 }),
    );
    assert_eq!(frozen["isError"], false, "freeze_feature: {frozen}");
    let frozen_sc = structured(&frozen);
    let revision_after_freeze = frozen_sc["revision"]
        .as_u64()
        .expect("revision после freeze_feature");
    assert!(
        revision_after_freeze > revision_before_freeze,
        "freeze_feature должен увеличивать revision: {revision_before_freeze} -> {revision_after_freeze}"
    );
    assert_eq!(frozen_sc["active_features"], 1);

    let updated = client.call(
        "update_feature",
        json!({
            "part_id": part_id,
            "index": 0,
            "patch": { "size": [21, 20, 20] },
            "check": true,
        }),
    );
    assert_eq!(
        updated["isError"], false,
        "update_feature активной фичи не должен строить фичу за rollback: {updated}"
    );
    let updated_sc = structured(&updated);
    assert_eq!(updated_sc["feature"]["size"][0], 21.0);
    assert!(
        (volume_of(&updated) - 8400.0).abs() < 1e-3,
        "объём 21×20×20: {}",
        volume_of(&updated)
    );
    assert!(
        updated_sc["revision"].as_u64().unwrap_or(0) > revision_after_freeze,
        "revision не вырос после update_feature: {updated}"
    );

    client.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mcp_expected_revision_conflict_and_success() {
    let root = scratch_dir("revision");
    let mut client = Client::spawn(&root);

    let created = client.call("new_part", json!({ "name": "rev" }));
    assert_eq!(created["isError"], false, "new_part: {created}");
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();

    let added = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "box", "size": [20, 20, 20], "at": [0, 0, 0] },
            "expected_revision": 0,
        }),
    );
    assert_eq!(
        added["isError"], false,
        "add с expected_revision 0: {added}"
    );
    assert_eq!(revision_of(&added), 1);

    // Устаревшая ревизия: конфликт, модель не меняется.
    let stale = client.call(
        "update_feature",
        json!({
            "part_id": part_id,
            "index": 0,
            "patch": { "size": [30, 20, 20] },
            "expected_revision": 0,
        }),
    );
    assert_eq!(
        stale["isError"], true,
        "устаревшая ревизия обязана дать ошибку: {stale}"
    );
    let stale_err = &structured(&stale)["error"];
    assert_eq!(stale_err["code"], "E_CONFLICT", "{stale_err}");
    assert!(
        stale_err["message"]
            .as_str()
            .unwrap_or("")
            .contains("изменён другим процессом"),
        "{stale_err}"
    );
    let info = client.call("info", json!({ "part_id": part_id }));
    assert_eq!(
        revision_of(&info),
        1,
        "ревизия не должна меняться при конфликте"
    );
    let feature = client.call("get_feature", json!({ "part_id": part_id, "index": 0 }));
    assert_eq!(
        structured(&feature)["feature"]["size"][0],
        20.0,
        "модель изменилась при конфликте"
    );

    // if_revision — синоним expected_revision.
    let alias_stale = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "box", "size": [5, 5, 5], "at": [50, 0, 0] },
            "if_revision": 0,
        }),
    );
    assert_eq!(alias_stale["isError"], true, "{alias_stale}");
    assert_eq!(
        structured(&alias_stale)["error"]["code"],
        "E_CONFLICT",
        "{alias_stale}"
    );

    // Актуальная ревизия — успех и рост.
    let updated = client.call(
        "update_feature",
        json!({
            "part_id": part_id,
            "index": 0,
            "patch": { "size": [30, 20, 20] },
            "expected_revision": 1,
        }),
    );
    assert_eq!(
        updated["isError"], false,
        "update с актуальной ревизией: {updated}"
    );
    assert_eq!(revision_of(&updated), 2);

    let frozen_stale = client.call(
        "freeze_feature",
        json!({ "part_id": part_id, "through": 1, "expected_revision": 1 }),
    );
    assert_eq!(
        structured(&frozen_stale)["error"]["code"],
        "E_CONFLICT",
        "{frozen_stale}"
    );
    let frozen = client.call(
        "freeze_feature",
        json!({ "part_id": part_id, "through": 1, "expected_revision": 2, "evaluate": false }),
    );
    assert_eq!(frozen["isError"], false, "{frozen}");
    assert_eq!(revision_of(&frozen), 3);

    let params_stale = client.call(
        "set_parameters",
        json!({ "part_id": part_id, "parameters": { "w": 10 }, "expected_revision": 2 }),
    );
    assert_eq!(
        structured(&params_stale)["error"]["code"],
        "E_CONFLICT",
        "{params_stale}"
    );
    let params = client.call(
        "set_parameters",
        json!({ "part_id": part_id, "parameters": { "w": 10 }, "expected_revision": 3 }),
    );
    assert_eq!(params["isError"], false, "{params}");
    assert_eq!(revision_of(&params), 4);

    // Вторая фича + reorder/delete тоже уважают ревизию.
    let added2 = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "box", "size": [10, 10, 10], "at": [12, 0, 0] },
            "expected_revision": 4,
        }),
    );
    assert_eq!(added2["isError"], false, "{added2}");
    assert_eq!(revision_of(&added2), 5);

    let reorder_stale = client.call(
        "reorder_feature",
        json!({ "part_id": part_id, "from": 1, "to": 0, "expected_revision": 4 }),
    );
    assert_eq!(
        structured(&reorder_stale)["error"]["code"],
        "E_CONFLICT",
        "{reorder_stale}"
    );
    let reordered = client.call(
        "reorder_feature",
        json!({ "part_id": part_id, "from": 1, "to": 0, "expected_revision": 5, "check": true }),
    );
    assert_eq!(reordered["isError"], false, "{reordered}");
    assert_eq!(revision_of(&reordered), 6);

    let delete_stale = client.call(
        "delete_feature",
        json!({ "part_id": part_id, "index": 0, "expected_revision": 5 }),
    );
    assert_eq!(
        structured(&delete_stale)["error"]["code"],
        "E_CONFLICT",
        "{delete_stale}"
    );
    let deleted = client.call(
        "delete_feature",
        json!({ "part_id": part_id, "index": 0, "expected_revision": 6, "check": true }),
    );
    assert_eq!(deleted["isError"], false, "{deleted}");
    assert_eq!(revision_of(&deleted), 7);

    client.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mcp_apply_edits_atomic_success_and_rollback() {
    let root = scratch_dir("apply");
    let mut client = Client::spawn(&root);

    let created = client.call("new_part", json!({ "name": "apply" }));
    assert_eq!(created["isError"], false, "{created}");
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();
    let added = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "box", "size": [20, 20, 20], "at": [0, 0, 0] },
        }),
    );
    assert_eq!(added["isError"], false, "{added}");
    assert_eq!(revision_of(&added), 1);

    // Пакет: добавить вырез-цилиндр и переименовать основу.
    let applied = client.call(
        "apply_edits",
        json!({
            "part_id": part_id,
            "expected_revision": 1,
            "edits": [
                { "op": "add_feature", "feature": { "type": "cylinder", "radius": 3, "height": 10, "at": [0, 0, 0], "mode": "cut" } },
                { "op": "update_feature", "index": 0, "patch": { "name": "base" } }
            ],
        }),
    );
    assert_eq!(applied["isError"], false, "apply_edits: {applied}");
    let sc = structured(&applied);
    assert_eq!(sc["applied"], 2);
    assert_eq!(sc["results"].as_array().expect("results").len(), 2);
    assert_eq!(sc["revision"], 2, "пакет должен поднять ревизию ровно на 1");
    let listed = client.call("list_features", json!({ "part_id": part_id }));
    assert_eq!(feature_types(&listed), vec!["box", "cylinder"]);
    assert_eq!(
        structured(&listed)["features"][0]["name"],
        "base",
        "update_feature внутри пакета не сработал"
    );
    let evaluated = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(evaluated["isError"], false, "{evaluated}");
    let volume = structured(&evaluated)["geometry"]["volume_mm3"]
        .as_f64()
        .expect("volume_mm3");
    let expected = 8000.0 - std::f64::consts::PI * 9.0 * 10.0;
    assert!(
        (volume - expected).abs() < 0.05,
        "объём после пакета: {volume} (ожидалось {expected})"
    );

    // Битый пакет: первая правка корректна, вторая — нет → не применилось ничего.
    let before_info = client.call("info", json!({ "part_id": part_id }));
    let before_rev = revision_of(&before_info);
    let failed = client.call(
        "apply_edits",
        json!({
            "part_id": part_id,
            "expected_revision": before_rev,
            "edits": [
                { "op": "add_feature", "feature": { "type": "box", "size": [5, 5, 5], "at": [10, 0, 0] } },
                { "op": "update_feature", "index": 99, "patch": { "name": "nope" } }
            ],
        }),
    );
    assert_eq!(
        failed["isError"], true,
        "битый пакет обязан упасть: {failed}"
    );
    let err = &structured(&failed)["error"];
    assert_eq!(err["code"], "E_ARG", "{err}");
    assert!(
        err["message"].as_str().unwrap_or("").contains("edits[1]"),
        "{err}"
    );
    let after_info = client.call("info", json!({ "part_id": part_id }));
    assert_eq!(
        revision_of(&after_info),
        before_rev,
        "ревизия выросла после отката"
    );
    assert_eq!(
        structured(&after_info)["feature_count"],
        2,
        "битая правка не откатилась"
    );
    let after_list = client.call("list_features", json!({ "part_id": part_id }));
    assert_eq!(feature_types(&after_list), vec!["box", "cylinder"]);

    // Битый feature внутри add_feature тоже откатывает пакет.
    let bad_feature = client.call(
        "apply_edits",
        json!({
            "part_id": part_id,
            "edits": [
                { "op": "add_feature", "feature": { "type": "box", "size": [10, 10, 10], "at": [12, 0, 0] } },
                { "op": "add_feature", "feature": { "type": "box", "size": [-1, 4, 4] } }
            ],
        }),
    );
    assert_eq!(bad_feature["isError"], true, "{bad_feature}");
    assert_eq!(structured(&bad_feature)["error"]["code"], "E_ARG");
    let final_info = client.call("info", json!({ "part_id": part_id }));
    assert_eq!(structured(&final_info)["feature_count"], 2);
    assert_eq!(revision_of(&final_info), before_rev);

    // Неизвестная операция отвергается.
    let unknown = client.call(
        "apply_edits",
        json!({ "part_id": part_id, "edits": [{ "op": "bogus" }] }),
    );
    assert_eq!(unknown["isError"], true, "{unknown}");
    assert_eq!(structured(&unknown)["error"]["code"], "E_ARG");

    client.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mcp_apply_edits_idempotency_key() {
    let root = scratch_dir("idem");
    let mut client = Client::spawn(&root);

    let created = client.call("new_part", json!({ "name": "idem" }));
    assert_eq!(created["isError"], false, "{created}");
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();
    let payload = json!({
        "part_id": part_id,
        "expected_revision": 0,
        "idempotency_key": "tx-1",
        "edits": [
            { "op": "add_feature", "feature": { "type": "box", "size": [10, 10, 10], "at": [0, 0, 0] } }
        ],
    });
    let first = client.call("apply_edits", payload.clone());
    assert_eq!(first["isError"], false, "{first}");
    let first_sc = structured(&first).clone();
    assert_eq!(first_sc["revision"], 1);
    assert_eq!(
        structured(&client.call("info", json!({ "part_id": part_id })))["feature_count"],
        1
    );

    // Повтор с тем же ключом (и уже устаревшей expected_revision) — тот же
    // ответ без повторного применения.
    let second = client.call("apply_edits", payload);
    assert_eq!(second["isError"], false, "{second}");
    assert_eq!(structured(&second), &first_sc);
    let info = client.call("info", json!({ "part_id": part_id }));
    assert_eq!(
        structured(&info)["feature_count"],
        1,
        "фича добавилась повторно"
    );
    assert_eq!(revision_of(&info), 1, "повтор поднял ревизию");

    // Другой ключ с устаревшей ревизией — конфликт.
    let other_key = client.call(
        "apply_edits",
        json!({
            "part_id": part_id,
            "expected_revision": 0,
            "idempotency_key": "tx-2",
            "edits": [
                { "op": "add_feature", "feature": { "type": "box", "size": [5, 5, 5], "at": [30, 0, 0] } }
            ],
        }),
    );
    assert_eq!(other_key["isError"], true, "{other_key}");
    assert_eq!(
        structured(&other_key)["error"]["code"],
        "E_CONFLICT",
        "{other_key}"
    );

    // add_feature тоже идемпотентен по ключу.
    let add_payload = json!({
        "part_id": part_id,
        "idempotency_key": "add-1",
        "feature": { "type": "box", "size": [8, 8, 8], "at": [5, 0, 0] },
    });
    let add_first = client.call("add_feature", add_payload.clone());
    assert_eq!(add_first["isError"], false, "{add_first}");
    let add_first_sc = structured(&add_first).clone();
    assert_eq!(add_first_sc["feature_count"], 2);
    let add_second = client.call("add_feature", add_payload);
    assert_eq!(add_second["isError"], false, "{add_second}");
    assert_eq!(structured(&add_second), &add_first_sc);
    let info2 = client.call("info", json!({ "part_id": part_id }));
    assert_eq!(
        structured(&info2)["feature_count"],
        2,
        "add_feature повторил добавление"
    );

    client.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mcp_save_part_respects_cli_lock() {
    let root = scratch_dir("lock");
    let mut client = Client::spawn(&root);

    let created = client.call(
        "new_part",
        json!({ "name": "locked", "path": "locked/part.json" }),
    );
    assert_eq!(created["isError"], false, "{created}");
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();
    let added = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "box", "size": [12, 12, 12], "at": [0, 0, 0] },
        }),
    );
    assert_eq!(added["isError"], false, "{added}");

    let dir = root.join("locked");
    fs::create_dir_all(&dir).expect("каталог");
    let lock_path = dir.join("part.json.lock");
    let target = dir.join("part.json");

    // Живой владелец (PID процесса-теста) — запись отклоняется.
    fs::write(&lock_path, format!("{}\n", std::process::id())).expect("записать live lock");
    let busy = client.call("save_part", json!({ "part_id": part_id }));
    assert_eq!(
        busy["isError"], true,
        "живой lock обязан остановить save_part: {busy}"
    );
    let err = &structured(&busy)["error"];
    assert_eq!(err["code"], "E_CONFLICT", "{err}");
    let message = err["message"].as_str().unwrap_or("");
    assert!(message.contains("занят другим процессом"), "{message}");
    assert!(
        message.contains(&std::process::id().to_string()),
        "{message}"
    );
    assert!(
        !target.exists(),
        "файл не должен появиться при занятом lock"
    );
    assert!(lock_path.exists(), "чужой lock не должен удаляться");

    // Осиротевший lock от мёртвого PID удаляется, сохранение проходит.
    fs::write(&lock_path, "999999999\n").expect("записать dead lock");
    let saved = client.call("save_part", json!({ "part_id": part_id }));
    assert_eq!(
        saved["isError"], false,
        "мёртвый lock должен обходиться: {saved}"
    );
    assert!(target.is_file(), "part.json не записан");
    assert!(!lock_path.exists(), "осиротевший lock должен быть удалён");
    let parsed: Value =
        serde_json::from_str(&fs::read_to_string(&target).expect("прочитать")).expect("JSON");
    assert_eq!(parsed["name"], "locked");

    client.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mcp_save_part_detects_external_change_and_expected_revision() {
    let root = scratch_dir("extchange");
    let mut client = Client::spawn(&root);

    let created = client.call(
        "new_part",
        json!({ "name": "ext", "path": "ext/part.json" }),
    );
    assert_eq!(created["isError"], false, "{created}");
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();
    let added = client.call(
        "add_feature",
        json!({
            "part_id": part_id,
            "feature": { "type": "box", "size": [10, 10, 10], "at": [0, 0, 0] },
            "expected_revision": 0,
        }),
    );
    assert_eq!(added["isError"], false, "{added}");
    assert_eq!(revision_of(&added), 1);
    let target = root.join("ext/part.json");

    let stale = client.call(
        "save_part",
        json!({ "part_id": part_id, "expected_revision": 0 }),
    );
    assert_eq!(stale["isError"], true, "{stale}");
    assert_eq!(structured(&stale)["error"]["code"], "E_CONFLICT");
    assert!(
        !target.exists(),
        "save с устаревшей ревизией не должен писать файл"
    );

    let saved = client.call(
        "save_part",
        json!({ "part_id": part_id, "expected_revision": 1 }),
    );
    assert_eq!(saved["isError"], false, "{saved}");
    assert_eq!(revision_of(&saved), 2, "save_part поднимает ревизию");
    assert!(target.is_file());

    // Внешний процесс (например CLI) меняет файл.
    let mut value: Value =
        serde_json::from_str(&fs::read_to_string(&target).expect("прочитать")).expect("JSON");
    value["name"] = json!("changed_by_cli");
    fs::write(
        &target,
        format!(
            "{}\n",
            serde_json::to_string_pretty(&value).expect("сериализовать")
        ),
    )
    .expect("внешняя запись");

    let conflict = client.call(
        "save_part",
        json!({ "part_id": part_id, "expected_revision": 2 }),
    );
    assert_eq!(
        conflict["isError"], true,
        "внешняя правка обязана дать конфликт: {conflict}"
    );
    let err = &structured(&conflict)["error"];
    assert_eq!(err["code"], "E_CONFLICT", "{err}");
    assert!(
        err["message"]
            .as_str()
            .unwrap_or("")
            .contains("изменён другим процессом"),
        "{err}"
    );
    let on_disk: Value =
        serde_json::from_str(&fs::read_to_string(&target).expect("прочитать")).expect("JSON");
    assert_eq!(
        on_disk["name"], "changed_by_cli",
        "файл не должен перезаписаться при конфликте"
    );

    // reload перечитывает файл, после чего save снова работает.
    let reloaded = client.call(
        "open_part",
        json!({ "path": "ext/part.json", "reload": true }),
    );
    assert_eq!(reloaded["isError"], false, "reload: {reloaded}");
    assert_eq!(structured(&reloaded)["name"], "changed_by_cli");
    let revision_after_reload = revision_of(&reloaded);
    let saved_again = client.call(
        "save_part",
        json!({ "part_id": part_id, "expected_revision": revision_after_reload }),
    );
    assert_eq!(
        saved_again["isError"], false,
        "save после reload: {saved_again}"
    );

    client.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mcp_apply_edits_supports_all_operations() {
    let root = scratch_dir("apply-ops");
    let mut client = Client::spawn(&root);

    let created = client.call("new_part", json!({ "name": "ops" }));
    assert_eq!(created["isError"], false, "{created}");
    let part_id = structured(&created)["part_id"]
        .as_str()
        .expect("part_id")
        .to_string();

    let applied = client.call(
        "apply_edits",
        json!({
            "part_id": part_id,
            "expected_revision": 0,
            "edits": [
                { "op": "set_parameters", "parameters": { "w": 20 } },
                { "op": "add_feature", "feature": { "type": "box", "name": "first", "size": ["w", 20, 20], "at": [0, 0, 0] } },
                { "op": "add_feature", "feature": { "type": "box", "name": "second", "size": [10, 10, 10], "at": [7, 0, 0] } },
                { "op": "update_feature", "index": 0, "patch": { "name": "base" } },
                { "op": "reorder_feature", "from": 1, "to": 0 },
                { "op": "freeze_feature", "through": 1 }
            ],
        }),
    );
    assert_eq!(applied["isError"], false, "{applied}");
    let sc = structured(&applied);
    assert_eq!(sc["applied"], 6);
    assert_eq!(sc["revision"], 1);
    let listed = client.call("list_features", json!({ "part_id": part_id }));
    let listed_sc = structured(&listed);
    assert_eq!(feature_types(&listed), vec!["box", "box"]);
    assert_eq!(
        listed_sc["active_through"], 0,
        "freeze_feature внутри пакета не сработал"
    );
    assert_eq!(
        listed_sc["features"][1]["name"], "base",
        "update_feature внутри пакета не сработал"
    );

    let deleted = client.call(
        "apply_edits",
        json!({
            "part_id": part_id,
            "expected_revision": 1,
            "edits": [
                { "op": "delete_feature", "index": 0, "check": false },
                { "op": "freeze_feature", "through": null, "evaluate": false }
            ],
        }),
    );
    assert_eq!(deleted["isError"], false, "{deleted}");
    assert_eq!(structured(&deleted)["revision"], 2);
    let listed2 = client.call("list_features", json!({ "part_id": part_id }));
    assert_eq!(
        structured(&listed2)["features"]
            .as_array()
            .expect("features")
            .len(),
        1
    );
    assert_eq!(structured(&listed2)["features"][0]["name"], "base");
    let evaluated = client.call("evaluate", json!({ "part_id": part_id }));
    assert_eq!(evaluated["isError"], false, "evaluate: {evaluated}");
    assert_eq!(structured(&evaluated)["active_features"], 1);

    client.shutdown();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mcp_exact_profile_add_and_analytic_volume() {
    let root = scratch_dir("exact-profile");
    let mut client = Client::spawn(&root);
    let created = client.call("new_part", json!({"name":"Controller cover"}));
    let part_id = structured(&created)["part_id"].as_str().unwrap();
    let fixture = include_str!("../examples/parts/controller-cover-exact.json");
    let parsed = Part::from_json(fixture).unwrap();
    let numeric_feature = serde_json::to_value(&parsed.features[0]).unwrap();
    let addition = client.call(
        "add_feature",
        json!({
            "part_id": part_id, "feature": numeric_feature
        }),
    );
    assert_eq!(addition["isError"], false, "{addition}");
    let expected = 3.0
        * (80.0 * 48.0
            - (4.0 - std::f64::consts::PI) * 25.0
            - 48.0 * 25.0
            - 2.0 * std::f64::consts::PI * 6.25);
    assert!((volume_of(&addition) - expected).abs() < 1e-6);
    let listed = client.call("list_features", json!({"part_id":part_id}));
    assert!(
        structured(&listed)["features"][0]["summary"]
            .as_str()
            .unwrap()
            .contains("sketch_v1")
    );
    let bad = client.call(
        "update_feature",
        json!({
            "part_id": part_id, "index":0,
            "patch":{"profile":{"sketch":{"holes":[],"points":[]}}}
        }),
    );
    assert_eq!(bad["isError"], true, "{bad}");
    let unchanged = client.call("evaluate", json!({"part_id":part_id}));
    assert!(
        (structured(&unchanged)["geometry"]["volume_mm3"]
            .as_f64()
            .unwrap()
            - expected)
            .abs()
            < 1e-6
    );
    client.shutdown();
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn save_preserves_distinction_between_prefix_and_active_geometry() {
    let dir = scratch_dir("prefix-save");
    let mut client = Client::spawn(&dir);
    let doc = client.call("new_part", json!({"name":"prefixed"}));
    let id = structured(&doc)["part_id"].as_str().unwrap();
    let box_result = client.call(
        "add_feature",
        json!({
            "part_id":id, "feature":{"type":"box","mode":"add","size":[10,10,10]}
        }),
    );
    assert_eq!(box_result["isError"], false, "{box_result}");
    let cut = client.call(
        "add_feature",
        json!({
            "part_id":id,
            "feature":{"type":"cylinder","mode":"cut","radius":2,"height":20,"at":[0,0,-10]}
        }),
    );
    assert_eq!(cut["isError"], false, "{cut}");
    let prefix = client.call("evaluate", json!({"part_id":id,"through":0}));
    let prefix = structured(&prefix)["geometry"]["volume_mm3"]
        .as_f64()
        .unwrap();
    assert!((prefix - 1000.0).abs() <= 1e-8);
    let saved = client.call("save_part", json!({"part_id":id,"path":"prefixed.json"}));
    assert_eq!(saved["isError"], false, "{saved}");
    let info = client.call("info", json!({"part_id":id}));
    assert_eq!(structured(&info)["evaluated"], false, "{info}");
    assert!(structured(&info).get("geometry").is_none());
    let full = client.call("evaluate", json!({"part_id":id}));
    let full = structured(&full);
    assert_eq!(full["active_features"], 2);
    assert_eq!(full["cached"], false);
    let volume = full["geometry"]["volume_mm3"].as_f64().unwrap();
    assert!((volume - (1000.0 - 40.0 * std::f64::consts::PI)).abs() <= 1e-5);
    let saved = client.call("save_part", json!({"part_id":id}));
    assert_eq!(saved["isError"], false, "{saved}");
    let info = client.call("info", json!({"part_id":id}));
    assert_eq!(structured(&info)["evaluated"], true, "{info}");
    assert_eq!(
        structured(&info)["geometry"]["volume_mm3"],
        full["geometry"]["volume_mm3"]
    );
    let hit = client.call("evaluate", json!({"part_id":id}));
    assert_eq!(structured(&hit)["cached"], true, "{hit}");
    client.shutdown();
}

#[test]
fn assembly_edit_stdio_validates_and_reopens_a_transaction() {
    let dir = scratch_dir("assembly");
    let mut client = Client::spawn(&dir);
    let list = client.request("tools/list", json!({}));
    let tool = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "assembly_edit")
        .unwrap();
    assert_eq!(tool["inputSchema"]["properties"]["edits"]["maxItems"], 64);
    let document: Value =
        serde_json::from_str(include_str!("../examples/documents/wall-shelf.qcad.json")).unwrap();
    let pose = json!({"translation_mm":[90, 0, -18], "rotation_xyzw":[0,0,0,1]});
    let good = client.call(
        "assembly_edit",
        json!({"document": document, "edits": [
            {"op":"insert","parent":1,"component":2,"name":"Spare shelf"},
            {"op":"insert","parent":1,"component":3,"name":"Spare support"},
            {"op":"set_pose","parent":1,"instance":5,"pose":pose},
            {"op":"undo"},
            {"op":"redo"}
        ]}),
    );
    assert_eq!(structured(&good)["edits"][1]["instance"], 5);
    let saved = &structured(&good)["document"];
    assert_eq!(saved["next_instance_id"], 6);
    let reopened = client.call("assembly_edit", json!({"document": saved}));
    assert_eq!(
        structured(&reopened)["assembly"]["occurrences"][4]["path"],
        json!([5])
    );
    assert_eq!(
        structured(&reopened)["assembly"]["occurrences"][4]["world_pose"]["translation_mm"],
        json!([90.0, 0.0, -18.0])
    );
    let rejected = client.call(
        "assembly_edit",
        json!({"document": saved, "edits": [
            {"op":"insert","parent":1,"component":2,"name":"Discard"},
            {"op":"set_pose","parent":1,"instance":999,"pose":pose}
        ]}),
    );
    assert_eq!(rejected["isError"], true, "{rejected}");
    assert!(rejected.to_string().contains("assembly edit 1"));
    assert!(rejected.to_string().contains("E_MODEL"));
    let malformed = client.call(
        "assembly_edit",
        json!({"document": saved, "path":"forbidden.qcad.json"}),
    );
    assert_eq!(malformed["isError"], true);
    assert!(malformed.to_string().contains("E_SCHEMA"));
    let too_many = client.call(
        "assembly_edit",
        json!({"document": saved, "edits": vec![json!({"op":"undo"}); 65]}),
    );
    assert_eq!(too_many["isError"], true);
    assert!(too_many.to_string().contains("E_LIMIT"));
    assert_eq!(dir.read_dir().unwrap().count(), 0);
    drop(client);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn mcp_retains_saved_sketch_relations_and_checks_parameter_and_feature_writes() {
    let dir = scratch_dir("persisted-relations");
    let file = dir.join("plate.json");
    let document: Value = serde_json::from_str(include_str!(
        "fixtures/persisted-linear-relations.qcad.json"
    ))
    .unwrap();
    let part = &document["components"][0]["body"]["part"];
    fs::write(&file, part.to_string()).unwrap();
    let before_disk = fs::read(&file).unwrap();
    let mut client = Client::spawn(&dir);
    let opened = client.call("open_part", json!({"path":"plate.json"}));
    assert_eq!(opened["isError"], false, "{opened}");
    let baseline = structured(&opened);
    let id = baseline["part_id"].as_str().unwrap();
    let rev = revision_of(&opened);

    let reject_param = client.call(
        "set_parameters",
        json!({"part_id":id,"parameters":{"drift":1.0},"evaluate":false,"expected_revision":rev}),
    );
    assert_eq!(reject_param["isError"], true, "{reject_param}");
    assert!(
        reject_param.to_string().contains("saved relation #11"),
        "{reject_param}"
    );
    let reject_drop = client.call(
        "update_feature",
        json!({"part_id":id,"index":0,"patch":{"profile":{"sketch":{"relations":null}}},
               "check":false,"expected_revision":rev}),
    );
    assert_eq!(reject_drop["isError"], true, "{reject_drop}");
    assert!(
        reject_drop
            .to_string()
            .contains("existing saved SketchV1 relations"),
        "{reject_drop}"
    );
    let mut points = part["features"][0]["profile"]["sketch"]["points"].clone();
    points[2]["xy"][0] = json!(21.0);
    let reject_move = client.call(
        "update_feature",
        json!({"part_id":id,"index":0,"patch":{"profile":{"sketch":{"points":points}}},
               "check":false,"expected_revision":rev}),
    );
    assert_eq!(reject_move["isError"], true, "{reject_move}");
    assert!(
        reject_move.to_string().contains("saved relation #19"),
        "{reject_move}"
    );
    assert_eq!(fs::read(&file).unwrap(), before_disk);

    let change = client.call(
        "set_parameters",
        json!({"part_id":id,"parameters":{"thick":7.0},"evaluate":true,"expected_revision":rev}),
    );
    assert_eq!(change["isError"], false, "{change}");
    assert_eq!(revision_of(&change), rev + 1);
    let expected_volume = (960.0 - 9.0 * std::f64::consts::PI) * 7.0;
    assert!((volume_of(&change) - expected_volume).abs() < 1e-6);
    let saved = client.call(
        "save_part",
        json!({"part_id":id,"path":"copy.json","expected_revision":rev+1}),
    );
    assert_eq!(saved["isError"], false, "{saved}");
    let after: Value = serde_json::from_slice(&fs::read(dir.join("copy.json")).unwrap()).unwrap();
    assert_eq!(
        after["features"][0]["profile"],
        part["features"][0]["profile"]
    );
    assert_eq!(after["features"][0]["height"], "thick");
    client.shutdown();
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn mcp_through_all_cut_rebuild_error_and_export() {
    let root = scratch_dir("through-all");
    let mut client = Client::spawn(&root);
    let created = client.call("new_part", json!({"name":"adaptive"}));
    let id = structured(&created)["part_id"].clone();
    for feature in [
        json!({"type":"box","size":[30,20,10]}),
        json!({"type":"through_all_cut","profile":{"type":"circle","radius":2},"direction":"both","on_plane":"xz"}),
    ] {
        let added = client.call(
            "add_feature",
            json!({"part_id":id,"feature":feature,"check":true}),
        );
        assert_eq!(added["isError"], false, "{added}");
    }
    let updated = client.call(
        "update_feature",
        json!({"part_id":id,"index":0,"patch":{"size":[30,50,10]},"check":true}),
    );
    assert_eq!(updated["isError"], false, "{updated}");
    assert!((volume_of(&updated) - (15000. - 50. * 4. * std::f64::consts::PI)).abs() < 1e-5);
    let rev = revision_of(&updated);
    let reverse = client.call(
        "update_feature",
        json!({"part_id":id,"index":1,"patch":{"at":[0,80,0],"direction":"reverse"},"check":true}),
    );
    assert_eq!(
        reverse["isError"], true,
        "no cut should not commit: {reverse}"
    );
    let info = client.call("info", json!({"part_id":id}));
    assert_eq!(revision_of(&info), rev);
    for (tool, path) in [
        ("export_3mf", "adaptive.3mf"),
        ("export_step", "adaptive.step"),
    ] {
        let output = client.call(tool, json!({"part_id":id,"path":path}));
        assert_eq!(output["isError"], false, "{output}");
        assert!(root.join(path).metadata().unwrap().len() > 100);
    }
    client.shutdown();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mcp_through_all_at_rollback_marker_validates_the_new_active_prefix() {
    let root = scratch_dir("adaptive-marker");
    let mut client = Client::spawn(&root);
    let id = structured(&client.call("new_part", json!({"name":"marker"})))["part_id"].clone();
    for feature in [
        json!({"type":"box","size":[20,20,10]}),
        json!({"type":"hole","radius":1,"at":[6,0,0],"mode":"cut"}),
    ] {
        assert_eq!(
            client.call("add_feature", json!({"part_id":id,"feature":feature}))["isError"],
            false
        );
    }
    let marker = client.call("freeze_feature", json!({"part_id":id,"through":1}));
    assert_eq!(marker["isError"], false);
    let revision = revision_of(&marker);
    let cut =
        json!({"type":"through_all_cut","profile":{"type":"circle","radius":2},"direction":"both"});
    let mut miss = cut.clone();
    miss["at"] = json!([90, 0, 0]);
    let failed = client.call(
        "add_feature",
        json!({"part_id":id,"index":1,"feature":miss,"check":true,"expected_revision":revision}),
    );
    assert_eq!(failed["isError"], true, "{failed}");
    let info = client.call("info", json!({"part_id":id}));
    assert_eq!(revision_of(&info), revision);
    let valid = client.call(
        "add_feature",
        json!({"part_id":id,"index":1,"feature":cut,"check":true,"expected_revision":revision}),
    );
    assert_eq!(valid["isError"], false, "{valid}");
    assert_eq!(structured(&valid)["active_through"], 1);
    assert!((volume_of(&valid) - (4000. - 40. * std::f64::consts::PI)).abs() < 1e-5);
    let ev = client.call("evaluate", json!({"part_id":id}));
    assert!(
        (structured(&ev)["geometry"]["volume_mm3"].as_f64().unwrap() - volume_of(&valid)).abs()
            < 1e-6
    );
    // Inserting after (not at) the marker leaves an invalid feature inactive.
    let hidden = client.call(
        "add_feature",
        json!({"part_id":id,"index":3,"feature":miss,"check":true}),
    );
    assert_eq!(hidden["isError"], false, "{hidden}");
    assert_eq!(structured(&hidden)["active_through"], 1);
    assert!((volume_of(&hidden) - volume_of(&valid)).abs() < 1e-6);
    client.shutdown();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mcp_face_sketch_boss_discovery_cas_and_atomic_support() {
    let dir = scratch_dir("face-sketch-boss");
    let mut client = Client::spawn(&dir);
    let stock: Value =
        serde_json::from_str(include_str!("fixtures/located-rectangular-extrusion.json")).unwrap();
    let id = structured(&client.call("new_part", json!({"name":"supported"})))["part_id"].clone();
    assert_eq!(
        client.call(
            "add_feature",
            json!({"part_id":id,"feature":stock["features"][0]})
        )["isError"],
        false
    );
    let params = client.call("set_parameters", json!({"part_id":id,"parameters":{"r":1}}));
    assert_eq!(params["isError"], false, "{params}");
    let listed = client.call(
        "list_features",
        json!({"part_id":id,"include_sketch_supports":true}),
    );
    let discovery = structured(&listed);
    assert_eq!(discovery["features"][0]["id"], 1);
    let rev = discovery["revision"].as_u64().unwrap();
    let all = discovery["sketch_supports"].as_array().unwrap();
    assert_eq!(all.len(), 6);
    let z = all
        .iter()
        .find(|row| row["support"]["side"] == "z_max")
        .unwrap();
    assert_eq!(z["support"]["source_feature_id"], 1);
    assert_eq!(z["frame"]["origin"], json!([0.0, 0.0, 2.0]));
    assert_eq!(z["frame"]["normal"], json!([0.0, 0.0, 1.0]));
    assert_eq!(z["outline_uv_mm"].as_array().unwrap().len(), 4);
    let feature = json!({"type":"face_sketch_boss","support":z["support"],"height":2, "profile":{"type":"sketch_v1","sketch":{"points":[{"id":1,"xy":[3,3]}],"outer":{"id":1,"curves":[{"id":1,"type":"circle","center":1,"radius":"r"}]}}}});
    let accepted = client.call(
        "add_feature",
        json!({"part_id":id,"expected_revision":rev,"feature":feature}),
    );
    assert_eq!(accepted["isError"], false, "{accepted}");
    let rev = revision_of(&accepted);
    assert!((volume_of(&accepted) - (108. + 2. * std::f64::consts::PI)).abs() < 1e-5);
    let q = client.call(
        "list_features",
        json!({"part_id":id,"include_sketch_supports":true}),
    );
    assert_eq!(structured(&q)["sketch_supports"], json!([])); // not a verified unmodified support now
    let stale = client.call(
        "update_feature",
        json!({"part_id":id,"index":0,"patch":{"height":4},"expected_revision":rev-1}),
    );
    assert_eq!(stale["isError"], true);
    let mut miss = feature["profile"].clone();
    miss["sketch"]["points"][0]["xy"] = json!([100, 100]);
    for patch in [
        json!({"support":{"source_feature_id":99}}),
        json!({"support":{"side":"rounded"}}),
        json!({"mode":"cut"}),
        json!({"profile":miss}),
        json!({"at":[0,0,0]}),
    ] {
        let failed = client.call(
            "update_feature",
            json!({"part_id":id,"index":1,"expected_revision":rev,"check":false,"patch":patch}),
        );
        assert_eq!(failed["isError"], true, "{patch}: {failed}");
        assert_eq!(
            revision_of(&client.call("info", json!({"part_id":id}))),
            rev
        );
    }
    for (tool, args) in [
        (
            "update_feature",
            json!({"index":0,"patch":{"enabled":false}}),
        ),
        ("delete_feature", json!({"index":0})),
        ("reorder_feature", json!({"from":0,"to":1})),
    ] {
        let mut args = args;
        args["part_id"] = id.clone();
        args["expected_revision"] = json!(rev);
        args["check"] = json!(false);
        let failed = client.call(tool, args);
        assert_eq!(failed["isError"], true, "{tool}: {failed}");
        assert_eq!(
            revision_of(&client.call("info", json!({"part_id":id}))),
            rev
        );
    }
    let host_edit = client.call(
        "update_feature",
        json!({"part_id":id,"index":0,"expected_revision":rev,"patch":{"at":[7,0,0],"height":4}}),
    );
    assert_eq!(host_edit["isError"], false, "{host_edit}");
    let rev = revision_of(&host_edit);
    assert!((volume_of(&host_edit) - (216. + 2. * std::f64::consts::PI)).abs() < 1e-5);
    let wrong_parameter = client.call(
        "set_parameters",
        json!({"part_id":id,"expected_revision":rev,"parameters":{"r":10},"evaluate":false}),
    );
    assert_eq!(wrong_parameter["isError"], true, "{wrong_parameter}");
    let height_edit = client.call(
        "update_feature",
        json!({"part_id":id,"index":1,"expected_revision":rev,"patch":{"height":3}}),
    );
    assert_eq!(height_edit["isError"], false, "{height_edit}");
    assert!((volume_of(&height_edit) - (216. + 3. * std::f64::consts::PI)).abs() < 1e-5);
    let rev = revision_of(&height_edit);
    let save = client.call(
        "save_part",
        json!({"part_id":id,"expected_revision":rev,"path":"part.json"}),
    );
    assert_eq!(save["isError"], false, "{save}");
    let saved: Value = serde_json::from_slice(&fs::read(dir.join("part.json")).unwrap()).unwrap();
    assert_eq!(saved["features"][1]["support"], feature["support"]);
    assert_eq!(
        saved["features"][1]["profile"]["sketch"]["outer"]["curves"][0]["radius"],
        "r"
    );
    assert!(
        saved["features"][1]["profile"]["sketch"]
            .get("plane")
            .is_none()
    );
    for (tool, path) in [("export_step", "boss.step"), ("export_3mf", "boss.3mf")] {
        let export = client.call(tool, json!({"part_id":id,"path":path}));
        assert_eq!(export["isError"], false, "{export}");
        assert!(dir.join(path).metadata().unwrap().len() > 100);
    }
    // Reload from bytes (not the cached handle), then refuse to replace this
    // document with an externally broken active attachment.
    let reopen = client.call("open_part", json!({"path":"part.json","reload":true}));
    assert_eq!(reopen["isError"], false, "{reopen}");
    let active_rev = revision_of(&reopen);
    let mut broken = saved.clone();
    broken["features"][1]["support"]["source_feature_id"] = json!(99);
    fs::write(dir.join("part.json"), broken.to_string()).unwrap();
    let refused = client.call("open_part", json!({"path":"part.json","reload":true}));
    assert_eq!(refused["isError"], true, "{refused}");
    assert_eq!(
        revision_of(&client.call("info", json!({"part_id":id}))),
        active_rev
    );
    let fr = client.call("freeze_feature", json!({"part_id":id,"through":1}));
    assert_eq!(fr["isError"], false);
    let rebind = client.call(
        "update_feature",
        json!({"part_id":id,"index":1,"patch":{"support":{"source_feature_id":99}}}),
    );
    assert_eq!(
        rebind["isError"], true,
        "stored support identity is immutable even while inactive"
    );
    let changed = client.call(
        "update_feature",
        json!({"part_id":id,"index":1,"patch":{"profile":miss}}),
    );
    assert_eq!(
        changed["isError"], false,
        "sketch behind rollback may be edited: {changed}"
    );
    let r = revision_of(&changed);
    let fail = client.call(
        "freeze_feature",
        json!({"part_id":id,"through":null,"evaluate":false,"expected_revision":r}),
    );
    assert_eq!(fail["isError"], true, "{fail}");
    assert_eq!(revision_of(&client.call("info", json!({"part_id":id}))), r);
    client.shutdown();
    fs::remove_dir_all(dir).unwrap();
}
