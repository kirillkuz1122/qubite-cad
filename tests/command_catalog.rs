//! Exercise catalog routing through the installed command entry points.

use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use qubite_cad::command_catalog::CommandId;
use serde_json::{Value, json};

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "qubite-command-catalog-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn cli(&self, args: &[&str]) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_qubite-cad"))
            .arg("--json")
            .args(args)
            .current_dir(&self.0)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn size_and_volume(geometry: &Value, volume: f64) {
    for (seen, size) in geometry["size_mm"]
        .as_array()
        .unwrap()
        .iter()
        .zip([10., 4., 3.])
    {
        assert!((seen.as_f64().unwrap() - size).abs() < 1e-6, "{geometry}");
    }
    assert_eq!(geometry["size_mm"].as_array().unwrap().len(), 3);
    assert!(
        (geometry["volume_mm3"].as_f64().unwrap() - volume).abs() < 1e-6,
        "{geometry}"
    );
}

#[test]
fn cli_catalog_routes_real_edit_measure_and_export() {
    let tmp = Temp::new();
    fs::write(
        tmp.0.join("part.json"),
        json!({
            "schema_version":1, "name":"plate", "units":"mm",
            "features":[{"type":"box","size":[10,4,3], "at":[0,0,1.5]}],
        })
        .to_string(),
    )
    .unwrap();
    let raw = tmp.cli(&["catalog", "solid.cylinder"]);
    assert_eq!(raw["schema_version"], 1);
    assert_eq!(raw["length_unit"], "mm");
    let def = &raw["commands"][0];
    assert_eq!(def["id"], "solid.cylinder");
    let mut args = def["cli"]["command"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect::<Vec<_>>();
    let payload = CommandId::SolidCylinder
        .definition()
        .feature_payload(json!({
            "radius":1,"height":5,"at":[0,0,-1],"mode":"cut"
        }))
        .unwrap()
        .to_string();
    assert_eq!(def["cli"]["feature_type"], "cylinder");
    args.extend(["part.json", "--feature-json", &payload]);
    tmp.cli(&args);
    let measure = tmp.cli(&["catalog", "inspect.measure"]);
    let command = measure["commands"][0]["cli"]["command"][0]
        .as_str()
        .unwrap();
    size_and_volume(
        &tmp.cli(&[command, "part.json"]),
        120. - 3. * std::f64::consts::PI,
    );
    let export = tmp.cli(&["catalog", "export.stl"]);
    let cli = &export["commands"][0]["cli"];
    tmp.cli(&[
        cli["command"][0].as_str().unwrap(),
        "part.json",
        "--format",
        cli["format"].as_str().unwrap(),
        "--out",
        "part.stl",
    ]);
    let stl = fs::read(tmp.0.join("part.stl")).unwrap();
    let count = u32::from_le_bytes(stl[80..84].try_into().unwrap()) as usize;
    assert!(count > 12);
    assert_eq!(stl.len(), 84 + 50 * count);

    let unknown = Command::new(env!("CARGO_BIN_EXE_qubite-cad"))
        .args(["--json", "catalog", "no.such.command"])
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(2));
    assert_eq!(
        serde_json::from_slice::<Value>(&unknown.stderr).unwrap()["error"]["kind"],
        "model"
    );
    assert!(unknown.stdout.is_empty());
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_catalog_has_cli_parity_and_routes_with_the_same_sandbox() {
    use qubite_cad::command_catalog::RESOURCE_URI;
    use std::{
        io::{BufRead, BufReader, Write},
        process::Stdio,
    };

    let tmp = Temp::new();
    let mut server = Command::new(env!("CARGO_BIN_EXE_qc-mcp"))
        .arg("--root")
        .arg(&tmp.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut output = BufReader::new(server.stdout.take().unwrap());
    let mut id = 0;
    let mut rpc = |method: &str, params: Value| {
        id += 1;
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        assert!(output.read_line(&mut line).unwrap() > 0);
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], id);
        if method == "initialize" {
            writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0","method":"notifications/initialized"})
            )
            .unwrap();
            input.flush().unwrap();
        }
        response
    };
    let init = rpc(
        "initialize",
        json!({
            "protocolVersion":"2025-06-18", "capabilities":{}, "clientInfo":{"name":"catalog-test","version":"1"}
        }),
    );
    assert!(init["result"]["capabilities"]["resources"].is_object());
    let list = rpc("resources/list", json!({}));
    assert_eq!(list["result"]["resources"][0]["uri"], RESOURCE_URI);
    assert_eq!(
        list["result"]["resources"][0]["mimeType"],
        "application/json"
    );
    let read = rpc("resources/read", json!({"uri":RESOURCE_URI}));
    let catalog: Value =
        serde_json::from_str(read["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(catalog, tmp.cli(&["catalog"]));
    assert_eq!(
        rpc("resources/read", json!({"uri":"file:///not-a-catalog"}))["error"]["code"],
        -32002
    );
    assert_eq!(rpc("resources/read", json!({}))["error"]["code"], -32602);
    let listed = rpc("tools/list", json!({}));
    let names = listed["result"]["tools"].as_array().unwrap();
    for def in catalog["commands"].as_array().unwrap() {
        let tool = &def["mcp"]["tool"];
        if !tool.is_null() {
            assert!(names.iter().any(|entry| &entry["name"] == tool), "{def}");
        }
    }
    let route = |id: &str| {
        catalog["commands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|cmd| cmd["id"] == id)
            .unwrap()["mcp"]["tool"]
            .as_str()
            .unwrap()
    };
    let mut call = |tool: &str, args: Value| {
        let response = rpc("tools/call", json!({"name":tool,"arguments":args}));
        assert!(response.get("error").is_none(), "{response}");
        response["result"].clone()
    };
    let created = call("new_part", json!({"name":"base"}));
    assert_eq!(created["isError"], false);
    let part_id = created["structuredContent"]["part_id"].as_str().unwrap();
    let payload = CommandId::SolidBox
        .definition()
        .feature_payload(json!({"size":[10,4,3]}))
        .unwrap();
    let result = call(
        route("solid.box"),
        json!({"part_id":part_id,"feature":payload}),
    );
    assert_eq!(result["isError"], false, "{result}");
    let measure = call(route("inspect.measure"), json!({"part_id":part_id}));
    assert_eq!(measure["isError"], false, "{measure}");
    size_and_volume(&measure["structuredContent"]["geometry"], 120.0);
    let stl = call(
        route("export.stl"),
        json!({"part_id":part_id,"path":"part.stl"}),
    );
    assert_eq!(stl["isError"], false, "{stl}");
    let escape = call(
        route("export.stl"),
        json!({"part_id":part_id,"path":"../outside.stl"}),
    );
    assert_eq!(escape["isError"], true, "{escape}");
    assert_eq!(escape["structuredContent"]["error"]["code"], "E_PATH");
    assert!(fs::metadata(tmp.0.join("part.stl")).unwrap().len() > 84);
    drop(input);
    assert!(server.wait().unwrap().success());
}
