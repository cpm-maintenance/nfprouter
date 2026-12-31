//! NFPRouter (Rust) core: local OpenAI-compatible router with an
//! Anthropic Messages translation endpoint for Claude Code.
//! Binds 127.0.0.1:20128 only. Clean-room lite implementation;
//! no MITM, no OAuth subscription import, no tunnel.

mod agents;
mod anthropic;
mod inject;
mod responses;
mod token_saver;

pub use token_saver::{TokenSaverSettings, TokenSaverStats};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

pub const VERSION: &str = "1.0.0";
pub const APP_NAME: &str = "NFPRouter";
pub const AUTHOR: &str = "ADHYNFP";
pub const BIND_ADDR: &str = "127.0.0.1:20128";
const DASHBOARD_HTML: &str = include_str!("dashboard.html");
const MAX_BODY: u64 = 32 * 1024 * 1024;
const MAX_LOG: usize = 200;

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    pub model: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// v1.3.0: "openai" (default, semua provider lama) atau "anthropic".
    /// Config v1.2.0 ke bawah terbaca apa adanya sebagai openai.
    #[serde(default = "default_api_type")]
    pub api_type: String,
}
fn default_api_type() -> String { "openai".into() }
fn default_true() -> bool { true }

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Config {
    pub local_key: String,
    #[serde(default)]
    pub providers: Vec<Provider>,
    /// Token Saver v1.2.0. Default membuat config v1.1.3 tetap terbaca:
    /// preset Aman (RTK + Headroom native aktif, Caveman/Ponytail mati).
    #[serde(default)]
    pub token_saver: TokenSaverSettings,
    #[serde(default)]
    pub token_saver_stats: TokenSaverStats,
}

impl Config {
    pub fn load_or_create(path: &str) -> Config {
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(mut cfg) = serde_json::from_str::<Config>(&raw) {
                if cfg.local_key.trim().is_empty() {
                    cfg.local_key = gen_local_key();
                    let _ = cfg.save(path);
                }
                return cfg;
            }
        }
        let cfg = Config { local_key: gen_local_key(), providers: Vec::new(),
            token_saver: TokenSaverSettings::default(), token_saver_stats: TokenSaverStats::default() };
        let _ = cfg.save(path);
        cfg
    }
    pub fn save(&self, path: &str) -> std::io::Result<()> {
        let tmp = format!("{}.tmp", path);
        let raw = serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into());
        std::fs::write(&tmp, raw)?;
        std::fs::rename(&tmp, path)
    }
}

pub fn gen_local_key() -> String {
    let mut buf = [0u8; 24];
    if getrandom::fill(&mut buf).is_err() {
        let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let mut x = t.as_nanos() ^ (std::process::id() as u128) << 64;
        for b in buf.iter_mut() {
            x ^= x << 13; x ^= x >> 7; x ^= x << 17;
            *b = (x & 0xff) as u8;
        }
    }
    let hex: String = buf.iter().map(|b| format!("{:02x}", b)).collect();
    format!("sk-nfpr-{}", hex)
}

pub fn gen_token() -> String {
    let mut buf = [0u8; 24];
    let _ = getrandom::fill(&mut buf);
    buf.iter().map(|b| format!("{:02x}", b)).collect()
}

fn gen_id() -> String {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    format!("p{:x}{:x}", t.as_millis(), std::process::id())
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Detik sejak server native ini start (0 bila started_at belum tercatat).
pub fn uptime_s(started_at: u64) -> u64 {
    if started_at == 0 { 0 } else { now_secs().saturating_sub(started_at) }
}

#[derive(Default, Clone, Serialize)]
pub struct Stats {
    pub requests: u64,
    pub successes: u64,
    pub fallbacks: u64,
    pub errors: u64,
    pub last_error: String,
    pub started_at: u64,
}

pub struct State {
    pub config_path: String,
    pub mgmt_token: String,
    pub home_dir: std::path::PathBuf,
    pub backup_dir: std::path::PathBuf,
    pub inject_token: String,
    pub pending_inject: Mutex<Option<Value>>,
    pub inject_result: Mutex<Option<Value>>,
    pub config: Mutex<Config>,
    pub stats: Mutex<Stats>,
    pub logs: Mutex<VecDeque<String>>,
}

fn load_or_create_inject_token(config_path: &str) -> String {
    let dir = std::path::Path::new(config_path).parent()
        .map(|d| d.to_path_buf()).unwrap_or_else(|| std::path::PathBuf::from("."));
    let path = dir.join("inject-token.txt");
    if let Ok(raw) = std::fs::read_to_string(&path) {
        let t = raw.trim().to_string();
        if t.len() >= 32 { return t; }
    }
    let token = gen_token();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&path, &token);
    token
}

impl State {
    pub fn new(config_path: String, mgmt_token: String) -> Arc<State> {
        let cfg = Config::load_or_create(&config_path);
        let home_dir = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let backup_dir = std::path::Path::new(&config_path)
            .parent().map(|d| d.join("backups"))
            .unwrap_or_else(|| std::path::PathBuf::from("backups"));
        let inject_token = load_or_create_inject_token(&config_path);
        let st = Arc::new(State {
            config_path,
            mgmt_token,
            home_dir,
            backup_dir,
            inject_token,
            pending_inject: Mutex::new(None),
            inject_result: Mutex::new(None),
            config: Mutex::new(cfg),
            stats: Mutex::new(Stats {
                started_at: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
                ..Default::default()
            }),
            logs: Mutex::new(VecDeque::new()),
        });
        st.log("info", &format!("NFPRouter v{} berjalan di http://127.0.0.1:20128", VERSION));
        st
    }
    pub fn log(&self, level: &str, msg: &str) {
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let line = format!("[{}] {} {}", ts, level.to_uppercase(), msg);
        if let Ok(mut logs) = self.logs.lock() {
            logs.push_back(line);
            while logs.len() > MAX_LOG { logs.pop_front(); }
        }
    }
    fn save_config(&self) {
        if let Ok(cfg) = self.config.lock() {
            if let Err(e) = cfg.save(&self.config_path) {
                self.log("error", &format!("gagal simpan config: {}", e));
            }
        }
    }
}

/// Constant-time-ish equality for keys/tokens.
pub fn secret_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() || a.is_empty() { return false; }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) { diff |= x ^ y; }
    diff == 0
}

pub fn check_bearer(auth_header: Option<&str>, local_key: &str) -> bool {
    match auth_header {
        Some(h) => {
            let token = h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer ")).unwrap_or("");
            secret_eq(token.trim(), local_key)
        }
        None => false,
    }
}

/// Local clients may present the same dashboard local key either as an
/// OpenAI-style Bearer token or as Anthropic's `x-api-key` header.
pub fn check_local_auth(
    auth_header: Option<&str>,
    x_api_key: Option<&str>,
    local_key: &str,
) -> bool {
    check_bearer(auth_header, local_key)
        || x_api_key.map(|k| secret_eq(k.trim(), local_key)).unwrap_or(false)
}

/// Which providers to try, in order, for a requested model.
/// "auto"/"" -> all enabled in priority order.
/// Exact model or provider-name match -> only those (pinning).
/// No match -> empty (caller returns model_not_found).
pub fn select_providers<'a>(providers: &'a [Provider], requested: &str) -> Vec<&'a Provider> {
    let enabled: Vec<&Provider> = providers.iter().filter(|p| p.enabled).collect();
    let req = requested.trim();
    if req.is_empty() || req.eq_ignore_ascii_case("auto") {
        return enabled;
    }
    enabled.into_iter()
        .filter(|p| p.model == req || p.name.eq_ignore_ascii_case(req))
        .collect()
}

/// Forward body: raw JSON with only the model field replaced.
pub fn rewrite_model(body: &Value, provider_model: &str) -> Value {
    let mut out = body.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.insert("model".into(), Value::String(provider_model.to_string()));
    }
    out
}

/// Should we move to the next provider after this upstream status?
pub fn should_fallback(status: u16) -> bool {
    matches!(status, 401 | 403 | 404 | 408 | 429) || status >= 500
}

fn mask_key(k: &str) -> String {
    if k.is_empty() { return String::new(); }
    let tail: String = k.chars().rev().take(4).collect::<String>().chars().rev().collect();
    format!("••••{}", tail)
}

fn header_value(req: &Request, name: &str) -> Option<String> {
    req.headers().iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str().to_string())
}

