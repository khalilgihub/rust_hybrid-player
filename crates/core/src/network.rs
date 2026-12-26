use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use url::Url;

const MAX_NETWORK_URL_LENGTH: usize = 4096;

fn is_private_ipv4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    a == 0
        || a == 10
        || (a == 100 && (64..=127).contains(&b))
        || a == 127
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 0 && c == 0) // 192.0.0.0/24
        || (a == 192 && b == 168)
        || (a == 198 && matches!(b, 18 | 19)) // 198.18.0.0/15
        || a >= 224 // 224.0.0.0/4 multicast, 240.0.0.0/4 reserved
}

fn embedded_ipv4_in_ipv6(v6: Ipv6Addr) -> Option<Ipv4Addr> {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return Some(mapped);
    }
    let s = v6.segments();
    let last32 = Ipv4Addr::from(((s[6] as u32) << 16) | (s[7] as u32));
    // IPv4-compatible `::a.b.c.d` (deprecated). `::` and `::1` are classified earlier.
    if s[..6].iter().all(|&x| x == 0) && (s[6] != 0 || s[7] > 1) {
        return Some(last32);
    }
    // NAT64 well-known prefix `64:ff9b::/96`.
    if s[0] == 0x0064 && s[1] == 0xff9b && s[2..6].iter().all(|&x| x == 0) {
        return Some(last32);
    }
    // 6to4 `2002::/16` embeds the IPv4 address in segments 1 and 2.
    if s[0] == 0x2002 {
        return Some(Ipv4Addr::from(((s[1] as u32) << 16) | (s[2] as u32)));
    }
    None
}

fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_ipv4(v4),
        IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
                return true;
            }
            if let Some(embedded) = embedded_ipv4_in_ipv6(v6) {
                return is_private_ipv4(embedded);
            }
            let seg0 = v6.segments()[0];
            // Link-local fe80::/10 or Unique Local Address fc00::/7
            (seg0 & 0xffc0) == 0xfe80 || (seg0 & 0xfe00) == 0xfc00
        }
    }
}

fn resolve_host_addresses(host: &str) -> Option<Vec<IpAddr>> {
    use std::net::ToSocketAddrs;
    let addrs = (host, 0u16).to_socket_addrs().ok()?;
    let ips: Vec<IpAddr> = addrs.map(|addr| addr.ip()).collect();
    if ips.is_empty() {
        None
    } else {
        Some(ips)
    }
}

fn is_private_host(host: &str, resolve: &dyn Fn(&str) -> Option<Vec<IpAddr>>) -> bool {
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_private_ip(ip);
    }
    match resolve(host) {
        // Any resolved private/loopback/link-local/reserved address makes the host private.
        Some(addresses) if !addresses.is_empty() => addresses.iter().any(|ip| is_private_ip(*ip)),
        // Fail closed: if the host cannot be resolved now, still require confirmation
        // before handing the URL to mpv/yt-dlp (they may resolve it differently later).
        _ => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkUrlClassification {
    NotNetworkOrPublic,
    Private,
    Unresolved,
    NeedsDnsLookup,
}

fn parse_supported_network_url(value: &str) -> Option<Url> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > MAX_NETWORK_URL_LENGTH
        || value.encode_utf16().count() > MAX_NETWORK_URL_LENGTH
        || value.chars().any(char::is_whitespace)
    {
        return None;
    }

    let (_, rest) = value.split_once("://")?;
    if rest.is_empty() || rest.starts_with('/') {
        return None;
    }

    let parsed = Url::parse(value).ok()?;
    if !matches!(
        parsed.scheme(),
        "http" | "https" | "rtsp" | "rtmp" | "rtmps" | "srt"
    ) {
        return None;
    }
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    Some(parsed)
}

/// Validates and canonicalizes a network media URL using the exact same `url::Url`
/// parser and scheme/host gate as private-network SSRF classification.
pub fn normalize_supported_network_url(value: &str) -> Option<String> {
    let parsed = parse_supported_network_url(value)?;
    Some(parsed.as_str().to_string())
}

