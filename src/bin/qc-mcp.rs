//! `qc-mcp` — MCP-сервер Qubite CAD (feature `mcp`).
//!
//! Вся логика — в модуле [`mcp`](src/mcp): clap разбирает аргументы, сервер
//! работает по stdio JSON-RPC 2.0.

#[path = "../mcp/mod.rs"]
mod mcp;

fn main() -> std::process::ExitCode {
    mcp::run_from_env()
}
