//! Token Saver native (v1.2.0): RTK-style tool-output compression,
//! Headroom-style context compression (native Rust, BUKAN layanan
//! Headroom asli / tanpa sidecar Python), plus instruksi Caveman dan
//! Ponytail yang hanya disisipkan bila diaktifkan pengguna.
//!
//! Prinsip fail-open: hasil kompresi yang tidak lebih kecil, gagal
//! diproses, atau tidak dikenali selalu diganti teks asli. Mode Aman
//! tidak mengubah system prompt, prompt user terbaru, dan isi file
//! (output Read bernomor baris). Riwayat lama hanya dikompres pada
//! mode Agresif. Header `X-NFPRouter-Token-Saver: off` melewati semua
//! saver untuk satu request.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

fn default_true() -> bool { true }
fn default_preset() -> String { "aman".to_string() }
fn default_rtk_level() -> String { "aman".to_string() }
fn default_headroom_mode() -> String { "aman".to_string() }
fn default_caveman_level() -> String { "ringkas".to_string() }
fn default_ponytail_level() -> String { "lite".to_string() }

/// Setting Token Saver persisten. Semua field punya default supaya
/// config v1.1.3 (tanpa field ini sama sekali) tetap terbaca dan
/// langsung memakai preset Aman: RTK + Headroom native aktif,
/// Caveman/Ponytail mati agar gaya jawaban tidak berubah diam-diam.
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct TokenSaverSettings {
    #[serde(default = "default_preset")]
    pub preset: String,
    #[serde(default = "default_true")]
    pub rtk_enabled: bool,
    #[serde(default = "default_rtk_level")]
    pub rtk_level: String,
    #[serde(default = "default_true")]
    pub headroom_enabled: bool,
    #[serde(default = "default_headroom_mode")]
    pub headroom_mode: String,
    #[serde(default)]
    pub caveman_enabled: bool,
    #[serde(default = "default_caveman_level")]
    pub caveman_level: String,
    #[serde(default)]
    pub ponytail_enabled: bool,
    #[serde(default = "default_ponytail_level")]
    pub ponytail_level: String,
}

impl Default for TokenSaverSettings {
    fn default() -> Self {
        TokenSaverSettings {
            preset: default_preset(),
            rtk_enabled: true,
            rtk_level: default_rtk_level(),
            headroom_enabled: true,
            headroom_mode: default_headroom_mode(),
            caveman_enabled: false,
            caveman_level: default_caveman_level(),
            ponytail_enabled: false,
            ponytail_level: default_ponytail_level(),
        }
    }
}

impl TokenSaverSettings {
    /// Terapkan preset Mati/Aman/Agresif. Mengembalikan false untuk
    /// nama preset yang tidak dikenal (setting tidak diubah).
    pub fn apply_preset(&mut self, preset: &str) -> bool {
        match preset.trim().to_ascii_lowercase().as_str() {
            "mati" | "off" => {
                self.preset = "mati".into();
                self.rtk_enabled = false;
                self.headroom_enabled = false;
                self.caveman_enabled = false;
                self.ponytail_enabled = false;
            }
            "aman" | "safe" => {
                self.preset = "aman".into();
                self.rtk_enabled = true;
                self.rtk_level = "aman".into();
                self.headroom_enabled = true;
                self.headroom_mode = "aman".into();
                self.caveman_enabled = false;
                self.ponytail_enabled = false;
            }
            "agresif" | "aggressive" => {
                self.preset = "agresif".into();
                self.rtk_enabled = true;
                self.rtk_level = "agresif".into();
                self.headroom_enabled = true;
                self.headroom_mode = "agresif".into();
                self.caveman_enabled = true;
                self.caveman_level = "ringkas".into();
                self.ponytail_enabled = true;
                self.ponytail_level = "full".into();
            }
            _ => return false,
        }
        true
    }

    /// Buang nilai enum asing dari config/API ke default aman.
    pub fn normalized(mut self) -> Self {
        if !matches!(self.preset.as_str(), "mati" | "aman" | "agresif" | "kustom") {
            self.preset = "kustom".into();
        }
        if !matches!(self.rtk_level.as_str(), "aman" | "agresif") {
            self.rtk_level = "aman".into();
        }
        if !matches!(self.headroom_mode.as_str(), "aman" | "agresif") {
            self.headroom_mode = "aman".into();
        }
        if !matches!(self.caveman_level.as_str(), "ringkas" | "ekstrem") {
            self.caveman_level = "ringkas".into();
        }
        if !matches!(self.ponytail_level.as_str(), "lite" | "full" | "ultra") {
            self.ponytail_level = "lite".into();
        }
        self
    }

    pub fn any_enabled(&self) -> bool {
        self.rtk_enabled || self.headroom_enabled || self.caveman_enabled || self.ponytail_enabled
    }

    fn rtk_aggressive(&self) -> bool {
        self.preset == "agresif" || self.rtk_level == "agresif"
    }
    fn headroom_aggressive(&self) -> bool {
        self.preset == "agresif" || self.headroom_mode == "agresif"
    }
}

