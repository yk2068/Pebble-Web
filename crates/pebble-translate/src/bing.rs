use pebble_core::{PebbleError, Result};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::deeplx::build_segments;
use crate::types::TranslateResult;

const DEFAULT_PAGE: &str = "https://cn.bing.com/translator";
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const SESSION_MAX_AGE: Duration = Duration::from_secs(30 * 60);
/// 网页版单次请求有字符上限，超出会直接报错，所以按行切块发送。
const MAX_CHUNK_CHARS: usize = 900;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

struct Session {
    ig: String,
    key: String,
    token: String,
    expires_at: Instant,
}

static SESSION: OnceLock<Mutex<Option<Session>>> = OnceLock::new();
static IID: AtomicU32 = AtomicU32::new(5023);

fn session_cell() -> &'static Mutex<Option<Session>> {
    SESSION.get_or_init(|| Mutex::new(None))
}

fn cached_session() -> Option<Session> {
    let guard = session_cell().lock().ok()?;
    let session = guard.as_ref()?;
    if session.expires_at > Instant::now() {
        Some(Session {
            ig: session.ig.clone(),
            key: session.key.clone(),
            token: session.token.clone(),
            expires_at: session.expires_at,
        })
    } else {
        None
    }
}

fn store_session(session: Session) {
    if let Ok(mut guard) = session_cell().lock() {
        *guard = Some(session);
    }
}

fn clear_session() {
    if let Ok(mut guard) = session_cell().lock() {
        *guard = None;
    }
}

/// Bing 网页版把 `IG` 和 `params_AbusePreventionHelper` 内联在 HTML 里，
/// 没有 regex 依赖，直接按标记切。
fn extract_after<'a>(haystack: &'a str, marker: &str) -> Option<&'a str> {
    let start = haystack.find(marker)? + marker.len();
    Some(&haystack[start..])
}

fn take_quoted(value_start: &str) -> Option<&str> {
    // 调用方已经把左引号消费掉了，这里只需要截到下一个引号
    let end = value_start.find('"')?;
    let value = &value_start[..end];
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

fn parse_abuse(body: &str) -> Option<(String, String, Duration)> {
    let rest = extract_after(body, "params_AbusePreventionHelper")?;
    let open = rest.find('[')?;
    let close = rest[open..].find(']')? + open;
    let inner = &rest[open + 1..close];
    let parts: Vec<&str> = inner.split(',').collect();
    if parts.len() < 3 {
        return None;
    }
    let key = parts[0].trim().trim_matches('"').to_string();
    let token = parts[1].trim().trim_matches('"').to_string();
    let ttl_ms: u64 = parts[2].trim().parse().ok()?;
    if key.is_empty() || token.is_empty() {
        return None;
    }
    let ttl = Duration::from_millis(ttl_ms)
        .saturating_sub(Duration::from_secs(60))
        .min(SESSION_MAX_AGE);
    Some((key, token, ttl))
}

fn base_origin(page: &str) -> String {
    let fallback = || "https://cn.bing.com".to_string();
    let url = match reqwest::Url::parse(page) {
        Ok(url) => url,
        Err(_) => return fallback(),
    };
    let host = match url.host_str() {
        Some(host) => host,
        None => return fallback(),
    };
    match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    }
}

/// 按行聚合成不超过 `MAX_CHUNK_CHARS` 的块；单行本身超限时按字符硬切，
/// 保证不会把多字节字符截断。
fn split_chunks(text: &str) -> Vec<String> {
    if text.chars().count() <= MAX_CHUNK_CHARS {
        return vec![text.to_string()];
    }

    let mut pieces: Vec<String> = Vec::new();
    for line in text.split('\n') {
        if line.chars().count() <= MAX_CHUNK_CHARS {
            pieces.push(line.to_string());
            continue;
        }
        let mut buf = String::new();
        let mut count = 0usize;
        for ch in line.chars() {
            if count == MAX_CHUNK_CHARS {
                pieces.push(std::mem::take(&mut buf));
                count = 0;
            }
            buf.push(ch);
            count += 1;
        }
        if !buf.is_empty() {
            pieces.push(buf);
        }
    }

    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut count = 0usize;
    for piece in pieces {
        let piece_len = piece.chars().count();
        if count > 0 && count + 1 + piece_len > MAX_CHUNK_CHARS {
            chunks.push(std::mem::take(&mut current));
            count = 0;
        }
        if count > 0 {
            current.push('\n');
            count += 1;
        }
        current.push_str(&piece);
        count += piece_len;
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    if chunks.is_empty() {
        chunks.push(text.to_string());
    }
    chunks
}

async fn fetch_session(client: &reqwest::Client, page: &str) -> Result<Session> {
    let resp = client
        .get(page)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(reqwest::header::ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9,en;q=0.8")
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|e| PebbleError::Translate(format!("Bing session request failed: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        return Err(PebbleError::Translate(format!(
            "Bing session error {status}"
        )));
    }

    let body = resp
        .text()
        .await
        .map_err(|e| PebbleError::Translate(format!("Bing session read failed: {e}")))?;

    let ig = extract_after(&body, "IG:\"")
        .and_then(take_quoted)
        .map(|s| s.to_string())
        .ok_or_else(|| PebbleError::Translate("Bing IG token not found".to_string()))?;

    let (key, token, ttl) = parse_abuse(&body)
        .ok_or_else(|| PebbleError::Translate("Bing abuse token not found".to_string()))?;

    Ok(Session {
        ig,
        key,
        token,
        expires_at: Instant::now() + ttl,
    })
}

