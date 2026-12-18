//! Recognising QR payloads scanned by the Android camera.
//!
//! Two formats are understood:
//! * ShubGO smart link (protocols #1 and #3 in a single QR code):
//!   `http://192.168.49.1:8080/s/<TOKEN>?p=shubgo_v1&tcp=9000&ssid=<SSID>&pass=<PASS>&pub=<X25519_PUBKEY>`
//! * Google Quick Share QR:
//!   `https://quickshare.google/qrcode#key=<base64url>`

use std::collections::HashMap;

use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use base64::Engine;

use shubgo_fast::proto_fast::{DEFAULT_TCP_PORT, PROTOCOL_PARAM};
use shubgo_web::DEFAULT_WEB_PORT;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrPayload {
    ShubGoSmartLink {
        host: String,
        web_port: u16,
        token: String,
        tcp_port: u16,
        ssid: Option<String>,
        pass: Option<String>,
        public_key: Option<String>,
    },
    /// Raw bytes of the Quick Share `key` fragment (handed to UKEY2 in stage 2).
    QuickShareKey {
        key: Vec<u8>,
    },
}

impl QrPayload {
    pub fn kind(&self) -> crate::events::QrKind {
        match self {
            QrPayload::ShubGoSmartLink { .. } => crate::events::QrKind::ShubGoSmartLink,
            QrPayload::QuickShareKey { .. } => crate::events::QrKind::QuickShare,
        }
    }

    pub fn summary(&self) -> String {
        match self {
            QrPayload::ShubGoSmartLink {
                host,
                web_port,
                tcp_port,
                ..
            } => format!("ShubGO {host}:{web_port}, TCP {tcp_port}"),
            QrPayload::QuickShareKey { key } => {
                format!("Quick Share key ({} bytes)", key.len())
            }
        }
    }
}

/// Dispatches the scanned text to the right parser.
pub fn parse_qr_payload(raw: &str) -> Result<QrPayload, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Empty QR payload".to_string());
    }

    let parts = split_url(trimmed)?;
    if is_quickshare_qr(&parts) {
        return parse_quickshare_qr(trimmed);
    }
    if parts.path.starts_with("/s/") {
        return parse_shubgo_link(trimmed);
    }
    Err("Unsupported QR code".to_string())
}

struct UrlParts {
    host: String,
    port: u16,
    path: String,
    query: String,
    fragment: String,
}

fn split_url(raw: &str) -> Result<UrlParts, String> {
    let (scheme, rest) = raw
        .split_once("://")
        .ok_or_else(|| "QR payload is not a URL".to_string())?;
    let default_port = match scheme.to_ascii_lowercase().as_str() {
        "http" => 80,
        "https" => 443,
        _ => return Err("Unsupported URL scheme".to_string()),
    };

    let (authority, after) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err("URL has no host".to_string());
    }

    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => {
            let port = p
                .parse::<u16>()
                .map_err(|_| "Invalid port in URL".to_string())?;
            (h.to_string(), port)
        }
        None => (authority.to_string(), default_port),
    };

    let (before_fragment, fragment) = match after.split_once('#') {
        Some((a, b)) => (a, b.to_string()),
        None => (after, String::new()),
    };
    let (path, query) = match before_fragment.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (before_fragment.to_string(), String::new()),
    };

    Ok(UrlParts {
        host,
        port,
        path,
        query,
        fragment,
    })
}

fn parse_query(query: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        out.insert(percent_decode(k), percent_decode(v));
    }
    out
}