/// Statistik Token Saver persisten (disimpan di config yang sama).
/// Angka token adalah ESTIMASI chars/4, bukan hitungan tokenizer asli.
#[derive(Clone, Serialize, Deserialize, Debug, Default, PartialEq)]
pub struct TokenSaverStats {
    #[serde(default)]
    pub requests_processed: u64,
    #[serde(default)]
    pub requests_bypassed: u64,
    #[serde(default)]
    pub est_tokens_before: u64,
    #[serde(default)]
    pub est_tokens_after: u64,
    #[serde(default)]
    pub est_tokens_saved: u64,
    #[serde(default)]
    pub rtk_saved: u64,
    #[serde(default)]
    pub headroom_saved: u64,
    #[serde(default)]
    pub caveman_applied: u64,
    #[serde(default)]
    pub ponytail_applied: u64,
}

impl TokenSaverStats {
    pub fn saved_percent(&self) -> f64 {
        if self.est_tokens_before == 0 {
            0.0
        } else {
            (self.est_tokens_saved as f64) * 100.0 / (self.est_tokens_before as f64)
        }
    }
    pub fn to_json(&self) -> Value {
        json!({
            "requests_processed": self.requests_processed,
            "requests_bypassed": self.requests_bypassed,
            "est_tokens_before": self.est_tokens_before,
            "est_tokens_after": self.est_tokens_after,
            "est_tokens_saved": self.est_tokens_saved,
            "saved_percent": (self.saved_percent() * 10.0).round() / 10.0,
            "rtk_saved": self.rtk_saved,
            "headroom_saved": self.headroom_saved,
            "caveman_applied": self.caveman_applied,
            "ponytail_applied": self.ponytail_applied
        })
    }
}

/// Header bypass per request: `X-NFPRouter-Token-Saver: off`.
pub fn header_bypasses(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("off") | Some("0") | Some("false") | Some("no") | Some("mati")
    )
}

pub fn estimate_tokens_chars(chars: usize) -> u64 {
    ((chars + 3) / 4) as u64
}

fn content_chars(messages: &[Value]) -> usize {
    fn walk(v: &Value, out: &mut usize) {
        match v {
            Value::String(s) => *out += s.chars().count(),
            Value::Array(items) => items.iter().for_each(|i| walk(i, out)),
            Value::Object(map) => {
                for (k, val) in map {
                    // Jangan hitung payload base64 gambar sebagai teks.
                    if k == "data" || k == "url" && val.as_str().map(|s| s.starts_with("data:")).unwrap_or(false) {
                        continue;
                    }
                    walk(val, out);
                }
            }
            _ => {}
        }
    }
    let mut total = 0usize;
    for m in messages {
        if let Some(c) = m.get("content") {
            walk(c, &mut total);
        }
        if let Some(tc) = m.get("tool_calls") {
            walk(tc, &mut total);
        }
    }
    total
}

/// Hasil satu kali pipeline saver, untuk statistik + log (tanpa isi teks).
#[derive(Default, Debug)]
pub struct SaverReport {
    pub filters: Vec<String>,
    pub chars_before: usize,
    pub chars_after: usize,
    pub rtk_chars_saved: usize,
    pub headroom_chars_saved: usize,
    pub caveman_applied: bool,
    pub ponytail_applied: bool,
}

impl SaverReport {
    pub fn changed(&self) -> bool {
        !self.filters.is_empty() || self.caveman_applied || self.ponytail_applied
    }
    pub fn est_saved(&self) -> u64 {
        estimate_tokens_chars(self.chars_before)
            .saturating_sub(estimate_tokens_chars(self.chars_after))
    }
}

// ---------- util teks ----------

/// Buang escape sequence ANSI (CSI/OSC) dan segmen progress `\r`.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for n in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    let mut prev = '\0';
                    for n in chars.by_ref() {
                        if n == '\u{07}' || (prev == '\u{1b}' && n == '\\') {
                            break;
                        }
                        prev = n;
                    }
                }
                _ => {
                    chars.next();
                }
            }
            continue;
        }
        out.push(c);
    }
    // Progress bar memakai \r untuk menimpa baris: simpan segmen terakhir.
    out.lines()
        .map(|line| line.rsplit('\r').next().unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_progress_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    // "  45% |████    | 12/30" / "Downloading ... 78%" / spinner saja
    let has_percent = t.contains('%')
        && t.chars().filter(|c| c.is_ascii_digit()).count() >= 1
        && (t.contains('|') || t.contains('#') || lower.contains("download")
            || lower.contains("progress") || t.ends_with('%'));
    has_percent
        || matches!(t, "|" | "/" | "-" | "\\")
        || lower.starts_with("downloading ")
        || lower.starts_with("fetching ")
}

fn is_important_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "error", "failed", "failure", "fatal", "panic", "exception",
        "traceback", "warning", "warn:", "assert", "denied", "not found",
        "no such", "cannot", "could not", "✗", "✘", "fail:",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

/// Gabung baris berulang berurutan + runtuhkan baris kosong beruntun.
fn dedup_lines(lines: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim_end();
        if line.trim().is_empty() {
            if !out.last().map(|l: &String| l.is_empty()).unwrap_or(true) {
                out.push(String::new());
            }
            i += 1;
            continue;
        }
        let mut count = 1usize;
        while i + count < lines.len() && lines[i + count].trim_end() == line {
            count += 1;
        }
        if count > 1 {
            out.push(format!("{}  [x{}]", line, count));
        } else {
            out.push(line.to_string());
        }
        i += count;
    }
    while out.last().map(|l| l.is_empty()).unwrap_or(false) {
        out.pop();
    }
    out
}

