//! OpenAI Responses API (POST /v1/responses) untuk Codex CLI:
//! Codex terkini hanya menerima wire_api="responses", jadi request
//! Responses diterjemahkan ke Chat Completions provider, responsnya
//! diterjemahkan balik (termasuk SSE dan function call).

use serde_json::{json, Value};

fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| {
            p.get("text").and_then(|t| t.as_str())
                .or_else(|| p.get("output").and_then(|t| t.as_str()))
        }).collect::<Vec<_>>().join(""),
        _ => String::new(),
    }
}

/// Responses request -> Chat Completions request.
pub fn responses_to_chat(body: &Value) -> Value {
    let mut messages: Vec<Value> = Vec::new();
    if let Some(instructions) = body.get("instructions").and_then(|v| v.as_str()) {
        if !instructions.trim().is_empty() {
            messages.push(json!({"role": "system", "content": instructions}));
        }
    }
    match body.get("input") {
        Some(Value::String(s)) => {
            messages.push(json!({"role": "user", "content": s}));
        }
        Some(Value::Array(items)) => {
            for item in items {
                let kind = item.get("type").and_then(|v| v.as_str()).unwrap_or("message");
                match kind {
                    "message" => {
                        let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("user");
                        let text = content_text(item.get("content").unwrap_or(&Value::Null));
                        messages.push(json!({"role": role, "content": text}));
                    }
                    "function_call" => {
                        let call_id = item.get("call_id").and_then(|v| v.as_str())
                            .or_else(|| item.get("id").and_then(|v| v.as_str())).unwrap_or("call_1");
                        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let args = item.get("arguments").and_then(|v| v.as_str()).unwrap_or("{}");
                        messages.push(json!({
                            "role": "assistant", "content": null,
                            "tool_calls": [{"id": call_id, "type": "function",
                                "function": {"name": name, "arguments": args}}]
                        }));
                    }
                    "function_call_output" => {
                        let call_id = item.get("call_id").and_then(|v| v.as_str()).unwrap_or("call_1");
                        let output = content_text(item.get("output").unwrap_or(&Value::Null));
                        messages.push(json!({
                            "role": "tool", "tool_call_id": call_id, "content": output
                        }));
                    }
                    _ => {} // reasoning dll diabaikan
                }
            }
        }
        _ => {}
    }
    if messages.is_empty() {
        messages.push(json!({"role": "user", "content": ""}));
    }
    let mut chat = json!({
        "model": body.get("model").cloned().unwrap_or(json!("auto")),
        "messages": messages,
        "stream": false
    });
    if let Some(tools) = body.get("tools").and_then(|v| v.as_array()) {
        let converted: Vec<Value> = tools.iter()
            .filter(|t| t.get("type").and_then(|v| v.as_str()) == Some("function"))
            .map(|t| json!({
                "type": "function",
                "function": {
                    "name": t.get("name").cloned().unwrap_or(json!("")),
                    "description": t.get("description").cloned().unwrap_or(json!("")),
                    "parameters": t.get("parameters").cloned()
                        .unwrap_or(json!({"type": "object", "properties": {}}))
                }
            })).collect();
        if !converted.is_empty() {
            chat["tools"] = Value::Array(converted);
        }
    }
    if let Some(tc) = body.get("tool_choice") {
        chat["tool_choice"] = match tc {
            Value::String(_) => tc.clone(),
            Value::Object(o) => {
                let name = o.get("name").and_then(|v| v.as_str()).unwrap_or("");
                if name.is_empty() { json!("auto") }
                else { json!({"type": "function", "function": {"name": name}}) }
            }
            _ => json!("auto"),
        };
    }
    for key in ["temperature", "top_p"] {
        if let Some(v) = body.get(key) { chat[key] = v.clone(); }
    }
    if let Some(max) = body.get("max_output_tokens") {
        chat["max_tokens"] = max.clone();
    }
    chat
}