fn cors_headers() -> Vec<Header> {
    // Some on-device IDEs call the local API from a WebView, which sends a
    // CORS preflight before the real request. The server is loopback-only
    // and every real API call still needs the local key.
    vec![
        Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..]).unwrap(),
        Header::from_bytes(
            &b"Access-Control-Allow-Methods"[..],
            &b"GET, POST, DELETE, OPTIONS"[..],
        )
        .unwrap(),
        Header::from_bytes(
            &b"Access-Control-Allow-Headers"[..],
            &b"Authorization, Content-Type, x-api-key, anthropic-version, anthropic-beta, X-Lite-Token, X-NFPRouter-Token-Saver, X-9Router-Token-Saver, X-Inject-Token"[..],
        )
        .unwrap(),
        Header::from_bytes(&b"Access-Control-Max-Age"[..], &b"86400"[..]).unwrap(),
    ]
}

fn json_response(status: u16, v: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
    let body = serde_json::to_vec(v).unwrap_or_else(|_| b"{}".to_vec());
    let mut response = Response::from_data(body)
        .with_status_code(StatusCode(status))
        .with_header(Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap());
    for header in cors_headers() {
        response = response.with_header(header);
    }
    response
}

fn err_json(status: u16, code: &str, message: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    json_response(status, &json!({"error": {"code": code, "message": message, "type": "nfprouter_error"}}))
}

fn read_body(req: &mut Request) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = req.as_reader().take(MAX_BODY).read_to_end(&mut buf);
    buf
}

fn upstream_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_write(Duration::from_secs(30))
        .timeout_read(Duration::from_secs(300))
        .build()
}

fn join_url(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path.trim_start_matches('/'))
}

/// Jalankan Token Saver atas `messages` format OpenAI di dalam body,
/// catat statistik persisten, dan log hanya jenis filter + ukuran
/// (tanpa isi prompt/API key). Header bypass melewati semua saver.
pub fn run_token_saver(
    state: &Arc<State>,
    body: &mut Value,
    settings: &TokenSaverSettings,
    bypass_header: Option<&str>,
    endpoint: &str,
) {
    if token_saver::header_bypasses(bypass_header) {
        {
            let mut cfg = state.config.lock().unwrap();
            cfg.token_saver_stats.requests_bypassed += 1;
        }
        state.save_config();
        state.log("info", &format!("token saver dilewati (header bypass) pada {}", endpoint));
        return;
    }
    if !settings.any_enabled() {
        return;
    }
    let report = match body.get_mut("messages").and_then(|m| m.as_array_mut()) {
        Some(messages) => token_saver::apply_to_messages(messages, settings),
        None => return,
    };
    {
        let mut cfg = state.config.lock().unwrap();
        let st = &mut cfg.token_saver_stats;
        st.requests_processed += 1;
        st.est_tokens_before += token_saver::estimate_tokens_chars(report.chars_before);
        st.est_tokens_after += token_saver::estimate_tokens_chars(report.chars_after);
        st.est_tokens_saved += report.est_saved();
        st.rtk_saved += token_saver::estimate_tokens_chars(report.rtk_chars_saved);
        st.headroom_saved += token_saver::estimate_tokens_chars(report.headroom_chars_saved);
        if report.caveman_applied { st.caveman_applied += 1; }
        if report.ponytail_applied { st.ponytail_applied += 1; }
    }
    state.save_config();
    if !report.filters.is_empty() {
        let pct = if report.chars_before > 0 {
            report.chars_before.saturating_sub(report.chars_after) as f64 * 100.0
                / report.chars_before as f64
        } else { 0.0 };
        state.log("info", &format!(
            "token saver ({}): {} {} -> {} char (hemat ±{:.0}%)",
            endpoint,
            report.filters.join("+"),
            report.chars_before,
            report.chars_after,
            pct
        ));
    }
}

