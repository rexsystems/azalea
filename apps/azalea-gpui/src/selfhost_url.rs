//! lib/selfhostUrl.ts: API and web URLs from one self-hosted server address.

/// RexSystems Cloud: the hosted server that speaks this same sync API.
pub const REXSYSTEMS_CLOUD_URL: &str = "https://azalea-cloud.rexsystems.me";

pub struct SelfHostUrls {
    pub base_url: String,
    pub web_url: Option<String>,
}

fn is_private_ipv4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4
        || parts
            .iter()
            .any(|p| p.is_empty() || p.len() > 3 || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let o: Vec<u32> = parts.iter().map(|p| p.parse().unwrap_or(999)).collect();
    if o.iter().any(|n| *n > 255) {
        return false;
    }
    o[0] == 10
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 100 && (64..=127).contains(&o[1]))
}

/// resolveSelfHostUrls
pub fn resolve(input: &str) -> Result<SelfHostUrls, String> {
    let mut raw = input.trim().trim_end_matches('/').to_string();
    if raw.is_empty() {
        return Err("Enter your server URL.".into());
    }
    let scheme_re = regex::Regex::new(r"(?i)^[a-z][a-z\d+.-]*://").unwrap();
    let explicit = scheme_re.is_match(&raw);
    let lower = raw.to_ascii_lowercase();
    if explicit && !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("Use an http:// or https:// server URL.".into());
    }
    if !explicit {
        raw = format!("https://{raw}");
    }
    let mut url = url::Url::parse(&raw).map_err(|_| "Invalid server URL.".to_string())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "Server URLs must not contain credentials, query parameters or fragments.".into(),
        );
    }
    let host = url
        .host_str()
        .unwrap_or("")
        .to_ascii_lowercase()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let ula = regex::Regex::new(r"(?i)^(?:fc|fd)[\da-f:]+$").unwrap();
    let is_local = host == "localhost"
        || host == "127.0.0.1"
        || host == "::1"
        || ula.is_match(&host)
        || host.ends_with(".local")
        || is_private_ipv4(&host);
    if !explicit && is_local {
        let _ = url.set_scheme("http");
    }
    if url.scheme() == "http" && !is_local {
        return Err(
            "Use https:// for a public server. http:// is only allowed for localhost / LAN addresses.".into(),
        );
    }
    let origin = url.origin().ascii_serialization();
    let path = url.path().trim_end_matches('/').to_string();
    let port = url.port().map(|p| p.to_string()).unwrap_or_default();
    if path == "/api" || path.ends_with("/api") || (!path.is_empty() && path != "/") {
        return Ok(SelfHostUrls {
            base_url: format!("{origin}{path}"),
            web_url: Some(origin),
        });
    }
    if port == "9843" {
        return Ok(SelfHostUrls {
            base_url: format!("{origin}/api"),
            web_url: Some(origin),
        });
    }
    if is_local || port == "9482" || port == "8787" {
        return Ok(SelfHostUrls {
            base_url: origin,
            web_url: None,
        });
    }
    Ok(SelfHostUrls {
        base_url: format!("{origin}/api"),
        web_url: Some(origin),
    })
}

#[cfg(test)]
mod tests {
    use super::{resolve, REXSYSTEMS_CLOUD_URL};

    #[test]
    fn cases() {
        let r = resolve("sync.example.com").unwrap();
        assert_eq!(r.base_url, "https://sync.example.com/api");
        assert_eq!(r.web_url.as_deref(), Some("https://sync.example.com"));
        let r = resolve("192.168.1.5:9482").unwrap();
        assert_eq!(r.base_url, "http://192.168.1.5:9482");
        assert!(r.web_url.is_none());
        let r = resolve("https://x.org/api/").unwrap();
        assert_eq!(r.base_url, "https://x.org/api");
        let r = resolve("https://x.org:9843").unwrap();
        assert_eq!(r.base_url, "https://x.org:9843/api");
        assert!(resolve("http://example.com").is_err());
        assert!(resolve("ftp://x").is_err());
        assert!(resolve("https://u:p@x.org").is_err());
    }

    #[test]
    fn rexsystems_cloud() {
        // The Cloud serves the sync API under /api and the dashboard at the root.
        let r = resolve(REXSYSTEMS_CLOUD_URL).unwrap();
        assert_eq!(r.base_url, "https://azalea-cloud.rexsystems.me/api");
        assert_eq!(
            r.web_url.as_deref(),
            Some("https://azalea-cloud.rexsystems.me")
        );
    }
}