/// Potong daftar baris: simpan awal + akhir + baris penting di tengah.
fn truncate_lines(lines: Vec<String>, max_lines: usize, label: &str) -> Vec<String> {
    if lines.len() <= max_lines {
        return lines;
    }
    let head = (max_lines * 3) / 5;
    let tail = max_lines - head;
    let middle = &lines[head..lines.len() - tail];
    let important: Vec<&String> = middle
        .iter()
        .filter(|l| is_important_line(l))
        .take(20)
        .collect();
    let mut out: Vec<String> = lines[..head].to_vec();
    out.push(format!(
        "[... {} {} dipotong Token Saver; baris penting di tengah dipertahankan ...]",
        middle.len(),
        label
    ));
    for l in important {
        out.push(l.clone());
    }
    out.extend_from_slice(&lines[lines.len() - tail..]);
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    // Perkiraan baris yang muat, lalu potong per baris agar rapi.
    let avg = (text.chars().count() / lines.len().max(1)).max(1);
    let max_lines = (max_chars / avg).clamp(10, 400);
    truncate_lines(lines, max_lines, "baris").join("\n")
}

/// Output Read file Claude Code: mayoritas baris "123\tisi" / "123→isi".
fn looks_like_numbered_file(text: &str) -> bool {
    let mut total = 0usize;
    let mut numbered = 0usize;
    for line in text.lines().take(200) {
        if line.trim().is_empty() {
            continue;
        }
        total += 1;
        let t = line.trim_start();
        let digits: usize = t.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 {
            let rest = &t[digits..];
            if rest.starts_with('\t') || rest.starts_with('→') || rest.starts_with(" |") {
                numbered += 1;
            }
        }
    }
    total >= 5 && numbered * 100 / total >= 60
}

// ---------- RTK-style ----------

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ToolKind {
    GitStatus,
    Find,
    Ls,
    Tree,
    Search,
    Build,
    Test,
    Log,
    Generic,
}

impl ToolKind {
    pub fn label(&self) -> &'static str {
        match self {
            ToolKind::GitStatus => "git-status",
            ToolKind::Find => "find",
            ToolKind::Ls => "ls",
            ToolKind::Tree => "tree",
            ToolKind::Search => "search",
            ToolKind::Build => "build",
            ToolKind::Test => "test",
            ToolKind::Log => "log",
            ToolKind::Generic => "tool-output",
        }
    }
}

pub fn detect_tool_kind(text: &str) -> ToolKind {
    let head: String = text.chars().take(4096).collect();
    let lower = head.to_ascii_lowercase();
    let lines: Vec<&str> = text.lines().take(300).collect();
    let ratio = |pred: &dyn Fn(&str) -> bool| -> usize {
        if lines.is_empty() {
            0
        } else {
            lines.iter().filter(|l| pred(l)).count() * 100 / lines.len()
        }
    };

    if lower.contains("on branch ")
        || lower.contains("changes to be committed")
        || lower.contains("changes not staged")
        || lower.contains("untracked files")
        || ratio(&|l| {
            let b = l.as_bytes();
            l.len() > 3
                && matches!(b[0], b' ' | b'M' | b'A' | b'D' | b'R' | b'C' | b'U' | b'?' | b'!')
                && matches!(b[1], b' ' | b'M' | b'A' | b'D' | b'R' | b'C' | b'U' | b'?' | b'!')
                && b[2] == b' '
        }) >= 50
    {
        return ToolKind::GitStatus;
    }
    if head.contains("├──") || head.contains("└──") {
        return ToolKind::Tree;
    }
    if ratio(&|l| {
        let t = l.trim_start();
        t.starts_with("-rw") || t.starts_with("drwx") || t.starts_with("-rwx")
            || t.starts_with("lrwx") || t.starts_with("total ")
    }) >= 30
    {
        return ToolKind::Ls;
    }
    if ratio(&|l| {
        let t = l.trim();
        (t.starts_with("./") || t.starts_with('/') || t.starts_with("../"))
            && !t.contains(' ')
    }) >= 60
    {
        return ToolKind::Find;
    }
    if ratio(&|l| {
        // path:123:isi  (grep/ripgrep)
        let mut parts = l.splitn(3, ':');
        let path = parts.next().unwrap_or("");
        let num = parts.next().unwrap_or("");
        !path.is_empty()
            && !path.contains(' ')
            && num.trim().chars().all(|c| c.is_ascii_digit())
            && !num.trim().is_empty()
            && parts.next().is_some()
    }) >= 40
    {
        return ToolKind::Search;
    }
    if lower.contains("test result:")
        || lower.contains("tests passed")
        || lower.contains("tests failed")
        || lower.contains("passed in")
        || lower.contains("=== test session")
        || ratio(&|l| {
            let t = l.trim();
            t.starts_with("test ") && (t.ends_with("ok") || t.contains("FAILED"))
        }) >= 20
    {
        return ToolKind::Test;
    }
    if lower.contains("compiling ")
        || lower.contains("build successful")
        || lower.contains("build failed")
        || lower.contains("finished `")
        || lower.contains("npm err")
        || lower.contains("gradle")
        || lower.contains("webpack")
        || lower.contains("error[")
    {
        return ToolKind::Build;
    }
    if ratio(&|l| {
        let t = l.trim_start();
        // 2026-12-30 / 12:03:44 / [INFO] / INFO:
        (t.len() > 10
            && t.as_bytes().get(4) == Some(&b'-')
            && t.as_bytes().get(7) == Some(&b'-'))
            || (t.len() > 8
                && t.as_bytes().get(2) == Some(&b':')
                && t.as_bytes().get(5) == Some(&b':'))
            || t.starts_with("[INFO]")
            || t.starts_with("[WARN]")
            || t.starts_with("[ERROR]")
            || t.starts_with("INFO:")
            || t.starts_with("WARN:")
            || t.starts_with("ERROR:")
    }) >= 30
    {
        return ToolKind::Log;
    }
    ToolKind::Generic
}

