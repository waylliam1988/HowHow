//! Translation between the persisted conversation projection and Messages.
use serde_json::{Value, json};

fn push(messages: &mut Vec<Value>, role: &str, parts: Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut()
        && last["role"] == role
        && let Some(content) = last["content"].as_array_mut()
    {
        content.extend(parts);
    } else {
        messages.push(json!({"role":role,"content":parts}));
    }
}

pub fn request(input: &Value) -> Value {
    let mut messages = Vec::new();
    let mut system = Vec::new();
    for message in input["messages"].as_array().into_iter().flatten() {
        let role = message["role"].as_str().unwrap_or_default();
        let content = &message["content"];
        let mut parts = Vec::new();
        if role == "system" {
            if let Some(text) = content.as_str() {
                system.push(text);
            }
            continue;
        }
        if role == "tool" {
            push(
                &mut messages,
                "user",
                vec![json!({
                    "type":"tool_result","tool_use_id":message["tool_call_id"],"content":content,
                })],
            );
            continue;
        }
        if let Some(text) = content.as_str().filter(|value| !value.is_empty()) {
            parts.push(json!({"type":"text","text":text}));
        }
        for part in content.as_array().into_iter().flatten() {
            if part["type"] == "text" {
                parts.push(part.clone());
            } else if let Some(url) = part["image_url"]["url"].as_str()
                && let Some((mime, data)) = url
                    .strip_prefix("data:")
                    .and_then(|url| url.split_once(";base64,"))
            {
                parts.push(json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}}));
            }
        }
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            let arguments: Value = call["function"]["arguments"]
                .as_str()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_else(|| json!({}));
            parts.push(json!({"type":"tool_use","id":call["id"],"name":call["function"]["name"],"input":arguments}));
        }
        push(
            &mut messages,
            if role == "assistant" {
                "assistant"
            } else {
                "user"
            },
            parts,
        );
    }
    let mut result = json!({
        "model":input["model"], "max_tokens":input["max_tokens"], "stream":true,
        "messages":messages, "system":system.join("\n\n"), "temperature":input["temperature"],
    });
    if let Some(tools) = input["tools"].as_array() {
        result["tools"] = json!(tools.iter().map(|tool| {
            let function = &tool["function"];
            json!({"name":function["name"],"description":function["description"],"input_schema":function["parameters"]})
        }).collect::<Vec<_>>());
        result["tool_choice"] = json!({"type":"auto","disable_parallel_tool_use":true});
    }
    result
}

#[derive(Default)]
pub struct Events {
    usage: serde_json::Map<String, Value>,
}

impl Events {
    pub fn translate(&mut self, event: Value) -> Option<Value> {
        let kind = event["type"].as_str()?;
        let idx = &event["index"];
        let chunk =
            |delta, finish| json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
        match kind {
            "error" => Some(json!({"error":event["error"]})),
            "message_start" | "message_delta" => {
                let usage = if kind == "message_start" {
                    &event["message"]["usage"]
                } else {
                    &event["usage"]
                };
                for (from, to) in [
                    ("input_tokens", "prompt_tokens"),
                    ("output_tokens", "completion_tokens"),
                    ("cache_read_input_tokens", "cached_tokens"),
                    ("cache_creation_input_tokens", "cache_creation_input_tokens"),
                ] {
                    if let Some(value) = usage.get(from) {
                        self.usage.insert(to.into(), value.clone());
                    }
                }
                self.usage
                    .insert("prompt_tokens_uncached".into(), json!(true));
                let finish = match event["delta"]["stop_reason"].as_str() {
                    Some("end_turn" | "stop_sequence") => json!("stop"),
                    Some("tool_use") => json!("tool_calls"),
                    Some("max_tokens") => json!("length"),
                    Some(reason) => json!(reason),
                    None => Value::Null,
                };
                let mut result = chunk(json!({}), finish);
                result["usage"] = json!(self.usage);
                Some(result)
            }
            "content_block_start" => {
                let part = &event["content_block"];
                let delta = match part["type"].as_str()? {
                    "tool_use" => {
                        let arguments = part["input"]
                            .as_object()
                            .filter(|value| !value.is_empty())
                            .map(|value| json!(value).to_string())
                            .unwrap_or_default();
                        json!({"tool_calls":[{"index":idx,"id":part["id"],"function":{"name":part["name"],"arguments":arguments}}]})
                    }
                    "text" => json!({"content":part["text"]}),
                    "thinking" => json!({"reasoning_content":part["thinking"]}),
                    _ => return None,
                };
                Some(chunk(delta, Value::Null))
            }
            "content_block_delta" => {
                let part = &event["delta"];
                let delta = match part["type"].as_str()? {
                    "input_json_delta" => {
                        json!({"tool_calls":[{"index":idx,"function":{"arguments":part["partial_json"]}}]})
                    }
                    "text_delta" => json!({"content":part["text"]}),
                    "thinking_delta" => json!({"reasoning_content":part["thinking"]}),
                    _ => return None,
                };
                Some(chunk(delta, Value::Null))
            }
            _ => None,
        }
    }
}
