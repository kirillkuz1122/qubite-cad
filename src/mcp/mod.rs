//! MCP-сервер Qubite CAD (`qc-mcp`, feature `mcp`).
//!
//! stdio JSON-RPC 2.0: `initialize`, `ping`, `tools/list`, `tools/call`.
//! Модули:
//! - [`protocol`] — константы и ответы JSON-RPC;
//! - [`server`] — цикл stdio и диспетчеризация;
//! - [`model`] — `PartDoc`, документы, ошибки, проверка фич;
//! - [`sandbox`] — пути внутри `--root`;
//! - [`tools`] — реестр и реализация инструментов;
//! - [`render`] — камера, PNG и base64.
//!
//! Модуль подключается бинарём через `#[path = "../mcp/mod.rs"]`, чтобы не
//! менять `lib.rs`; feature-gate — `required-features = ["mcp"]` в Cargo.toml.

pub mod model;
pub mod protocol;
pub mod render;
pub mod sandbox;
pub mod server;
pub mod tools;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use serde_json::json;

use self::sandbox::Sandbox;
use self::server::Server;

/// CLI `qc-mcp`.
#[derive(Debug, Parser)]
#[command(
    name = "qc-mcp",
    version,
    about = "MCP-сервер Qubite CAD: параметрические детали по JSON-RPC 2.0",
    long_about = None,
)]
pub struct Args {
    /// Sandbox-каталог: все пути считаются от него; создаётся при старте.
    #[arg(long, value_name = "DIR")]
    pub root: Option<PathBuf>,

    /// Напечатать JSON-список инструментов и выйти (без транспорта).
    #[arg(long)]
    pub dump_tools: bool,

    /// Сколько документов держать открытыми.
    #[arg(long, value_name = "N", default_value_t = 16)]
    pub max_docs: usize,
}

/// Точка входа бинаря.
pub fn run_from_env() -> ExitCode {
    let args = Args::parse();
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("qc-mcp: {message}");
            ExitCode::from(2)
        }
    }
}

fn run(args: Args) -> Result<(), String> {
    if args.dump_tools {
        let value = json!({ "tools": tools::list_tools() });
        let text = serde_json::to_string(&value)
            .map_err(|err| format!("не удалось сериализовать список инструментов: {err}"))?;
        println!("{text}");
        return Ok(());
    }
    let Some(root) = args.root else {
        return Err(
            "укажите --root DIR (sandbox-каталог) или --dump-tools для списка инструментов"
                .to_string(),
        );
    };
    if args.max_docs == 0 || args.max_docs > 1024 {
        return Err("--max-docs: ожидается число в диапазоне 1..=1024".to_string());
    }
    let sandbox = Sandbox::new(&root).map_err(|err| err.message)?;
    eprintln!(
        "qc-mcp: sandbox={}, instruments={}",
        sandbox.root().display(),
        tools::TOOL_NAMES.len()
    );
    let mut server = Server::new(sandbox, args.max_docs);
    server.serve_stdio();
    Ok(())
}