fn extract_supported_network_host(value: &str) -> Option<String> {
    let parsed = parse_supported_network_url(value)?;
    let host = parsed.host_str()?;
    Some(
        host.strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host)
            .trim_end_matches('.')
            .to_ascii_lowercase(),
    )
}

/// Pure lexical classification without performing any blocking DNS lookup.
pub fn classify_network_url_fast(value: &str) -> NetworkUrlClassification {
    let Some(host) = extract_supported_network_host(value) else {
        return NetworkUrlClassification::NotNetworkOrPublic;
    };
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return NetworkUrlClassification::Private;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return if is_private_ip(ip) {
            NetworkUrlClassification::Private
        } else {
            NetworkUrlClassification::NotNetworkOrPublic
        };
    }
    NetworkUrlClassification::NeedsDnsLookup
}

/// Classifies a stream URL including blocking DNS resolution (call off the UI thread).
/// Distinguishes private/local targets from unresolved hosts (e.g. offline DNS failure).
pub fn classify_network_url_blocking(value: &str) -> NetworkUrlClassification {
    let fast = classify_network_url_fast(value);
    if fast != NetworkUrlClassification::NeedsDnsLookup {
        return fast;
    }
    let Some(host) = extract_supported_network_host(value) else {
        return NetworkUrlClassification::NotNetworkOrPublic;
    };
    classify_host_with_resolver(&host, &resolve_host_addresses)
}

fn classify_host_with_resolver(
    host: &str,
    resolve: &dyn Fn(&str) -> Option<Vec<IpAddr>>,
) -> NetworkUrlClassification {
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return NetworkUrlClassification::Private;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return if is_private_ip(ip) {
            NetworkUrlClassification::Private
        } else {
            NetworkUrlClassification::NotNetworkOrPublic
        };
    }
    match resolve(host) {
        Some(addresses) if !addresses.is_empty() => {
            if addresses.iter().any(|ip| is_private_ip(*ip)) {
                NetworkUrlClassification::Private
            } else {
                NetworkUrlClassification::NotNetworkOrPublic
            }
        }
        _ => NetworkUrlClassification::Unresolved,
    }
}

/// Returns whether a supported stream URL points at a local or private address.
///
/// Invalid URLs, unsupported schemes, and URLs without a host are not considered private.
pub fn is_private_network_url(value: &str) -> bool {
    let Some(host) = extract_supported_network_host(value) else {
        return false;
    };
    is_private_host(&host, &resolve_host_addresses)
}

/// Maps a YouTube format height to the same label as Electron's `_mapQualityLabel`.
pub fn map_quality_label(height: &str) -> &'static str {
    let trimmed = height.trim();
    if trimmed.eq_ignore_ascii_case("audio") || trimmed.eq_ignore_ascii_case("audio only") {
        return "Audio only";
    }
    let token = trimmed.split_whitespace().next().unwrap_or(trimmed);
    if token.eq_ignore_ascii_case("4k")
        || token.eq_ignore_ascii_case("2160")
        || token.eq_ignore_ascii_case("2160p")
    {
        return "4K";
    }
    if token.eq_ignore_ascii_case("8k")
        || token.eq_ignore_ascii_case("4320")
        || token.eq_ignore_ascii_case("4320p")
    {
        return "8K";
    }

    let numeric_str = token.strip_suffix(['p', 'P']).unwrap_or(token);
    let Ok(height_val) = numeric_str.parse::<f64>() else {
        return "Auto";
    };
    if !height_val.is_finite() || height_val <= 0.0 {
        return "Auto";
    }

    if height_val >= 3200.0 {
        "8K"
    } else if height_val >= 1800.0 {
        "4K"
    } else if height_val >= 1200.0 {
        "1440p (HD)"
    } else if height_val >= 900.0 {
        "1080p"
    } else if height_val >= 576.0 {
        "720p"
    } else if height_val >= 400.0 {
        "480p"
    } else if height_val >= 300.0 {
        "360p"
    } else if height_val >= 180.0 {
        "240p"
    } else {
        "144p"
    }
}

