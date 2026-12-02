//! HTTP Range handling for streaming a found video to the webview (`preview://`).

/// Bytes served per response; the player asks again for the rest.
pub const MAX_CHUNK: u64 = 4 << 20;

/// Inclusive byte range to serve for a `Range` header on a file of `total` bytes, capped at
/// MAX_CHUNK. No header = from the start. None = unsatisfiable (416).
pub fn range(header: Option<&str>, total: u64) -> Option<(u64, u64)> {
    if total == 0 {
        return None;
    }
    let (start, end) = match header.and_then(|h| h.trim().strip_prefix("bytes=")) {
        None => (0, total - 1),
        Some(spec) => {
            let (a, b) = spec.split(',').next()?.split_once('-')?;
            match (a.trim(), b.trim()) {
                ("", n) => {
                    let n: u64 = n.parse().ok()?;
                    (total.saturating_sub(n), total - 1) // suffix: last n bytes
                }
                (s, e) => (s.parse().ok()?, if e.is_empty() { total - 1 } else { e.parse::<u64>().ok()?.min(total - 1) }),
            }
        }
    };
    (start <= end && start < total).then(|| (start, end.min(start + MAX_CHUNK - 1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(range(None, 100), Some((0, 99)));
        assert_eq!(range(Some("bytes=0-"), 100), Some((0, 99)));
        assert_eq!(range(Some("bytes=10-19"), 100), Some((10, 19)));
        assert_eq!(range(Some("bytes=90-500"), 100), Some((90, 99)));
        assert_eq!(range(Some("bytes=-30"), 100), Some((70, 99)));
        assert_eq!(range(Some("bytes=100-"), 100), None);
        assert_eq!(range(Some("bytes=abc"), 100), None);
        assert_eq!(range(Some("bytes=0-"), 0), None);
        assert_eq!(range(Some("bytes=0-"), 100 << 20), Some((0, MAX_CHUNK - 1)), "capped per response");
    }
}