/// Kompres output tool (RTK-style). `None` = pakai teks asli (fail-open).
pub fn compress_tool_output(text: &str, aggressive: bool) -> Option<(String, ToolKind)> {
    let original_chars = text.chars().count();
    let cleaned = strip_ansi(text);
    let had_ansi = cleaned.chars().count() < original_chars;
    if original_chars < 800 && !had_ansi {
        return None;
    }
    if looks_like_numbered_file(&cleaned) {
        // Isi file yang sedang dibaca/diedit tidak disentuh, mode apa pun.
        return None;
    }
    let kind = detect_tool_kind(&cleaned);
    let max_lines = if aggressive { 60 } else { 120 };
    let max_chars = if aggressive { 3000 } else { 6000 };

    let mut lines: Vec<&str> = cleaned.lines().collect();
    // Buang progress bar di semua jenis output.
    let before_progress = lines.len();
    lines.retain(|l| !is_progress_line(l));
    let dropped_progress = before_progress - lines.len();

    let mut out_lines: Vec<String> = match kind {
        ToolKind::GitStatus => {
            // Buang baris petunjuk "(use \"git ...\")", simpan status + file.
            let kept: Vec<&str> = lines
                .iter()
                .copied()
                .filter(|l| {
                    let t = l.trim();
                    !t.starts_with("(use \"git") && !t.starts_with("(use 'git")
                })
                .collect();
            truncate_lines(dedup_lines(&kept), max_lines, "baris git status")
        }
        ToolKind::Find | ToolKind::Ls | ToolKind::Tree | ToolKind::Search => {
            truncate_lines(dedup_lines(&lines), max_lines, "baris")
        }
        ToolKind::Build | ToolKind::Test | ToolKind::Log => {
            let deduped = dedup_lines(&lines);
            if deduped.len() > max_lines {
                // Simpan awal, akhir, dan semua baris penting/summary.
                let mut kept: Vec<String> = Vec::new();
                let head = max_lines / 3;
                let tail = max_lines / 3;
                kept.extend_from_slice(&deduped[..head]);
                let middle = &deduped[head..deduped.len() - tail];
                let important: Vec<&String> = middle
                    .iter()
                    .filter(|l| {
                        is_important_line(l)
                            || l.to_ascii_lowercase().contains("passed")
                            || l.to_ascii_lowercase().contains("summary")
                    })
                    .take(40)
                    .collect();
                kept.push(format!(
                    "[... {} baris {} dipotong Token Saver; error/warning dipertahankan ...]",
                    middle.len(),
                    kind.label()
                ));
                kept.extend(important.into_iter().cloned());
                kept.extend_from_slice(&deduped[deduped.len() - tail..]);
                kept
            } else {
                deduped
            }
        }
        ToolKind::Generic => {
            let deduped = dedup_lines(&lines);
            if aggressive {
                truncate_lines(deduped, max_lines, "baris")
            } else {
                // Aman: output tak dikenal hanya dirapikan (ANSI/progress/
                // dedup), tidak dipotong isinya.
                deduped
            }
        }
    };

    if dropped_progress > 0 && kind == ToolKind::Generic && !aggressive {
        // Tetap catat lewat hasil yang lebih kecil; tanpa marker tambahan.
    }
    let mut result = out_lines.join("\n");
    if kind != ToolKind::Generic || aggressive {
        result = truncate_chars(&result, max_chars.max(1200));
    }
    out_lines.clear();

    if result.chars().count() < original_chars {
        Some((result, kind))
    } else {
        None
    }
}

// ---------- Headroom-style native ----------

fn trim_json_value(v: &Value, aggressive: bool, depth: usize) -> Value {
    if depth > 12 {
        return v.clone();
    }
    match v {
        Value::Array(items) => {
            let (limit, head, tail) = if aggressive { (30, 15, 5) } else { (100, 50, 10) };
            let trimmed: Vec<Value> = items
                .iter()
                .map(|i| trim_json_value(i, aggressive, depth + 1))
                .collect();
            if trimmed.len() > limit {
                let cut = trimmed.len() - head - tail;
                let mut out: Vec<Value> = trimmed[..head].to_vec();
                out.push(json!({"_token_saver": format!("{} item dipotong", cut)}));
                out.extend_from_slice(&trimmed[trimmed.len() - tail..]);
                Value::Array(out)
            } else {
                Value::Array(trimmed)
            }
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, val) in map {
                out.insert(k.clone(), trim_json_value(val, aggressive, depth + 1));
            }
            Value::Object(out)
        }
        Value::String(s) if aggressive && s.chars().count() > 1000 => {
            let head: String = s.chars().take(700).collect();
            let tail: String = s
                .chars()
                .skip(s.chars().count() - 200)
                .collect();
            Value::String(format!(
                "{}[... {} char dipotong Token Saver ...]{}",
                head,
                s.chars().count() - 900,
                tail
            ))
        }
        other => other.clone(),
    }
}