#[cfg(test)]
mod tests {
    use super::{
        is_private_host, is_private_network_url, map_quality_label, resolve_host_addresses,
    };

    #[test]
    fn detects_local_hostnames_case_insensitively_across_supported_schemes() {
        for scheme in ["http", "https", "rtsp", "rtmp", "rtmps", "srt"] {
            for host in [
                "localhost",
                "LOCALHOST",
                "localhost.",
                "media.localhost",
                "media.localhost.",
                "printer.local",
                "NAS.LOCAL",
            ] {
                let url = format!("{scheme}://{host}/stream");
                assert!(is_private_network_url(&url), "expected private: {url}");
            }
        }
    }

    #[test]
    fn rejects_public_and_lookalike_hostnames() {
        let public = |_host: &str| Some(vec!["93.184.216.34".parse().unwrap()]);
        for host in [
            "example.com",
            "localhost.example.com",
            "notlocalhost",
            "local",
            "example.local.example",
            "my-localhost",
        ] {
            assert!(!is_private_host(host, &public), "expected public: {host}");
        }
    }

    #[test]
    fn resolves_hostnames_and_fails_closed_on_resolution_failure() {
        let to_loopback = |_host: &str| Some(vec!["127.0.0.1".parse().unwrap()]);
        assert!(is_private_host("localtest.me", &to_loopback));
        assert!(is_private_host("127.0.0.1.nip.io", &to_loopback));
        let mixed = |_host: &str| {
            Some(vec![
                "93.184.216.34".parse().unwrap(),
                "10.0.0.5".parse().unwrap(),
            ])
        };
        assert!(is_private_host("dual.example", &mixed));
        let unresolved = |_host: &str| None;
        assert!(is_private_host("router", &unresolved));
        let empty = |_host: &str| Some(Vec::new());
        assert!(is_private_host("empty.example", &empty));
        let _ = resolve_host_addresses;
    }

    #[test]
    fn detects_expanded_private_and_reserved_ranges() {
        for url in [
            "http://192.0.0.1/",
            "http://192.0.0.255/",
            "http://198.18.0.1/",
            "http://198.19.255.255/",
            "http://224.0.0.1/",
            "http://239.255.255.255/",
            "http://240.0.0.1/",
            "http://255.255.255.255/",
            "http://[::127.0.0.1]/",
            "http://[64:ff9b::127.0.0.1]/",
            "http://[64:ff9b::10.0.0.1]/",
            "http://[2002:7f00:1::]/",
            "http://[2002:0a00:0001::]/",
        ] {
            assert!(is_private_network_url(url), "expected private: {url}");
        }

        for url in [
            "http://192.0.1.0/",
            "http://198.17.255.255/",
            "http://198.20.0.0/",
            "http://223.255.255.255/",
            "http://[64:ff9b::8.8.8.8]/",
            "http://[2002:0808:0808::]/",
        ] {
            assert!(!is_private_network_url(url), "expected public: {url}");
        }
    }

    #[test]
    fn detects_loopback_and_all_private_ipv4_ranges() {
        for url in [
            "http://0.0.0.0/",
            "http://0.1.2.3/",
            "http://127.0.0.1/",
            "http://127.255.255.254:8080/",
            "http://10.0.0.1/",
            "http://10.255.255.255/",
            "http://100.64.0.1/",
            "http://100.127.255.254/",
            "http://172.16.0.1/",
            "http://172.31.255.255/",
            "http://192.168.0.1/",
            "http://192.168.255.255/",
            "http://169.254.0.1/",
            "http://169.254.255.255/",
        ] {
            assert!(is_private_network_url(url), "expected private: {url}");
        }
    }