fn handle_chat(state: &Arc<State>, mut req: Request) {
    let auth = header_value(&req, "Authorization");
    let x_api_key = header_value(&req, "x-api-key");
    let saver_bypass = header_value(&req, "X-NFPRouter-Token-Saver")
        .or_else(|| header_value(&req, "X-9Router-Token-Saver"));
    let (local_key, providers, saver_settings) = {
        let cfg = state.config.lock().unwrap();
        (cfg.local_key.clone(), cfg.providers.clone(), cfg.token_saver.clone())
    };
    if !check_local_auth(auth.as_deref(), x_api_key.as_deref(), &local_key) {
        state.log("warn", "chat ditolak: local API key salah atau tidak ada");
        let _ = req.respond(err_json(401, "unauthorized", "Local API key salah atau tidak ada. Lihat dashboard NFPRouter."));
        return;
    }
    {
        let mut st = state.stats.lock().unwrap();
        st.requests += 1;
    }
    state.log("info", "chat diterima dari klien lokal");
    let raw = read_body(&mut req);
    let mut body: Value = match serde_json::from_slice(&raw) {
        Ok(v) => v,
        Err(_) => {
            let _ = req.respond(err_json(400, "invalid_json", "Body harus JSON OpenAI-compatible."));
            return;
        }
    };
    run_token_saver(state, &mut body, &saver_settings, saver_bypass.as_deref(), "chat");
    let requested = body.get("model").and_then(|m| m.as_str()).unwrap_or("auto").to_string();
    let streaming = body.get("stream").and_then(|s| s.as_bool()).unwrap_or(false);
    let candidates = select_providers(&providers, &requested);
    if candidates.is_empty() {
        let any_enabled = providers.iter().any(|p| p.enabled);
        let msg = if any_enabled {
            format!("Model '{}' tidak ditemukan. Pakai model 'auto' atau nama model provider yang aktif.", requested)
        } else {
            "Belum ada provider aktif. Tambahkan provider di dashboard NFPRouter.".to_string()
        };
        state.log("warn", &format!("chat ditolak: {}", msg));
        let _ = req.respond(err_json(404, "model_not_found", &msg));
        return;
    }

    let agent = upstream_agent();
    let total = candidates.len();
    let mut last_status = 502u16;
    let mut last_body = String::new();

    for (idx, prov) in candidates.iter().enumerate() {
        // Provider Anthropic-compatible (api_type="anthropic", v1.3.0):
        // request OpenAI dikonversi ke Anthropic Messages, respons
        // dikonversi balik. Streaming OpenAI disintesis dari respons
        // utuh (tidak incremental) — endpoint /v1/messages tetap
        // streaming penuh untuk provider jenis ini.
        if prov.api_type == "anthropic" {
            let payload = anthropic::openai_request_to_anthropic(&body, &prov.model, false);
            let url = join_url(&prov.base_url, "messages");
            let started = Instant::now();
            let mut call = agent.post(&url)
                .set("Content-Type", "application/json")
                .set("anthropic-version", anthropic::ANTHROPIC_VERSION)
                .set("Accept", "application/json");
            if !prov.api_key.trim().is_empty() {
                call = call.set("x-api-key", prov.api_key.trim());
            }
            match call.send_json(payload) {
                Ok(resp) => {
                    let status = resp.status();
                    let mut buf = Vec::new();
                    let _ = resp.into_reader().take(MAX_BODY).read_to_end(&mut buf);
                    match serde_json::from_slice::<Value>(&buf) {
                        Ok(parsed) if parsed.get("content").map(|c| c.is_array()).unwrap_or(false) => {
                            let converted = anthropic::anthropic_response_to_openai(&parsed, &prov.model);
                            state.log("info", &format!("chat -> {} ({}) {} dalam {}ms [anthropic]{}",
                                prov.name, prov.model, status, started.elapsed().as_millis(),
                                if streaming { " [stream-sintesis]" } else { "" }));
                            {
                                let mut st = state.stats.lock().unwrap();
                                st.successes += 1;
                                if idx > 0 { st.fallbacks += 1; }
                            }
                            if streaming {
                                let choice = &converted["choices"][0];
                                let message = &choice["message"];
                                let mut delta = json!({"role": "assistant"});
                                if let Some(content) = message.get("content") {
                                    if !content.is_null() { delta["content"] = content.clone(); }
                                }
                                if let Some(calls) = message.get("tool_calls").and_then(|t| t.as_array()) {
                                    let indexed: Vec<Value> = calls.iter().enumerate().map(|(i, c)| {
                                        let mut c = c.clone();
                                        c["index"] = json!(i);
                                        c
                                    }).collect();
                                    delta["tool_calls"] = Value::Array(indexed);
                                }
                                let base = json!({
                                    "id": converted["id"], "object": "chat.completion.chunk",
                                    "created": converted["created"], "model": prov.model
                                });
                                let mut first = base.clone();
                                first["choices"] = json!([{"index": 0, "delta": delta, "finish_reason": Value::Null}]);
                                let mut last = base.clone();
                                last["choices"] = json!([{"index": 0, "delta": {}, "finish_reason": choice["finish_reason"]}]);
                                let mut sse = format!("data: {}\n\ndata: {}\n\n", first, last);
                                if body.get("stream_options")
                                    .and_then(|o| o.get("include_usage"))
                                    .and_then(|v| v.as_bool()).unwrap_or(false) {
                                    let mut usage_chunk = base.clone();
                                    usage_chunk["choices"] = json!([]);
                                    usage_chunk["usage"] = converted["usage"].clone();
                                    sse.push_str(&format!("data: {}\n\n", usage_chunk));
                                }
                                sse.push_str("data: [DONE]\n\n");
                                let mut headers = vec![
                                    Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..]).unwrap(),
                                    Header::from_bytes(&b"Cache-Control"[..], &b"no-cache"[..]).unwrap(),
                                    Header::from_bytes(&b"X-NFPRouter-Provider"[..], prov.name.as_bytes()).unwrap(),
                                ];
                                headers.extend(cors_headers());
                                let response = Response::new(StatusCode(status), headers,
                                                             std::io::Cursor::new(sse.into_bytes()), None, None);
                                let _ = req.respond(response);
                            } else {
                                let mut response = json_response(status, &converted)
                                    .with_header(Header::from_bytes(&b"X-NFPRouter-Provider"[..], prov.name.as_bytes()).unwrap());
                                for header in cors_headers() {
                                    response = response.with_header(header);
                                }
                                let _ = req.respond(response);
                            }
                            return;
                        }
                        _ => {
                            last_status = 502;
                            last_body = format!("Provider {} mengembalikan respons Anthropic tidak valid.", prov.name);
                            state.log("warn", &format!("chat -> {} ({}) respons anthropic tidak valid (percobaan {}/{})",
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
                    last_body = text;
                    state.log("warn", &format!("chat -> {} ({}) gagal HTTP {} (percobaan {}/{})",
                        prov.name, prov.model, status, idx + 1, total));
                    if should_fallback(status) && idx + 1 < total { continue; }
                    break;
                }
                Err(e) => {
                    last_status = 502;
                    last_body = format!("Koneksi ke provider {} gagal: {}", prov.name, e);
                    state.log("warn", &format!("chat -> {} ({}) error jaringan (percobaan {}/{}): {}",
                        prov.name, prov.model, idx + 1, total, e));
                    if idx + 1 < total { continue; }
                    break;
                }
            }
        }
        let url = join_url(&prov.base_url, "chat/completions");
        let payload = rewrite_model(&body, &prov.model);
        let started = Instant::now();
        let mut call = agent.post(&url)
            .set("Content-Type", "application/json")
            .set("Accept", if streaming { "text/event-stream" } else { "application/json" });
        if !prov.api_key.trim().is_empty() {
            call = call.set("Authorization", &format!("Bearer {}", prov.api_key.trim()));
        }
        let result = call.send_json(payload);
        match result {
            Ok(resp) => {
                let status = resp.status();
                let ctype = resp.header("Content-Type").unwrap_or("application/json").to_string();
                state.log("info", &format!("chat -> {} ({}) {} dalam {}ms{}",
                    prov.name, prov.model, status, started.elapsed().as_millis(),
                    if streaming { " [stream]" } else { "" }));
                {
                    let mut st = state.stats.lock().unwrap();
                    st.successes += 1;
                    if idx > 0 { st.fallbacks += 1; }
                }
                if streaming {
                    let reader = resp.into_reader();
                    let mut headers = vec![
                        Header::from_bytes(&b"Content-Type"[..], ctype.as_bytes()).unwrap(),
                        Header::from_bytes(&b"Cache-Control"[..], &b"no-cache"[..]).unwrap(),
                        Header::from_bytes(&b"X-NFPRouter-Provider"[..], prov.name.as_bytes()).unwrap(),
                    ];
                    headers.extend(cors_headers());
                    let response = Response::new(StatusCode(status), headers, reader, None, None);
                    let _ = req.respond(response);
                } else {
                    let mut buf = Vec::new();
                    let _ = resp.into_reader().take(MAX_BODY).read_to_end(&mut buf);
                    let mut response = Response::from_data(buf)
                        .with_status_code(StatusCode(status))
                        .with_header(Header::from_bytes(&b"Content-Type"[..], ctype.as_bytes()).unwrap())
                        .with_header(Header::from_bytes(&b"X-NFPRouter-Provider"[..], prov.name.as_bytes()).unwrap());
                    for header in cors_headers() {
                        response = response.with_header(header);
                    }
                    let _ = req.respond(response);
                }
                return;
            }
            Err(ureq::Error::Status(status, resp)) => {
                let mut text = String::new();
                let _ = resp.into_reader().take(64 * 1024).read_to_string(&mut text);
                last_status = status;
                last_body = text;
                state.log("warn", &format!("chat -> {} ({}) gagal HTTP {} (percobaan {}/{})",
                    prov.name, prov.model, status, idx + 1, total));
                if should_fallback(status) && idx + 1 < total {
                    continue;
                }
                break;
            }
            Err(e) => {
                last_status = 502;
                last_body = format!("Koneksi ke provider {} gagal: {}", prov.name, e);
                state.log("warn", &format!("chat -> {} ({}) error jaringan (percobaan {}/{}): {}",
                    prov.name, prov.model, idx + 1, total, e));
                if idx + 1 < total { continue; }
                break;
            }
        }
    }

    {
        let mut st = state.stats.lock().unwrap();
        st.errors += 1;
        st.last_error = format!("HTTP {} {}", last_status, last_body.chars().take(200).collect::<String>());
    }
    // Pass upstream error body through when it looks like JSON.
    if let Ok(v) = serde_json::from_str::<Value>(&last_body) {
        let _ = req.respond(json_response(last_status, &v));
    } else {
        let _ = req.respond(err_json(last_status, "upstream_error",
            &format!("Semua provider gagal. Terakhir: {}", last_body.chars().take(300).collect::<String>())));
    }
}


/// POST /v1/responses (OpenAI Responses API, dipakai Codex CLI).
fn handle_responses(state: &Arc<State>, mut req: Request) {
    let auth = header_value(&req, "Authorization");
    let x_api_key = header_value(&req, "x-api-key");
    let saver_bypass = header_value(&req, "X-NFPRouter-Token-Saver")
        .or_else(|| header_value(&req, "X-9Router-Token-Saver"));
    let (local_key, providers, saver_settings) = {
        let cfg = state.config.lock().unwrap();
        (cfg.local_key.clone(), cfg.providers.clone(), cfg.token_saver.clone())
    };
    if !check_local_auth(auth.as_deref(), x_api_key.as_deref(), &local_key) {
        let _ = req.respond(err_json(401, "unauthorized", "Local API key salah atau tidak ada. Lihat dashboard NFPRouter."));
        return;
    }
    { state.stats.lock().unwrap().requests += 1; }
    let raw = read_body(&mut req);
    let body: Value = match serde_json::from_slice(&raw) {
        Ok(v) => v,
        Err(_) => {
            let _ = req.respond(err_json(400, "invalid_json", "Body harus JSON Responses API."));
            return;
        }
    };
    let requested = body.get("model").and_then(|m| m.as_str()).unwrap_or("auto").to_string();
    let streaming = body.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    let mut chat = responses::responses_to_chat(&body);
    run_token_saver(state, &mut chat, &saver_settings, saver_bypass.as_deref(), "responses");
    let candidates = select_providers(&providers, &requested);
    if candidates.is_empty() {
        let _ = req.respond(err_json(404, "model_not_found",
            "Belum ada provider aktif. Tambahkan provider di dashboard NFPRouter."));
        return;
    }
    let agent = upstream_agent();
    let total = candidates.len();
    let mut last_status = 502u16;
    let mut last_body = String::new();
    for (idx, prov) in candidates.iter().enumerate() {
        let started = Instant::now();
        let result: Result<Value, (u16, String)> = if prov.api_type == "anthropic" {
            let payload = anthropic::openai_request_to_anthropic(&chat, &prov.model, false);
            let mut call = agent.post(&join_url(&prov.base_url, "messages"))
                .set("Content-Type", "application/json")
                .set("anthropic-version", anthropic::ANTHROPIC_VERSION)
                .set("Accept", "application/json");
            if !prov.api_key.trim().is_empty() {
                call = call.set("x-api-key", prov.api_key.trim());
            }
            match call.send_json(payload) {
                Ok(resp) => {
                    let mut buf = Vec::new();
                    let _ = resp.into_reader().take(MAX_BODY).read_to_end(&mut buf);
                    serde_json::from_slice::<Value>(&buf)
                        .map(|v| anthropic::anthropic_response_to_openai(&v, &prov.model))
                        .map_err(|_| (502, "Respons provider tidak valid.".to_string()))
                }
                Err(ureq::Error::Status(status, resp)) => {
                    Err((status, resp.into_string().unwrap_or_default()))
                }
                Err(e) => Err((502, format!("Koneksi ke provider {} gagal: {}", prov.name, e))),
            }
        } else {
            let payload = rewrite_model(&chat, &prov.model);
            let mut call = agent.post(&join_url(&prov.base_url, "chat/completions"))
                .set("Content-Type", "application/json")
                .set("Accept", "application/json");
            if !prov.api_key.trim().is_empty() {
                call = call.set("Authorization", &format!("Bearer {}", prov.api_key.trim()));
            }
            match call.send_json(payload) {
                Ok(resp) => {
                    let mut buf = Vec::new();
                    let _ = resp.into_reader().take(MAX_BODY).read_to_end(&mut buf);
                    serde_json::from_slice::<Value>(&buf)
                        .map_err(|_| (502, "Respons provider tidak valid.".to_string()))
                }
                Err(ureq::Error::Status(status, resp)) => {
                    Err((status, resp.into_string().unwrap_or_default()))
                }
                Err(e) => Err((502, format!("Koneksi ke provider {} gagal: {}", prov.name, e))),
            }
        };
        match result {
            Ok(chat_resp) => {
                state.log("info", &format!("responses -> {} ({}) 200 dalam {}ms{}",
                    prov.name, prov.model, started.elapsed().as_millis(),
                    if streaming { " [stream]" } else { "" }));
                {
                    let mut st = state.stats.lock().unwrap();
                    st.successes += 1;
                    if idx > 0 { st.fallbacks += 1; }
                }
                let response_id = format!("resp_{}", gen_id());
                let response = responses::chat_to_responses(&chat_resp, &requested, &response_id);
                if streaming {
                    let sse = responses::responses_sse(&response);
                    let mut headers = vec![
                        Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..]).unwrap(),
                        Header::from_bytes(&b"Cache-Control"[..], &b"no-cache"[..]).unwrap(),
                    ];
                    headers.extend(cors_headers());
                    let resp = Response::new(StatusCode(200), headers,
                        std::io::Cursor::new(sse.into_bytes()), None, None);
                    let _ = req.respond(resp);
                } else {
                    let _ = req.respond(json_response(200, &response));
                }
                return;
            }
            Err((status, text)) => {
                last_status = status;
                last_body = text;
                state.log("warn", &format!("responses -> {} ({}) gagal HTTP {} (percobaan {}/{})",
                    prov.name, prov.model, status, idx + 1, total));
                if should_fallback(status) && idx + 1 < total { continue; }
                break;
            }
        }
    }
    {
        let mut st = state.stats.lock().unwrap();
        st.errors += 1;
        st.last_error = format!("HTTP {} {}", last_status, last_body.chars().take(200).collect::<String>());
    }
    let _ = req.respond(err_json(last_status, "upstream_error",
        &format!("Semua provider gagal. Terakhir: {}", last_body.chars().take(300).collect::<String>())));
}

