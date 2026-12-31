//! Anthropic Messages API translation layer.
//!
//! Claude Code talks to `{base_url}/v1/messages`; the providers configured
//! in NFPRouter speak OpenAI Chat Completions. This module translates
//! requests, non-streaming responses, streaming SSE, tool calls/results,
//! errors, and token-count estimates between those two formats while
//! reusing the existing provider order/fallback rules.

use super::*;
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Cursor, Read};
use std::sync::atomic::{AtomicU64, Ordering};

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

fn gen_prefixed_id(prefix: &str) -> String {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let n = ID_COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("{}_{:x}{:x}{:x}", prefix, t.as_millis(), std::process::id(), n)
}

fn anthropic_error(
    status: u16,
    error_type: &str,
    message: &str,
) -> Response<Cursor<Vec<u8>>> {
    json_response(
        status,
        &json!({
            "type": "error",
            "error": {"type": error_type, "message": message}
        }),
    )
}

fn error_type_for_status(status: u16) -> &'static str {
    match status {
        400 | 409 | 422 => "invalid_request_error",
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        413 => "request_too_large",
        429 => "rate_limit_error",
        529 => "overloaded_error",
        _ => "api_error",
    }
}

fn final_error_status(upstream_status: u16) -> u16 {
    match upstream_status {
        400 | 404 | 409 | 413 | 422 | 429 | 529 => upstream_status,
        408 => 504,
        // A provider-side 401/403 usually means that provider's key/model is
        // wrong, not that Claude Code's local key is wrong. Returning 502
        // avoids sending Claude Code back into its login flow.
        _ => 502,
    }
}

fn value_error_message(v: &Value) -> Option<String> {
    if let Some(err) = v.get("error") {
        if let Some(msg) = err.get("message").and_then(|m| m.as_str()) {
            if !msg.trim().is_empty() {
                return Some(msg.trim().to_string());
            }
        }
        if let Some(msg) = err.as_str() {
            if !msg.trim().is_empty() {
                return Some(msg.trim().to_string());
            }
        }
    }
    for key in ["message", "detail"] {
        if let Some(msg) = v.get(key).and_then(|m| m.as_str()) {
            if !msg.trim().is_empty() {
                return Some(msg.trim().to_string());
            }
        }
    }
    None
}

fn body_error_message(body: &str, status: u16, provider_name: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        if let Some(msg) = value_error_message(&v) {
            return format!("Provider {} HTTP {}: {}", provider_name, status, msg);
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        format!("Provider {} HTTP {} tanpa detail error.", provider_name, status)
    } else {
        format!(
            "Provider {} HTTP {}: {}",
            provider_name,
            status,
            trimmed.chars().take(300).collect::<String>()
        )
    }
}

fn is_claude_model_alias(requested: &str) -> bool {
    let lower = requested.trim().to_ascii_lowercase();
    lower.contains("claude")
        || matches!(lower.as_str(), "sonnet" | "opus" | "haiku" | "default")
}

/// Provider selection for Anthropic requests.
///
/// Rules shown in the dashboard/README:
/// - `auto` (recommended in Claude Code) uses all enabled providers in
///   dashboard order, with fallback.
/// - An exact configured provider model or provider name pins to it.
/// - Any Claude model name sent by Claude Code (for example a Sonnet,
///   Opus, or Haiku ID) is treated as `auto`, because the actual model is
///   the one configured on each Lite provider.
/// - Other unknown names return `None` so typos are not silently routed.
pub fn select_anthropic_providers<'a>(
    providers: &'a [Provider],
    requested: &str,
) -> Option<Vec<&'a Provider>> {
    let exact = select_providers(providers, requested);
    if !exact.is_empty() {
        return Some(exact);
    }
    let req = requested.trim();
    if req.is_empty() || req.eq_ignore_ascii_case("auto") || is_claude_model_alias(req) {
        return Some(providers.iter().filter(|p| p.enabled).collect());
    }
    None
}

fn text_from_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(text_from_value)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(_) => {
            let block_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
            match block_type {
                "text" | "input_text" | "output_text" | "refusal" => v
                    .get("text")
                    .or_else(|| v.get("refusal"))
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .to_string(),
                "tool_result" | "search_result" => v
                    .get("content")
                    .map(text_from_value)
                    .unwrap_or_default(),
                "document" => {
                    if let Some(content) = v.get("content") {
                        text_from_value(content)
                    } else if let Some(source) = v.get("source") {
                        if source.get("type").and_then(|t| t.as_str()) == Some("text") {
                            source
                                .get("data")
                                .and_then(|d| d.as_str())
                                .unwrap_or("")
                                .to_string()
                        } else {
                            "[Dokumen terlampir tidak diteruskan ke provider OpenAI-compatible]"
                                .to_string()
                        }
                    } else {
                        String::new()
                    }
                }
                "image" | "input_image" => {
                    "[Gambar terlampir]".to_string()
                }
                _ => v
                    .get("text")
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .to_string(),
            }
        }
        _ => String::new(),
    }
}

fn system_text(body: &Value) -> String {
    match body.get("system") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .map(text_from_value)
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Some(other) => text_from_value(other),
        None => String::new(),
    }
}

fn image_part(block: &Value) -> Option<Value> {
    let source = block.get("source")?;
    let source_type = source.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let url = match source_type {
        "base64" => {
            let media_type = source
                .get("media_type")
                .and_then(|m| m.as_str())
                .unwrap_or("image/png");
            let data = source.get("data").and_then(|d| d.as_str())?;
            format!("data:{};base64,{}", media_type, data)
        }
        "url" => source.get("url").and_then(|u| u.as_str())?.to_string(),
        _ => return None,
    };
    Some(json!({"type": "image_url", "image_url": {"url": url}}))
}

fn flush_user_parts(messages: &mut Vec<Value>, role: &str, parts: &mut Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    let all_text = parts
        .iter()
        .all(|p| p.get("type").and_then(|t| t.as_str()) == Some("text"));
    if all_text {
        let text = parts
            .iter()
            .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n");
        messages.push(json!({"role": role, "content": text}));
    } else {
        messages.push(json!({"role": role, "content": std::mem::take(parts)}));
        return;
    }
    parts.clear();
}

fn tool_result_text(block: &Value) -> String {
    let mut text = match block.get("content") {
        Some(content) => text_from_value(content),
        None => String::new(),
    };
    if text.trim().is_empty() {
        text = "(tool tidak mengembalikan teks)".to_string();
    }
    if block.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false) {
        format!("[Tool error]\n{}", text)
    } else {
        text
    }
}

fn translate_messages(body: &Value) -> Result<Vec<Value>, String> {
    let input = body
        .get("messages")
        .and_then(|m| m.as_array())
        .ok_or_else(|| "Field messages wajib berupa array.".to_string())?;
    if input.is_empty() {
        return Err("Field messages tidak boleh kosong.".to_string());
    }

    let mut messages = Vec::new();
    let system = system_text(body);
    if !system.trim().is_empty() {
        messages.push(json!({"role": "system", "content": system}));
    }

    for (msg_idx, msg) in input.iter().enumerate() {
        let role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("user");
        let content = msg.get("content").cloned().unwrap_or(Value::String(String::new()));

        if role == "assistant" {
            let mut texts = Vec::new();
            let mut tool_calls = Vec::new();
            match &content {
                Value::String(s) => {
                    if !s.is_empty() {
                        texts.push(s.clone());
                    }
                }
                Value::Array(blocks) => {
                    for (block_idx, block) in blocks.iter().enumerate() {
                        match block.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                            "text" => {
                                let text = text_from_value(block);
                                if !text.is_empty() {
                                    texts.push(text);
                                }
                            }
                            "tool_use" => {
                                let name = block
                                    .get("name")
                                    .and_then(|n| n.as_str())
                                    .unwrap_or("tool")
                                    .to_string();
                                let id = block
                                    .get("id")
                                    .and_then(|i| i.as_str())
                                    .filter(|i| !i.trim().is_empty())
                                    .map(|i| i.to_string())
                                    .unwrap_or_else(|| {
                                        format!("call_{}_{}", msg_idx, block_idx)
                                    });
                                let input = block.get("input").cloned().unwrap_or(json!({}));
                                tool_calls.push(json!({
                                    "id": id,
                                    "type": "function",
                                    "function": {
                                        "name": name,
                                        "arguments": serde_json::to_string(&input)
                                            .unwrap_or_else(|_| "{}".to_string())
                                    }
                                }));
                            }
                            // Thinking is intentionally not replayed to an
                            // OpenAI-compatible provider: providers differ
                            // on reasoning fields and may reject unknown
                            // ones. Visible text/tool calls are preserved.
                            "thinking" | "redacted_thinking" => {}
                            _ => {
                                let text = text_from_value(block);
                                if !text.is_empty() {
                                    texts.push(text);
                                }
                            }
                        }
                    }
                }
                other => {
                    let text = text_from_value(other);
                    if !text.is_empty() {
                        texts.push(text);
                    }
                }
            }
            if !texts.is_empty() || !tool_calls.is_empty() {
                let mut out = json!({
                    "role": "assistant",
                    "content": texts.join("\n")
                });
                if !tool_calls.is_empty() {
                    out["tool_calls"] = Value::Array(tool_calls);
                }
                messages.push(out);
            }
            continue;
        }

        // User/system messages. Tool results must become separate OpenAI
        // `role: "tool"` messages, in their original order.
        let out_role = if role == "system" { "system" } else { "user" };
        match &content {
            Value::String(s) => {
                messages.push(json!({"role": out_role, "content": s}));
            }
            Value::Array(blocks) => {
                let mut parts: Vec<Value> = Vec::new();
                for block in blocks {
                    match block.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                        "text" => {
                            let text = text_from_value(block);
                            if !text.is_empty() {
                                parts.push(json!({"type": "text", "text": text}));
                            }
                        }
                        "image" => {
                            if let Some(part) = image_part(block) {
                                parts.push(part);
                            } else {
                                parts.push(json!({
                                    "type": "text",
                                    "text": "[Gambar terlampir tidak dapat diteruskan]"
                                }));
                            }
                        }
                        "tool_result" => {
                            flush_user_parts(&mut messages, out_role, &mut parts);
                            let tool_call_id = block
                                .get("tool_use_id")
                                .and_then(|i| i.as_str())
                                .unwrap_or("")
                                .to_string();
                            messages.push(json!({
                                "role": "tool",
                                "tool_call_id": tool_call_id,
                                "content": tool_result_text(block)
                            }));
                        }
                        "thinking" | "redacted_thinking" => {}
                        _ => {
                            let text = text_from_value(block);
                            if !text.is_empty() {
                                parts.push(json!({"type": "text", "text": text}));
                            }
                        }
                    }
                }
                flush_user_parts(&mut messages, out_role, &mut parts);
            }
            other => {
                let text = text_from_value(other);
                messages.push(json!({"role": out_role, "content": text}));
            }
        }
    }

    let has_conversation = messages
        .iter()
        .any(|m| m.get("role").and_then(|r| r.as_str()) != Some("system"));
    if !has_conversation {
        return Err("Messages tidak berisi pesan user/assistant yang dapat diteruskan.".to_string());
    }
    Ok(messages)
}

