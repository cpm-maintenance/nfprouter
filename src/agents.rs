//! Inject ke Agent: arahkan agent AI lokal ke NFPRouter
//! (127.0.0.1:20128 + Local API Key + model auto), bukan menyebar
//! API key provider. Setiap perubahan: backup dulu, pratinjau
//! ter-mask, konfirmasi pengguna, merge tanpa merusak field lain,
//! dan Putuskan memulihkan file asal persis dari backup.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const LITE_ROOT: &str = "http://127.0.0.1:20128";
pub const LITE_V1: &str = "http://127.0.0.1:20128/v1";

#[derive(Clone, Debug)]
pub struct AgentDef {
    pub id: &'static str,
    pub name: &'static str,
    pub note: &'static str,
    pub warning: &'static str,
    /// true = konfigurasi ditulis file; false = panduan resmi di UI.
    pub writable: bool,
}

pub const AGENTS: &[AgentDef] = &[
    AgentDef { id: "claude-code", name: "Claude Code", writable: true, warning: "",
        note: "Menulis env ANTHROPIC_BASE_URL + ANTHROPIC_AUTH_TOKEN + model auto ke ~/.claude/settings.json." },
    AgentDef { id: "opencode", name: "OpenCode", writable: true, warning: "",
        note: "Menambah provider kustom nfprouter (OpenAI-compatible) ke konfigurasi OpenCode global." },
    AgentDef { id: "hermes", name: "Hermes Agent", writable: true, warning: "",
        note: "Menambah provider custom:nfprouter ke config.yaml Hermes." },
    AgentDef { id: "claude-desktop", name: "Claude Desktop", writable: false, warning: "",
        note: "Gateway pihak ketiga resmi diatur dari dalam aplikasi (Developer > Configure Third-Party Inference). Lite menyiapkan nilai persisnya." },
    AgentDef { id: "antigravity", name: "Antigravity IDE", writable: true,
        warning: "Mode gateway dan login Google saling meniadakan. Sesudah Hubungkan/Putuskan, Antigravity IDE harus direstart dan login Google tidak aktif selama mode gateway dipakai.",
        note: "Menulis gateway.url + wireProtocol ke ~/.gemini/config/config.json." },
    AgentDef { id: "codex", name: "Codex CLI", writable: true, warning: "",
        note: "Menambah model provider nfprouter ke ~/.codex/config.toml." },
    AgentDef { id: "continue", name: "Continue", writable: true, warning: "",
        note: "Menambah model NFPRouter Auto ke ~/.continue/config.yaml." },
    AgentDef { id: "aider", name: "Aider", writable: true, warning: "",
        note: "Menulis openai-api-base + model openai/auto ke ~/.aider.conf.yml." },
];

pub fn agent_def(id: &str) -> Option<&'static AgentDef> {
    AGENTS.iter().find(|a| a.id == id)
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Lokasi file konfigurasi agent. `home` = %USERPROFILE%.
pub fn config_path(id: &str, home: &Path) -> Option<PathBuf> {
    match id {
        "claude-code" => Some(home.join(".claude").join("settings.json")),
        "opencode" => {
            let dir = home.join(".config").join("opencode");
            let jsonc = dir.join("opencode.jsonc");
            if jsonc.exists() { Some(jsonc) } else { Some(dir.join("opencode.json")) }
        }
        "hermes" => {
            if let Some(h) = env_path("HERMES_HOME") {
                return Some(h.join("config.yaml"));
            }
            if cfg!(windows) {
                if let Some(local) = env_path("LOCALAPPDATA") {
                    return Some(local.join("hermes").join("config.yaml"));
                }
            }
            Some(home.join(".hermes").join("config.yaml"))
        }
        "antigravity" => Some(home.join(".gemini").join("config").join("config.json")),
        "codex" => Some(home.join(".codex").join("config.toml")),
        "continue" => Some(home.join(".continue").join("config.yaml")),
        "aider" => Some(home.join(".aider.conf.yml")),
        _ => None,
    }
}

fn on_path(names: &[&str]) -> bool {
    let Some(path) = std::env::var_os("PATH") else { return false };
    for dir in std::env::split_paths(&path) {
        for n in names {
            if dir.join(n).exists() { return true; }
        }
    }
    false
}