fn provider_public(p: &Provider) -> Value {
    json!({
        "id": p.id, "name": p.name, "base_url": p.base_url,
        "api_key_masked": mask_key(&p.api_key), "has_key": !p.api_key.is_empty(),
        "model": p.model, "enabled": p.enabled, "api_type": p.api_type
    })
}

fn handle_mgmt(state: &Arc<State>, mut req: Request, path: &str) {
    let token = header_value(&req, "X-Lite-Token").unwrap_or_default();
    if !secret_eq(token.trim(), &state.mgmt_token) {
        let _ = req.respond(err_json(401, "unauthorized", "Token dashboard tidak valid. Buka dashboard dari aplikasi NFPRouter."));
        return;
    }
    let method = req.method().clone();
    match (method, path) {
        (Method::Get, "/api/status") => {
            let (local_key, providers, saver, saver_stats) = {
                let cfg = state.config.lock().unwrap();
                (cfg.local_key.clone(), cfg.providers.clone(),
                 cfg.token_saver.clone(), cfg.token_saver_stats.clone())
            };
            let stats = state.stats.lock().unwrap().clone();
            let _ = req.respond(json_response(200, &json!({
                "ok": true, "name": APP_NAME, "author": AUTHOR, "version": VERSION, "autostart": autostart_enabled(), "endpoint": "http://127.0.0.1:20128/v1",
                "anthropic_endpoint": "http://127.0.0.1:20128",
                "pid": std::process::id(),
                "started_at": stats.started_at,
                "uptime_s": uptime_s(stats.started_at),
                "local_key": local_key,
                "providers": providers.iter().map(provider_public).collect::<Vec<_>>(),
                "stats": stats,
                "token_saver": saver,
                "token_saver_stats": saver_stats.to_json()
            })));
        }
        (Method::Get, "/api/logs") => {
            let logs: Vec<String> = state.logs.lock().unwrap().iter().cloned().collect();
            let _ = req.respond(json_response(200, &json!({"logs": logs})));
        }
        (Method::Post, "/api/token-saver") => {
            let raw = read_body(&mut req);
            let v: Value = serde_json::from_slice(&raw).unwrap_or(json!({}));
            let has_fields = v.get("settings").is_some()
                || ["rtk_enabled", "headroom_enabled", "caveman_enabled", "ponytail_enabled",
                    "rtk_level", "headroom_mode", "caveman_level", "ponytail_level"]
                    .iter().any(|k| v.get(*k).is_some());
            let mut cfg = state.config.lock().unwrap();
            if !has_fields {
                // {preset: "mati"|"aman"|"agresif"}
                let preset = v.get("preset").and_then(|x| x.as_str()).unwrap_or("");
                if !cfg.token_saver.apply_preset(preset) {
                    drop(cfg);
                    let _ = req.respond(err_json(400, "invalid",
                        "Preset Token Saver harus mati, aman, atau agresif."));
                    return;
                }
            } else {
                let source = v.get("settings").cloned().unwrap_or_else(|| v.clone());
                match serde_json::from_value::<TokenSaverSettings>(source) {
                    Ok(mut settings) => {
                        if v.get("preset").is_none()
                            && v.get("settings").and_then(|x| x.get("preset")).is_none() {
                            settings.preset = "kustom".into();
                        }
                        cfg.token_saver = settings.normalized();
                    }
                    Err(_) => {
                        drop(cfg);
                        let _ = req.respond(err_json(400, "invalid",
                            "Setting Token Saver tidak valid."));
                        return;
                    }
                }
            }
            let saver = cfg.token_saver.clone();
            let saver_stats = cfg.token_saver_stats.clone();
            drop(cfg);
            state.save_config();
            let aktif: Vec<&str> = [
                (saver.rtk_enabled, "RTK"),
                (saver.headroom_enabled, "Headroom native"),
                (saver.caveman_enabled, "Caveman"),
                (saver.ponytail_enabled, "Ponytail"),
            ].iter().filter(|(on, _)| *on).map(|(_, n)| *n).collect();
            state.log("info", &format!("token saver preset: {} ({})",
                saver.preset,
                if aktif.is_empty() { "semua mati".to_string() } else { aktif.join(" + ") }));
            let _ = req.respond(json_response(200, &json!({
                "ok": true, "token_saver": saver,
                "token_saver_stats": saver_stats.to_json()
            })));
        }
        (Method::Post, "/api/token-saver/preview") => {
            // Preview tidak menyimpan/melog teks; hasil hanya ke dashboard.
            let raw = read_body(&mut req);
            let v: Value = serde_json::from_slice(&raw).unwrap_or(json!({}));
            let text = v.get("text").and_then(|x| x.as_str()).unwrap_or("");
            if text.chars().count() > 200_000 {
                let _ = req.respond(err_json(413, "too_large",
                    "Preview maksimal 200.000 karakter."));
                return;
            }
            let settings = {
                let cfg = state.config.lock().unwrap();
                cfg.token_saver.clone()
            };
            let result = token_saver::preview(text, &settings);
            state.log("info", &format!("preview token saver: {} {} -> {} char",
                result["kind"].as_str().unwrap_or("-"),
                result["chars_before"], result["chars_after"]));
            let _ = req.respond(json_response(200, &result));
        }
        (Method::Post, "/api/key/regen") => {
            let new_key = gen_local_key();
            {
                let mut cfg = state.config.lock().unwrap();
                cfg.local_key = new_key.clone();
            }
            state.save_config();
            state.log("info", "local API key dibuat ulang dari dashboard");
            let _ = req.respond(json_response(200, &json!({"ok": true, "local_key": new_key})));
        }
        (Method::Post, "/api/providers") => {
            // Satu jalur simpan untuk tambah manual (dashboard) dan inject
            // dari Pencari AI Gratis (InjectActivity). Inject ditandai
            // source="pencari-ai-gratis" dan melewati validasi ketat +
            // guard duplikat; manual mempertahankan perilaku lama.
            let raw = read_body(&mut req);
            let v: Value = serde_json::from_slice(&raw).unwrap_or(json!({}));
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let mut name = v.get("name").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            let mut base_url = v.get("base_url").and_then(|x| x.as_str()).unwrap_or("").trim().trim_end_matches('/').to_string();
            let mut model = v.get("model").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            let api_key = v.get("api_key").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true);
            let source = v.get("source").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            let is_inject = source == inject::INJECT_SOURCE;
            let overwrite = v.get("overwrite").and_then(|x| x.as_bool()).unwrap_or(false);
            let clear_key = v.get("clear_key").and_then(|x| x.as_bool()).unwrap_or(false);
            let needs_key = v.get("needs_key").and_then(|x| x.as_bool()).unwrap_or(!api_key.is_empty());
            let api_type_raw = v.get("api_type").and_then(|x| x.as_str()).map(|x| x.trim().to_ascii_lowercase());
            if let Some(t) = &api_type_raw {
                if !inject::valid_api_type(t) {
                    let _ = req.respond(err_json(400, "invalid", "Jenis API harus openai atau anthropic."));
                    return;
                }
            }
            let mut api_type = api_type_raw.clone().unwrap_or_else(|| "openai".into());
            if is_inject {
                match inject::validate_inject(&name, &base_url, &model,
                                             &api_type, needs_key) {
                    Ok(payload) => {
                        name = payload.name;
                        base_url = payload.base_url;
                        model = payload.model;
                        api_type = payload.api_type;
                    }
                    Err(message) => {
                        let _ = req.respond(err_json(400, "invalid", &message));
                        return;
                    }
                }
            } else {
                if name.is_empty() || base_url.is_empty() || model.is_empty() {
                    let _ = req.respond(err_json(400, "invalid", "Nama, Base URL, dan Model wajib diisi."));
                    return;
                }
                if !(base_url.starts_with("https://") || base_url.starts_with("http://")) {
                    let _ = req.respond(err_json(400, "invalid", "Base URL harus diawali https:// (atau http:// untuk lokal)."));
                    return;
                }
            }
            let mut cfg = state.config.lock().unwrap();
            // Guard duplikat inject: tanpa id tujuan / overwrite eksplisit,
            // jangan diam-diam menggandakan. Activity menampilkan pilihan
            // Timpa/Batal lalu mengirim ulang dengan id provider lama.
            if is_inject && id.is_empty() && !overwrite {
                if let Some(existing) = inject::find_duplicate(&cfg.providers, &name, &base_url, &model) {
                    let existing_id = existing.id.clone();
                    let existing_name = existing.name.clone();
                    drop(cfg);
                    let _ = req.respond(json_response(409, &json!({
                        "error": {"code": "duplicate",
                                  "message": format!("Provider serupa sudah ada: {}. Timpa provider itu atau batalkan.", existing_name),
                                  "type": "nfprouter_error"},
                        "existing_id": existing_id,
                        "existing_name": existing_name
                    })));
                    return;
                }
            }
            let saved: Provider;
            if id.is_empty() {
                saved = Provider { id: gen_id(), name: name.clone(), base_url,
                                   api_key, model, enabled, api_type };
                cfg.providers.push(saved.clone());
                if is_inject {
                    state.log("info", &format!("provider ditambah via inject Pencari AI: {} ({})", name, saved.api_type));
                } else {
                    state.log("info", &format!("provider ditambah: {}", name));
                }
            } else if let Some(p) = cfg.providers.iter_mut().find(|p| p.id == id) {
                p.name = name.clone(); p.base_url = base_url; p.model = model; p.enabled = enabled;
                if api_type_raw.is_some() { p.api_type = api_type; }
                if clear_key {
                    p.api_key = String::new();
                } else if !api_key.is_empty() {
                    p.api_key = api_key;
                }
                saved = p.clone();
                if is_inject {
                    state.log("info", &format!("provider ditimpa via inject Pencari AI: {} ({})", name, saved.api_type));
                } else {
                    state.log("info", &format!("provider diubah: {}", name));
                }
            } else {
                drop(cfg);
                let _ = req.respond(err_json(404, "not_found", "Provider tidak ditemukan."));
                return;
            }
            drop(cfg);
            state.save_config();
            let _ = req.respond(json_response(200, &json!({"ok": true, "provider": provider_public(&saved)})));
        }
        (Method::Get, "/api/about") => {
            let _ = req.respond(json_response(200, &json!({
                "name": APP_NAME, "version": VERSION, "author": AUTHOR,
                "description": "Router AI lokal untuk Windows: satu endpoint 127.0.0.1:20128 untuk Claude Code, OpenCode, Hermes, Antigravity, dan agent lain, dengan Token Saver dan Inject ke Agent.",
                "endpoint": "http://127.0.0.1:20128/v1",
                "anthropic_endpoint": "http://127.0.0.1:20128"
            })));
        }
        (Method::Get, "/api/agents") => {
            let _ = req.respond(json_response(200, &json!({
                "ok": true, "agents": agents::status_list(&state.home_dir, &state.backup_dir)
            })));
        }
        _ if path.starts_with("/api/agents/") => {
            handle_agent_action(state, req, path);
        }
        (Method::Get, "/api/autostart") => {
            let _ = req.respond(json_response(200, &json!({
                "ok": true, "enabled": autostart_enabled(), "supported": cfg!(windows)
            })));
        }
        (Method::Post, "/api/autostart") => {
            let raw = read_body(&mut req);
            let v: Value = serde_json::from_slice(&raw).unwrap_or(json!({}));
            let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false);
            match set_autostart(enabled) {
                Ok(()) => {
                    state.log("info", if enabled { "autostart Windows diaktifkan" } else { "autostart Windows dimatikan" });
                    let _ = req.respond(json_response(200, &json!({"ok": true, "enabled": autostart_enabled()})));
                }
                Err(e) => { let _ = req.respond(err_json(500, "autostart_failed", &e)); }
            }
        }
        (Method::Get, "/api/inject/pending") => {
            let pending = state.pending_inject.lock().unwrap().clone();
            let result = state.inject_result.lock().unwrap().clone();
            let _ = req.respond(json_response(200, &json!({
                "ok": true, "pending": pending, "result": result
            })));
        }
        (Method::Post, "/api/inject/confirm") => {
            handle_inject_confirm(state, req);
        }
        (Method::Post, "/api/inject/reject") => {
            let pending = state.pending_inject.lock().unwrap().take();
            if let Some(p) = &pending {
                *state.inject_result.lock().unwrap() = Some(json!({
                    "id": p.get("id"), "status": "rejected"
                }));
                state.log("info", "inject provider ditolak pengguna");
            }
            let _ = req.respond(json_response(200, &json!({"ok": true})));
        }
        _ if path.starts_with("/api/providers/") => {
            handle_provider_action(state, req, path);
        }
        _ => {
            let _ = req.respond(err_json(404, "not_found", "Endpoint tidak dikenal."));
        }
    }
}