    #[test]
    fn rejects_ipv4_addresses_immediately_outside_private_boundaries() {
        for url in [
            "http://9.255.255.255/",
            "http://11.0.0.0/",
            "http://100.63.255.255/",
            "http://100.128.0.0/",
            "http://126.255.255.255/",
            "http://128.0.0.0/",
            "http://172.15.255.255/",
            "http://172.32.0.0/",
            "http://192.167.255.255/",
            "http://192.169.0.0/",
            "http://169.253.255.255/",
            "http://169.255.0.0/",
            "http://8.8.8.8/",
        ] {
            assert!(!is_private_network_url(url), "expected public: {url}");
        }
    }

    #[test]
    fn detects_private_ipv6_ranges_and_ipv4_mapped_addresses() {
        for url in [
            "http://[::]/",
            "http://[::1]/",
            "http://[0:0:0:0:0:0:0:1]:8080/",
            "rtsp://[fe80::1]/camera",
            "srt://[FE80::abcd]:9000/",
            "http://[fe90::1]/",
            "http://[febf::1]/",
            "http://[fc00::1]/",
            "http://[fd12:3456:789a::1]/",
            "http://[FDFF::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:169.254.169.254]/",
            "http://[::ffff:10.0.0.1]/",
            "http://[::ffff:100.64.0.1]/",
            "http://[::ffff:0.0.0.0]/",
        ] {
            assert!(is_private_network_url(url), "expected private: {url}");
        }

        for url in [
            "http://[2001:db8::1]/",
            "http://[fbff::1]/",
            "http://[fec0::1]/",
            "http://[::ffff:8.8.8.8]/",
        ] {
            assert!(!is_private_network_url(url), "expected public: {url}");
        }
    }

    #[test]
    fn trims_input_and_ignores_credentials_ports_and_paths() {
        assert!(is_private_network_url(
            "  \thttps://user:password@LOCALHOST:8443/a/b?x=1#fragment\r\n"
        ));
        assert!(is_private_network_url("http://example.com@127.0.0.1/"));
        assert!(!is_private_network_url("http://127.0.0.1@8.8.8.8/"));
    }

    #[test]
    fn rejects_invalid_unsupported_empty_and_hostless_urls() {
        for url in [
            "",
            "   ",
            "not a url",
            "localhost/stream",
            "file:///C:/videos/movie.mp4",
            "ftp://localhost/file",
            "ws://localhost/socket",
            "javascript://localhost/alert",
            "http://[::1",
            "http://256.0.0.1/",
        ] {
            assert!(!is_private_network_url(url), "expected rejection: {url}");
        }
    }

    #[test]
    fn rejects_urls_over_the_electron_length_limit() {
        let long_path = "a".repeat(4096);
        assert!(!is_private_network_url(&format!(
            "http://localhost/{long_path}"
        )));

        let short_enough = format!("http://localhost/{}", "a".repeat(4096 - 17));
        assert_eq!(short_enough.encode_utf16().count(), 4096);
        assert!(is_private_network_url(&short_enough));
    }

    #[test]
    fn maps_audio_and_invalid_values_exactly() {
        assert_eq!(map_quality_label("audio"), "Audio only");
        assert_eq!(map_quality_label("Audio"), "Audio only");
        assert_eq!(map_quality_label("AUDIO"), "Audio only");
        assert_eq!(map_quality_label("audio "), "Audio only");
        assert_eq!(map_quality_label("audio only"), "Audio only");
        for value in [
            "auto",
            "",
            " ",
            "abc",
            "NaN",
            "Infinity",
            "-Infinity",
            "0",
            "-0",
            "-1",
            "-1080",
        ] {
            assert_eq!(map_quality_label(value), "Auto", "input: {value:?}");
        }
    }