fn sanitize_schema(schema: &Value) -> Value {
    let mut out = match schema {
        Value::Object(_) => schema.clone(),
        _ => json!({"type": "object", "properties": {}}),
    };
    if let Some(obj) = out.as_object_mut() {
        obj.remove("$schema");
        obj.remove("$id");
        obj.entry("type".to_string())
            .or_insert_with(|| Value::String("object".to_string()));
        if obj.get("type").and_then(|t| t.as_str()) == Some("object")
            && !obj.contains_key("properties")
        {
            obj.insert("properties".to_string(), json!({}));
        }
    }
    out
}

fn translate_tools(body: &Value) -> Result<Vec<Value>, String> {
    let Some(tools) = body.get("tools").and_then(|t| t.as_array()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for tool in tools {
        let tool_type = tool.get("type").and_then(|t| t.as_str()).unwrap_or("custom");
        let has_schema = tool.get("input_schema").is_some();
        // Anthropic server tools (web search, computer use, etc.) have no
        // input_schema and cannot be executed by an OpenAI-compatible
        // provider. Claude Code's own client tools do have a schema.
        if tool_type != "custom" && !has_schema {
            continue;
        }
        let name = tool
            .get("name")
            .and_then(|n| n.as_str())
            .map(|n| n.trim())
            .filter(|n| !n.is_empty())
            .ok_or_else(|| "Setiap tool wajib memiliki name.".to_string())?;
        let mut function = json!({
            "name": name,
            "description": tool.get("description").and_then(|d| d.as_str()).unwrap_or(""),
            "parameters": sanitize_schema(tool.get("input_schema").unwrap_or(&json!({})))
        });
        if let Some(strict) = tool.get("strict").and_then(|s| s.as_bool()) {
            function["strict"] = json!(strict);
        }
        out.push(json!({"type": "function", "function": function}));
    }
    Ok(out)
}

fn translate_tool_choice(body: &Value) -> Option<Value> {
    let choice = body.get("tool_choice")?;
    match choice {
        Value::String(s) => match s.as_str() {
            "auto" => Some(json!("auto")),
            "any" | "required" => Some(json!("required")),
            "none" => Some(json!("none")),
            _ => None,
        },
        Value::Object(_) => {
            match choice.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                "auto" => Some(json!("auto")),
                "any" => Some(json!("required")),
                "none" => Some(json!("none")),
                "tool" => choice
                    .get("name")
                    .and_then(|n| n.as_str())
                    .map(|name| {
                        json!({"type": "function", "function": {"name": name}})
                    }),
                _ => None,
            }
        }
        _ => None,
    }
}

pub fn anthropic_to_openai(
    body: &Value,
    provider_model: &str,
    streaming: bool,
) -> Result<Value, String> {
    let max_tokens = match body.get("max_tokens") {
        Some(v) => v
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| "max_tokens wajib berupa bilangan bulat positif.".to_string())?,
        None => 4096,
    };

    let mut out = json!({
        "model": provider_model,
        "messages": translate_messages(body)?,
        "max_tokens": max_tokens,
        "stream": streaming
    });

    for key in ["temperature", "top_p"] {
        if let Some(v) = body.get(key) {
            if v.is_number() {
                out[key] = v.clone();
            }
        }
    }

    match body.get("stop_sequences") {
        Some(Value::Array(items)) => {
            let stops: Vec<Value> = items
                .iter()
                .filter(|v| v.is_string())
                .cloned()
                .collect();
            if !stops.is_empty() {
                out["stop"] = Value::Array(stops);
            }
        }
        Some(Value::String(s)) if !s.is_empty() => {
            out["stop"] = json!([s]);
        }
        _ => {}
    }

    let tools = translate_tools(body)?;
    if !tools.is_empty() {
        out["tools"] = Value::Array(tools);
        if let Some(choice) = translate_tool_choice(body) {
            out["tool_choice"] = choice;
        }
        if let Some(disable_parallel) = body
            .get("tool_choice")
            .and_then(|c| c.get("disable_parallel_tool_use"))
            .and_then(|v| v.as_bool())
        {
            out["parallel_tool_calls"] = json!(!disable_parallel);
        }
    }

    if let Some(user_id) = body
        .get("metadata")
        .and_then(|m| m.get("user_id"))
        .and_then(|u| u.as_str())
        .filter(|u| !u.trim().is_empty())
    {
        out["user"] = json!(user_id);
    }

    // Structured-output requests used by some Claude Code internal calls.
    let output_format = body
        .get("output_config")
        .and_then(|c| c.get("format"))
        .or_else(|| body.get("output_format"));
    if let Some(format) = output_format {
        match format.get("type").and_then(|t| t.as_str()).unwrap_or("") {
            "json_schema" => {
                if let Some(schema) = format.get("schema") {
                    out["response_format"] = json!({
                        "type": "json_schema",
                        "json_schema": {
                            "name": "response",
                            "schema": sanitize_schema(schema)
                        }
                    });
                }
            }
            "json_object" => {
                out["response_format"] = json!({"type": "json_object"});
            }
            _ => {}
        }
    }

    Ok(out)
}

fn usage_u64(usage: Option<&Value>, keys: &[&str]) -> Option<u64> {
    let usage = usage?;
    for key in keys {
        if let Some(n) = usage.get(*key).and_then(|v| v.as_u64()) {
            return Some(n);
        }
    }
    None
}

fn anthropic_usage(openai: &Value) -> Value {
    let usage = openai.get("usage");
    let input = usage_u64(usage, &["prompt_tokens", "input_tokens"]).unwrap_or(0);
    let output = usage_u64(usage, &["completion_tokens", "output_tokens"]).unwrap_or(0);
    let cache_read = usage
        .and_then(|u| u.get("prompt_tokens_details"))
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|v| v.as_u64())
        .or_else(|| usage_u64(usage, &["cache_read_input_tokens"]))
        .unwrap_or(0);
    let cache_creation =
        usage_u64(usage, &["cache_creation_input_tokens"]).unwrap_or(0);
    json!({
        "input_tokens": input,
        "output_tokens": output,
        "cache_creation_input_tokens": cache_creation,
        "cache_read_input_tokens": cache_read
    })
}

fn map_stop_reason(finish_reason: Option<&str>, has_tool_use: bool) -> &'static str {
    if has_tool_use {
        return "tool_use";
    }
    match finish_reason.unwrap_or("") {
        "length" | "max_tokens" => "max_tokens",
        "tool_calls" | "function_call" | "tool_use" => "tool_use",
        "content_filter" | "refusal" => "refusal",
        "stop_sequence" => "stop_sequence",
        _ => "end_turn",
    }
}

fn parse_tool_arguments(raw: &Value) -> Value {
    match raw {
        Value::Object(_) | Value::Array(_) => raw.clone(),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                json!({})
            } else {
                serde_json::from_str::<Value>(trimmed)
                    .unwrap_or_else(|_| json!({"_raw": s}))
            }
        }
        Value::Null => json!({}),
        other => json!({"value": other}),
    }
}