fn handle_provider_action(state: &Arc<State>, mut req: Request, path: &str) {
    // /api/providers/{id} DELETE | /api/providers/{id}/move POST | /api/providers/{id}/test POST
    let rest = path.trim_start_matches("/api/providers/");
    let mut parts = rest.split('/');
    let id = parts.next().unwrap_or("").to_string();
    let action = parts.next().unwrap_or("").to_string();
    let method = req.method().clone();

    if method == Method::Delete && action.is_empty() {
        let mut cfg = state.config.lock().unwrap();
        let before = cfg.providers.len();
        cfg.providers.retain(|p| p.id != id);
        let removed = cfg.providers.len() != before;
        drop(cfg);
        if removed {
            state.save_config();
            state.log("info", "provider dihapus dari dashboard");
            let _ = req.respond(json_response(200, &json!({"ok": true})));
        } else {
            let _ = req.respond(err_json(404, "not_found", "Provider tidak ditemukan."));
        }
        return;
    }
    if method == Method::Post && action == "move" {
        let raw = read_body(&mut req);
        let v: Value = serde_json::from_slice(&raw).unwrap_or(json!({}));
        let dir = v.get("dir").and_then(|x| x.as_i64()).unwrap_or(0);
        let mut cfg = state.config.lock().unwrap();
        if let Some(pos) = cfg.providers.iter().position(|p| p.id == id) {
            let new_pos = pos as i64 + dir;
            if new_pos >= 0 && (new_pos as usize) < cfg.providers.len() {
                cfg.providers.swap(pos, new_pos as usize);
            }
        }
        drop(cfg);
        state.save_config();
        let _ = req.respond(json_response(200, &json!({"ok": true})));
        return;
    }
    if method == Method::Post && action == "toggle" {
        let mut cfg = state.config.lock().unwrap();
        let mut found = false;
        if let Some(p) = cfg.providers.iter_mut().find(|p| p.id == id) {
            p.enabled = !p.enabled;
            found = true;
        }
        drop(cfg);
        if found {
            state.save_config();
            let _ = req.respond(json_response(200, &json!({"ok": true})));
        } else {
            let _ = req.respond(err_json(404, "not_found", "Provider tidak ditemukan."));
        }
        return;
    }
    if method == Method::Post && action == "test" {
        let prov = {
            let cfg = state.config.lock().unwrap();
            cfg.providers.iter().find(|p| p.id == id).cloned()
        };
        let prov = match prov {
            Some(p) => p,
            None => {
                let _ = req.respond(err_json(404, "not_found", "Provider tidak ditemukan."));
                return;
            }
        };
        let agent = upstream_agent();
        let started = Instant::now();
        let is_anthropic = prov.api_type == "anthropic";
        // 1) GET /models (header auth mengikuti api_type provider)
        let mut call = agent.get(&join_url(&prov.base_url, "models"));
        if is_anthropic {
            call = call.set("anthropic-version", anthropic::ANTHROPIC_VERSION);
            if !prov.api_key.trim().is_empty() {
                call = call.set("x-api-key", prov.api_key.trim());
            }
        } else if !prov.api_key.trim().is_empty() {
            call = call.set("Authorization", &format!("Bearer {}", prov.api_key.trim()));
        }
        let (ok, detail) = match call.call() {
            Ok(resp) => (true, format!("GET /models HTTP {}", resp.status())),
            Err(ureq::Error::Status(404, _)) | Err(ureq::Error::Status(405, _)) => {
                // Provider tanpa /models: uji chat kecil sesuai api_type.
                let (test_path, test_payload) = if is_anthropic {
                    ("messages", json!({"model": prov.model, "max_tokens": 1,
                        "messages": [{"role": "user", "content": "ping"}]}))
                } else {
                    ("chat/completions", json!({"model": prov.model, "max_tokens": 1,
                        "messages": [{"role": "user", "content": "ping"}]}))
                };
                let mut c = agent.post(&join_url(&prov.base_url, test_path))
                    .set("Content-Type", "application/json");
                if is_anthropic {
                    c = c.set("anthropic-version", anthropic::ANTHROPIC_VERSION);
                    if !prov.api_key.trim().is_empty() {
                        c = c.set("x-api-key", prov.api_key.trim());
                    }
                } else if !prov.api_key.trim().is_empty() {
                    c = c.set("Authorization", &format!("Bearer {}", prov.api_key.trim()));
                }
                match c.send_json(test_payload) {
                    Ok(resp) => (true, format!("chat uji HTTP {}", resp.status())),
                    Err(ureq::Error::Status(s, r)) => {
                        let t = r.into_string().unwrap_or_default();
                        (false, format!("chat uji HTTP {}: {}", s, t.chars().take(160).collect::<String>()))
                    }
                    Err(e) => (false, format!("error jaringan: {}", e)),
                }
            }
            Err(ureq::Error::Status(s, r)) => {
                let t = r.into_string().unwrap_or_default();
                (false, format!("GET /models HTTP {}: {}", s, t.chars().take(160).collect::<String>()))
            }
            Err(e) => (false, format!("error jaringan: {}", e)),
        };
        let ms = started.elapsed().as_millis();
        state.log(if ok { "info" } else { "warn" },
            &format!("tes provider {}: {} ({}ms)", prov.name, detail, ms));
        let _ = req.respond(json_response(200, &json!({"ok": ok, "detail": detail, "latency_ms": ms})));
        return;
    }
    let _ = req.respond(err_json(404, "not_found", "Aksi provider tidak dikenal."));
}


