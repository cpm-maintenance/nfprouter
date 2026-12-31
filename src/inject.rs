//! Penerima inject provider dari APK Pencari AI Gratis (v1.3.0).
//!
//! Kontrak tetap: intent eksplisit ke `com.adhynfp.ninerouterlite`,
//! action `com.adhynfp.ninerouterlite.action.ADD_PROVIDER`, extras
//! `provider_name`, `base_url`, `model`, `api_type` ("openai"|"anthropic"),
//! `needs_key` (boolean), `source="pencari-ai-gratis"`. Tidak ada API key
//! di intent. Layar konfirmasi native (InjectActivity) mengumpulkan key
//! bila perlu, lalu menyimpan lewat mekanisme yang sama dengan tambah
//! provider manual: `POST /api/providers` + token dashboard. Modul ini
//! adalah validasi + deteksi duplikat di sisi server (pertahanan kedua;
//! Activity juga memvalidasi sebelum mengirim). Tidak pernah mencatat
//! API key.

use super::Provider;

pub const INJECT_SOURCE: &str = "pencari-ai-gratis";

#[derive(Debug, Clone, PartialEq)]
pub struct InjectPayload {
    pub name: String,
    pub base_url: String,
    pub model: String,
    pub api_type: String,
    pub needs_key: bool,
}

pub fn valid_api_type(api_type: &str) -> bool {
    matches!(api_type, "openai" | "anthropic")
}

pub fn normalize_base_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_string()
}

/// Kunci perbandingan Base URL: skema+host huruf kecil, path apa adanya,
/// tanpa garis miring akhir.
fn base_url_key(raw: &str) -> String {
    let url = normalize_base_url(raw);
    if let Some(pos) = url.find("://") {
        let (scheme, rest) = url.split_at(pos);
        let rest = &rest[3..];
        let authority_end = rest.find('/').unwrap_or(rest.len());
        let (authority, path) = rest.split_at(authority_end);
        format!("{}://{}{}", scheme.to_ascii_lowercase(), authority.to_ascii_lowercase(), path)
    } else {
        url.to_ascii_lowercase()
    }
}

/// Host dari URL `skema://host[:port]/path`; None bila bentuknya tidak sah.
fn url_host(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1)?;
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return None; // kredensial tertanam di URL tidak diterima
    }
    if let Some(stripped) = authority.strip_prefix('[') {
        // IPv6 literal [::1]:port
        let end = stripped.find(']')?;
        let host = &stripped[..end];
        let tail = &stripped[end + 1..];
        if !tail.is_empty() {
            let port = tail.strip_prefix(':')?;
            if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
        }
        return Some(host.to_ascii_lowercase());
    }
    let mut parts = authority.rsplitn(2, ':');
    let last = parts.next().unwrap_or("");
    let host = match parts.next() {
        Some(h) => {
            if last.is_empty() || !last.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            h
        }
        None => last,
    };
    if host.is_empty()
        || !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

pub fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// Validasi payload inject. Mengembalikan payload ternormalisasi atau
/// pesan kesalahan Bahasa Indonesia yang aman ditampilkan.
pub fn validate_inject(
    name: &str,
    base_url: &str,
    model: &str,
    api_type: &str,
    needs_key: bool,
) -> Result<InjectPayload, String> {
    let name = name.trim().to_string();
    let model = model.trim().to_string();
    let base_url = normalize_base_url(base_url);
    let api_type = api_type.trim().to_ascii_lowercase();
    if name.is_empty() {
        return Err("Nama provider wajib diisi.".into());
    }
    if name.chars().count() > 80 {
        return Err("Nama provider maksimal 80 karakter.".into());
    }
    if model.is_empty() {
        return Err("Model wajib diisi.".into());
    }
    if model.chars().count() > 200 {
        return Err("Model maksimal 200 karakter.".into());
    }
    if !valid_api_type(&api_type) {
        return Err("Jenis API harus openai atau anthropic.".into());
    }
    if base_url.is_empty() || base_url.chars().count() > 500 {
        return Err("Base URL wajib diisi (maksimal 500 karakter).".into());
    }
    if base_url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Base URL tidak boleh mengandung spasi.".into());
    }
    let scheme = base_url.split("://").next().unwrap_or("").to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return Err("Base URL harus diawali https:// (http:// hanya untuk loopback).".into());
    }
    let host = url_host(&base_url)
        .ok_or_else(|| "Base URL tidak valid. Periksa host dan port-nya.".to_string())?;
    if scheme == "http" && !is_loopback_host(&host) {
        return Err(
            "Base URL http:// hanya boleh untuk 127.0.0.1/localhost. \
             Untuk provider internet wajib https:// agar API key tidak terkirim terbuka."
                .into(),
        );
    }
    Ok(InjectPayload { name, base_url, model, api_type, needs_key })
}