/// Deteksi terpasang: folder/file konfigurasi ada, executable di PATH,
/// atau folder instalasi umum Windows ada.
pub fn detected(id: &str, home: &Path) -> bool {
    let cfg_exists = config_path(id, home).map(|p| {
        p.exists() || p.parent().map(|d| d.exists()).unwrap_or(false)
    }).unwrap_or(false);
    if cfg_exists { return true; }
    match id {
        "claude-code" => on_path(&["claude.exe", "claude.cmd", "claude"]),
        "opencode" => on_path(&["opencode.exe", "opencode.cmd", "opencode"]),
        "hermes" => on_path(&["hermes.exe", "hermes.cmd", "hermes"]),
        "claude-desktop" => {
            let appdata = env_path("APPDATA").map(|p| p.join("Claude").exists()).unwrap_or(false);
            let local = env_path("LOCALAPPDATA").map(|p| {
                p.join("AnthropicClaude").exists() || p.join("Programs").join("Claude").exists()
            }).unwrap_or(false);
            appdata || local || home.join("AppData").join("Roaming").join("Claude").exists()
        }
        "antigravity" => {
            home.join(".gemini").exists()
                || env_path("LOCALAPPDATA").map(|p| p.join("Programs").join("Antigravity").exists()).unwrap_or(false)
                || on_path(&["antigravity.exe", "antigravity.cmd", "antigravity"])
        }
        "codex" => on_path(&["codex.exe", "codex.cmd", "codex"]),
        "continue" => home.join(".continue").exists(),
        "aider" => on_path(&["aider.exe", "aider.cmd", "aider"]),
        _ => false,
    }
}

// ---------- parsing helpers ----------

/// Strip komentar // dan /* */ + trailing comma JSONC, menghormati string.
pub fn strip_jsonc(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    let mut in_str = false;
    let mut esc = false;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if in_str {
            out.push(c);
            if esc { esc = false; }
            else if c == '\\' { esc = true; }
            else if c == '"' { in_str = false; }
            i += 1;
            continue;
        }
        if c == '"' { in_str = true; out.push(c); i += 1; continue; }
        if c == '/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' { i += 1; }
            continue;
        }
        if c == '/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') { i += 1; }
            i = (i + 2).min(bytes.len());
            continue;
        }
        out.push(c);
        i += 1;
    }
    // trailing commas
    let mut cleaned = String::with_capacity(out.len());
    let chars: Vec<char> = out.chars().collect();
    let mut in_str = false;
    let mut esc = false;
    for (idx, c) in chars.iter().enumerate() {
        if in_str {
            cleaned.push(*c);
            if esc { esc = false; } else if *c == '\\' { esc = true; } else if *c == '"' { in_str = false; }
            continue;
        }
        if *c == '"' { in_str = true; cleaned.push(*c); continue; }
        if *c == ',' {
            let next = chars[idx + 1..].iter().find(|ch| !ch.is_whitespace());
            if matches!(next, Some('}') | Some(']')) { continue; }
        }
        cleaned.push(*c);
    }
    cleaned
}

fn parse_json_file(path: &Path) -> Result<Value, String> {
    if !path.exists() { return Ok(json!({})); }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("Tidak bisa membaca {}: {}", path.display(), e))?;
    if raw.trim().is_empty() { return Ok(json!({})); }
    serde_json::from_str(&strip_jsonc(&raw)).map_err(|e| {
        format!("File {} bukan JSON/JSONC valid ({}). Perbaiki dulu; Lite tidak mengubahnya.", path.display(), e)
    })
}

fn obj_mut<'a>(v: &'a mut Value, key: &str) -> &'a mut serde_json::Map<String, Value> {
    if !v.is_object() { *v = json!({}); }
    let map = v.as_object_mut().unwrap();
    let entry = map.entry(key.to_string()).or_insert_with(|| json!({}));
    if !entry.is_object() { *entry = json!({}); }
    entry.as_object_mut().unwrap()
}

// ---------- merge per agent (pure, teruji) ----------

pub fn merge_claude_code(mut root: Value, local_key: &str) -> Value {
    let env = obj_mut(&mut root, "env");
    env.insert("ANTHROPIC_BASE_URL".into(), json!(LITE_ROOT));
    env.insert("ANTHROPIC_AUTH_TOKEN".into(), json!(local_key));
    env.insert("ANTHROPIC_MODEL".into(), json!("auto"));
    env.insert("ANTHROPIC_DEFAULT_HAIKU_MODEL".into(), json!("auto"));
    env.remove("ANTHROPIC_API_KEY");
    if let Some(map) = root.as_object_mut() {
        map.insert("model".into(), json!("auto"));
    }
    root
}