pub fn openai_to_anthropic(
    openai: &Value,
    requested_model: &str,
) -> Result<Value, String> {
    if let Some(msg) = value_error_message(openai) {
        if openai.get("choices").is_none() {
            return Err(msg);
        }
    }
    let choice = openai
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|c| c.first())
        .ok_or_else(|| "Respons provider tidak berisi choices.".to_string())?;
    let message = choice.get("message").cloned().unwrap_or_else(|| {
        json!({
            "role": "assistant",
            "content": choice.get("text").cloned().unwrap_or(json!(""))
        })
    });

    let mut content: Vec<Value> = Vec::new();
    match message.get("content") {
        Some(Value::String(s)) if !s.is_empty() => {
            content.push(json!({"type": "text", "text": s}));
        }
        Some(Value::Array(parts)) => {
            for part in parts {
                match part.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                    "text" | "output_text" => {
                        let text = text_from_value(part);
                        if !text.is_empty() {
                            content.push(json!({"type": "text", "text": text}));
                        }
                    }
                    "refusal" => {
                        let text = text_from_value(part);
                        if !text.is_empty() {
                            content.push(json!({"type": "text", "text": text}));
                        }
                    }
                    "image_url" => {
                        if let Some(url) = part
                            .get("image_url")
                            .and_then(|i| i.get("url"))
                            .and_then(|u| u.as_str())
                        {
                            content.push(json!({
                                "type": "text",
                                "text": format!("[Gambar dari provider: {}]", url)
                            }));
                        }
                    }
                    _ => {
                        let text = text_from_value(part);
                        if !text.is_empty() {
                            content.push(json!({"type": "text", "text": text}));
                        }
                    }
                }
            }
        }
        _ => {}
    }
    if let Some(refusal) = message.get("refusal").and_then(|r| r.as_str()) {
        if !refusal.is_empty()
            && !content.iter().any(|b| {
                b.get("text").and_then(|t| t.as_str()) == Some(refusal)
            })
        {
            content.push(json!({"type": "text", "text": refusal}));
        }
    }

    let mut has_tool_use = false;
    if let Some(tool_calls) = message.get("tool_calls").and_then(|t| t.as_array()) {
        for (idx, call) in tool_calls.iter().enumerate() {
            let function = call.get("function").cloned().unwrap_or(json!({}));
            let name = function
                .get("name")
                .and_then(|n| n.as_str())
                .filter(|n| !n.trim().is_empty())
                .unwrap_or("tool");
            let id = call
                .get("id")
                .and_then(|i| i.as_str())
                .filter(|i| !i.trim().is_empty())
                .map(|i| i.to_string())
                .unwrap_or_else(|| gen_prefixed_id("toolu"));
            let arguments = function
                .get("arguments")
                .cloned()
                .unwrap_or(json!("{}"));
            content.push(json!({
                "type": "tool_use",
                "id": id,
                "name": name,
                "input": parse_tool_arguments(&arguments)
            }));
            has_tool_use = true;
            let _ = idx;
        }
    }
    if let Some(function_call) = message.get("function_call") {
        let name = function_call
            .get("name")
            .and_then(|n| n.as_str())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or("tool");
        content.push(json!({
            "type": "tool_use",
            "id": gen_prefixed_id("toolu"),
            "name": name,
            "input": parse_tool_arguments(
                function_call.get("arguments").unwrap_or(&json!("{}"))
            )
        }));
        has_tool_use = true;
    }

    if content.is_empty() {
        content.push(json!({"type": "text", "text": ""}));
    }

    let raw_id = openai.get("id").and_then(|i| i.as_str()).unwrap_or("");
    let id = if raw_id.starts_with("msg_") {
        raw_id.to_string()
    } else {
        gen_prefixed_id("msg")
    };
    let finish_reason = choice.get("finish_reason").and_then(|f| f.as_str());

    Ok(json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": requested_model,
        "content": content,
        "stop_reason": map_stop_reason(finish_reason, has_tool_use),
        "stop_sequence": null,
        "usage": anthropic_usage(openai)
    }))
}

#[derive(Default)]
struct TokenEstimate {
    chars: usize,
    fixed_tokens: usize,
}

fn estimate_value(v: &Value, out: &mut TokenEstimate) {
    match v {
        Value::String(s) => out.chars += s.chars().count(),
        Value::Array(items) => {
            for item in items {
                estimate_value(item, out);
            }
        }
        Value::Object(map) => {
            let block_type = map.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if block_type == "image" {
                out.fixed_tokens += 1200;
                return;
            }
            if block_type == "document" {
                if let Some(source) = map.get("source") {
                    if source.get("type").and_then(|t| t.as_str()) == Some("text") {
                        if let Some(data) = source.get("data").and_then(|d| d.as_str()) {
                            out.chars += data.chars().count();
                            return;
                        }
                    }
                }
                out.fixed_tokens += 2000;
                return;
            }
            for (key, value) in map {
                // Never count base64 payloads or cache markers as text.
                if matches!(key.as_str(), "data" | "cache_control") {
                    continue;
                }
                out.chars += key.chars().count();
                estimate_value(value, out);
            }
        }
        Value::Number(_) | Value::Bool(_) => out.chars += 4,
        Value::Null => {}
    }
}

pub fn estimate_input_tokens(body: &Value) -> u64 {
    let mut estimate = TokenEstimate::default();
    for key in ["system", "messages", "tools", "tool_choice"] {
        if let Some(v) = body.get(key) {
            estimate_value(v, &mut estimate);
        }
    }
    let message_overhead = body
        .get("messages")
        .and_then(|m| m.as_array())
        .map(|m| m.len() * 4)
        .unwrap_or(0);
    let tool_overhead = body
        .get("tools")
        .and_then(|t| t.as_array())
        .map(|t| t.len() * 8)
        .unwrap_or(0);
    let text_tokens = (estimate.chars + 3) / 4;
    (text_tokens + estimate.fixed_tokens + message_overhead + tool_overhead).max(1) as u64
}

fn sse_event(event: &str, data: &Value) -> String {
    format!(
        "event: {}\ndata: {}\n\n",
        event,
        serde_json::to_string(data).unwrap_or_else(|_| "{}".to_string())
    )
}

fn anthropic_message_to_sse(message: &Value) -> String {
    let mut out = String::new();
    let usage = message.get("usage").cloned().unwrap_or(json!({}));
    let mut start_message = message.clone();
    start_message["content"] = json!([]);
    start_message["stop_reason"] = Value::Null;
    start_message["stop_sequence"] = Value::Null;
    if let Some(u) = start_message.get_mut("usage") {
        u["output_tokens"] = json!(0);
    }
    out.push_str(&sse_event(
        "message_start",
        &json!({"type": "message_start", "message": start_message}),
    ));
    out.push_str(&sse_event("ping", &json!({"type": "ping"})));

    if let Some(blocks) = message.get("content").and_then(|c| c.as_array()) {
        for (index, block) in blocks.iter().enumerate() {
            match block.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                "tool_use" => {
                    out.push_str(&sse_event(
                        "content_block_start",
                        &json!({
                            "type": "content_block_start",
                            "index": index,
                            "content_block": {
                                "type": "tool_use",
                                "id": block.get("id").cloned().unwrap_or(json!("")),
                                "name": block.get("name").cloned().unwrap_or(json!("tool")),
                                "input": {}
                            }
                        }),
                    ));
                    let partial = serde_json::to_string(
                        block.get("input").unwrap_or(&json!({})),
                    )
                    .unwrap_or_else(|_| "{}".to_string());
                    out.push_str(&sse_event(
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": index,
                            "delta": {
                                "type": "input_json_delta",
                                "partial_json": partial
                            }
                        }),
                    ));
                }
                _ => {
                    out.push_str(&sse_event(
                        "content_block_start",
                        &json!({
                            "type": "content_block_start",
                            "index": index,
                            "content_block": {"type": "text", "text": ""}
                        }),
                    ));
                    let text = block.get("text").and_then(|t| t.as_str()).unwrap_or("");
                    if !text.is_empty() {
                        out.push_str(&sse_event(
                            "content_block_delta",
                            &json!({
                                "type": "content_block_delta",
                                "index": index,
                                "delta": {"type": "text_delta", "text": text}
                            }),
                        ));
                    }
                }
            }
            out.push_str(&sse_event(
                "content_block_stop",
                &json!({"type": "content_block_stop", "index": index}),
            ));
        }
    }

    out.push_str(&sse_event(
        "message_delta",
        &json!({
            "type": "message_delta",
            "delta": {
                "stop_reason": message.get("stop_reason").cloned().unwrap_or(json!("end_turn")),
                "stop_sequence": null
            },
            "usage": usage
        }),
    ));
    out.push_str(&sse_event(
        "message_stop",
        &json!({"type": "message_stop"}),
    ));
    out
}

#[derive(Default)]
struct ToolAccumulator {
    id: String,
    name: String,
    arguments: String,
}

/// Streaming translator: OpenAI SSE in, Anthropic SSE out.
///
/// Text is forwarded as it arrives. Tool-call argument fragments are
/// buffered per OpenAI tool index and emitted as complete Anthropic
/// tool_use blocks at the end; this keeps block indexes sequential even
/// when a provider interleaves parallel tool calls. Claude Code executes
/// tools only after `message_stop`, so this does not delay tool execution.
pub struct AnthropicSseReader<R: Read> {
    reader: BufReader<R>,
    out: VecDeque<u8>,
    message_id: String,
    requested_model: String,
    input_tokens_estimate: u64,
    started: bool,
    finished: bool,
    saw_data: bool,
    text_block_index: Option<usize>,
    next_block_index: usize,
    emitted_blocks: usize,
    tools: BTreeMap<usize, ToolAccumulator>,
    finish_reason: Option<String>,
    usage: Option<Value>,
    output_chars: usize,
}

impl<R: Read> AnthropicSseReader<R> {
    pub fn new(reader: R, requested_model: String, input_tokens_estimate: u64) -> Self {
        Self {
            reader: BufReader::new(reader),
            out: VecDeque::new(),
            message_id: gen_prefixed_id("msg"),
            requested_model,
            input_tokens_estimate,
            started: false,
            finished: false,
            saw_data: false,
            text_block_index: None,
            next_block_index: 0,
            emitted_blocks: 0,
            tools: BTreeMap::new(),
            finish_reason: None,
            usage: None,
            output_chars: 0,
        }
    }