fn handle_agent_action(state: &Arc<State>, mut req: Request, path: &str) {
    // /api/agents/{id}/preview|connect|disconnect
    let rest = path.trim_start_matches("/api/agents/");
    let mut parts = rest.split('/');
    let id = parts.next().unwrap_or("").to_string();
    let action = parts.next().unwrap_or("").to_string();
    let method = req.method().clone();
    let local_key = state.config.lock().unwrap().local_key.clone();
    match (method, action.as_str()) {
        (Method::Post, "preview") => {
            let _ = read_body(&mut req);
            match agents::preview(&id, &state.home_dir, &local_key) {
                Ok(v) => { let _ = req.respond(json_response(200, &v)); }
                Err(e) => { let _ = req.respond(err_json(400, "preview_failed", &e)); }
            }
        }
        (Method::Post, "connect") | (Method::Post, "disconnect") => {
            let raw = read_body(&mut req);
            let v: Value = serde_json::from_slice(&raw).unwrap_or(json!({}));
            if v.get("confirm").and_then(|x| x.as_bool()) != Some(true) {
                let _ = req.respond(err_json(400, "confirm_required",
                    "Perubahan konfigurasi agent wajib dikonfirmasi pengguna sesudah pratinjau."));
                return;
            }
            let result = if action == "connect" {
                agents::connect(&id, &state.home_dir, &state.backup_dir, &local_key)
            } else {
                agents::disconnect(&id, &state.home_dir, &state.backup_dir)
            };
            match result {
                Ok(v) => {
                    state.log("info", &format!("agent {}: {}",
                        id, if action == "connect" { "dihubungkan ke NFPRouter" } else { "diputuskan, konfigurasi asal dipulihkan" }));
                    let _ = req.respond(json_response(200, &v));
                }
                Err(e) => {
                    state.log("warn", &format!("agent {} {} gagal: {}", id, action, e));
                    let _ = req.respond(err_json(400, "agent_failed", &e));
                }
            }
        }
        _ => { let _ = req.respond(err_json(404, "not_found", "Aksi agent tidak dikenal.")); }
    }
}

/// Penerima inject provider lokal (untuk Pencari AI Gratis.exe nanti):
/// terproteksi token file inject-token.txt, TIDAK auto-simpan —
/// pengguna mengonfirmasi di dashboard NFPRouter.
fn handle_inject_request(state: &Arc<State>, mut req: Request) {
    let token = header_value(&req, "X-Inject-Token").unwrap_or_default();
    if !secret_eq(token.trim(), &state.inject_token) {
        state.log("warn", "inject provider ditolak: token tidak valid");
        let _ = req.respond(err_json(401, "unauthorized", "Token inject tidak valid."));
        return;
    }
    let raw = read_body(&mut req);
    let v: Value = serde_json::from_slice(&raw).unwrap_or(json!({}));
    let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let base_url = v.get("base_url").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let model = v.get("model").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let api_type = v.get("api_type").and_then(|x| x.as_str()).unwrap_or("openai").to_ascii_lowercase();
    let needs_key = v.get("needs_key").and_then(|x| x.as_bool()).unwrap_or(false);
    match inject::validate_inject(&name, &base_url, &model, &api_type, needs_key) {
        Ok(payload) => {
            let id = gen_id();
            let pending = json!({
                "id": id, "name": payload.name, "base_url": payload.base_url,
                "model": payload.model, "api_type": payload.api_type,
                "needs_key": payload.needs_key, "source": inject::INJECT_SOURCE,
                "requested_at": now_secs()
            });
            *state.pending_inject.lock().unwrap() = Some(pending);
            state.log("info", &format!("inject provider menunggu konfirmasi: {} ({})", payload.name, payload.api_type));
            let _ = req.respond(json_response(202, &json!({
                "ok": true, "id": id, "status": "pending_confirmation",
                "message": "Menunggu konfirmasi pengguna di dashboard NFPRouter."
            })));
        }
        Err(message) => {
            let _ = req.respond(err_json(400, "invalid", &message));
        }
    }
}