pub fn merge_opencode(mut root: Value, local_key: &str) -> Value {
    // Hormati bentuk V2 bila file sudah memakai "providers".
    let v2 = root.get("providers").map(|p| p.is_object()).unwrap_or(false)
        && !root.get("provider").map(|p| p.is_object()).unwrap_or(false);
    if v2 {
        let providers = obj_mut(&mut root, "providers");
        providers.insert("nfprouter".into(), json!({
            "name": "NFPRouter",
            "package": "@opencode/ai/providers/openai-compatible",
            "settings": { "baseURL": LITE_V1, "apiKey": local_key },
            "models": { "auto": { "name": "NFPRouter Auto" } }
        }));
    } else {
        let provider = obj_mut(&mut root, "provider");
        provider.insert("nfprouter".into(), json!({
            "npm": "@ai-sdk/openai-compatible",
            "name": "NFPRouter",
            "options": { "baseURL": LITE_V1, "apiKey": local_key },
            "models": { "auto": { "name": "NFPRouter Auto" } }
        }));
    }
    if let Some(map) = root.as_object_mut() {
        map.entry("$schema".to_string()).or_insert_with(|| json!("https://opencode.ai/config.json"));
        map.insert("model".into(), json!("nfprouter/auto"));
    }
    root
}

pub fn merge_antigravity(mut root: Value, local_key: &str) -> Value {
    let gateway = obj_mut(&mut root, "gateway");
    gateway.remove("enabled");
    gateway.insert("url".into(), json!(LITE_ROOT));
    gateway.insert("wireProtocol".into(), json!("openai"));
    gateway.insert("apiKey".into(), json!(local_key));
    gateway.remove("model");
    root
}

fn yaml_to_json(v: serde_yaml::Value) -> Value {
    serde_json::to_value(v).unwrap_or(json!({}))
}
fn json_to_yaml(v: &Value) -> Result<String, String> {
    serde_yaml::to_string(v).map_err(|e| format!("Gagal menulis YAML: {}", e))
}
fn parse_yaml_file(path: &Path) -> Result<Value, String> {
    if !path.exists() { return Ok(json!({})); }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("Tidak bisa membaca {}: {}", path.display(), e))?;
    if raw.trim().is_empty() { return Ok(json!({})); }
    let y: serde_yaml::Value = serde_yaml::from_str(&raw).map_err(|e| {
        format!("File {} bukan YAML valid ({}). Perbaiki dulu; Lite tidak mengubahnya.", path.display(), e)
    })?;
    let v = yaml_to_json(y);
    if v.is_null() { Ok(json!({})) } else { Ok(v) }
}

pub fn merge_hermes(mut root: Value, local_key: &str) -> Value {
    let providers = obj_mut(&mut root, "providers");
    providers.insert("nfprouter".into(), json!({
        "api": LITE_V1,
        "api_key": local_key,
        "transport": "chat_completions",
        "default_model": "auto"
    }));
    let model = obj_mut(&mut root, "model");
    model.insert("default".into(), json!("auto"));
    model.insert("provider".into(), json!("custom:nfprouter"));
    root
}

pub fn merge_continue(mut root: Value, local_key: &str) -> Value {
    if !root.is_object() { root = json!({}); }
    let map = root.as_object_mut().unwrap();
    map.entry("name".to_string()).or_insert_with(|| json!("NFPRouter"));
    map.entry("version".to_string()).or_insert_with(|| json!("1.0.0"));
    map.entry("schema".to_string()).or_insert_with(|| json!("v1"));
    let models = map.entry("models".to_string()).or_insert_with(|| json!([]));
    if !models.is_array() { *models = json!([]); }
    let arr = models.as_array_mut().unwrap();
    arr.retain(|m| m.get("name").and_then(|n| n.as_str()) != Some("NFPRouter Auto"));
    arr.push(json!({
        "name": "NFPRouter Auto",
        "provider": "openai",
        "model": "auto",
        "apiBase": LITE_V1,
        "apiKey": local_key,
        "roles": ["chat", "edit", "apply"],
        "useResponsesApi": false,
        "capabilities": ["tool_use"]
    }));
    root
}

pub fn merge_aider(mut root: Value, local_key: &str) -> Value {
    if !root.is_object() { root = json!({}); }
    let map = root.as_object_mut().unwrap();
    map.insert("openai-api-base".into(), json!(LITE_V1));
    map.insert("openai-api-key".into(), json!(local_key));
    map.insert("model".into(), json!("openai/auto"));
    root
}