    fn queue(&mut self, text: &str) {
        self.out.extend(text.as_bytes().iter().copied());
    }

    fn queue_event(&mut self, event: &str, data: Value) {
        let text = sse_event(event, &data);
        self.queue(&text);
    }

    fn ensure_started(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        self.queue_event(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": self.message_id,
                    "type": "message",
                    "role": "assistant",
                    "model": self.requested_model,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {
                        "input_tokens": self.input_tokens_estimate,
                        "output_tokens": 0,
                        "cache_creation_input_tokens": 0,
                        "cache_read_input_tokens": 0
                    }
                }
            }),
        );
        self.queue_event("ping", json!({"type": "ping"}));
    }

    fn append_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.ensure_started();
        let index = match self.text_block_index {
            Some(index) => index,
            None => {
                let index = self.next_block_index;
                self.next_block_index += 1;
                self.text_block_index = Some(index);
                self.queue_event(
                    "content_block_start",
                    json!({
                        "type": "content_block_start",
                        "index": index,
                        "content_block": {"type": "text", "text": ""}
                    }),
                );
                index
            }
        };
        self.output_chars += text.chars().count();
        self.queue_event(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": index,
                "delta": {"type": "text_delta", "text": text}
            }),
        );
    }

    fn close_text_block(&mut self) {
        if let Some(index) = self.text_block_index.take() {
            self.queue_event(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": index}),
            );
            self.emitted_blocks += 1;
        }
    }

    fn finalize(&mut self) {
        if self.finished {
            return;
        }
        self.ensure_started();
        self.close_text_block();

        let tools = std::mem::take(&mut self.tools);
        let has_tool_use = !tools.is_empty();
        for (_, tool) in tools {
            let index = self.next_block_index;
            self.next_block_index += 1;
            let id = if tool.id.trim().is_empty() {
                gen_prefixed_id("toolu")
            } else {
                tool.id
            };
            let name = if tool.name.trim().is_empty() {
                "tool".to_string()
            } else {
                tool.name
            };
            self.queue_event(
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": index,
                    "content_block": {
                        "type": "tool_use",
                        "id": id,
                        "name": name,
                        "input": {}
                    }
                }),
            );
            let partial = if tool.arguments.trim().is_empty() {
                "{}".to_string()
            } else {
                tool.arguments
            };
            self.queue_event(
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": index,
                    "delta": {
                        "type": "input_json_delta",
                        "partial_json": partial
                    }
                }),
            );
            self.queue_event(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": index}),
            );
            self.emitted_blocks += 1;
        }

        if self.emitted_blocks == 0 {
            let index = self.next_block_index;
            self.queue_event(
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": index,
                    "content_block": {"type": "text", "text": ""}
                }),
            );
            self.queue_event(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": index}),
            );
        }

        let usage_value = self.usage.clone().map(|u| json!({"usage": u}));
        let usage = usage_value
            .as_ref()
            .map(|v| anthropic_usage(v))
            .unwrap_or_else(|| {
                json!({
                    "input_tokens": self.input_tokens_estimate,
                    "output_tokens": ((self.output_chars + 3) / 4).max(1),
                    "cache_creation_input_tokens": 0,
                    "cache_read_input_tokens": 0
                })
            });
        // If the provider reported usage, keep its output count but do not
        // replace a useful input estimate with zero.
        let mut usage = usage;
        if usage.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0) == 0 {
            usage["input_tokens"] = json!(self.input_tokens_estimate);
        }
        if usage.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0) == 0
            && self.output_chars > 0
        {
            usage["output_tokens"] = json!(((self.output_chars + 3) / 4).max(1));
        }

        self.queue_event(
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": {
                    "stop_reason": map_stop_reason(
                        self.finish_reason.as_deref(),
                        has_tool_use
                    ),
                    "stop_sequence": null
                },
                "usage": usage
            }),
        );
        self.queue_event("message_stop", json!({"type": "message_stop"}));
        self.finished = true;
    }

    fn queue_stream_error(&mut self, message: &str) {
        if self.finished {
            return;
        }
        self.ensure_started();
        self.close_text_block();
        self.queue_event(
            "error",
            json!({
                "type": "error",
                "error": {"type": "api_error", "message": message}
            }),
        );
        self.finished = true;
    }

    fn process_data(&mut self, data: &str) -> Result<(), String> {
        let data = data.trim();
        if data.is_empty() {
            return Ok(());
        }
        self.saw_data = true;
        if data == "[DONE]" {
            self.finalize();
            return Ok(());
        }
        let chunk: Value = serde_json::from_str(data)
            .map_err(|e| format!("Chunk streaming provider bukan JSON valid: {}", e))?;
        if let Some(message) = value_error_message(&chunk) {
            if chunk.get("choices").is_none() {
                return Err(message);
            }
        }
        if let Some(usage) = chunk.get("usage") {
            if !usage.is_null() {
                self.usage = Some(usage.clone());
            }
        }
        let Some(choice) = chunk
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|c| c.first())
        else {
            return Ok(());
        };
        if let Some(reason) = choice.get("finish_reason").and_then(|f| f.as_str()) {
            if !reason.is_empty() {
                self.finish_reason = Some(reason.to_string());
            }
        }
        let delta = choice
            .get("delta")
            .cloned()
            .or_else(|| choice.get("message").cloned())
            .unwrap_or(json!({}));

        match delta.get("content") {
            Some(Value::String(s)) => self.append_text(s),
            Some(Value::Array(parts)) => {
                for part in parts {
                    let text = text_from_value(part);
                    self.append_text(&text);
                }
            }
            _ => {}
        }
        if let Some(refusal) = delta.get("refusal").and_then(|r| r.as_str()) {
            self.append_text(refusal);
        }
        if let Some(text) = choice.get("text").and_then(|t| t.as_str()) {
            self.append_text(text);
        }

        if let Some(tool_calls) = delta.get("tool_calls").and_then(|t| t.as_array()) {
            for (position, call) in tool_calls.iter().enumerate() {
                let index = call
                    .get("index")
                    .and_then(|i| i.as_u64())
                    .map(|i| i as usize)
                    .unwrap_or(position);
                let acc = self.tools.entry(index).or_default();
                if let Some(id) = call.get("id").and_then(|i| i.as_str()) {
                    if !id.is_empty() {
                        acc.id = id.to_string();
                    }
                }
                let function = call.get("function").cloned().unwrap_or(json!({}));
                if let Some(name) = function.get("name").and_then(|n| n.as_str()) {
                    if !name.is_empty() {
                        // Some providers send the full name once; a few
                        // send fragments. Prefer a longer complete name,
                        // otherwise append a fragment that is not a prefix.
                        if acc.name.is_empty() || name.starts_with(&acc.name) {
                            acc.name = name.to_string();
                        } else if !acc.name.starts_with(name) {
                            acc.name.push_str(name);
                        }
                    }
                }
                match function.get("arguments") {
                    Some(Value::String(fragment)) => {
                        self.output_chars += fragment.chars().count();
                        acc.arguments.push_str(fragment);
                    }
                    Some(other) if !other.is_null() => {
                        let fragment =
                            serde_json::to_string(other).unwrap_or_else(|_| "{}".to_string());
                        self.output_chars += fragment.chars().count();
                        acc.arguments.push_str(&fragment);
                    }
                    _ => {}
                }
            }
        }
        if let Some(function_call) = delta.get("function_call") {
            let acc = self.tools.entry(0).or_default();
            if let Some(name) = function_call.get("name").and_then(|n| n.as_str()) {
                if !name.is_empty() {
                    acc.name = name.to_string();
                }
            }
            if let Some(fragment) =
                function_call.get("arguments").and_then(|a| a.as_str())
            {
                self.output_chars += fragment.chars().count();
                acc.arguments.push_str(fragment);
            }
        }
        Ok(())
    }

    /// Read the first upstream data event before committing to a 200 SSE
    /// response. This lets provider errors still fall back to the next
    /// provider instead of failing after streaming has started.
    pub fn prime(&mut self) -> Result<(), String> {
        self.ensure_started();
        loop {
            let mut line = String::new();
            let read = self
                .reader
                .read_line(&mut line)
                .map_err(|e| format!("Gagal membaca stream provider: {}", e))?;
            if read == 0 {
                if self.saw_data {
                    self.finalize();
                    return Ok(());
                }
                return Err("Provider mengembalikan stream kosong.".to_string());
            }
            let trimmed = line.trim();
            if let Some(data) = trimmed.strip_prefix("data:") {
                self.process_data(data)?;
                return Ok(());
            }
            if trimmed.starts_with('{') {
                self.process_data(trimmed)?;
                return Ok(());
            }
            // Comments, event:, id:, retry:, and blank lines are ignored
            // while waiting for the first data event.
        }
    }
}

impl<R: Read> Read for AnthropicSseReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.out.is_empty() && !self.finished {
            let mut line = String::new();
            let read = self.reader.read_line(&mut line)?;
            if read == 0 {
                if self.saw_data {
                    self.finalize();
                } else {
                    self.queue_stream_error("Provider mengembalikan stream kosong.");
                }
                break;
            }
            let trimmed = line.trim();
            if let Some(data) = trimmed.strip_prefix("data:") {
                if let Err(message) = self.process_data(data) {
                    self.queue_stream_error(&message);
                }
            } else if trimmed.starts_with('{') {
                if let Err(message) = self.process_data(trimmed) {
                    self.queue_stream_error(&message);
                }
            }
        }
        let mut written = 0;
        while written < buf.len() {
            match self.out.pop_front() {
                Some(byte) => {
                    buf[written] = byte;
                    written += 1;
                }
                None => break,
            }
        }
        Ok(written)
    }
}