fn handle_inject_confirm(state: &Arc<State>, mut req: Request) {
    let raw = read_body(&mut req);
    let v: Value = serde_json::from_slice(&raw).unwrap_or(json!({}));
    let api_key = v.get("api_key").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let overwrite = v.get("overwrite").and_then(|x| x.as_bool()).unwrap_or(false);
    let pending = state.pending_inject.lock().unwrap().clone();
    let Some(p) = pending else {
        let _ = req.respond(err_json(404, "not_found", "Tidak ada inject provider yang menunggu."));
        return;
    };
    let name = p["name"].as_str().unwrap_or("").to_string();
    let base_url = p["base_url"].as_str().unwrap_or("").to_string();
    let model = p["model"].as_str().unwrap_or("").to_string();
    let api_type = p["api_type"].as_str().unwrap_or("openai").to_string();
    let needs_key = p["needs_key"].as_bool().unwrap_or(false);
    if needs_key && api_key.is_empty() {
        let _ = req.respond(err_json(400, "key_required",
            "Provider ini butuh API key. Isi API key di dialog konfirmasi NFPRouter."));
        return;
    }
    let mut cfg = state.config.lock().unwrap();
    if !overwrite {
        if let Some(existing) = inject::find_duplicate(&cfg.providers, &name, &base_url, &model) {
            let existing_id = existing.id.clone();
            let existing_name = existing.name.clone();
            drop(cfg);
            let _ = req.respond(json_response(409, &json!({
                "error": {"code": "duplicate",
                          "message": format!("Provider serupa sudah ada: {}. Timpa provider itu atau batalkan.", existing_name),
                          "type": "nfprouter_error"},
                "existing_id": existing_id, "existing_name": existing_name
            })));
            return;
        }
        let saved = Provider { id: gen_id(), name: name.clone(), base_url,
                               api_key, model, enabled: true, api_type };
        cfg.providers.push(saved.clone());
        drop(cfg);
        state.save_config();
        *state.pending_inject.lock().unwrap() = None;
        *state.inject_result.lock().unwrap() = Some(json!({"id": p.get("id"), "status": "accepted"}));
        state.log("info", &format!("provider ditambah via inject terkonfirmasi: {}", name));
        let _ = req.respond(json_response(200, &json!({"ok": true, "provider": provider_public(&saved)})));
    } else {
        let existing_id = inject::find_duplicate(&cfg.providers, &name, &base_url, &model)
            .map(|e| e.id.clone());
        let saved = if let Some(eid) = existing_id {
            let prov = cfg.providers.iter_mut().find(|x| x.id == eid).unwrap();
            prov.name = name.clone(); prov.base_url = base_url; prov.model = model;
            prov.api_type = api_type; prov.enabled = true;
            if !api_key.is_empty() { prov.api_key = api_key; }
            prov.clone()
        } else {
            let prov = Provider { id: gen_id(), name: name.clone(), base_url,
                                  api_key, model, enabled: true, api_type };
            cfg.providers.push(prov.clone());
            prov
        };
        drop(cfg);
        state.save_config();
        *state.pending_inject.lock().unwrap() = None;
        *state.inject_result.lock().unwrap() = Some(json!({"id": p.get("id"), "status": "accepted"}));
        state.log("info", &format!("provider ditimpa via inject terkonfirmasi: {}", name));
        let _ = req.respond(json_response(200, &json!({"ok": true, "provider": provider_public(&saved)})));
    }
}

// ---------- autostart Windows (HKCU Run) ----------
#[cfg(windows)]
fn autostart_enabled() -> bool {
    use windows_sys::Win32::System::Registry::*;
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let sub: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0".encode_utf16().collect();
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) != 0 {
            return false;
        }
        let name: Vec<u16> = "NFPRouter\0".encode_utf16().collect();
        let mut len: u32 = 0;
        let rc = RegQueryValueExW(hkey, name.as_ptr(), std::ptr::null_mut(),
                                  std::ptr::null_mut(), std::ptr::null_mut(), &mut len);
        RegCloseKey(hkey);
        rc == 0 && len > 0
    }
}
#[cfg(not(windows))]
fn autostart_enabled() -> bool { false }

#[cfg(windows)]
fn set_autostart(enabled: bool) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::*;
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let sub: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0".encode_utf16().collect();
        if RegCreateKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, std::ptr::null(),
                           0, KEY_SET_VALUE, std::ptr::null(), &mut hkey,
                           std::ptr::null_mut()) != 0 {
            return Err("Tidak bisa membuka registry autostart.".into());
        }
        let name: Vec<u16> = "NFPRouter\0".encode_utf16().collect();
        let rc = if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("Lokasi EXE tidak terbaca: {}", e))?;
            let cmd: Vec<u16> = format!("\"{}\" --minimized\0", exe.display()).encode_utf16().collect();
            RegSetValueExW(hkey, name.as_ptr(), 0, REG_SZ,
                           cmd.as_ptr() as *const u8, (cmd.len() * 2) as u32)
        } else {
            RegDeleteValueW(hkey, name.as_ptr())
        };
        RegCloseKey(hkey);
        if rc != 0 && enabled {
            return Err("Gagal menulis registry autostart.".into());
        }
        Ok(())
    }
}
#[cfg(not(windows))]
fn set_autostart(_enabled: bool) -> Result<(), String> {
    Err("Autostart hanya tersedia di Windows.".into())
}

fn canonical_path(raw_path: &str) -> String {
    let trimmed = raw_path.trim_end_matches('/');
    let path = if trimmed.is_empty() { "/" } else { trimmed };
    if path == "/responses" {
        return "/v1/responses".to_string();
    }
    if path == "/messages"
        || path.starts_with("/messages/")
        || path == "/models"
        || path.starts_with("/models/")
        || path == "/chat/completions"
    {
        return format!("/v1{}", path);
    }
    if let Some(rest) = path.strip_prefix("/v1/v1/") {
        return format!("/v1/{}", rest);
    }
    path.to_string()
}

fn handle(state: &Arc<State>, req: Request) {
    let url = req.url().to_string();
    let raw_path = url.split('?').next().unwrap_or("/").to_string();
    let path = canonical_path(&raw_path);
    let method = req.method().clone();
    if method == Method::Options {
        state.log("info", &format!("preflight OPTIONS {}", raw_path));
        let mut response = Response::empty(StatusCode(204));
        for header in cors_headers() {
            response = response.with_header(header);
        }
        let _ = req.respond(response);
        return;
    }
    match (method, path.as_str()) {
        (Method::Get, "/") | (Method::Get, "/dashboard") => {
            let resp = Response::from_string(DASHBOARD_HTML)
                .with_header(Header::from_bytes(&b"Content-Type"[..], &b"text/html; charset=utf-8"[..]).unwrap())
                .with_header(Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).unwrap());
            let _ = req.respond(resp);
        }
        (Method::Get, "/health") | (Method::Get, "/v1/health") => {
            // Health must answer even if another handler is busy or a lock is
            // contended; the Java watchdog uses it to detect a stuck server.
            let enabled = state.config.try_lock()
                .map(|cfg| cfg.providers.iter().filter(|p| p.enabled).count() as i64)
                .unwrap_or(-1);
            let started_at = state.stats.try_lock()
                .map(|s| s.started_at).unwrap_or(0);
            let _ = req.respond(json_response(200, &json!({
                "ok": true, "service": "nfprouter", "version": VERSION,
                "providers_enabled": enabled,
                "pid": std::process::id(),
                "started_at": started_at,
                "uptime_s": uptime_s(started_at)
            })));
        }
        (Method::Get, "/v1/models") => {
            let auth = header_value(&req, "Authorization");
            let x_api_key = header_value(&req, "x-api-key");
            let cfg = state.config.lock().unwrap();
            if !check_local_auth(auth.as_deref(), x_api_key.as_deref(), &cfg.local_key) {
                drop(cfg);
                let _ = req.respond(err_json(401, "unauthorized", "Local API key salah atau tidak ada."));
                return;
            }
            let mut data = vec![json!({
                "id": "auto", "object": "model", "type": "model",
                "display_name": "NFPRouter Auto", "owned_by": "nfprouter",
                "created_at": "2026-01-01T00:00:00Z"
            })];
            let mut seen = std::collections::HashSet::new();
            for p in cfg.providers.iter().filter(|p| p.enabled) {
                if seen.insert(p.model.clone()) {
                    data.push(json!({
                        "id": p.model, "object": "model", "type": "model",
                        "display_name": p.name, "owned_by": p.name,
                        "created_at": "2026-01-01T00:00:00Z"
                    }));
                }
            }
            drop(cfg);
            let _ = req.respond(json_response(200, &json!({
                "object": "list", "data": data,
                "has_more": false, "first_id": "auto", "last_id": "auto"
            })));
        }
        (Method::Get, _) if path.starts_with("/v1/models/") => {
            anthropic::handle_model_detail(state, req, &path)
        }
        (Method::Post, "/v1/chat/completions") => handle_chat(state, req),
        (Method::Post, "/v1/messages") => anthropic::handle_messages(state, req),
        (Method::Post, "/v1/responses") => handle_responses(state, req),
        (Method::Post, "/v1/messages/count_tokens") => {
            anthropic::handle_count_tokens(state, req)
        }
        (Method::Post, "/api/inject/request") => handle_inject_request(state, req),
        (Method::Get, "/api/inject/status") => {
            // Status untuk aplikasi pengirim inject; tetap terproteksi token.
            let token = header_value(&req, "X-Inject-Token").unwrap_or_default();
            if !secret_eq(token.trim(), &state.inject_token) {
                let _ = req.respond(err_json(401, "unauthorized", "Token inject tidak valid."));
                return;
            }
            let pending = state.pending_inject.lock().unwrap().clone();
            let result = state.inject_result.lock().unwrap().clone();
            let _ = req.respond(json_response(200, &json!({
                "ok": true, "pending": pending.as_ref().map(|p| p.get("id").cloned()),
                "result": result
            })));
        }
        _ if path.starts_with("/api/") => handle_mgmt(state, req, &path),
        _ => {
            state.log(
                "warn",
                &format!(
                    "endpoint tidak dikenal: {} {}",
                    req.method().as_str(),
                    raw_path
                ),
            );
            let _ = req.respond(err_json(404, "not_found", "Endpoint tidak dikenal. Dashboard di /, API di /v1."));
        }
    }
}