fn compress_json(text: &str, aggressive: bool) -> Option<String> {
    let trimmed = text.trim();
    if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return None;
    }
    let value: Value = serde_json::from_str(trimmed).ok()?;
    let trimmed_value = trim_json_value(&value, aggressive, 0);
    let minified = serde_json::to_string(&trimmed_value).ok()?;
    if minified.chars().count() < text.chars().count() {
        Some(minified)
    } else {
        None
    }
}

fn looks_like_diff(text: &str) -> bool {
    let head: String = text.chars().take(4096).collect();
    head.contains("diff --git") || (head.contains("\n@@ ") && head.contains("\n--- "))
}

fn compress_diff(text: &str, aggressive: bool) -> Option<String> {
    if text.chars().count() < 2000 && !aggressive {
        return None;
    }
    let mut out: Vec<String> = Vec::new();
    let mut dropped_context = 0usize;
    for line in text.lines() {
        let keep = line.starts_with("diff --git")
            || line.starts_with("index ")
            || line.starts_with("--- ")
            || line.starts_with("+++ ")
            || line.starts_with("@@")
            || line.starts_with('+')
            || line.starts_with('-')
            || line.starts_with("new file")
            || line.starts_with("deleted file")
            || line.starts_with("rename ");
        if keep {
            out.push(line.to_string());
        } else if line.starts_with(' ') || line.is_empty() {
            dropped_context += 1;
        } else {
            out.push(line.to_string());
        }
    }
    if dropped_context > 0 {
        out.push(format!(
            "[... {} baris konteks diff dipotong Token Saver ...]",
            dropped_context
        ));
    }
    let max_lines = if aggressive { 160 } else { 300 };
    let result = truncate_lines(out, max_lines, "baris diff").join("\n");
    if result.chars().count() < text.chars().count() {
        Some(result)
    } else {
        None
    }
}

/// Kompres konteks sadar-jenis (Headroom-style native).
/// Mengembalikan (hasil, jenis). `None` = pakai asli (fail-open).
pub fn compress_context_text(text: &str, aggressive: bool) -> Option<(String, &'static str)> {
    if text.chars().count() < 800 {
        // JSON kecil tetap boleh di-minify bila jelas lebih kecil.
        if let Some(j) = compress_json(text, aggressive) {
            return Some((j, "json"));
        }
        return None;
    }
    if looks_like_numbered_file(text) {
        return None;
    }
    if let Some(j) = compress_json(text, aggressive) {
        return Some((j, "json"));
    }
    if looks_like_diff(text) {
        if let Some(d) = compress_diff(text, aggressive) {
            return Some((d, "diff"));
        }
        return None;
    }
    let kind = detect_tool_kind(text);
    match kind {
        ToolKind::Log => compress_tool_output(text, aggressive)
            .map(|(s, _)| (s, "log")),
        ToolKind::Search => compress_tool_output(text, aggressive)
            .map(|(s, _)| (s, "search")),
        _ => {
            if aggressive {
                let cleaned = strip_ansi(text);
                let lines: Vec<&str> = cleaned
                    .lines()
                    .filter(|l| !is_progress_line(l))
                    .collect();
                let result = truncate_lines(dedup_lines(&lines), 80, "baris").join("\n");
                let result = truncate_chars(&result, 4000);
                if result.chars().count() < text.chars().count() {
                    Some((result, "riwayat"))
                } else {
                    None
                }
            } else {
                None
            }
        }
    }
}

// ---------- Caveman / Ponytail ----------

pub fn caveman_instruction(level: &str) -> &'static str {
    match level {
        "ekstrem" => "[Token Saver: Caveman Ekstrem] Jawab sepadat mungkin: fragmen kalimat boleh, tanpa basa-basi, tanpa mengulang pertanyaan. Pertahankan persis istilah teknis, angka, nama file, perintah, dan pesan error. Substansi teknis tidak boleh hilang; bila ragu antara ringkas dan jelas, pilih jelas.",
        _ => "[Token Saver: Caveman] Jawab sangat ringkas tanpa menghilangkan substansi teknis: langsung ke hasil, tanpa pembuka/penutup basa-basi, tanpa mengulang konteks yang sudah diketahui. Pertahankan persis istilah teknis, angka, nama file, perintah, dan pesan error.",
    }
}

pub fn ponytail_instruction(level: &str) -> &'static str {
    match level {
        "ultra" => "[Token Saver: Ponytail Ultra] Bertindak seperti senior dev yang malas tapi benar: pertanyakan dulu apakah fitur/kode ini perlu ada. Utamakan tidak menulis kode; lalu stdlib/native/fitur platform; lalu dependency yang sudah ada; kode baru seminimal mungkin. Tanpa abstraksi, konfigurasi, atau file baru yang tidak diminta. Jangan korbankan correctness, keamanan, validasi input, dan penanganan error.",
        "full" => "[Token Saver: Ponytail Full] Tulis kode seminimal mungkin seperti senior dev yang malas tapi benar: utamakan stdlib/native/fitur platform dan dependency yang sudah ada sebelum menambah yang baru. Hindari abstraksi, lapisan, dan konfigurasi yang tidak diminta; diff sekecil mungkin. Jangan korbankan correctness, keamanan, validasi input, dan penanganan error.",
        _ => "[Token Saver: Ponytail Lite] Utamakan solusi sederhana: stdlib/native dan dependency yang sudah ada sebelum menambah yang baru, kode seminimal mungkin, hindari abstraksi yang tidak diminta. Jangan korbankan correctness dan keamanan.",
    }
}