// ---------- Provider api_type="anthropic" (v1.3.0, dari inject) ----------
// Provider lama semuanya OpenAI-compatible. Provider Anthropic-compatible
// dipanggil ke {base_url}/messages dengan x-api-key + anthropic-version.
// Base URL mengikuti konvensi yang sama: sertakan segmen versi, mis.
// https://api.anthropic.com/v1.

pub const ANTHROPIC_VERSION: &str = "2023-06-01";

fn openai_content_blocks(content: &Value) -> Vec<Value> {
    match content {
        Value::String(text) => {
            if text.is_empty() {
                Vec::new()
            } else {
                vec![json!({"type": "text", "text": text})]
            }
        }
        Value::Array(parts) => {
            let mut blocks = Vec::new();
            for part in parts {
                match part.get("type").and_then(|t| t.as_str()) {
                    Some("text") | Some("input_text") => {
                        if let Some(text) = part.get("text").and_then(|t| t.as_str()) {
                            if !text.is_empty() {
                                blocks.push(json!({"type": "text", "text": text}));
                            }
                        }
                    }
                    Some("image_url") => {
                        let url = part
                            .get("image_url")
                            .and_then(|i| i.get("url"))
                            .and_then(|u| u.as_str())
                            .unwrap_or("");
                        if let Some(rest) = url.strip_prefix("data:") {
                            if let Some((meta, data)) = rest.split_once(";base64,") {
                                blocks.push(json!({
                                    "type": "image",
                                    "source": {"type": "base64", "media_type": meta, "data": data}
                                }));
                            }
                        } else if url.starts_with("https://") || url.starts_with("http://") {
                            blocks.push(json!({
                                "type": "image",
                                "source": {"type": "url", "url": url}
                            }));
                        }
                    }
                    _ => {}
                }
            }
            blocks
        }
        _ => Vec::new(),
    }
}

/// OpenAI Chat Completions request -> Anthropic Messages request.
/// Dipakai untuk endpoint /v1/chat/completions dan /v1/messages (yang
/// sudah diterjemahkan ke OpenAI + Token Saver) menuju provider anthropic.
pub fn openai_request_to_anthropic(body: &Value, model: &str, streaming: bool) -> Value {
    let mut system_parts: Vec<String> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    let push_message = |messages: &mut Vec<Value>, role: &str, blocks: Vec<Value>| {
        if blocks.is_empty() {
            return;
        }
        // Anthropic mewajibkan peran bergantian: gabung blok berurutan
        // dengan peran sama (mis. beberapa tool_result sekaligus).
        if let Some(last) = messages.last_mut() {
            if last.get("role").and_then(|r| r.as_str()) == Some(role) {
                if let Some(arr) = last.get_mut("content").and_then(|c| c.as_array_mut()) {
                    arr.extend(blocks);
                    return;
                }
            }
        }
        messages.push(json!({"role": role, "content": blocks}));
    };

    if let Some(items) = body.get("messages").and_then(|m| m.as_array()) {
        for msg in items {
            let role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("user");
            match role {
                "system" | "developer" => {
                    let text = match msg.get("content") {
                        Some(Value::String(t)) => t.clone(),
                        Some(Value::Array(parts)) => parts
                            .iter()
                            .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                            .collect::<Vec<_>>()
                            .join("\n"),
                        _ => String::new(),
                    };
                    if !text.trim().is_empty() {
                        system_parts.push(text);
                    }
                }
                "tool" | "function" => {
                    let tool_id = msg
                        .get("tool_call_id")
                        .and_then(|t| t.as_str())
                        .unwrap_or("");
                    let text = match msg.get("content") {
                        Some(Value::String(t)) => t.clone(),
                        Some(other) => other.to_string(),
                        None => String::new(),
                    };
                    push_message(
                        &mut messages,
                        "user",
                        vec![json!({
                            "type": "tool_result",
                            "tool_use_id": tool_id,
                            "content": text
                        })],
                    );
                }
                "assistant" => {
                    let mut blocks = msg
                        .get("content")
                        .map(openai_content_blocks)
                        .unwrap_or_default();
                    if let Some(calls) = msg.get("tool_calls").and_then(|t| t.as_array()) {
                        for call in calls {
                            let func = call.get("function").cloned().unwrap_or(json!({}));
                            let args_raw = func
                                .get("arguments")
                                .and_then(|a| a.as_str())
                                .unwrap_or("{}");
                            let input: Value =
                                serde_json::from_str(args_raw).unwrap_or(json!({}));
                            blocks.push(json!({
                                "type": "tool_use",
                                "id": call.get("id").and_then(|i| i.as_str()).unwrap_or(""),
                                "name": func.get("name").and_then(|n| n.as_str()).unwrap_or(""),
                                "input": input
                            }));
                        }
                    }
                    push_message(&mut messages, "assistant", blocks);
                }
                _ => {
                    let blocks = msg
                        .get("content")
                        .map(openai_content_blocks)
                        .unwrap_or_default();
                    push_message(&mut messages, "user", blocks);
                }
            }
        }
    }
    if messages.is_empty() {
        messages.push(json!({"role": "user", "content": [{"type": "text", "text": ""}]}));
    }

    let max_tokens = body
        .get("max_tokens")
        .or_else(|| body.get("max_completion_tokens"))
        .and_then(|v| v.as_u64())
        .filter(|v| *v > 0)
        .unwrap_or(4096);
    let mut out = json!({
        "model": model,
        "messages": messages,
        "max_tokens": max_tokens,
        "stream": streaming
    });
    if !system_parts.is_empty() {
        out["system"] = Value::String(system_parts.join("\n\n"));
    }
    if let Some(tools) = body.get("tools").and_then(|t| t.as_array()) {
        let converted: Vec<Value> = tools
            .iter()
            .filter_map(|tool| {
                let func = tool.get("function").unwrap_or(tool);
                let name = func.get("name").and_then(|n| n.as_str())?;
                let mut entry = json!({
                    "name": name,
                    "input_schema": func.get("parameters").cloned()
                        .unwrap_or(json!({"type": "object", "properties": {}}))
                });
                if let Some(desc) = func.get("description") {
                    entry["description"] = desc.clone();
                }
                Some(entry)
            })
            .collect();
        if !converted.is_empty() {
            out["tools"] = Value::Array(converted);
        }
    }
    match body.get("tool_choice") {
        Some(Value::String(choice)) => {
            out["tool_choice"] = match choice.as_str() {
                "none" => json!({"type": "none"}),
                "required" => json!({"type": "any"}),
                _ => json!({"type": "auto"}),
            };
        }
        Some(choice) => {
            if let Some(name) = choice
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
            {
                out["tool_choice"] = json!({"type": "tool", "name": name});
            }
        }
        None => {}
    }
    for key in ["temperature", "top_p"] {
        if let Some(value) = body.get(key) {
            out[key] = value.clone();
        }
    }
    if let Some(stop) = body.get("stop") {
        out["stop_sequences"] = match stop {
            Value::String(s) => json!([s]),
            Value::Array(_) => stop.clone(),
            _ => json!([]),
        };
    }
    out
}

/// Anthropic Messages response -> OpenAI Chat Completions response.
pub fn anthropic_response_to_openai(resp: &Value, model: &str) -> Value {
    let mut text = String::new();
    let mut tool_calls: Vec<Value> = Vec::new();
    if let Some(blocks) = resp.get("content").and_then(|c| c.as_array()) {
        for block in blocks {
            match block.get("type").and_then(|t| t.as_str()) {
                Some("text") => {
                    if let Some(t) = block.get("text").and_then(|t| t.as_str()) {
                        text.push_str(t);
                    }
                }
                Some("tool_use") => {
                    tool_calls.push(json!({
                        "id": block.get("id").and_then(|i| i.as_str()).unwrap_or(""),
                        "type": "function",
                        "function": {
                            "name": block.get("name").and_then(|n| n.as_str()).unwrap_or(""),
                            "arguments": block.get("input").cloned().unwrap_or(json!({})).to_string()
                        }
                    }));
                }
                _ => {}
            }
        }
    }
    let finish_reason = match resp.get("stop_reason").and_then(|s| s.as_str()) {
        Some("tool_use") => "tool_calls",
        Some("max_tokens") => "length",
        _ => "stop",
    };
    let input_tokens = resp
        .get("usage")
        .and_then(|u| u.get("input_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let output_tokens = resp
        .get("usage")
        .and_then(|u| u.get("output_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let mut message = json!({
        "role": "assistant",
        "content": if text.is_empty() && !tool_calls.is_empty() { Value::Null } else { Value::String(text) }
    });
    if !tool_calls.is_empty() {
        message["tool_calls"] = Value::Array(tool_calls);
    }
    json!({
        "id": resp.get("id").and_then(|i| i.as_str()).unwrap_or("chatcmpl-lite"),
        "object": "chat.completion",
        "created": SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
        "model": model,
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": finish_reason
        }],
        "usage": {
            "prompt_tokens": input_tokens,
            "completion_tokens": output_tokens,
            "total_tokens": input_tokens + output_tokens
        }
    })
}