static RUNNING: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static LIFECYCLE: Mutex<()> = Mutex::new(());
static SERVER_THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

pub fn is_running() -> bool { RUNNING.load(Ordering::SeqCst) }

/// Start server in a background thread. Returns 0 ok, 1 already running, 2 bind failed.
/// Start/stop are serialized and stop joins the supervisor, so a watchdog
/// restart can never race an old dispatcher that still owns STOP/RUNNING.
pub fn start_server(config_path: String, mgmt_token: String) -> i32 {
    let _lifecycle = LIFECYCLE.lock().unwrap();
    if RUNNING.load(Ordering::SeqCst) {
        return 1;
    }
    if let Some(old) = SERVER_THREAD.lock().unwrap().take() {
        let _ = old.join();
    }
    STOP.store(false, Ordering::SeqCst);
    let server = match Server::http(BIND_ADDR) {
        Ok(s) => s,
        Err(_) => return 2,
    };
    RUNNING.store(true, Ordering::SeqCst);
    let state = State::new(config_path, mgmt_token);
    let supervisor = std::thread::spawn(move || {
        let server = Arc::new(server);
        // Several dispatchers share tiny_http's request queue. One slow or
        // stuck client must not stop /health and the dashboard from being
        // accepted; each request still runs on its own handler thread.
        let mut dispatchers = Vec::new();
        for _ in 0..4 {
            let server = server.clone();
            let state = state.clone();
            dispatchers.push(std::thread::spawn(move || {
                while !STOP.load(Ordering::SeqCst) {
                    match server.recv_timeout(Duration::from_millis(250)) {
                        Ok(Some(req)) => {
                            let st = state.clone();
                            std::thread::spawn(move || {
                                let _ = std::panic::catch_unwind(
                                    std::panic::AssertUnwindSafe(|| handle(&st, req)),
                                );
                            });
                        }
                        Ok(None) => continue,
                        Err(_) => break,
                    }
                }
            }));
        }
        for dispatcher in dispatchers {
            let _ = dispatcher.join();
        }
        RUNNING.store(false, Ordering::SeqCst);
    });
    *SERVER_THREAD.lock().unwrap() = Some(supervisor);
    0
}

pub fn stop_server() {
    let _lifecycle = LIFECYCLE.lock().unwrap();
    STOP.store(true, Ordering::SeqCst);
    // Nudge the accept loop so it notices STOP quickly.
    let _ = std::net::TcpStream::connect(BIND_ADDR);
    if let Some(supervisor) = SERVER_THREAD.lock().unwrap().take() {
        let _ = supervisor.join();
    }
    RUNNING.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prov(name: &str, model: &str, enabled: bool) -> Provider {
        Provider { id: name.into(), name: name.into(), base_url: "https://x.example/v1".into(),
                   api_key: "k".into(), model: model.into(), enabled, api_type: "openai".into() }
    }

    #[test]
    fn auth_check() {
        assert!(check_bearer(Some("Bearer sk-nfpr-abc"), "sk-nfpr-abc"));
        assert!(!check_bearer(Some("Bearer sk-lite-abd"), "sk-lite-abc"));
        assert!(!check_bearer(Some("sk-nfpr-abc"), "sk-nfpr-abc"));
        assert!(!check_bearer(None, "sk-nfpr-abc"));
        assert!(!check_bearer(Some("Bearer "), "sk-nfpr-abc"));
    }

    #[test]
    fn canonical_path_aliases() {
        assert_eq!(canonical_path("/messages"), "/v1/messages");
        assert_eq!(canonical_path("/messages/count_tokens/"), "/v1/messages/count_tokens");
        assert_eq!(canonical_path("/models/auto"), "/v1/models/auto");
        assert_eq!(canonical_path("/chat/completions"), "/v1/chat/completions");
        assert_eq!(canonical_path("/v1/v1/messages"), "/v1/messages");
        assert_eq!(canonical_path("/v1/messages"), "/v1/messages");
        assert_eq!(canonical_path("/"), "/");
    }

    #[test]
    fn fallback_ordering_auto() {
        let ps = vec![prov("A", "m1", true), prov("B", "m2", false), prov("C", "m3", true)];
        let sel = select_providers(&ps, "auto");
        assert_eq!(sel.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["A", "C"]);
        let sel2 = select_providers(&ps, "");
        assert_eq!(sel2.len(), 2);
    }

    #[test]
    fn model_pinning() {
        let ps = vec![prov("DeepSeek", "deepseek-chat", true), prov("Groq", "llama-x", true),
                      prov("Backup", "deepseek-chat", true)];
        let sel = select_providers(&ps, "deepseek-chat");
        assert_eq!(sel.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["DeepSeek", "Backup"]);
        let by_name = select_providers(&ps, "groq");
        assert_eq!(by_name.len(), 1);
        assert!(select_providers(&ps, "tidak-ada").is_empty());
    }

    #[test]
    fn model_rewrite_keeps_tools() {
        let body = json!({"model": "auto", "stream": true,
            "messages": [{"role": "user", "content": "halo"}],
            "tools": [{"type": "function", "function": {"name": "f"}}]});
        let out = rewrite_model(&body, "deepseek-chat");
        assert_eq!(out["model"], "deepseek-chat");
        assert_eq!(out["tools"][0]["function"]["name"], "f");
        assert_eq!(out["stream"], true);
    }

    #[test]
    fn fallback_statuses() {
        assert!(should_fallback(429));
        assert!(should_fallback(500));
        assert!(should_fallback(401));
        assert!(!should_fallback(400));
        assert!(!should_fallback(200));
    }

    #[test]
    fn local_key_format() {
        let k = gen_local_key();
        assert!(k.starts_with("sk-nfpr-") && k.len() == 8 + 48);
        assert_ne!(gen_local_key(), gen_local_key());
    }

    #[test]
    fn old_v113_config_loads_with_aman_defaults() {
        // Config persis format v1.1.3: tanpa field token_saver sama sekali.
        let raw = r#"{"local_key":"sk-nfpr-lama","providers":[
            {"id":"p1","name":"Inferway","base_url":"https://api.example/v1",
             "api_key":"k","model":"m","enabled":true}]}"#;
        let cfg: Config = serde_json::from_str(raw).unwrap();
        assert_eq!(cfg.local_key, "sk-nfpr-lama");
        assert_eq!(cfg.providers.len(), 1);
        assert_eq!(cfg.providers[0].api_type, "openai");
        assert_eq!(cfg.token_saver.preset, "aman");
        assert!(cfg.token_saver.rtk_enabled && cfg.token_saver.headroom_enabled);
        assert!(!cfg.token_saver.caveman_enabled && !cfg.token_saver.ponytail_enabled);
        assert_eq!(cfg.token_saver_stats.requests_processed, 0);
        // Dan hasil simpan ulang tetap terbaca (round-trip v1.2.0).
        let saved = serde_json::to_string(&cfg).unwrap();
        let again: Config = serde_json::from_str(&saved).unwrap();
        assert_eq!(again.token_saver, cfg.token_saver);
    }
}
