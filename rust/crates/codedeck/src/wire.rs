//! The RPC framing T3 Code servers speak on `/ws`: Effect RPC messages,
//! JSON-encoded, one message or an array of them per WebSocket text frame.

use serde_json::{Value, json};

/// Orchestration protocol this client is written against.
pub const PROTOCOL_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq)]
pub enum FromServer {
    /// Stream values for a request. Each chunk must be acknowledged.
    Chunk {
        request_id: String,
        values: Vec<Value>,
    },
    /// The request finished.
    Exit {
        request_id: String,
        result: Result<Value, RpcError>,
    },
    /// The server failed outside any one request.
    Defect(String),
    Ping,
    Pong,
    /// A message this client doesn't know; kept so a newer server can't break it.
    Unknown(Value),
}

#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    /// The error's `_tag`, e.g. `OrchestrationV2DispatchCommandError`.
    pub tag: String,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.tag.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.tag, self.message)
        }
    }
}

impl std::error::Error for RpcError {}

impl RpcError {
    pub fn local(message: impl Into<String>) -> RpcError {
        RpcError {
            tag: String::new(),
            message: message.into(),
        }
    }
}

pub fn request(id: &str, method: &str, payload: &Value) -> String {
    json!({ "_tag": "Request", "id": id, "tag": method, "payload": payload, "headers": [] })
        .to_string()
}

pub fn ack(request_id: &str) -> String {
    json!({ "_tag": "Ack", "requestId": request_id }).to_string()
}

pub fn interrupt(request_id: &str) -> String {
    json!({ "_tag": "Interrupt", "requestId": request_id, "interruptors": [] }).to_string()
}

pub fn ping() -> String {
    r#"{"_tag":"Ping"}"#.to_string()
}

pub fn pong() -> String {
    r#"{"_tag":"Pong"}"#.to_string()
}

pub fn decode(text: &str) -> Result<Vec<FromServer>, serde_json::Error> {
    let value: Value = serde_json::from_str(text)?;
    Ok(match value {
        Value::Array(items) => items.into_iter().map(decode_one).collect(),
        other => vec![decode_one(other)],
    })
}

fn id_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn decode_one(mut m: Value) -> FromServer {
    match m["_tag"].as_str().unwrap_or_default() {
        "Chunk" => FromServer::Chunk {
            request_id: id_of(&m["requestId"]),
            values: match m["values"].take() {
                Value::Array(v) => v,
                _ => Vec::new(),
            },
        },
        "Exit" => FromServer::Exit {
            request_id: id_of(&m["requestId"]),
            result: decode_exit(m["exit"].take()),
        },
        "Defect" => FromServer::Defect(describe(&m["defect"])),
        "ClientProtocolError" => FromServer::Defect(describe(&m["error"])),
        "Ping" => FromServer::Ping,
        "Pong" => FromServer::Pong,
        _ => FromServer::Unknown(m),
    }
}

fn decode_exit(mut exit: Value) -> Result<Value, RpcError> {
    if exit["_tag"] == "Success" {
        return Ok(exit["value"].take());
    }
    let causes = exit["cause"].as_array().cloned().unwrap_or_default();
    // Prefer a typed failure over defects and interruptions.
    let pick = causes
        .iter()
        .find(|c| c["_tag"] == "Fail")
        .or(causes.first());
    Err(match pick {
        Some(c) if c["_tag"] == "Fail" => {
            let e = &c["error"];
            RpcError {
                tag: e["_tag"].as_str().unwrap_or_default().to_string(),
                message: e["message"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| describe(e)),
            }
        }
        Some(c) if c["_tag"] == "Die" => RpcError {
            tag: "Defect".into(),
            message: describe(&c["defect"]),
        },
        Some(c) if c["_tag"] == "Interrupt" => RpcError {
            tag: "Interrupted".into(),
            message: "interrupted".into(),
        },
        _ => RpcError {
            tag: String::new(),
            message: "request failed".into(),
        },
    })
}

fn describe(v: &Value) -> String {
    match v {
        Value::String(s) => s.lines().next().unwrap_or_default().to_string(),
        Value::Null => "unknown error".into(),
        other => other["message"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_what_servers_send() {
        let got = decode(r#"{"_tag":"Chunk","requestId":"1","values":[{"kind":"synchronized"}]}"#)
            .unwrap();
        assert_eq!(
            got,
            vec![FromServer::Chunk {
                request_id: "1".into(),
                values: vec![json!({"kind":"synchronized"})]
            }]
        );

        let got = decode(r#"[{"_tag":"Exit","requestId":7,"exit":{"_tag":"Success","value":{"sequence":57}}},{"_tag":"Pong"}]"#).unwrap();
        assert_eq!(
            got[0],
            FromServer::Exit {
                request_id: "7".into(),
                result: Ok(json!({"sequence":57}))
            }
        );
        assert_eq!(got[1], FromServer::Pong);

        let got = decode(r#"{"_tag":"Exit","requestId":"2","exit":{"_tag":"Failure","cause":[{"_tag":"Die","defect":"Missing key\n  at [\"createdBy\"]"}]}}"#).unwrap();
        assert_eq!(
            got[0],
            FromServer::Exit {
                request_id: "2".into(),
                result: Err(RpcError {
                    tag: "Defect".into(),
                    message: "Missing key".into()
                })
            }
        );

        let got = decode(r#"{"_tag":"Exit","requestId":"3","exit":{"_tag":"Failure","cause":[{"_tag":"Interrupt"},{"_tag":"Fail","error":{"_tag":"OrchestrationV2GetThreadProjectionError","message":"Failed to load"}}]}}"#).unwrap();
        let FromServer::Exit { result: Err(e), .. } = &got[0] else {
            panic!()
        };
        assert_eq!(
            e.to_string(),
            "OrchestrationV2GetThreadProjectionError: Failed to load"
        );

        assert!(matches!(
            decode(r#"{"_tag":"Shiny"}"#).unwrap()[0],
            FromServer::Unknown(_)
        ));
    }

    #[test]
    fn encodes_requests() {
        let r: Value =
            serde_json::from_str(&request("4", "orchestration.subscribeShell", &json!({})))
                .unwrap();
        assert_eq!(
            r,
            json!({"_tag":"Request","id":"4","tag":"orchestration.subscribeShell","payload":{},"headers":[]})
        );
    }
}
