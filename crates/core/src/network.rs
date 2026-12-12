use std::net::{IpAddr, Ipv4Addr};
use url::Url;

const MAX_NETWORK_URL_LENGTH: usize = 4096;

fn is_private_ipv4(address: Ipv4Addr) -> bool {
    let [a, b, _, _] = address.octets();
    a == 0
        || a == 10
        || (a == 100 && (64..=127).contains(&b))
        || a == 127
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
}

/// Returns whether a supported stream URL points at a local or private address.
///
/// Invalid URLs, unsupported schemes, and URLs without a host are not considered private.
pub fn is_private_network_url(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() || value.encode_utf16().count() > MAX_NETWORK_URL_LENGTH {
        return false;
    }

    let Ok(parsed) = Url::parse(value) else {
        return false;
    };
    if !matches!(
        parsed.scheme(),
        "http" | "https" | "rtsp" | "rtmp" | "rtmps" | "srt" | "ytdl"
    ) {
        return false;
    }

    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
        .trim_end_matches('.')
        .to_ascii_lowercase();

    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return true;
    }

    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => is_private_ipv4(v4),
        Ok(IpAddr::V6(v6)) => {
            if v6.is_loopback() || v6.is_unspecified() {
                return true;
            }
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_private_ipv4(mapped);
            }
            let seg0 = v6.segments()[0];
            // Link-local fe80::/10 or Unique Local Address fc00::/7
            (seg0 & 0xffc0) == 0xfe80 || (seg0 & 0xfe00) == 0xfc00
        }
        Err(_) => false,
    }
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
    use super::{is_private_network_url, map_quality_label};

    #[test]
    fn detects_local_hostnames_case_insensitively_across_supported_schemes() {
        for scheme in ["http", "https", "rtsp", "rtmp", "rtmps", "srt", "ytdl"] {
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
        for url in [
            "https://example.com/video",
            "https://localhost.example.com/video",
            "https://notlocalhost/video",
            "https://local/video",
            "https://example.local.example/video",
            "https://my-localhost/video",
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
        assert!(!is_private_network_url("http://127.0.0.1@example.com/"));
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
            "http:///missing-host",
            "rtmp:///missing-host",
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
}