/// Codex config.toml: merge tekstual terarah — ganti/tambah kunci
/// model_provider di root dan section [model_providers.nfprouter],
/// baris lain dipertahankan persis.
pub fn merge_codex_toml(raw: &str, local_key: &str) -> String {
    let section = format!(
        "[model_providers.nfprouter]\nname = \"NFPRouter\"\nbase_url = \"{}\"\nwire_api = \"responses\"\nhttp_headers = {{ \"Authorization\" = \"Bearer {}\" }}\n",
        LITE_V1, local_key
    );
    let mut lines: Vec<String> = Vec::new();
    let mut in_our_section = false;
    let mut in_root = true;
    let mut root_keys_written = false;
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            if in_root && !root_keys_written {
                lines.push("model_provider = \"nfprouter\"".into());
                lines.push("model = \"auto\"".into());
                root_keys_written = true;
            }
            in_root = false;
            in_our_section = t == "[model_providers.nfprouter]";
            if in_our_section { continue; }
        }
        if in_our_section { continue; }
        if in_root && (t.starts_with("model_provider") || t.starts_with("model =") || t.starts_with("model=")) {
            continue;
        }
        lines.push(line.to_string());
    }
    if !root_keys_written {
        // Tidak ada section sama sekali: kunci root harus sebelum section kita.
        let mut head = vec![
            "model_provider = \"nfprouter\"".to_string(),
            "model = \"auto\"".to_string(),
        ];
        head.append(&mut lines);
        lines = head;
    }
    let mut out = lines.join("\n");
    if !out.is_empty() && !out.ends_with('\n') { out.push('\n'); }
    if !out.is_empty() { out.push('\n'); }
    out.push_str(&section);
    out
}

// ---------- status terhubung ----------

pub fn is_connected(id: &str, home: &Path) -> bool {
    let Some(path) = config_path(id, home) else { return false };
    if !path.exists() { return false; }
    let raw = std::fs::read_to_string(&path).unwrap_or_default();
    match id {
        "claude-code" => raw.contains("ANTHROPIC_BASE_URL") && raw.contains("127.0.0.1:20128"),
        "opencode" | "hermes" | "codex" => raw.contains("nfprouter") && raw.contains("127.0.0.1:20128"),
        "antigravity" => raw.contains("\"gateway\"") && raw.contains("127.0.0.1:20128"),
        "continue" => raw.contains("NFPRouter Auto") && raw.contains("127.0.0.1:20128"),
        "aider" => raw.contains("openai-api-base") && raw.contains("127.0.0.1:20128"),
        _ => false,
    }
}

// ---------- backup / manifest / restore ----------

fn manifest_path(backup_dir: &Path, id: &str) -> PathBuf {
    backup_dir.join(format!("{}.manifest.json", id))
}

pub fn has_backup(backup_dir: &Path, id: &str) -> bool {
    manifest_path(backup_dir, id).exists()
}