fn bing_lang(code: &str) -> String {
    let trimmed = code.trim().to_lowercase();
    if trimmed.is_empty() || trimmed == "auto" || trimmed == "autodetect" || trimmed == "auto-detect" {
        return "auto-detect".to_string();
    }
    match trimmed.as_str() {
        "zh" | "zh-cn" | "zh-hans" | "chs" => "zh-Hans".to_string(),
        "zh-tw" | "zh-hant" | "cht" => "zh-Hant".to_string(),
        "ja" | "jp" => "ja".to_string(),
        "ko" | "kr" => "ko".to_string(),
        other if other.starts_with("zh") => "zh-Hans".to_string(),
        other if other.starts_with("en") => "en".to_string(),
        _ => trimmed,
    }
}

fn pick_translation(json: &serde_json::Value) -> Option<String> {
    let first = json.as_array()?.first()?;
    let text = first.get("translations")?.as_array()?.first()?.get("text")?.as_str()?;
    if text.trim().is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

async fn request_translation(
    client: &reqwest::Client,
    page: &str,
    session: &Session,
    text: &str,
    from: &str,
    to: &str,
) -> Result<String> {
    let origin = base_origin(page);
    let iid = IID.fetch_add(1, Ordering::Relaxed);
    let url = format!(
        "{origin}/ttranslatev3?isVertical=1&IG={}&IID=translator.{iid}.1",
        session.ig
    );

    let resp = client
        .post(&url)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(reqwest::header::REFERER, page)
        .header(reqwest::header::ORIGIN, origin)
        .timeout(REQUEST_TIMEOUT)
        .form(&[
            ("fromLang", bing_lang(from)),
            ("to", bing_lang(to)),
            ("text", text.to_string()),
            ("token", session.token.clone()),
            ("key", session.key.clone()),
        ])
        .send()
        .await
        .map_err(|e| PebbleError::Translate(format!("Bing request failed: {e}")))?;

    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| PebbleError::Translate(format!("Bing response read failed: {e}")))?;

    if !status.is_success() {
        return Err(PebbleError::Translate(format!("Bing error {status}: {body}")));
    }

    let json: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| PebbleError::Translate(format!("Bing parse failed: {e}: {body}")))?;

    pick_translation(&json).ok_or_else(|| {
        PebbleError::Translate(format!("Bing returned no translation: {body}"))
    })
}

async fn translate_chunks(
    client: &reqwest::Client,
    page: &str,
    session: &Session,
    chunks: &[String],
    from: &str,
    to: &str,
) -> Result<String> {
    let mut parts: Vec<String> = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        if chunk.trim().is_empty() {
            parts.push(String::new());
            continue;
        }
        parts.push(request_translation(client, page, session, chunk, from, to).await?);
    }
    Ok(parts.join("\n"))
}

pub async fn translate(
    client: &reqwest::Client,
    endpoint: Option<&str>,
    text: &str,
    from: &str,
    to: &str,
) -> Result<TranslateResult> {
    let page = endpoint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PAGE);
    let chunks = split_chunks(text);

    if let Some(session) = cached_session() {
        match translate_chunks(client, page, &session, &chunks, from, to).await {
            Ok(translated) => {
                return Ok(TranslateResult {
                    segments: build_segments(text, &translated),
                    translated,
                })
            }
            Err(_) => clear_session(),
        }
    }

    let session = fetch_session(client, page).await?;
    let translated = translate_chunks(client, page, &session, &chunks, from, to).await?;
    store_session(session);

    Ok(TranslateResult {
        segments: build_segments(text, &translated),
        translated,
    })
}
