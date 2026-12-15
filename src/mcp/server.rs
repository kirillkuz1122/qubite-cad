//! Цикл stdio и диспетчеризация JSON-RPC 2.0.
//!
//! stdout — только протокол (одно сообщение = одна строка UTF-8), логи — stderr.
//! Паника внутри инструмента ловится `catch_unwind` и превращается в `E_INTERNAL`,
//! цикл продолжает работу.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};

use serde_json::{Value, json};

use super::model::{DocStore, E_INTERNAL, E_LIMIT, ToolError};
use super::protocol::{
    INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND, PARSE_ERROR, PROTOCOL_VERSION, SERVER_NAME,
    error, success,
};
use super::sandbox::Sandbox;
use super::tools;

/// Максимум одного сообщения, байт.
pub const MAX_MESSAGE_BYTES: u64 = 8 * 1024 * 1024;
/// Каждому успешно применённому ключу гарантируем повтор до конца сессии.
const MAX_IDEMPOTENCY_ENTRIES: usize = 1024;

/// Состояние сервера: sandbox и открытые документы.
pub struct Server {
    /// Корневой каталог.
    pub sandbox: Sandbox,
    /// Документы сессии.
    pub store: DocStore,
    /// Результаты идемпотентных вызовов: ключ → сохранённый ответ.
    idempotency: HashMap<String, Value>,
    /// Максимум одного сообщения, байт (`QC_MCP_MAX_MSG_BYTES` или
    /// [`MAX_MESSAGE_BYTES`]).
    max_message_bytes: u64,
}

impl Server {
    /// Новый сервер.
    pub fn new(sandbox: Sandbox, max_docs: usize) -> Self {
        Self {
            sandbox,
            store: DocStore::new(max_docs),
            idempotency: HashMap::new(),
            max_message_bytes: max_message_bytes_from_env(),
        }
    }

    /// Запрос выполняется последовательно. На промахе проверяем ёмкость
    /// *до* правки: нельзя успешно применить команду без возможности повтора.
    pub fn idempotent_get(
        &self,
        scope: &str,
        part_id: &str,
        key: &str,
    ) -> Result<Option<Value>, ToolError> {
        if let Some(cached) = self.idempotency.get(&format!("{scope}:{part_id}:{key}")) {
            return Ok(Some(cached.clone()));
        }
        if self.idempotency.len() >= MAX_IDEMPOTENCY_ENTRIES {
            return Err(ToolError::new(
                E_LIMIT,
                format!(
                    "достигнут лимит {MAX_IDEMPOTENCY_ENTRIES} ключей идемпотентности за сессию"
                ),
            )
            .with_path("/idempotency_key")
            .with_hint("сохраните документы и начните новую сессию")
            .with_retryable(false));
        }
        Ok(None)
    }

    /// Запоминает результат успешного вызова после проверки idempotent_get.
    pub fn idempotent_put(&mut self, scope: &str, part_id: &str, key: &str, result: &Value) {
        self.idempotency
            .insert(format!("{scope}:{part_id}:{key}"), result.clone());
    }

    /// Основной цикл stdio: читает запросы построчно, отвечает одной строкой.
    pub fn serve_stdio(&mut self) {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        let stdout = std::io::stdout();
        let mut writer = stdout.lock();
        loop {
            let buffer = match read_line_limited(&mut reader, self.max_message_bytes) {
                Ok(LineRead::Eof) => break,
                Ok(LineRead::TooLong) => {
                    let response = error(
                        Value::Null,
                        INVALID_REQUEST,
                        format!(
                            "E_LIMIT: сообщение больше предела {} байт",
                            self.max_message_bytes
                        ),
                    );
                    if write_response(&mut writer, response).is_err() {
                        break;
                    }
                    continue;
                }
                Ok(LineRead::Line(buffer)) => buffer,
                Err(err) => {
                    eprintln!("qc-mcp: ошибка чтения stdin: {err}");
                    break;
                }
            };
            if buffer.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let Ok(text) = std::str::from_utf8(&buffer) else {
                let response = error(Value::Null, PARSE_ERROR, "сообщение не является UTF-8");
                if write_response(&mut writer, response).is_err() {
                    break;
                }
                continue;
            };
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            if let Some(response) = handle_line(self, text)
                && write_response(&mut writer, response).is_err()
            {
                eprintln!("qc-mcp: ошибка записи в stdout");
                break;
            }
        }
    }
}