/// Parses the ShubGO smart link (protocols #1 + #3).
pub fn parse_shubgo_link(raw: &str) -> Result<QrPayload, String> {
    let parts = split_url(raw.trim())?;
    let token = parts
        .path
        .strip_prefix("/s/")
        .ok_or_else(|| "ShubGO link has no session token".to_string())?;
    if token.is_empty() || token.contains('/') {
        return Err("Invalid session token in ShubGO link".to_string());
    }

    let query = parse_query(&parts.query);
    match query.get("p").map(String::as_str) {
        Some(PROTOCOL_PARAM) => {}
        Some(other) => return Err(format!("Unsupported ShubGO protocol version: {other}")),
        None => return Err("ShubGO link has no protocol marker (p=)".to_string()),
    }

    let tcp_port = match query.get("tcp") {
        Some(v) => v
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| "Invalid TCP port in ShubGO link".to_string())?,
        None => DEFAULT_TCP_PORT,
    };

    let public_key = match query.get("pub") {
        Some(v) if is_valid_x25519_hex(v) => Some(v.to_ascii_lowercase()),
        Some(_) => return Err("Invalid X25519 public key in ShubGO link".to_string()),
        None => None,
    };

    let non_empty = |key: &str| {
        query
            .get(key)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };

    Ok(QrPayload::ShubGoSmartLink {
        host: parts.host,
        web_port: if parts.port == 0 { DEFAULT_WEB_PORT } else { parts.port },
        token: percent_decode(token),
        tcp_port,
        ssid: non_empty("ssid"),
        pass: non_empty("pass"),
        public_key,
    })
}

/// Parses `https://quickshare.google/qrcode#key=<base64url>`.
pub fn parse_quickshare_qr(raw: &str) -> Result<QrPayload, String> {
    let parts = split_url(raw.trim())?;
    if !is_quickshare_qr(&parts) {
        return Err("Not a Quick Share QR code".to_string());
    }

    let key_value = parts
        .fragment
        .strip_prefix("key=")
        .or_else(|| {
            parts
                .fragment
                .split('&')
                .find_map(|pair| pair.strip_prefix("key="))
        })
        .ok_or_else(|| "Quick Share QR has no key".to_string())?;

    let decoded = URL_SAFE_NO_PAD
        .decode(percent_decode(key_value))
        .or_else(|_| STANDARD_NO_PAD.decode(percent_decode(key_value)))
        .or_else(|_| URL_SAFE_NO_PAD.decode(key_value))
        .map_err(|_| "Quick Share key is not valid base64url".to_string())?;

    if decoded.is_empty() {
        return Err("Quick Share key is empty".to_string());
    }

    Ok(QrPayload::QuickShareKey { key: decoded })
}

fn is_quickshare_qr(parts: &UrlParts) -> bool {
    let host = parts.host.to_ascii_lowercase();
    (host == "quickshare.google" || host.ends_with(".quickshare.google"))
        && parts.path == "/qrcode"
        && parts.fragment.starts_with("key=")
}

fn is_valid_x25519_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Builds the single smart QR link for protocols #1 + #3.
pub fn build_smart_link(
    host_ip: &str,
    web_port: u16,
    token: &str,
    tcp_port: u16,
    ssid: &str,
    pass: &str,
    public_key_hex: &str,
) -> String {
    format!(
        "http://{host_ip}:{web_port}/s/{token}?p={PROTOCOL_PARAM}&tcp={tcp_port}&ssid={}&pass={}&pub={}",
        percent_encode(ssid),
        percent_encode(pass),
        percent_encode(public_key_hex),
    )
}

fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b':' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUB: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn round_trips_smart_link() {
        let url = build_smart_link("192.168.49.1", 8080, "abcTOKEN", 9000, "ShubGO 5G", "p@ss&1", PUB);
        let parsed = parse_qr_payload(&url).unwrap();
        assert_eq!(
            parsed,
            QrPayload::ShubGoSmartLink {
                host: "192.168.49.1".to_string(),
                web_port: 8080,
                token: "abcTOKEN".to_string(),
                tcp_port: 9000,
                ssid: Some("ShubGO 5G".to_string()),
                pass: Some("p@ss&1".to_string()),
                public_key: Some(PUB.to_string()),
            }
        );
    }

    #[test]
    fn rejects_unknown_protocol_version() {
        let err = parse_qr_payload("http://10.0.0.1:8080/s/tok?p=other&tcp=9000").unwrap_err();
        assert!(err.contains("protocol"));
    }

    #[test]
    fn parses_quickshare_qr() {
        let key = URL_SAFE_NO_PAD.encode(b"quickshare-key-bytes");
        let url = format!("https://quickshare.google/qrcode#key={key}");
        let parsed = parse_qr_payload(&url).unwrap();
        assert_eq!(
            parsed,
            QrPayload::QuickShareKey {
                key: b"quickshare-key-bytes".to_vec()
            }
        );
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_qr_payload("hello world").is_err());
        assert!(parse_qr_payload("").is_err());
    }
}
