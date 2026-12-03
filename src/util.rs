use rand::Rng;

/// 32 random bytes as hex, for bearer tokens and nonces.
pub fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// File keys a figma.com URL points at: the file's own key and, for a branch,
/// the branch key last (a branch is a file of its own).
pub fn file_keys_of_url(url: &str) -> Vec<String> {
    let Ok(parsed) = url::Url::parse(url) else { return Vec::new() };
    let host = parsed.host_str().unwrap_or("");
    if !(host == "figma.com" || host.ends_with(".figma.com")) {
        return Vec::new();
    }
    let segs: Vec<&str> = parsed.path_segments().map(|s| s.collect()).unwrap_or_default();
    const KINDS: &[&str] = &[
        "file", "design", "board", "slides", "proto", "site", "make", "buzz", "deck", "jam",
    ];
    let mut out = Vec::new();
    if segs.len() >= 2 && KINDS.contains(&segs[0]) && !segs[1].is_empty() && segs[1] != "new" {
        out.push(segs[1].to_string());
        if segs.len() >= 4 && segs[2] == "branch" && !segs[3].is_empty() {
            out.push(segs[3].to_string());
        }
    }
    out
}

pub fn is_figma_url(url: &str) -> bool {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h == "figma.com" || h.ends_with(".figma.com")))
        .unwrap_or(false)
}

/// `figma://file/KEY/...` → `https://www.figma.com/file/KEY/...`.
pub fn normalize_open_url(arg: &str) -> Option<String> {
    if let Some(rest) = arg.strip_prefix("figma://") {
        return Some(format!("https://www.figma.com/{}", rest.trim_start_matches('/')));
    }
    if arg.starts_with("https://") && is_figma_url(arg) {
        return Some(arg.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(file_keys_of_url("https://www.figma.com/design/abc123/Name?node-id=1-2"), ["abc123"]);
        assert_eq!(
            file_keys_of_url("https://www.figma.com/design/abc/branch/br1/Name"),
            ["abc", "br1"]
        );
        assert!(file_keys_of_url("https://www.figma.com/files/recents").is_empty());
        assert!(file_keys_of_url("https://www.figma.com/design/new").is_empty());
        assert!(file_keys_of_url("https://evil.com/design/abc").is_empty());
    }

    #[test]
    fn open_urls() {
        assert_eq!(
            normalize_open_url("figma://file/abc/x").as_deref(),
            Some("https://www.figma.com/file/abc/x")
        );
        assert_eq!(normalize_open_url("https://example.com"), None);
    }
}