/// Chat Completions response -> Responses response object.
pub fn chat_to_responses(chat: &Value, requested_model: &str, response_id: &str) -> Value {
    let choice = chat.pointer("/choices/0").cloned().unwrap_or(json!({}));
    let message = choice.get("message").cloned().unwrap_or(json!({}));
    let mut output: Vec<Value> = Vec::new();
    let text = message.get("content").and_then(|v| v.as_str()).unwrap_or("");
    if !text.is_empty() {
        output.push(json!({
            "type": "message",
            "id": format!("msg_{}", response_id.trim_start_matches("resp_")),
            "status": "completed",
            "role": "assistant",
            "content": [{"type": "output_text", "text": text, "annotations": []}]
        }));
    }
    if let Some(calls) = message.get("tool_calls").and_then(|v| v.as_array()) {
        for (i, call) in calls.iter().enumerate() {
            let call_id = call.get("id").and_then(|v| v.as_str())
                .map(|s| s.to_string()).unwrap_or_else(|| format!("call_{}", i + 1));
            output.push(json!({
                "type": "function_call",
                "id": format!("fc_{}_{}", response_id.trim_start_matches("resp_"), i),
                "call_id": call_id,
                "name": call.pointer("/function/name").cloned().unwrap_or(json!("")),
                "arguments": call.pointer("/function/arguments").cloned().unwrap_or(json!("{}")),
                "status": "completed"
            }));
        }
    }
    if output.is_empty() {
        output.push(json!({
            "type": "message",
            "id": format!("msg_{}", response_id.trim_start_matches("resp_")),
            "status": "completed", "role": "assistant",
            "content": [{"type": "output_text", "text": "", "annotations": []}]
        }));
    }
    let usage = chat.get("usage").cloned().unwrap_or(json!({}));
    let input_tokens = usage.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
    let output_tokens = usage.get("completion_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
    json!({
        "id": response_id,
        "object": "response",
        "created_at": crate::now_secs(),
        "status": "completed",
        "error": Value::Null,
        "incomplete_details": Value::Null,
        "instructions": Value::Null,
        "max_output_tokens": Value::Null,
        "model": requested_model,
        "output": output,
        "parallel_tool_calls": true,
        "previous_response_id": Value::Null,
        "reasoning": {"effort": Value::Null, "summary": Value::Null},
        "store": false,
        "temperature": 1.0,
        "text": {"format": {"type": "text"}},
        "tool_choice": "auto",
        "tools": [],
        "top_p": 1.0,
        "truncation": "disabled",
        "usage": {
            "input_tokens": input_tokens,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens": output_tokens,
            "output_tokens_details": {"reasoning_tokens": 0},
            "total_tokens": input_tokens + output_tokens
        },
        "metadata": {}
    })
}

/// SSE Responses dari response object utuh (urutan event resmi).
pub fn responses_sse(response: &Value) -> String {
    let mut events: Vec<Value> = Vec::new();
    let mut in_progress = response.clone();
    in_progress["status"] = json!("in_progress");
    in_progress["output"] = json!([]);
    events.push(json!({"type": "response.created", "response": in_progress.clone()}));
    events.push(json!({"type": "response.in_progress", "response": in_progress}));
    if let Some(output) = response.get("output").and_then(|v| v.as_array()) {
        for (idx, item) in output.iter().enumerate() {
            let kind = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if kind == "message" {
                let mut added = item.clone();
                added["status"] = json!("in_progress");
                added["content"] = json!([]);
                events.push(json!({"type": "response.output_item.added",
                    "output_index": idx, "item": added}));
                let part = item.pointer("/content/0").cloned()
                    .unwrap_or(json!({"type": "output_text", "text": "", "annotations": []}));
                let text = part.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let mut empty_part = part.clone();
                empty_part["text"] = json!("");
                events.push(json!({"type": "response.content_part.added",
                    "item_id": item["id"], "output_index": idx, "content_index": 0,
                    "part": empty_part}));
                if !text.is_empty() {
                    events.push(json!({"type": "response.output_text.delta",
                        "item_id": item["id"], "output_index": idx, "content_index": 0,
                        "delta": text}));
                }
                events.push(json!({"type": "response.output_text.done",
                    "item_id": item["id"], "output_index": idx, "content_index": 0,
                    "text": text}));
                events.push(json!({"type": "response.content_part.done",
                    "item_id": item["id"], "output_index": idx, "content_index": 0,
                    "part": part}));
                events.push(json!({"type": "response.output_item.done",
                    "output_index": idx, "item": item}));
            } else if kind == "function_call" {
                let mut added = item.clone();
                added["status"] = json!("in_progress");
                added["arguments"] = json!("");
                events.push(json!({"type": "response.output_item.added",
                    "output_index": idx, "item": added}));
                let args = item.get("arguments").and_then(|v| v.as_str()).unwrap_or("{}");
                events.push(json!({"type": "response.function_call_arguments.delta",
                    "item_id": item["id"], "output_index": idx, "delta": args}));
                events.push(json!({"type": "response.function_call_arguments.done",
                    "item_id": item["id"], "output_index": idx, "arguments": args}));
                events.push(json!({"type": "response.output_item.done",
                    "output_index": idx, "item": item}));
            }
        }
    }
    events.push(json!({"type": "response.completed", "response": response}));
    let mut out = String::new();
    for (i, mut event) in events.into_iter().enumerate() {
        event["sequence_number"] = json!(i);
        let kind = event["type"].as_str().unwrap_or("message").to_string();
        out.push_str(&format!("event: {}\ndata: {}\n\n", kind, event));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_input_and_tools_convert() {
        let chat = responses_to_chat(&json!({
            "model": "auto", "instructions": "Kamu asisten.",
            "input": [
                {"type": "message", "role": "user",
                 "content": [{"type": "input_text", "text": "cuaca Palu?"}]},
                {"type": "function_call", "call_id": "call_1", "name": "get_weather",
                 "arguments": "{\"city\":\"Palu\"}"},
                {"type": "function_call_output", "call_id": "call_1", "output": "cerah"}
            ],
            "tools": [{"type": "function", "name": "get_weather",
                       "description": "cuaca", "parameters": {"type": "object"}}]
        }));
        assert_eq!(chat["messages"][0]["role"], "system");
        assert_eq!(chat["messages"][1]["content"], "cuaca Palu?");
        assert_eq!(chat["messages"][2]["tool_calls"][0]["function"]["name"], "get_weather");
        assert_eq!(chat["messages"][3]["role"], "tool");
        assert_eq!(chat["tools"][0]["function"]["name"], "get_weather");
    }

    #[test]
    fn chat_response_and_sse_convert() {
        let resp = chat_to_responses(&json!({
            "choices": [{"message": {"role": "assistant", "content": null,
                "tool_calls": [{"id": "call_9", "type": "function",
                    "function": {"name": "get_weather", "arguments": "{\"city\":\"Palu\"}"}}]},
                "finish_reason": "tool_calls"}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 5}
        }), "auto", "resp_abc");
        assert_eq!(resp["output"][0]["type"], "function_call");
        assert_eq!(resp["output"][0]["call_id"], "call_9");
        assert_eq!(resp["usage"]["total_tokens"], 15);
        let sse = responses_sse(&resp);
        assert!(sse.contains("event: response.created"));
        assert!(sse.contains("event: response.function_call_arguments.done"));
        assert!(sse.contains("event: response.completed"));
    }
}