// ---------- pipeline atas pesan format OpenAI ----------

fn map_text_content(content: &mut Value, f: &mut dyn FnMut(&str) -> Option<String>) -> usize {
    // Mengembalikan total char yang dihemat.
    match content {
        Value::String(s) => {
            if let Some(new) = f(s) {
                let saved = s.chars().count().saturating_sub(new.chars().count());
                *s = new;
                saved
            } else {
                0
            }
        }
        Value::Array(parts) => {
            let mut saved = 0usize;
            for part in parts.iter_mut() {
                if part.get("type").and_then(|t| t.as_str()) == Some("text") {
                    if let Some(text) = part.get("text").and_then(|t| t.as_str()).map(|s| s.to_string()) {
                        if let Some(new) = f(&text) {
                            saved += text.chars().count().saturating_sub(new.chars().count());
                            part["text"] = Value::String(new);
                        }
                    }
                }
            }
            saved
        }
        _ => 0,
    }
}

/// Jalankan pipeline Token Saver atas `messages` format OpenAI
/// (kedua endpoint, Anthropic dan OpenAI, bermuara ke format ini).
/// System prompt dan pesan user terbaru tidak pernah dikompres;
/// riwayat lama hanya pada mode Headroom Agresif.
pub fn apply_to_messages(
    messages: &mut Vec<Value>,
    settings: &TokenSaverSettings,
) -> SaverReport {
    let mut report = SaverReport {
        chars_before: content_chars(messages),
        ..Default::default()
    };
    if !settings.any_enabled() {
        report.chars_after = report.chars_before;
        return report;
    }

    // Indeks pesan user non-tool terakhir = prompt terbaru, dilindungi.
    let last_user_idx = messages.iter().rposition(|m| {
        m.get("role").and_then(|r| r.as_str()) == Some("user")
    });
    let rtk_aggr = settings.rtk_aggressive();
    let head_aggr = settings.headroom_aggressive();

    for (idx, msg) in messages.iter_mut().enumerate() {
        let role = msg
            .get("role")
            .and_then(|r| r.as_str())
            .unwrap_or("")
            .to_string();
        if role == "system" {
            continue;
        }
        let Some(content) = msg.get_mut("content") else {
            continue;
        };
        if role == "tool" {
            if settings.rtk_enabled {
                let mut kinds: Vec<String> = Vec::new();
                let saved = map_text_content(content, &mut |text| {
                    compress_tool_output(text, rtk_aggr).map(|(new, kind)| {
                        kinds.push(format!("rtk:{}", kind.label()));
                        new
                    })
                });
                if saved > 0 {
                    report.rtk_chars_saved += saved;
                    report.filters.extend(kinds);
                }
            }
            if settings.headroom_enabled {
                let mut kinds: Vec<String> = Vec::new();
                let saved = map_text_content(content, &mut |text| {
                    compress_context_text(text, head_aggr).map(|(new, kind)| {
                        kinds.push(format!("headroom:{}", kind));
                        new
                    })
                });
                if saved > 0 {
                    report.headroom_chars_saved += saved;
                    report.filters.extend(kinds);
                }
            }
        } else if head_aggr && settings.headroom_enabled && Some(idx) != last_user_idx {
            // Riwayat lama (user/assistant) hanya mode Agresif.
            let mut kinds: Vec<String> = Vec::new();
            let saved = map_text_content(content, &mut |text| {
                if text.chars().count() < 1500 {
                    return None;
                }
                compress_context_text(text, true).map(|(new, kind)| {
                    kinds.push(format!("headroom:{}", kind));
                    new
                })
            });
            if saved > 0 {
                report.headroom_chars_saved += saved;
                report.filters.extend(kinds);
            }
        }
    }

    // Caveman/Ponytail: sisip instruksi sebagai pesan system tambahan
    // hanya bila aktif. System prompt asli tidak diubah.
    let mut instructions: Vec<&str> = Vec::new();
    if settings.caveman_enabled {
        instructions.push(caveman_instruction(&settings.caveman_level));
        report.caveman_applied = true;
        report.filters.push("caveman".into());
    }
    if settings.ponytail_enabled {
        instructions.push(ponytail_instruction(&settings.ponytail_level));
        report.ponytail_applied = true;
        report.filters.push("ponytail".into());
    }
    if !instructions.is_empty() {
        let insert_at = messages
            .iter()
            .position(|m| m.get("role").and_then(|r| r.as_str()) != Some("system"))
            .unwrap_or(messages.len());
        messages.insert(
            insert_at,
            json!({"role": "system", "content": instructions.join("\n")}),
        );
    }

    report.filters.sort();
    report.filters.dedup();
    report.chars_after = content_chars(messages);
    report
}