/// Ограничение из окружения (для тестов) или [`MAX_MESSAGE_BYTES`].
fn max_message_bytes_from_env() -> u64 {
    std::env::var("QC_MCP_MAX_MSG_BYTES")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(MAX_MESSAGE_BYTES)
}

enum LineRead {
    Eof,
    Line(Vec<u8>),
    TooLong,
}

/// Читает строку до `\n`, не накапливая больше `limit` байт. При превышении
/// остаток строки дренируется до `\n` без роста памяти.
fn read_line_limited<R: BufRead>(reader: &mut R, limit: u64) -> std::io::Result<LineRead> {
    let mut buffer = Vec::new();
    let mut too_long = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(if too_long {
                LineRead::TooLong
            } else if buffer.is_empty() {
                LineRead::Eof
            } else {
                LineRead::Line(buffer)
            });
        }
        if let Some(position) = available.iter().position(|&byte| byte == b'\n') {
            if !too_long {
                let total = buffer.len() as u64 + position as u64 + 1;
                if total > limit {
                    too_long = true;
                    buffer.clear();
                    buffer.shrink_to_fit();
                } else {
                    buffer.extend_from_slice(&available[..=position]);
                }
            }
            reader.consume(position + 1);
            return Ok(if too_long {
                LineRead::TooLong
            } else {
                LineRead::Line(buffer)
            });
        }
        let length = available.len();
        if !too_long {
            if buffer.len() as u64 + length as u64 > limit {
                too_long = true;
                buffer.clear();
                buffer.shrink_to_fit();
            } else {
                buffer.extend_from_slice(available);
            }
        }
        reader.consume(length);
    }
}

/// Обрабатывает одну строку JSON-RPC.
pub fn handle_line(server: &mut Server, line: &str) -> Option<Value> {
    let request: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(err) => {
            return Some(error(
                Value::Null,
                PARSE_ERROR,
                format!("не удалось разобрать JSON: {err}"),
            ));
        }
    };
    handle_request(server, &request)
}

fn handle_request(server: &mut Server, request: &Value) -> Option<Value> {
    let Some(obj) = request.as_object() else {
        return Some(error(
            Value::Null,
            INVALID_REQUEST,
            "JSON-RPC-запрос должен быть объектом",
        ));
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return id.map(|id| error(id, INVALID_REQUEST, "в запросе не указан method"));
    };
    if method.starts_with("notifications/") {
        return None;
    }
    let Some(id) = id else {
        // Уведомления без id не получают ответа.
        return None;
    };
    let params = obj.get("params").cloned().unwrap_or(Value::Null);
    match method {
        "initialize" => Some(success(id, initialize_result())),
        "ping" => Some(success(id, json!({}))),
        "tools/list" => Some(success(id, json!({ "tools": tools::list_tools() }))),
        "resources/list" => Some(success(id, json!({ "resources": [] }))),
        "resources/templates/list" => Some(success(id, json!({ "resourceTemplates": [] }))),
        "prompts/list" => Some(success(id, json!({ "prompts": [] }))),
        "tools/call" => Some(handle_tools_call(server, id, &params)),
        other => Some(error(
            id,
            METHOD_NOT_FOUND,
            format!("метод «{other}» не поддерживается"),
        )),
    }
}

