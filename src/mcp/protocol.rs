//! JSON-RPC 2.0: константы, сборка ответов и ошибок.

use serde_json::{Value, json};

/// Версия JSON-RPC.
pub const JSONRPC: &str = "2.0";
/// Основная версия MCP-протокола.
pub const PROTOCOL_VERSION: &str = "2025-06-18";
/// Имя сервера в `initialize`.
pub const SERVER_NAME: &str = "qc-mcp";

/// Разбор JSON не удался.
pub const PARSE_ERROR: i64 = -32700;
/// Невалидный JSON-RPC-запрос.
pub const INVALID_REQUEST: i64 = -32600;
/// Метод не найден.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// Невалидные параметры.
pub const INVALID_PARAMS: i64 = -32602;

/// Ответ с результатом.
pub fn success(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": JSONRPC,
        "id": id,
        "result": result,
    })
}

/// Ответ с ошибкой JSON-RPC.
pub fn error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": JSONRPC,
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        },
    })
}