/// Preview kompresi untuk dashboard. Teks tidak disimpan/dilog di
/// mana pun; hasil hanya dikembalikan ke pemanggil.
pub fn preview(text: &str, settings: &TokenSaverSettings) -> Value {
    let before = text.chars().count();
    let rtk = compress_tool_output(text, settings.rtk_aggressive());
    let (after_text, kind) = match rtk {
        Some((compressed, kind)) => {
            let label = format!("rtk:{}", kind.label());
            match compress_context_text(&compressed, settings.headroom_aggressive()) {
                Some((further, hkind)) => (further, format!("{}+headroom:{}", label, hkind)),
                None => (compressed, label),
            }
        }
        None => match compress_context_text(text, settings.headroom_aggressive()) {
            Some((compressed, hkind)) => (compressed, format!("headroom:{}", hkind)),
            None => (text.to_string(), "tidak dikompres (fail-open)".to_string()),
        },
    };
    let after = after_text.chars().count();
    json!({
        "kind": kind,
        "chars_before": before,
        "chars_after": after,
        "est_tokens_before": estimate_tokens_chars(before),
        "est_tokens_after": estimate_tokens_chars(after),
        "est_tokens_saved": estimate_tokens_chars(before).saturating_sub(estimate_tokens_chars(after)),
        "saved_percent": if before == 0 { 0.0 } else {
            ((before.saturating_sub(after)) as f64 * 1000.0 / before as f64).round() / 10.0
        },
        "compressed": after_text
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn big_log() -> String {
        let mut s = String::new();
        for i in 0..300 {
            s.push_str(&format!(
                "2026-12-30 22:{:02}:{:02} INFO worker memproses item {}\n",
                i / 60,
                i % 60,
                i
            ));
        }
        s.push_str("2026-12-30 23:00:00 ERROR koneksi provider putus\n");
        for _ in 0..50 {
            s.push_str("retrying connection...\n");
        }
        s
    }

    #[test]
    fn default_aman_rtk_headroom_on_caveman_ponytail_off() {
        let s = TokenSaverSettings::default();
        assert_eq!(s.preset, "aman");
        assert!(s.rtk_enabled && s.headroom_enabled);
        assert!(!s.caveman_enabled && !s.ponytail_enabled);
    }

    #[test]
    fn preset_mati_aman_agresif() {
        let mut s = TokenSaverSettings::default();
        assert!(s.apply_preset("mati"));
        assert!(!s.any_enabled());
        assert!(s.apply_preset("agresif"));
        assert!(s.rtk_enabled && s.headroom_enabled && s.caveman_enabled && s.ponytail_enabled);
        assert_eq!(s.ponytail_level, "full");
        assert!(s.apply_preset("aman"));
        assert!(!s.caveman_enabled && !s.ponytail_enabled);
        assert!(!s.apply_preset("ngawur"));
        assert_eq!(s.preset, "aman");
    }

    #[test]
    fn header_bypass_values() {
        assert!(header_bypasses(Some("off")));
        assert!(header_bypasses(Some(" OFF ")));
        assert!(header_bypasses(Some("mati")));
        assert!(!header_bypasses(Some("on")));
        assert!(!header_bypasses(None));
    }

    #[test]
    fn rtk_strips_ansi_progress_and_dedups_log() {
        let mut text = String::from("\u{1b}[32mOK\u{1b}[0m mulai\n");
        text.push_str(&big_log());
        text.push_str("  45% |████      | downloading\n");
        let (out, kind) = compress_tool_output(&text, false).expect("harus terkompres");
        assert_eq!(kind, ToolKind::Log);
        assert!(!out.contains('\u{1b}'));
        assert!(out.contains("[x50]"), "dedup retry: {}", &out[out.len().saturating_sub(200)..]);
        assert!(out.contains("ERROR koneksi provider putus"));
        assert!(out.chars().count() < text.chars().count() / 2);
    }

    #[test]
    fn rtk_git_status_drops_hints_keeps_files() {
        let mut text = String::from(
            "On branch main\nYour branch is up to date with 'origin/main'.\n\nChanges not staged for commit:\n  (use \"git add <file>...\" to update what will be committed)\n  (use \"git restore <file>...\" to discard changes in working directory)\n",
        );
        for i in 0..80 {
            text.push_str(&format!("\tmodified:   src/file_{}.rs\n", i));
        }
        text.push_str("\nUntracked files:\n  (use \"git add <file>...\" to include in what will be committed)\n\tbaru.txt\n");
        let (out, kind) = compress_tool_output(&text, false).expect("git status terkompres");
        assert_eq!(kind, ToolKind::GitStatus);
        assert!(!out.contains("(use \"git"));
        assert!(out.contains("modified:   src/file_0.rs"));
        assert!(out.contains("baru.txt"));
    }

    #[test]
    fn rtk_find_truncates_middle_keeps_tail() {
        let text: String = (0..500)
            .map(|i| format!("./src/modul_{}/file_{}.rs\n", i % 20, i))
            .collect();
        let (out, kind) = compress_tool_output(&text, false).expect("find terkompres");
        assert_eq!(kind, ToolKind::Find);
        assert!(out.contains("file_0.rs"));
        assert!(out.contains("file_499.rs"));
        assert!(out.contains("dipotong Token Saver"));
        assert!(out.lines().count() < 140);
    }

    #[test]
    fn fail_open_small_and_numbered_file_untouched() {
        assert!(compress_tool_output("halo dunia", false).is_none());
        assert!(compress_context_text("halo dunia", true).is_none());
        let file: String = (1..=200)
            .map(|i| format!("{}\tlet nilai_{} = {};\n", i, i, i))
            .collect();
        assert!(compress_tool_output(&file, true).is_none());
        assert!(compress_context_text(&file, true).is_none());
    }

    #[test]
    fn headroom_json_minify_and_array_trim() {
        let items: Vec<Value> = (0..200).map(|i| json!({"id": i, "nama": format!("item-{}", i)})).collect();
        let pretty = serde_json::to_string_pretty(&json!({"data": items})).unwrap();
        let (out, kind) = compress_context_text(&pretty, false).expect("json terkompres");
        assert_eq!(kind, "json");
        assert!(out.chars().count() < pretty.chars().count() / 3);
        let parsed: Value = serde_json::from_str(&out).unwrap();
        let arr = parsed["data"].as_array().unwrap();
        assert!(arr.len() <= 62);
        assert_eq!(arr[0]["id"], 0);
        assert!(out.contains("_token_saver"));
    }

    #[test]
    fn headroom_diff_drops_context_keeps_changes() {
        let mut text = String::from("diff --git a/src/main.rs b/src/main.rs\n--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,200 +1,200 @@\n");
        for i in 0..150 {
            text.push_str(&format!(" baris konteks tidak berubah {}\n", i));
        }
        text.push_str("-let lama = 1;\n+let baru = 2;\n");
        let (out, kind) = compress_context_text(&text, false).expect("diff terkompres");
        assert_eq!(kind, "diff");
        assert!(out.contains("+let baru = 2;"));
        assert!(out.contains("-let lama = 1;"));
        assert!(!out.contains("baris konteks tidak berubah 10"));
        assert!(out.contains("konteks diff dipotong"));
    }

    #[test]
    fn aman_protects_system_and_latest_user_agresif_compresses_history() {
        let history = big_log();
        let make = || {
            vec![
                json!({"role": "system", "content": "System prompt asli."}),
                json!({"role": "user", "content": history.clone()}),
                json!({"role": "assistant", "content": "baik"}),
                json!({"role": "user", "content": "prompt terbaru jangan diubah"}),
            ]
        };
        let mut msgs = make();
        let report = apply_to_messages(&mut msgs, &TokenSaverSettings::default());
        assert_eq!(msgs[1]["content"].as_str().unwrap(), history.as_str(), "aman: riwayat utuh");
        assert_eq!(msgs[3]["content"], "prompt terbaru jangan diubah");
        assert!(!report.caveman_applied && !report.ponytail_applied);

        let mut agresif = TokenSaverSettings::default();
        agresif.apply_preset("agresif");
        let mut msgs = make();
        let report = apply_to_messages(&mut msgs, &agresif);
        // system asli + instruksi sisipan + riwayat terkompres
        assert_eq!(msgs[0]["content"], "System prompt asli.");
        assert!(msgs[1]["content"].as_str().unwrap().contains("Caveman"));
        assert!(msgs[1]["content"].as_str().unwrap().contains("Ponytail"));
        assert!(msgs[2]["content"].as_str().unwrap().chars().count() < history.chars().count());
        assert_eq!(msgs[4]["content"], "prompt terbaru jangan diubah");
        assert!(report.caveman_applied && report.ponytail_applied);
        assert!(report.filters.iter().any(|f| f.starts_with("headroom:")));
    }

    #[test]
    fn caveman_ponytail_only_when_enabled() {
        let mut msgs = vec![json!({"role": "user", "content": "halo"})];
        let report = apply_to_messages(&mut msgs, &TokenSaverSettings::default());
        assert_eq!(msgs.len(), 1);
        assert!(!report.changed());

        let mut s = TokenSaverSettings::default();
        s.caveman_enabled = true;
        s.caveman_level = "ekstrem".into();
        let mut msgs = vec![json!({"role": "user", "content": "halo"})];
        apply_to_messages(&mut msgs, &s);
        assert_eq!(msgs.len(), 2);
        assert!(msgs[0]["content"].as_str().unwrap().contains("Caveman Ekstrem"));
        assert!(!msgs[0]["content"].as_str().unwrap().contains("Ponytail"));
    }

    #[test]
    fn tool_result_compressed_and_reported() {
        let mut msgs = vec![
            json!({"role": "user", "content": "cek log"}),
            json!({"role": "tool", "tool_call_id": "call_1", "content": big_log()}),
        ];
        let report = apply_to_messages(&mut msgs, &TokenSaverSettings::default());
        assert!(msgs[1]["content"].as_str().unwrap().chars().count() < big_log().chars().count() / 2);
        assert!(report.rtk_chars_saved > 0);
        assert!(report.est_saved() > 0);
        assert!(report.filters.iter().any(|f| f == "rtk:log"));
    }

    #[test]
    fn stats_percent() {
        let mut st = TokenSaverStats::default();
        assert_eq!(st.saved_percent(), 0.0);
        st.est_tokens_before = 1000;
        st.est_tokens_saved = 410;
        assert!((st.saved_percent() - 41.0).abs() < 0.01);
        assert_eq!(st.to_json()["saved_percent"], 41.0);
    }

    #[test]
    fn preview_reports_without_storing() {
        let v = preview(&big_log(), &TokenSaverSettings::default());
        assert!(v["chars_after"].as_u64().unwrap() < v["chars_before"].as_u64().unwrap());
        assert!(v["est_tokens_saved"].as_u64().unwrap() > 0);
        assert!(v["kind"].as_str().unwrap().contains("rtk:log"));
    }
}