fn authenticated_config(
    state: &Arc<State>,
    req: &Request,
) -> Result<(String, Vec<Provider>, TokenSaverSettings), ()> {
    let auth = header_value(req, "Authorization");
    let x_api_key = header_value(req, "x-api-key");
    let (local_key, providers, saver) = {
        let cfg = state.config.lock().unwrap();
        (cfg.local_key.clone(), cfg.providers.clone(), cfg.token_saver.clone())
    };
    if check_local_auth(auth.as_deref(), x_api_key.as_deref(), &local_key) {
        Ok((local_key, providers, saver))
    } else {
        Err(())
    }
}

fn respond_auth_error(state: &Arc<State>, endpoint: &str, req: Request) {
    {
        let mut stats = state.stats.lock().unwrap();
        stats.requests += 1;
        stats.errors += 1;
        stats.last_error =
            "HTTP 401 local API key salah atau tidak ada".to_string();
    }
    state.log(
        "warn",
        &format!(
            "{} ditolak: local API key salah atau tidak ada (cek ANTHROPIC_AUTH_TOKEN vs ANTHROPIC_API_KEY)",
            endpoint
        ),
    );
    let _ = req.respond(anthropic_error(
        401,
        "authentication_error",
        "Local API key salah atau tidak ada. Isi API Key di Claude Code dengan Local API Key dari dashboard NFPRouter (bukan key provider), lalu restart Claude Code.",
    ));
}