fn initialize_result() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": {
            "tools": {},
            "resources": {},
            "prompts": {},
        },
        "serverInfo": {
            "name": SERVER_NAME,
            "version": env!("CARGO_PKG_VERSION"),
        },
        "instructions": "qc-mcp — MCP-сервер Qubite CAD. Создайте деталь (new_part), \
                         импортируйте STEP как тело без истории (import_step), \
                         добавляйте и правьте фичи (add_feature, update_feature, delete_feature, \
                         reorder_feature, freeze_feature), проверяйте геометрию (evaluate, \
                         measure, validate), смотрите превью (render_snapshot) и \
                         экспортируйте STEP/STL/3MF.",
    })
}

fn handle_tools_call(server: &mut Server, id: Value, params: &Value) -> Value {
    let Some(params_obj) = params.as_object() else {
        return error(
            id,
            INVALID_PARAMS,
            "params: ожидается объект {name, arguments}",
        );
    };
    let Some(name) = params_obj.get("name").and_then(Value::as_str) else {
        return error(
            id,
            INVALID_PARAMS,
            "params.name: ожидается строка с именем инструмента",
        );
    };
    if !tools::is_known_tool(name) {
        return error(
            id,
            INVALID_PARAMS,
            format!("неизвестный инструмент: {name}"),
        );
    }
    let arguments = match params_obj.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(value @ Value::Object(_)) => value.clone(),
        Some(_) => {
            return error(
                id,
                INVALID_PARAMS,
                "params.arguments: ожидается JSON-объект",
            );
        }
    };

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        tools::call_tool(server, name, &arguments)
    }));
    match outcome {
        Ok(Ok(output)) => {
            let mut content = vec![json!({ "type": "text", "text": output.text })];
            if let Some((mime, data)) = output.image {
                content.push(json!({
                    "type": "image",
                    "data": data,
                    "mimeType": mime,
                }));
            }
            success(
                id,
                json!({
                    "content": content,
                    "structuredContent": output.structured,
                    "isError": false,
                }),
            )
        }
        Ok(Err(err)) => tool_error_response(id, &err),
        Err(_) => tool_error_response(
            id,
            &ToolError::new(E_INTERNAL, "внутренняя ошибка: паника в инструменте")
                .with_retryable(false),
        ),
    }
}

fn tool_error_response(id: Value, err: &ToolError) -> Value {
    success(
        id,
        json!({
            "content": [{ "type": "text", "text": err.message }],
            "structuredContent": err.to_json(),
            "isError": true,
        }),
    )
}

fn write_response(writer: &mut impl Write, value: Value) -> std::io::Result<()> {
    let line = serde_json::to_string(&value).unwrap_or_else(|_| {
        "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32603,\"message\":\
         \"ошибка сериализации ответа\"}}"
            .to_string()
    });
    writer.write_all(line.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

#[test]
fn idempotency_limit_preserves_replays_and_rejects_mutation() {
    let sandbox = Sandbox::new(std::path::Path::new(".")).unwrap();
    let mut server = Server::new(sandbox, 1);
    let doc = tools::call_tool(&mut server, "new_part", &json!({})).unwrap();
    let id = doc.structured["part_id"].as_str().unwrap();
    let add = json!({
        "part_id": id, "idempotency_key": "saved",
        "feature": { "type": "box", "size": [10, 10, 10] }, "check": false
    });
    let first = tools::call_tool(&mut server, "add_feature", &add).unwrap();
    for i in 1..MAX_IDEMPOTENCY_ENTRIES {
        server.idempotent_put("apply_edits", id, &i.to_string(), &Value::Null);
    }
    let replay = tools::call_tool(&mut server, "add_feature", &add).unwrap();
    assert_eq!(replay.structured, first.structured);
    let mut fresh = add;
    fresh["idempotency_key"] = json!("fresh");
    let batch = json!({
        "part_id": id, "idempotency_key": "fresh",
        "edits": [{"op": "set_parameters", "parameters": {"width": 20}}]
    });
    for (name, payload) in [("add_feature", fresh), ("apply_edits", batch)] {
        let error = tools::call_tool(&mut server, name, &payload).err().unwrap();
        assert_eq!(error.code, E_LIMIT);
        assert_eq!(server.store.get(id).unwrap().revision, 1);
    }
}