/// Duplikat = nama sama (tanpa peduli huruf besar/kecil) ATAU
/// Base URL + model sama. Mengembalikan provider lama yang bentrok.
pub fn find_duplicate<'a>(
    providers: &'a [Provider],
    name: &str,
    base_url: &str,
    model: &str,
) -> Option<&'a Provider> {
    let name_key = name.trim().to_ascii_lowercase();
    let url_key = base_url_key(base_url);
    providers.iter().find(|p| {
        p.name.trim().to_ascii_lowercase() == name_key
            || (base_url_key(&p.base_url) == url_key && p.model.trim() == model.trim())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prov(name: &str, base_url: &str, model: &str) -> Provider {
        Provider {
            id: format!("id-{}", name),
            name: name.into(),
            base_url: base_url.into(),
            api_key: "k".into(),
            model: model.into(),
            enabled: true,
            api_type: "openai".into(),
        }
    }

    #[test]
    fn valid_payload_openai_needs_key() {
        let p = validate_inject("Groq Gratis", "https://api.groq.com/openai/v1/", "llama-x", "openai", true).unwrap();
        assert_eq!(p.base_url, "https://api.groq.com/openai/v1");
        assert_eq!(p.api_type, "openai");
        assert!(p.needs_key);
    }

    #[test]
    fn valid_payload_anthropic_keyless() {
        let p = validate_inject("Claude Gratis", "https://api.example.com/v1", "claude-x", "anthropic", false).unwrap();
        assert_eq!(p.api_type, "anthropic");
        assert!(!p.needs_key);
    }

    #[test]
    fn http_only_loopback() {
        assert!(validate_inject("Lokal", "http://127.0.0.1:8080/v1", "m", "openai", false).is_ok());
        assert!(validate_inject("Lokal", "http://localhost:8080/v1", "m", "openai", false).is_ok());
        assert!(validate_inject("Jahat", "http://api.example.com/v1", "m", "openai", true).is_err());
        assert!(validate_inject("Jahat", "http://127.0.0.1.evil.com/v1", "m", "openai", true).is_err());
    }

    #[test]
    fn rejects_bad_url_and_api_type_and_empty() {
        assert!(validate_inject("", "https://x.example/v1", "m", "openai", true).is_err());
        assert!(validate_inject("X", "https://x.example/v1", " ", "openai", true).is_err());
        assert!(validate_inject("X", "ftp://x.example/v1", "m", "openai", true).is_err());
        assert!(validate_inject("X", "https://user:pass@x.example/v1", "m", "openai", true).is_err());
        assert!(validate_inject("X", "https://x.example:abc/v1", "m", "openai", true).is_err());
        assert!(validate_inject("X", "https://x.example/v1", "m", "gemini", true).is_err());
        assert!(validate_inject("X", "bukan-url", "m", "openai", true).is_err());
    }

    #[test]
    fn duplicate_by_name_or_url_model() {
        let ps = vec![prov("Groq", "https://api.groq.com/openai/v1", "llama-x")];
        // Nama sama beda huruf.
        assert!(find_duplicate(&ps, "groq", "https://lain.example/v1", "model-lain").is_some());
        // Base URL + model sama (garis miring akhir beda).
        assert!(find_duplicate(&ps, "Nama Baru", "https://api.groq.com/openai/v1/", "llama-x").is_some());
        // Base URL sama tapi model beda dan nama beda: bukan duplikat.
        assert!(find_duplicate(&ps, "Groq Llama Besar", "https://api.groq.com/openai/v1", "llama-besar").is_none());
        assert!(find_duplicate(&ps, "Baru", "https://baru.example/v1", "m").is_none());
    }
}