pub fn handle_count_tokens(state: &Arc<State>, mut req: Request) {
    if authenticated_config(state, &req).is_err() {
        respond_auth_error(state, "count_tokens", req);
        return;
    }
    state.log("info", "count_tokens diterima dari klien lokal");
    let raw = read_body(&mut req);
    let body: Value = match serde_json::from_slice(&raw) {
        Ok(v) => v,
        Err(_) => {
            let _ = req.respond(anthropic_error(
                400,
                "invalid_request_error",
                "Body count_tokens harus JSON Anthropic Messages.",
            ));
            return;
        }
    };
    if body.get("messages").and_then(|m| m.as_array()).is_none() {
        let _ = req.respond(anthropic_error(
            400,
            "invalid_request_error",
            "Field messages wajib berupa array.",
        ));
        return;
    }
    let _ = req.respond(json_response(
        200,
        &json!({"input_tokens": estimate_input_tokens(&body)}),
    ));
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && (bytes[i + 1] as char).is_ascii_hexdigit()
            && (bytes[i + 2] as char).is_ascii_hexdigit()
        {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("20");
            out.push(u8::from_str_radix(hex, 16).unwrap_or(b' '));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

pub fn handle_model_detail(state: &Arc<State>, req: Request, path: &str) {
    let (_, providers, _) = match authenticated_config(state, &req) {
        Ok(v) => v,
        Err(()) => {
            respond_auth_error(state, "model detail", req);
            return;
        }
    };
    let model = percent_decode(path.trim_start_matches("/v1/models/"));
    let selected = select_anthropic_providers(&providers, &model);
    match selected {
        Some(candidates) if !candidates.is_empty() => {
            let display_name = if model.eq_ignore_ascii_case("auto")
                || is_claude_model_alias(&model)
            {
                "NFPRouter Auto".to_string()
            } else {
                candidates[0].name.clone()
            };
            let _ = req.respond(json_response(
                200,
                &json!({
                    "id": model,
                    "type": "model",
                    "object": "model",
                    "display_name": display_name,
                    "owned_by": "nfprouter",
                    "created_at": "2026-01-01T00:00:00Z"
                }),
            ));
        }
        _ => {
            let _ = req.respond(anthropic_error(
                404,
                "not_found_error",
                "Model tidak ditemukan. Pakai auto, nama model Claude, atau nama model provider yang aktif.",
            ));
        }
    }
}

pub fn handle_messages(state: &Arc<State>, mut req: Request) {
    let saver_bypass = header_value(&req, "X-NFPRouter-Token-Saver")
        .or_else(|| header_value(&req, "X-9Router-Token-Saver"));
    let (_, providers, saver_settings) = match authenticated_config(state, &req) {
        Ok(v) => v,
        Err(()) => {
            respond_auth_error(state, "messages", req);
            return;
        }
    };
    {
        let mut stats = state.stats.lock().unwrap();
        stats.requests += 1;
    }
    state.log("info", "messages diterima dari klien lokal");

    let raw = read_body(&mut req);
    let body: Value = match serde_json::from_slice(&raw) {
        Ok(v) => v,
        Err(_) => {
            let _ = req.respond(anthropic_error(
                400,
                "invalid_request_error",
                "Body harus JSON Anthropic Messages.",
            ));
            return;
        }
    };
    let requested_model = body
        .get("model")
        .and_then(|m| m.as_str())
        .unwrap_or("auto")
        .trim()
        .to_string();
    let requested_model = if requested_model.is_empty() {
        "auto".to_string()
    } else {
        requested_model
    };
    let streaming = body
        .get("stream")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);
    let input_tokens_estimate = estimate_input_tokens(&body);

    // Translate once with a placeholder model; each attempt rewrites only
    // the model field, exactly like the OpenAI endpoint.
    let mut translated = match anthropic_to_openai(&body, "auto", streaming) {
        Ok(v) => v,
        Err(message) => {
            let _ = req.respond(anthropic_error(
                400,
                "invalid_request_error",
                &message,
            ));
            return;
        }
    };

    // Token Saver berjalan atas pesan format OpenAI hasil terjemahan:
    // tool_result menjadi role=tool (RTK), riwayat lama hanya Agresif
    // (Headroom native), Caveman/Ponytail hanya bila aktif.
    run_token_saver(state, &mut translated, &saver_settings,
                    saver_bypass.as_deref(), "messages");

    let candidates = match select_anthropic_providers(&providers, &requested_model) {
        Some(candidates) => candidates,
        None => {
            let message = format!(
                "Model '{}' tidak ditemukan. Di Claude Code pakai Default Model Override 'auto', nama model Claude, atau nama model provider yang aktif di dashboard.",
                requested_model
            );
            state.log("warn", &format!("messages ditolak: {}", message));
            let _ = req.respond(anthropic_error(404, "not_found_error", &message));
            return;
        }
    };
    if candidates.is_empty() {
        let message =
            "Belum ada provider aktif. Tambahkan dan aktifkan provider di dashboard NFPRouter.";
        state.log("warn", &format!("messages ditolak: {}", message));
        let _ = req.respond(anthropic_error(503, "api_error", message));
        return;
    }

    let request_id = gen_prefixed_id("req");
    let agent = upstream_agent();
    let total = candidates.len();
    let mut last_status = 502u16;
    let mut last_message = "Semua provider gagal.".to_string();

    for (idx, prov) in candidates.iter().enumerate() {
        // Provider Anthropic-compatible (api_type="anthropic", v1.3.0):
        // payload dibangun dari hasil terjemahan OpenAI (Token Saver tetap
        // berlaku) lalu dikonversi balik ke format Anthropic. Streaming
        // diteruskan apa adanya karena format SSE-nya sudah Anthropic.
        if prov.api_type == "anthropic" {
            let payload = openai_request_to_anthropic(&translated, &prov.model, streaming);
            let url = join_url(&prov.base_url, "messages");
            let started = Instant::now();
            let mut call = agent
                .post(&url)
                .set("Content-Type", "application/json")
                .set("anthropic-version", ANTHROPIC_VERSION)
                .set("Accept", if streaming { "text/event-stream" } else { "application/json" });
            if !prov.api_key.trim().is_empty() {
                call = call.set("x-api-key", prov.api_key.trim());
            }
            match call.send_json(payload) {
                Ok(resp) => {
                    let status = resp.status();
                    let content_type = resp.header("Content-Type")
                        .unwrap_or("application/json").to_string();
                    if streaming && content_type.contains("text/event-stream") {
                        state.log("info", &format!(
                            "messages -> {} ({}) {} dalam {}ms [stream anthropic]",
                            prov.name, prov.model, status, started.elapsed().as_millis()));
                        {
                            let mut stats = state.stats.lock().unwrap();
                            stats.successes += 1;
                            if idx > 0 { stats.fallbacks += 1; }
                        }
                        let mut headers = vec![
                            Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream; charset=utf-8"[..]).unwrap(),
                            Header::from_bytes(&b"Cache-Control"[..], &b"no-cache"[..]).unwrap(),
                            Header::from_bytes(&b"X-NFPRouter-Provider"[..], prov.name.as_bytes()).unwrap(),
                            Header::from_bytes(&b"request-id"[..], request_id.as_bytes()).unwrap(),
                        ];
                        headers.extend(cors_headers());
                        let response = Response::new(StatusCode(status), headers,
                                                     resp.into_reader(), None, None);
                        let _ = req.respond(response);
                        return;
                    }
                    let mut buf = Vec::new();
                    let _ = resp.into_reader().take(MAX_BODY).read_to_end(&mut buf);
                    match serde_json::from_slice::<Value>(&buf) {
                        Ok(mut message) if message.get("content").map(|c| c.is_array()).unwrap_or(false) => {
                            message["model"] = Value::String(requested_model.clone());
                            state.log("info", &format!(
                                "messages -> {} ({}) {} dalam {}ms [anthropic]",
                                prov.name, prov.model, status, started.elapsed().as_millis()));
                            {
                                let mut stats = state.stats.lock().unwrap();
                                stats.successes += 1;
                                if idx > 0 { stats.fallbacks += 1; }
                            }
                            if streaming {
                                let body = anthropic_message_to_sse(&message);
                                let mut response = Response::from_string(body)
                                    .with_status_code(StatusCode(status))
                                    .with_header(Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream; charset=utf-8"[..]).unwrap())
                                    .with_header(Header::from_bytes(&b"Cache-Control"[..], &b"no-cache"[..]).unwrap())
                                    .with_header(Header::from_bytes(&b"X-NFPRouter-Provider"[..], prov.name.as_bytes()).unwrap())
                                    .with_header(Header::from_bytes(&b"request-id"[..], request_id.as_bytes()).unwrap());
                                for header in cors_headers() {
                                    response = response.with_header(header);
                                }
                                let _ = req.respond(response);
                            } else {
                                let response = json_response(status, &message)
                                    .with_header(Header::from_bytes(&b"X-NFPRouter-Provider"[..], prov.name.as_bytes()).unwrap())
                                    .with_header(Header::from_bytes(&b"request-id"[..], request_id.as_bytes()).unwrap());
                                let _ = req.respond(response);
                            }
                            return;
                        }
                        _ => {
                            last_status = 502;
                            last_message = format!("Provider {} mengembalikan respons Anthropic tidak valid.", prov.name);
                            state.log("warn", &format!(
                                "messages -> {} ({}) respons anthropic tidak valid (percobaan {}/{})",
                                prov.name, prov.model, idx + 1, total));
                            if idx + 1 < total { continue; }
                            break;
                        }
                    }
                }
                Err(ureq::Error::Status(status, resp)) => {
                    let mut text = String::new();
                    let _ = resp.into_reader().take(64 * 1024).read_to_string(&mut text);
                    last_status = status;
                    last_message = body_error_message(&text, status, &prov.name);
                    state.log("warn", &format!(
                        "messages -> {} ({}) gagal HTTP {} (percobaan {}/{})",
                        prov.name, prov.model, status, idx + 1, total));
                    if should_fallback(status) && idx + 1 < total { continue; }
                    break;
                }
                Err(e) => {
                    last_status = 502;
                    last_message = format!("Koneksi ke provider {} gagal: {}", prov.name, e);
                    state.log("warn", &format!(
                        "messages -> {} ({}) error jaringan (percobaan {}/{}): {}",
                        prov.name, prov.model, idx + 1, total, e));
                    if idx + 1 < total { continue; }
                    break;
                }
            }
        }
        let mut include_usage = streaming;
        let continue_to_next;

        loop {
            let mut payload = rewrite_model(&translated, &prov.model);
            if streaming && include_usage {
                payload["stream_options"] = json!({"include_usage": true});
            }
            let url = join_url(&prov.base_url, "chat/completions");
            let started = Instant::now();
            let mut call = agent
                .post(&url)
                .set("Content-Type", "application/json")
                .set(
                    "Accept",
                    if streaming {
                        "text/event-stream"
                    } else {
                        "application/json"
                    },
                );
            if !prov.api_key.trim().is_empty() {
                call = call.set(
                    "Authorization",
                    &format!("Bearer {}", prov.api_key.trim()),
                );
            }

            match call.send_json(payload) {
                Ok(resp) => {
                    let status = resp.status();
                    let content_type = resp
                        .header("Content-Type")
                        .unwrap_or("application/json")
                        .to_string();

                    if streaming && content_type.contains("text/event-stream") {
                        let mut reader = AnthropicSseReader::new(
                            resp.into_reader(),
                            requested_model.clone(),
                            input_tokens_estimate,
                        );
                        match reader.prime() {
                            Ok(()) => {
                                state.log(
                                    "info",
                                    &format!(
                                        "messages -> {} ({}) {} dalam {}ms [stream]",
                                        prov.name,
                                        prov.model,
                                        status,
                                        started.elapsed().as_millis()
                                    ),
                                );
                                {
                                    let mut stats = state.stats.lock().unwrap();
                                    stats.successes += 1;
                                    if idx > 0 {
                                        stats.fallbacks += 1;
                                    }
                                }
                                let mut headers = vec![
                                    Header::from_bytes(
                                        &b"Content-Type"[..],
                                        &b"text/event-stream; charset=utf-8"[..],
                                    )
                                    .unwrap(),
                                    Header::from_bytes(
                                        &b"Cache-Control"[..],
                                        &b"no-cache"[..],
                                    )
                                    .unwrap(),
                                    Header::from_bytes(
                                        &b"X-NFPRouter-Provider"[..],
                                        prov.name.as_bytes(),
                                    )
                                    .unwrap(),
                                    Header::from_bytes(
                                        &b"request-id"[..],
                                        request_id.as_bytes(),
                                    )
                                    .unwrap(),
                                ];
                                headers.extend(cors_headers());
                                let response = Response::new(
                                    StatusCode(status),
                                    headers,
                                    reader,
                                    None,
                                    None,
                                );
                                let _ = req.respond(response);
                                return;
                            }
                            Err(message) => {
                                last_status = 502;
                                last_message = format!(
                                    "Provider {} stream gagal: {}",
                                    prov.name, message
                                );
                                state.log(
                                    "warn",
                                    &format!(
                                        "messages -> {} ({}) stream gagal (percobaan {}/{}): {}",
                                        prov.name,
                                        prov.model,
                                        idx + 1,
                                        total,
                                        message
                                    ),
                                );
                                continue_to_next = idx + 1 < total;
                            }
                        }
                    } else {
                        let mut buf = Vec::new();
                        let _ = resp.into_reader().take(MAX_BODY).read_to_end(&mut buf);
                        let parsed = serde_json::from_slice::<Value>(&buf);
                        match parsed {
                            Ok(openai) => match openai_to_anthropic(
                                &openai,
                                &requested_model,
                            ) {
                                Ok(message) => {
                                    state.log(
                                        "info",
                                        &format!(
                                            "messages -> {} ({}) {} dalam {}ms{}",
                                            prov.name,
                                            prov.model,
                                            status,
                                            started.elapsed().as_millis(),
                                            if streaming { " [stream-json]" } else { "" }
                                        ),
                                    );
                                    {
                                        let mut stats = state.stats.lock().unwrap();
                                        stats.successes += 1;
                                        if idx > 0 {
                                            stats.fallbacks += 1;
                                        }
                                    }
                                    if streaming {
                                        let body = anthropic_message_to_sse(&message);
                                        let mut response = Response::from_string(body)
                                            .with_status_code(StatusCode(status))
                                            .with_header(
                                                Header::from_bytes(
                                                    &b"Content-Type"[..],
                                                    &b"text/event-stream; charset=utf-8"[..],
                                                )
                                                .unwrap(),
                                            )
                                            .with_header(
                                                Header::from_bytes(
                                                    &b"Cache-Control"[..],
                                                    &b"no-cache"[..],
                                                )
                                                .unwrap(),
                                            )
                                            .with_header(
                                                Header::from_bytes(
                                                    &b"X-NFPRouter-Provider"[..],
                                                    prov.name.as_bytes(),
                                                )
                                                .unwrap(),
                                            )
                                            .with_header(
                                                Header::from_bytes(
                                                    &b"request-id"[..],
                                                    request_id.as_bytes(),
                                                )
                                                .unwrap(),
                                            );
                                        for header in cors_headers() {
                                            response = response.with_header(header);
                                        }
                                        let _ = req.respond(response);
                                    } else {
                                        let response = json_response(status, &message)
                                            .with_header(
                                                Header::from_bytes(
                                                    &b"X-NFPRouter-Provider"[..],
                                                    prov.name.as_bytes(),
                                                )
                                                .unwrap(),
                                            )
                                            .with_header(
                                                Header::from_bytes(
                                                    &b"request-id"[..],
                                                    request_id.as_bytes(),
                                                )
                                                .unwrap(),
                                            );
                                        let _ = req.respond(response);
                                    }
                                    return;
                                }
                                Err(message) => {
                                    last_status = 502;
                                    last_message = format!(
                                        "Provider {} mengembalikan respons tidak valid: {}",
                                        prov.name, message
                                    );
                                    state.log(
                                        "warn",
                                        &format!(
                                            "messages -> {} ({}) respons tidak valid (percobaan {}/{}): {}",
                                            prov.name,
                                            prov.model,
                                            idx + 1,
                                            total,
                                            message
                                        ),
                                    );
                                    continue_to_next = idx + 1 < total;
                                }
                            },
                            Err(_) => {
                                last_status = 502;
                                last_message = format!(
                                    "Provider {} mengembalikan body bukan JSON.",
                                    prov.name
                                );
                                state.log(
                                    "warn",
                                    &format!(
                                        "messages -> {} ({}) body bukan JSON (percobaan {}/{})",
                                        prov.name,
                                        prov.model,
                                        idx + 1,
                                        total
                                    ),
                                );
                                continue_to_next = idx + 1 < total;
                            }
                        }
                    }
                }
                Err(ureq::Error::Status(status, resp)) => {
                    let mut text = String::new();
                    let _ = resp
                        .into_reader()
                        .take(64 * 1024)
                        .read_to_string(&mut text);

                    // A few OpenAI-compatible providers reject
                    // stream_options. Retry this same provider once without
                    // it; usage then falls back to an estimate.
                    let lower = text.to_ascii_lowercase();
                    if status == 400
                        && include_usage
                        && (lower.contains("stream_options")
                            || lower.contains("include_usage")
                            || lower.contains("unknown parameter")
                            || lower.contains("unsupported parameter"))
                    {
                        include_usage = false;
                        state.log(
                            "warn",
                            &format!(
                                "messages -> {} menolak stream_options; ulangi tanpa include_usage",
                                prov.name
                            ),
                        );
                        continue;
                    }

                    last_status = status;
                    last_message = body_error_message(&text, status, &prov.name);
                    state.log(
                        "warn",
                        &format!(
                            "messages -> {} ({}) gagal HTTP {} (percobaan {}/{})",
                            prov.name,
                            prov.model,
                            status,
                            idx + 1,
                            total
                        ),
                    );
                    continue_to_next = should_fallback(status) && idx + 1 < total;
                }
                Err(e) => {
                    last_status = 502;
                    last_message =
                        format!("Koneksi ke provider {} gagal: {}", prov.name, e);
                    state.log(
                        "warn",
                        &format!(
                            "messages -> {} ({}) error jaringan (percobaan {}/{}): {}",
                            prov.name,
                            prov.model,
                            idx + 1,
                            total,
                            e
                        ),
                    );
                    continue_to_next = idx + 1 < total;
                }
            }
            break;
        }

        if !continue_to_next {
            break;
        }
    }

    {
        let mut stats = state.stats.lock().unwrap();
        stats.errors += 1;
        stats.last_error = format!("HTTP {} {}", last_status, last_message)
            .chars()
            .take(220)
            .collect();
    }
    let status = final_error_status(last_status);
    let _ = req.respond(
        anthropic_error(status, error_type_for_status(status), &last_message)
            .with_header(
                Header::from_bytes(&b"request-id"[..], request_id.as_bytes()).unwrap(),
            ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(name: &str, model: &str, enabled: bool) -> Provider {
        Provider {
            id: name.to_string(),
            name: name.to_string(),
            base_url: "https://example.invalid/v1".to_string(),
            api_key: "provider-key".to_string(),
            model: model.to_string(),
            enabled,
            api_type: "openai".to_string(),
        }
    }

    #[test]
    fn local_auth_accepts_bearer_and_x_api_key() {
        assert!(check_local_auth(Some("Bearer sk-lite-x"), None, "sk-lite-x"));
        assert!(check_local_auth(None, Some("sk-lite-x"), "sk-lite-x"));
        assert!(!check_local_auth(None, Some("salah"), "sk-lite-x"));
        assert!(!check_local_auth(Some("Bearer salah"), None, "sk-lite-x"));
    }

    #[test]
    fn claude_model_names_map_to_auto_but_unknown_is_rejected() {
        let providers = vec![
            provider("Satu", "model-satu", true),
            provider("Dua", "model-dua", false),
            provider("Tiga", "model-tiga", true),
        ];
        let claude = select_anthropic_providers(
            &providers,
            "claude-sonnet-4-5-20250929",
        )
        .unwrap();
        assert_eq!(
            claude.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            vec!["Satu", "Tiga"]
        );
        let pinned = select_anthropic_providers(&providers, "model-tiga").unwrap();
        assert_eq!(pinned.len(), 1);
        assert!(select_anthropic_providers(&providers, "model-ngawur").is_none());
    }

    #[test]
    fn translates_system_tools_tool_result_and_options() {
        let body = json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 1234,
            "temperature": 0.25,
            "stop_sequences": ["STOP"],
            "system": [
                {"type": "text", "text": "Kamu agent."},
                {"type": "text", "text": "Jawab ringkas.", "cache_control": {"type": "ephemeral"}}
            ],
            "messages": [
                {"role": "user", "content": [
                    {"type": "text", "text": "cek cuaca"},
                    {"type": "image", "source": {
                        "type": "base64", "media_type": "image/png", "data": "abc"
                    }}
                ]},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "rahasia", "signature": "sig"},
                    {"type": "tool_use", "id": "toolu_1", "name": "get_weather",
                     "input": {"city": "Palu"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_1",
                     "content": [{"type": "text", "text": "cerah"}]}
                ]}
            ],
            "tools": [{
                "name": "get_weather",
                "description": "Cuaca",
                "input_schema": {
                    "type": "object",
                    "properties": {"city": {"type": "string"}},
                    "required": ["city"]
                }
            }],
            "tool_choice": {"type": "tool", "name": "get_weather",
                            "disable_parallel_tool_use": true}
        });
        let out = anthropic_to_openai(&body, "provider-model", false).unwrap();
        assert_eq!(out["model"], "provider-model");
        assert_eq!(out["max_tokens"], 1234);
        assert_eq!(out["temperature"], 0.25);
        assert_eq!(out["stop"][0], "STOP");
        assert_eq!(out["messages"][0]["role"], "system");
        assert!(out["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Jawab ringkas"));
        assert_eq!(out["messages"][1]["content"][1]["type"], "image_url");
        assert_eq!(
            out["messages"][2]["tool_calls"][0]["function"]["name"],
            "get_weather"
        );
        assert_eq!(out["messages"][3]["role"], "tool");
        assert_eq!(out["messages"][3]["tool_call_id"], "toolu_1");
        assert_eq!(out["messages"][3]["content"], "cerah");
        assert_eq!(out["tools"][0]["function"]["parameters"]["required"][0], "city");
        assert_eq!(out["tool_choice"]["function"]["name"], "get_weather");
        assert_eq!(out["parallel_tool_calls"], false);
    }

    #[test]
    fn converts_openai_tool_response_to_anthropic() {
        let openai = json!({
            "id": "chatcmpl-123",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_9",
                        "type": "function",
                        "function": {
                            "name": "get_weather",
                            "arguments": "{\"city\":\"Palu\"}"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 11, "completion_tokens": 7}
        });
        let out = openai_to_anthropic(&openai, "auto").unwrap();
        assert_eq!(out["type"], "message");
        assert_eq!(out["model"], "auto");
        assert_eq!(out["stop_reason"], "tool_use");
        assert_eq!(out["content"][0]["type"], "tool_use");
        assert_eq!(out["content"][0]["input"]["city"], "Palu");
        assert_eq!(out["usage"]["input_tokens"], 11);
        assert_eq!(out["usage"]["output_tokens"], 7);
    }

    #[test]
    fn count_tokens_ignores_base64_payload() {
        let body = json!({
            "model": "auto",
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": "halo"},
                {"type": "image", "source": {
                    "type": "base64", "media_type": "image/png",
                    "data": "a".repeat(100_000)
                }}
            ]}]
        });
        let tokens = estimate_input_tokens(&body);
        assert!(tokens > 1000 && tokens < 2000, "tokens={}", tokens);
    }

    #[test]
    fn streaming_reader_emits_anthropic_events_and_tool_block() {
        let upstream = concat!(
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"Halo \"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"dunia\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"get_weather\",\"arguments\":\"{\\\"city\\\":\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"Palu\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":5}}\n\n",
            "data: [DONE]\n\n"
        );
        let mut reader = AnthropicSseReader::new(
            Cursor::new(upstream.as_bytes().to_vec()),
            "auto".to_string(),
            9,
        );
        reader.prime().unwrap();
        let mut out = String::new();
        reader.read_to_string(&mut out).unwrap();
        assert!(out.contains("event: message_start"));
        assert!(out.contains("event: ping"));
        assert!(out.contains("\"text\":\"Halo \""));
        assert!(out.contains("\"text\":\"dunia\""));
        assert!(out.contains("\"type\":\"tool_use\""));
        assert!(out.contains("\"partial_json\":\"{\\\"city\\\":\\\"Palu\\\"}\""));
        assert!(out.contains("\"stop_reason\":\"tool_use\""));
        assert!(out.contains("\"input_tokens\":9"));
        assert!(out.contains("\"output_tokens\":5"));
        assert!(out.trim_end().ends_with("data: {\"type\":\"message_stop\"}"));
        assert!(!out.contains("[DONE]"));
    }


    #[test]
    fn openai_request_to_anthropic_tools_and_system() {
        let body = json!({
            "model": "auto", "max_tokens": 512,
            "messages": [
                {"role": "system", "content": "Kamu asisten."},
                {"role": "user", "content": "cuaca?"},
                {"role": "assistant", "content": null, "tool_calls": [{
                    "id": "call_1", "type": "function",
                    "function": {"name": "get_weather", "arguments": "{\"city\":\"Palu\"}"}}]},
                {"role": "tool", "tool_call_id": "call_1", "content": "cerah"}
            ],
            "tools": [{"type": "function", "function": {
                "name": "get_weather", "description": "cuaca",
                "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}}}]
        });
        let out = openai_request_to_anthropic(&body, "claude-x", false);
        assert_eq!(out["model"], "claude-x");
        assert_eq!(out["system"], "Kamu asisten.");
        assert_eq!(out["max_tokens"], 512);
        assert_eq!(out["messages"][1]["content"][0]["type"], "tool_use");
        assert_eq!(out["messages"][1]["content"][0]["input"]["city"], "Palu");
        assert_eq!(out["messages"][2]["role"], "user");
        assert_eq!(out["messages"][2]["content"][0]["type"], "tool_result");
        assert_eq!(out["tools"][0]["input_schema"]["type"], "object");
    }

    #[test]
    fn anthropic_response_to_openai_text_and_tool() {
        let resp = json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-x",
            "content": [
                {"type": "text", "text": "Halo"},
                {"type": "tool_use", "id": "toolu_1", "name": "get_weather",
                 "input": {"city": "Palu"}}
            ],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 10, "output_tokens": 5}
        });
        let out = anthropic_response_to_openai(&resp, "claude-x");
        assert_eq!(out["choices"][0]["message"]["content"], "Halo");
        assert_eq!(out["choices"][0]["message"]["tool_calls"][0]["function"]["name"], "get_weather");
        assert_eq!(out["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(out["usage"]["total_tokens"], 15);
    }

    #[test]
    fn anthropic_error_shape() {
        let response = anthropic_error(401, "authentication_error", "salah");
        assert_eq!(response.status_code().0, 401);
    }
}