fn timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Backup file asal sekali saja: bila manifest sudah ada (sudah pernah
/// Hubungkan), backup asal TIDAK ditimpa versi terhubung.
fn ensure_backup(id: &str, cfg: &Path, backup_dir: &Path) -> Result<Value, String> {
    std::fs::create_dir_all(backup_dir)
        .map_err(|e| format!("Tidak bisa membuat folder backup: {}", e))?;
    let mp = manifest_path(backup_dir, id);
    if mp.exists() {
        let raw = std::fs::read_to_string(&mp).unwrap_or_default();
        if let Ok(v) = serde_json::from_str::<Value>(&raw) { return Ok(v); }
    }
    let existed = cfg.exists();
    let backup_name = format!("{}-{}.bak", id, timestamp());
    let backup_path = backup_dir.join(&backup_name);
    if existed {
        std::fs::copy(cfg, &backup_path)
            .map_err(|e| format!("Backup {} gagal: {}", cfg.display(), e))?;
    }
    let manifest = json!({
        "agent": id,
        "config_path": cfg.to_string_lossy(),
        "existed": existed,
        "backup_path": if existed { json!(backup_path.to_string_lossy()) } else { Value::Null },
        "connected_at": timestamp()
    });
    std::fs::write(&mp, serde_json::to_string_pretty(&manifest).unwrap_or_default())
        .map_err(|e| format!("Gagal menulis manifest backup: {}", e))?;
    Ok(manifest)
}

fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Tidak bisa membuat folder {}: {}", parent.display(), e))?;
    }
    let tmp = path.with_extension("nfpr-tmp");
    std::fs::write(&tmp, content)
        .map_err(|e| format!("Gagal menulis {}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, path)
        .map_err(|e| format!("Gagal mengganti {}: {}", path.display(), e))
}

/// Hasilkan isi file baru (tanpa menulis) untuk pratinjau/Hubungkan.
fn merged_content(id: &str, cfg: &Path, local_key: &str) -> Result<String, String> {
    match id {
        "claude-code" => Ok(serde_json::to_string_pretty(
            &merge_claude_code(parse_json_file(cfg)?, local_key)).unwrap()),
        "opencode" => Ok(serde_json::to_string_pretty(
            &merge_opencode(parse_json_file(cfg)?, local_key)).unwrap()),
        "antigravity" => Ok(serde_json::to_string_pretty(
            &merge_antigravity(parse_json_file(cfg)?, local_key)).unwrap()),
        "hermes" => json_to_yaml(&merge_hermes(parse_yaml_file(cfg)?, local_key)),
        "continue" => json_to_yaml(&merge_continue(parse_yaml_file(cfg)?, local_key)),
        "aider" => json_to_yaml(&merge_aider(parse_yaml_file(cfg)?, local_key)),
        "codex" => {
            let raw = if cfg.exists() {
                std::fs::read_to_string(cfg)
                    .map_err(|e| format!("Tidak bisa membaca {}: {}", cfg.display(), e))?
            } else { String::new() };
            Ok(merge_codex_toml(&raw, local_key))
        }
        _ => Err("Agent ini tidak ditulis file; ikuti panduan di dashboard.".into()),
    }
}

fn mask_secret(content: &str, local_key: &str) -> String {
    if local_key.is_empty() { content.to_string() }
    else { content.replace(local_key, "•••••••• (Local API Key)") }
}

/// Pratinjau perubahan ter-mask + peringatan konflik. Tidak menulis apa pun.
pub fn preview(id: &str, home: &Path, local_key: &str) -> Result<Value, String> {
    let def = agent_def(id).ok_or("Agent tidak dikenal.")?;
    if !def.writable {
        return Ok(json!({
            "agent": id, "writable": false, "warning": def.warning,
            "guide": claude_desktop_guide(),
            "preview": "Claude Desktop tidak diubah lewat file. Ikuti langkah resmi di bawah; nilai gateway sudah disiapkan Lite."
        }));
    }
    let cfg = config_path(id, home).ok_or("Lokasi konfigurasi tidak dikenal.")?;
    let merged = merged_content(id, &cfg, local_key)?;
    let mut warnings: Vec<String> = Vec::new();
    if !def.warning.is_empty() { warnings.push(def.warning.to_string()); }
    if cfg.exists() {
        let raw = std::fs::read_to_string(&cfg).unwrap_or_default();
        if id == "claude-code" && raw.contains("ANTHROPIC_API_KEY") {
            warnings.push("ANTHROPIC_API_KEY lama akan dihapus dari env agar tidak bentrok dengan ANTHROPIC_AUTH_TOKEN (backup tetap menyimpan aslinya).".into());
        }
        if id == "opencode" {
            let dir = cfg.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            if dir.join("opencode.json").exists() && dir.join("opencode.jsonc").exists() {
                warnings.push("opencode.json dan opencode.jsonc sama-sama ada; Lite mengubah opencode.jsonc.".into());
            }
        }
        if id == "hermes" && raw.contains("provider:") && !raw.contains("custom:nfprouter") {
            warnings.push("Blok model Hermes saat ini menunjuk provider lain; Hubungkan akan mengarahkannya ke custom:nfprouter (backup menyimpan aslinya).".into());
        }
    }
    Ok(json!({
        "agent": id, "writable": true,
        "config_path": cfg.to_string_lossy(),
        "config_exists": cfg.exists(),
        "warnings": warnings,
        "preview": mask_secret(&merged, local_key)
    }))
}

pub fn claude_desktop_guide() -> Vec<String> {
    vec![
        "Buka Claude Desktop, lalu menu Developer > Configure Third-Party Inference.".into(),
        "Pilih gateway Anthropic-compatible / custom gateway.".into(),
        format!("Gateway URL: {}", LITE_ROOT),
        "API Key / Auth Token: isi Local API Key dari Beranda Lite (tombol Salin).".into(),
        "Model: auto (Lite menyediakan GET /v1/models dan POST /v1/messages).".into(),
        "Simpan/Apply di Claude Desktop, lalu restart Claude Desktop.".into(),
        "Untuk memutuskan: buka lagi Developer > Configure Third-Party Inference dan kembalikan ke Anthropic/default, lalu restart.".into(),
    ]
}

/// Hubungkan: backup -> tulis atomik -> validasi parse ulang.
/// Gagal validasi = kembalikan backup.
pub fn connect(id: &str, home: &Path, backup_dir: &Path, local_key: &str) -> Result<Value, String> {
    let def = agent_def(id).ok_or("Agent tidak dikenal.")?;
    if !def.writable {
        return Ok(json!({ "agent": id, "writable": false, "guide": claude_desktop_guide(),
            "message": "Ikuti panduan resmi Claude Desktop; tidak ada file yang diubah Lite." }));
    }
    let cfg = config_path(id, home).ok_or("Lokasi konfigurasi tidak dikenal.")?;
    let merged = merged_content(id, &cfg, local_key)?;
    let manifest = ensure_backup(id, &cfg, backup_dir)?;
    write_atomic(&cfg, &merged)?;
    // Validasi parse ulang.
    let valid = match id {
        "hermes" | "continue" | "aider" => parse_yaml_file(&cfg).is_ok(),
        "codex" => std::fs::read_to_string(&cfg).map(|r| r.contains("[model_providers.nfprouter]")).unwrap_or(false),
        _ => parse_json_file(&cfg).is_ok(),
    };
    if !valid {
        let _ = restore_from_manifest(&manifest, &cfg);
        return Err("Hasil tulisan tidak valid; konfigurasi asal sudah dikembalikan dari backup.".into());
    }
    Ok(json!({
        "agent": id, "writable": true, "connected": true,
        "config_path": cfg.to_string_lossy(),
        "backup_path": manifest.get("backup_path").cloned().unwrap_or(Value::Null),
        "message": format!("{} terhubung ke NFPRouter (model auto). Restart {} agar konfigurasi terbaca.", def.name, def.name)
    }))
}

fn restore_from_manifest(manifest: &Value, cfg: &Path) -> Result<(), String> {
    let existed = manifest.get("existed").and_then(|v| v.as_bool()).unwrap_or(false);
    if existed {
        let backup = manifest.get("backup_path").and_then(|v| v.as_str())
            .ok_or("Manifest backup tidak lengkap.")?;
        let content = std::fs::read(backup)
            .map_err(|e| format!("Backup tidak terbaca: {}", e))?;
        if let Some(parent) = cfg.parent() { let _ = std::fs::create_dir_all(parent); }
        std::fs::write(cfg, content)
            .map_err(|e| format!("Gagal memulihkan {}: {}", cfg.display(), e))?;
    } else if cfg.exists() {
        std::fs::remove_file(cfg)
            .map_err(|e| format!("Gagal menghapus {}: {}", cfg.display(), e))?;
    }
    Ok(())
}

/// Putuskan/Kembalikan: pulihkan file asal persis dari backup.
/// Tanpa manifest: hapus hanya kunci milik Lite (fallback).
pub fn disconnect(id: &str, home: &Path, backup_dir: &Path) -> Result<Value, String> {
    let def = agent_def(id).ok_or("Agent tidak dikenal.")?;
    if !def.writable {
        return Ok(json!({ "agent": id, "writable": false, "guide": claude_desktop_guide(),
            "message": "Kembalikan gateway Claude Desktop ke Anthropic/default dari menu Developer, lalu restart." }));
    }
    let cfg = config_path(id, home).ok_or("Lokasi konfigurasi tidak dikenal.")?;
    let mp = manifest_path(backup_dir, id);
    if mp.exists() {
        let raw = std::fs::read_to_string(&mp).unwrap_or_default();
        let manifest: Value = serde_json::from_str(&raw)
            .map_err(|_| "Manifest backup rusak; file tidak diubah.".to_string())?;
        restore_from_manifest(&manifest, &cfg)?;
        let _ = std::fs::remove_file(&mp);
        return Ok(json!({
            "agent": id, "connected": false,
            "config_path": cfg.to_string_lossy(),
            "message": format!("Konfigurasi asal {} dipulihkan persis dari backup. Restart {} agar terbaca.", def.name, def.name)
        }));
    }
    // Fallback tanpa backup: hapus kunci Lite saja.
    remove_lite_keys(id, &cfg)?;
    Ok(json!({
        "agent": id, "connected": false,
        "config_path": cfg.to_string_lossy(),
        "message": format!("Kunci NFPRouter dihapus dari konfigurasi {}. Restart {}.", def.name, def.name)
    }))
}

fn remove_lite_keys(id: &str, cfg: &Path) -> Result<(), String> {
    if !cfg.exists() { return Ok(()); }
    match id {
        "claude-code" => {
            let mut root = parse_json_file(cfg)?;
            if let Some(env) = root.get_mut("env").and_then(|e| e.as_object_mut()) {
                for k in ["ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_MODEL", "ANTHROPIC_DEFAULT_HAIKU_MODEL"] {
                    env.remove(k);
                }
            }
            if root.get("model").and_then(|m| m.as_str()) == Some("auto") {
                if let Some(map) = root.as_object_mut() { map.remove("model"); }
            }
            write_atomic(cfg, &serde_json::to_string_pretty(&root).unwrap())
        }
        "opencode" => {
            let mut root = parse_json_file(cfg)?;
            for key in ["provider", "providers"] {
                if let Some(p) = root.get_mut(key).and_then(|v| v.as_object_mut()) {
                    p.remove("nfprouter");
                }
            }
            if root.get("model").and_then(|m| m.as_str()) == Some("nfprouter/auto") {
                if let Some(map) = root.as_object_mut() { map.remove("model"); }
            }
            write_atomic(cfg, &serde_json::to_string_pretty(&root).unwrap())
        }
        "antigravity" => {
            let mut root = parse_json_file(cfg)?;
            if let Some(map) = root.as_object_mut() { map.remove("gateway"); }
            write_atomic(cfg, &serde_json::to_string_pretty(&root).unwrap())
        }
        "hermes" => {
            let mut root = parse_yaml_file(cfg)?;
            if let Some(p) = root.get_mut("providers").and_then(|v| v.as_object_mut()) {
                p.remove("nfprouter");
            }
            if root.pointer("/model/provider").and_then(|v| v.as_str()) == Some("custom:nfprouter") {
                if let Some(map) = root.as_object_mut() { map.remove("model"); }
            }
            write_atomic(cfg, &json_to_yaml(&root)?)
        }
        "continue" => {
            let mut root = parse_yaml_file(cfg)?;
            if let Some(arr) = root.get_mut("models").and_then(|v| v.as_array_mut()) {
                arr.retain(|m| m.get("name").and_then(|n| n.as_str()) != Some("NFPRouter Auto"));
            }
            write_atomic(cfg, &json_to_yaml(&root)?)
        }
        "aider" => {
            let mut root = parse_yaml_file(cfg)?;
            if let Some(map) = root.as_object_mut() {
                for k in ["openai-api-base", "openai-api-key"] { map.remove(k); }
                if map.get("model").and_then(|m| m.as_str()) == Some("openai/auto") {
                    map.remove("model");
                }
            }
            write_atomic(cfg, &json_to_yaml(&root)?)
        }
        "codex" => {
            let raw = std::fs::read_to_string(cfg).unwrap_or_default();
            let mut out: Vec<&str> = Vec::new();
            let mut in_ours = false;
            for line in raw.lines() {
                let t = line.trim();
                if t.starts_with('[') { in_ours = t == "[model_providers.nfprouter]"; }
                if in_ours { continue; }
                if t == "model_provider = \"nfprouter\"" { continue; }
                out.push(line);
            }
            write_atomic(cfg, &(out.join("\n") + "\n"))
        }
        _ => Ok(()),
    }
}

pub fn status_list(home: &Path, backup_dir: &Path) -> Value {
    Value::Array(AGENTS.iter().map(|a| {
        let cfg = config_path(a.id, home);
        json!({
            "id": a.id, "name": a.name, "note": a.note, "warning": a.warning,
            "writable": a.writable,
            "detected": detected(a.id, home),
            "connected": if a.writable { is_connected(a.id, home) } else { false },
            "has_backup": has_backup(backup_dir, a.id),
            "config_path": cfg.map(|p| p.to_string_lossy().to_string()),
            "guide": if a.writable { Value::Null } else { json!(claude_desktop_guide()) }
        })
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_home(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("nfpr-agents-{}-{}-{}", tag, std::process::id(), n));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
    const KEY: &str = "sk-lite-testkey123";

    fn roundtrip(id: &str, rel: &str, original: Option<&str>) {
        let home = temp_home(id);
        let backup = home.join("backups");
        let cfg = home.join(rel);
        if let Some(content) = original {
            fs::create_dir_all(cfg.parent().unwrap()).unwrap();
            fs::write(&cfg, content).unwrap();
        }
        // Preview tidak menulis + key ter-mask.
        let pv = preview(id, &home, KEY).unwrap();
        assert!(!pv["preview"].as_str().unwrap().contains(KEY), "{} preview bocor key", id);
        if original.is_none() { assert!(!cfg.exists(), "{} preview menulis file", id); }
        // Connect.
        let res = connect(id, &home, &backup, KEY).unwrap();
        assert_eq!(res["connected"], true, "{}", id);
        assert!(cfg.exists());
        assert!(is_connected(id, &home), "{} tidak terdeteksi terhubung", id);
        assert!(has_backup(&backup, id));
        // Connect kedua tidak menimpa backup asal.
        connect(id, &home, &backup, KEY).unwrap();
        // Disconnect memulihkan persis.
        disconnect(id, &home, &backup).unwrap();
        match original {
            Some(content) => assert_eq!(fs::read_to_string(&cfg).unwrap(), content,
                "{} restore tidak persis", id),
            None => assert!(!cfg.exists(), "{} file hasil inject harus terhapus", id),
        }
        assert!(!has_backup(&backup, id));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn claude_code_merge_preserves_other_fields() {
        roundtrip("claude-code", ".claude/settings.json",
            Some("{\n  \"theme\": \"dark\",\n  \"env\": {\"FOO\": \"bar\", \"ANTHROPIC_API_KEY\": \"lama\"},\n  \"permissions\": {\"allow\": [\"Bash\"]}\n}\n"));
        let merged = merge_claude_code(json!({"theme":"dark","env":{"FOO":"bar"}}), KEY);
        assert_eq!(merged["theme"], "dark");
        assert_eq!(merged["env"]["FOO"], "bar");
        assert_eq!(merged["env"]["ANTHROPIC_BASE_URL"], LITE_ROOT);
        assert_eq!(merged["model"], "auto");
    }

    #[test]
    fn claude_code_fresh_file() {
        roundtrip("claude-code", ".claude/settings.json", None);
    }

    #[test]
    fn opencode_merge_preserves_providers_and_jsonc() {
        roundtrip("opencode", ".config/opencode/opencode.json",
            Some("{\"provider\":{\"lain\":{\"npm\":\"x\"}},\"theme\":\"tokyonight\"}"));
        // JSONC dengan komentar + trailing comma.
        let home = temp_home("opencode-jsonc");
        let dir = home.join(".config/opencode");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("opencode.jsonc"),
            "{\n // komentar\n \"theme\": \"dark\", /* blok */\n \"provider\": {},\n}\n").unwrap();
        let backup = home.join("backups");
        connect("opencode", &home, &backup, KEY).unwrap();
        let raw = fs::read_to_string(dir.join("opencode.jsonc")).unwrap();
        assert!(raw.contains("nfprouter") && raw.contains("dark"));
        disconnect("opencode", &home, &backup).unwrap();
        assert!(fs::read_to_string(dir.join("opencode.jsonc")).unwrap().contains("komentar"));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn opencode_v2_shape_respected() {
        let merged = merge_opencode(json!({"providers":{"lain":{}}}), KEY);
        assert!(merged["providers"]["nfprouter"].is_object());
        assert!(merged.get("provider").is_none());
        assert_eq!(merged["model"], "nfprouter/auto");
    }

    #[test]
    fn hermes_merge_preserves_other() {
        roundtrip("hermes", ".hermes/config.yaml",
            Some("model:\n  default: model-lama\n  provider: openai\nui:\n  theme: dark\n"));
        let merged = merge_hermes(json!({"ui":{"theme":"dark"}}), KEY);
        assert_eq!(merged["model"]["provider"], "custom:nfprouter");
        assert_eq!(merged["providers"]["nfprouter"]["api"], LITE_V1);
        assert_eq!(merged["ui"]["theme"], "dark");
    }

    #[test]
    fn antigravity_merge_preserves_other() {
        roundtrip("antigravity", ".gemini/config/config.json",
            Some("{\"ui\":{\"theme\":\"dark\"},\"telemetry\":false}"));
        let merged = merge_antigravity(json!({"ui":{"theme":"dark"}}), KEY);
        assert_eq!(merged["gateway"]["url"], LITE_ROOT);
        assert_eq!(merged["gateway"]["wireProtocol"], "openai");
        assert_eq!(merged["ui"]["theme"], "dark");
    }

    #[test]
    fn codex_toml_merge_preserves_other_sections() {
        roundtrip("codex", ".codex/config.toml",
            Some("model = \"gpt-lama\"\nmodel_provider = \"openai\"\n\n[profiles.kerja]\nmodel = \"gpt-kerja\"\n"));
        let merged = merge_codex_toml("[profiles.kerja]\nmodel = \"x\"\n", KEY);
        assert!(merged.starts_with("model_provider = \"nfprouter\""));
        assert!(merged.contains("[profiles.kerja]"));
        assert!(merged.contains("[model_providers.nfprouter]"));
    }

    #[test]
    fn continue_and_aider_merge() {
        roundtrip("continue", ".continue/config.yaml",
            Some("name: Punyaku\nversion: 1.0.0\nschema: v1\nmodels:\n  - name: Model Lama\n    provider: openai\n    model: lama\n"));
        roundtrip("aider", ".aider.conf.yml",
            Some("dark-mode: true\nmodel: gpt-lama\n"));
    }

    #[test]
    fn invalid_existing_config_not_touched() {
        let home = temp_home("invalid");
        let cfg = home.join(".claude/settings.json");
        fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        fs::write(&cfg, "{bukan json").unwrap();
        let backup = home.join("backups");
        assert!(connect("claude-code", &home, &backup, KEY).is_err());
        assert_eq!(fs::read_to_string(&cfg).unwrap(), "{bukan json");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn claude_desktop_is_guided_only() {
        let home = temp_home("desktop");
        let backup = home.join("backups");
        let pv = preview("claude-desktop", &home, KEY).unwrap();
        assert_eq!(pv["writable"], false);
        assert!(pv["guide"].as_array().unwrap().len() >= 5);
        let res = connect("claude-desktop", &home, &backup, KEY).unwrap();
        assert_eq!(res["writable"], false);
        let _ = fs::remove_dir_all(&home);
    }
}