    #[test]
    fn maps_quality_strings_with_p_or_k_suffix() {
        assert_eq!(map_quality_label("1080p"), "1080p");
        assert_eq!(map_quality_label("1080P"), "1080p");
        assert_eq!(map_quality_label("720p"), "720p");
        assert_eq!(map_quality_label("1440p"), "1440p (HD)");
        assert_eq!(map_quality_label("1440p (HD)"), "1440p (HD)");
        assert_eq!(map_quality_label("1080p (HD)"), "1080p");
        assert_eq!(map_quality_label("2160p"), "4K");
        assert_eq!(map_quality_label("4320p"), "8K");
        assert_eq!(map_quality_label("4k"), "4K");
        assert_eq!(map_quality_label("4K"), "4K");
        assert_eq!(map_quality_label("4K (UHD)"), "4K");
        assert_eq!(map_quality_label("8k"), "8K");
        assert_eq!(map_quality_label("8K"), "8K");
        assert_eq!(map_quality_label("8K (UHD)"), "8K");
    }

    #[test]
    fn maps_every_quality_threshold_and_just_below_each_boundary() {
        let cases = [
            ("3200", "8K"),
            ("4320", "8K"),
            ("3199.999", "4K"),
            ("1800", "4K"),
            ("2160", "4K"),
            ("1799.999", "1440p (HD)"),
            ("1200", "1440p (HD)"),
            ("1440", "1440p (HD)"),
            ("1199.999", "1080p"),
            ("900", "1080p"),
            ("1080", "1080p"),
            ("899.999", "720p"),
            ("576", "720p"),
            ("720", "720p"),
            ("575.999", "480p"),
            ("400", "480p"),
            ("480", "480p"),
            ("399.999", "360p"),
            ("300", "360p"),
            ("360", "360p"),
            ("299.999", "240p"),
            ("180", "240p"),
            ("240", "240p"),
            ("179.999", "144p"),
            ("144", "144p"),
            ("1", "144p"),
            ("0.001", "144p"),
        ];

        for (height, expected) in cases {
            assert_eq!(map_quality_label(height), expected, "input: {height}");
        }
    }

    #[test]
    fn parses_numeric_quality_strings_like_javascript_number() {
        assert_eq!(map_quality_label(" 1080 "), "1080p");
        assert_eq!(map_quality_label("+1200"), "1440p (HD)");
        assert_eq!(map_quality_label(".5"), "144p");
        assert_eq!(map_quality_label("1.8e3"), "4K");
        assert_eq!(map_quality_label("1e9999"), "Auto");
    }

    #[test]
    fn rejects_parser_differential_ssrf_urls_and_blocks_ipv6_multicast() {
        use super::{
            classify_network_url_fast, extract_supported_network_host,
            normalize_supported_network_url, NetworkUrlClassification,
        };
        // AUD-02: URLs rejected by url::Url must also fail normalize_supported_network_url
        for malformed in [
            "http://[fe80::1%25eth0]/stream",
            "http://[::1%25lo]:8080/secret",
            "rtsp://[fe80::1%25eth0]:554/cam",
            "rtsp://127.0.0.1:99999/cam",
            "https://example.com/has space",
            "https:///missing-host",
            "https://",
        ] {
            assert_eq!(
                normalize_supported_network_url(malformed),
                None,
                "malformed URL should be rejected: {malformed}"
            );
            assert_eq!(extract_supported_network_host(malformed), None);
        }

        // URLs with special password chars that url::Url accepts must still classify as Private
        assert_eq!(
            classify_network_url_fast("rtsp://user:p[a]ss@127.0.0.1:554/cam"),
            NetworkUrlClassification::Private
        );

        // Invariant: every URL accepted by normalize_supported_network_url extracts a host
        for valid in [
            "  HTTPS://www.youtube.com/watch?v=dQw4w9WgXcQ  ",
            "rtsp://192.168.1.10:554/stream",
            "rtmp://live.example.com/app/key",
            "rtmps://live.example.com:443/app",
            "srt://example.com:9000?mode=caller",
        ] {
            let norm = normalize_supported_network_url(valid).expect("valid URL");
            assert!(extract_supported_network_host(&norm).is_some());
        }

        // AUD-36: IPv6 multicast ff00::/8 is treated as private
        assert_eq!(
            classify_network_url_fast("http://[ff02::1]/"),
            NetworkUrlClassification::Private
        );
        assert!(is_private_network_url("http://[ff02::1]/"));
    }
}
