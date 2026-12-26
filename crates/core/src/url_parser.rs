use crate::error::CoreError;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExternalBackend {
    S3,
    Http,
    Fs,
}

impl ExternalBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::S3 => "s3",
            Self::Http => "http",
            Self::Fs => "fs",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ParsedAssetUrl {
    pub backend: ExternalBackend,
    pub bucket: String,
    pub region: String,
    pub endpoint: String,
    pub path: String,
    pub is_prefix: bool,
    pub is_presigned: bool,
}

static S3_HOST_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^([a-z0-9.-]+)\.s3(?:\.([a-z0-9-]+))?\.amazonaws\.com$").unwrap()
});

fn parse_local_fs_path(trimmed: &str) -> ParsedAssetUrl {
    let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        format!("{}/{}", home, rest)
    } else {
        trimmed.to_string()
    };
    let is_prefix = expanded.ends_with('/') || std::path::Path::new(&expanded).is_dir();
    ParsedAssetUrl {
        backend: ExternalBackend::Fs,
        bucket: String::new(),
        region: String::new(),
        endpoint: String::new(),
        path: expanded,
        is_prefix,
        is_presigned: false,
    }
}

fn is_sensitive_query_param(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "x-amz-signature"
            | "x-amz-credential"
            | "x-amz-security-token"
            | "signature"
            | "awsaccesskeyid"
            | "googleaccessid"
            | "x-goog-signature"
            | "x-goog-credential"
            | "sig"
            | "token"
            | "access_token"
            | "api_key"
            | "apikey"
            | "key"
            | "secret"
    )
}

/// Strip sensitive signing/credential query parameters and embedded passwords from HTTP(S) URLs
/// before persisting asset metadata into Control Plane OpLog, SQLite, or Snapshots.
pub fn strip_presigned_url_query(raw: &str) -> String {
    let trimmed = raw.trim();
    let Ok(mut url) = Url::parse(trimmed) else {
        return raw.to_string();
    };
    if !matches!(url.scheme(), "http" | "https") {
        return raw.to_string();
    }
    let has_sensitive_query = url
        .query_pairs()
        .any(|(k, _)| is_sensitive_query_param(&k));
    let has_userinfo = !url.username().is_empty() || url.password().is_some();
    if !has_sensitive_query && !has_userinfo {
        return raw.to_string();
    }
    if has_sensitive_query {
        url.set_query(None);
    }
    if has_userinfo {
        let _ = url.set_username("");
        let _ = url.set_password(None);
    }
    url.to_string()
}

fn parse_http_url(url: &Url, trimmed: &str) -> ParsedAssetUrl {
    let host = url.host_str().unwrap_or_default().to_lowercase();
    let path = url.path().trim_start_matches('/').to_string();
    let is_presigned = url
        .query_pairs()
        .any(|(k, _)| is_sensitive_query_param(&k));
    if is_presigned {
        return ParsedAssetUrl {
            backend: ExternalBackend::Http,
            bucket: host,
            region: String::new(),
            endpoint: format!("{}://{}", url.scheme(), url.host_str().unwrap_or_default()),
            path: trimmed.to_string(),
            is_prefix: false,
            is_presigned: true,
        };
    }
    if let Some(caps) = S3_HOST_RE.captures(&host) {
        let bucket = caps[1].to_string();
        let region = caps
            .get(2)
            .map(|m| m.as_str().to_string())
            .unwrap_or_else(|| "us-east-1".to_string());
        let endpoint = format!("https://s3.{}.amazonaws.com", region);
        return ParsedAssetUrl {
            backend: ExternalBackend::S3,
            bucket,
            region,
            endpoint,
            is_prefix: path.is_empty() || path.ends_with('/'),
            path,
            is_presigned: false,
        };
    }
    ParsedAssetUrl {
        backend: ExternalBackend::Http,
        bucket: host.clone(),
        region: String::new(),
        endpoint: format!("{}://{}", url.scheme(), host),
        path: trimmed.to_string(),
        is_prefix: false,
        is_presigned: false,
    }
}

pub fn parse_external_url(raw: &str) -> Result<ParsedAssetUrl, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidUrl("empty source_url".to_string()));
    }
    if trimmed.starts_with('/') || trimmed.starts_with("./") || trimmed.starts_with("~/") {
        return Ok(parse_local_fs_path(trimmed));
    }

    let url = Url::parse(trimmed).map_err(|e| CoreError::InvalidUrl(e.to_string()))?;
    match url.scheme() {
        "file" => {
            let path = url
                .to_file_path()
                .map_err(|_| CoreError::InvalidUrl(format!("invalid file URL: {}", trimmed)))?;
            let path_str = path.to_string_lossy().to_string();
            let is_prefix = path_str.ends_with('/') || path.is_dir();
            Ok(ParsedAssetUrl {
                backend: ExternalBackend::Fs,
                bucket: String::new(),
                region: String::new(),
                endpoint: String::new(),
                path: path_str,
                is_prefix,
                is_presigned: false,
            })
        }
        "s3" => {
            let bucket = url
                .host_str()
                .ok_or_else(|| CoreError::InvalidUrl("s3:// missing bucket".to_string()))?
                .to_string();
            let path = url.path().trim_start_matches('/').to_string();
            Ok(ParsedAssetUrl {
                backend: ExternalBackend::S3,
                bucket,
                region: String::new(),
                endpoint: String::new(),
                is_prefix: path.is_empty() || path.ends_with('/'),
                path,
                is_presigned: false,
            })
        }
        "http" | "https" => Ok(parse_http_url(&url, trimmed)),
        other => Err(CoreError::InvalidUrl(format!("unsupported scheme: {}", other))),
    }
}

/// Derive a clean logical asset URI from a parsed external URL when caller omits `uri`.
pub fn derive_asset_uri(parsed: &ParsedAssetUrl) -> String {
    let clean_http_path;
    let effective_path = if parsed.backend == ExternalBackend::Http {
        let stripped = strip_presigned_url_query(&parsed.path);
        clean_http_path = Url::parse(&stripped)
            .ok()
            .map(|u| u.path().trim_start_matches('/').to_string())
            .unwrap_or(stripped);
        clean_http_path.as_str()
    } else {
        parsed.path.as_str()
    };
    let raw_slug = if parsed.backend == ExternalBackend::Fs {
        std::path::Path::new(effective_path)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "local-asset".to_string())
    } else if !effective_path.is_empty() {
        effective_path
            .trim_end_matches('/')
            .replace('/', "-")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect::<String>()
    } else {
        parsed.bucket.clone()
    };
    let slug = raw_slug.trim_matches('-').to_lowercase();
    let slug = if slug.is_empty() {
        "asset".to_string()
    } else {
        slug
    };
    let scheme = if parsed.is_prefix { "dataset" } else { "asset" };
    let ns = if parsed.bucket.is_empty() {
        parsed.backend.as_str().to_string()
    } else {
        parsed.bucket.clone()
    };
    format!("{}://{}/{}", scheme, ns, slug)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_s3_and_local_paths() {
        let p = parse_external_url("s3://data-bucket/metrics/v1/").unwrap();
        assert_eq!(p.backend, ExternalBackend::S3);
        assert_eq!(p.bucket, "data-bucket");
        assert_eq!(p.path, "metrics/v1/");
        assert!(p.is_prefix);

        let s3 = parse_external_url("s3://my-bucket/data/a.parquet").unwrap();
        assert_eq!(s3.backend, ExternalBackend::S3);
        assert_eq!(s3.bucket, "my-bucket");
        assert_eq!(s3.path, "data/a.parquet");
        assert!(!s3.is_prefix);

        let fs = parse_external_url("file:///tmp/test-data/").unwrap();
        assert_eq!(fs.backend, ExternalBackend::Fs);
        assert!(fs.is_prefix);

        let fs_dir = parse_external_url("file:///tmp").unwrap();
        assert_eq!(fs_dir.backend, ExternalBackend::Fs);
        assert!(fs_dir.is_prefix);
    }

    #[test]
    fn covers_all_url_variants_errors_and_uri_derivation() {
        let _g = crate::config::tests::ENV_LOCK.lock().unwrap();

        assert_eq!(ExternalBackend::S3.as_str(), "s3");
        assert_eq!(ExternalBackend::Http.as_str(), "http");
        assert_eq!(ExternalBackend::Fs.as_str(), "fs");

        // Error branches
        assert!(parse_external_url("   ").is_err());
        assert!(parse_external_url("not a valid url").is_err());
        assert!(parse_external_url("file://remote-host/foo").is_err());
        assert!(parse_external_url("s3:///missing-bucket").is_err());
        assert!(parse_external_url("ftp://example.com/file.txt").is_err());

        // Local path forms: /, ./, ~/ (with and without HOME)
        let abs = parse_external_url("/tmp/file.csv").unwrap();
        assert_eq!(abs.backend, ExternalBackend::Fs);
        assert_eq!(derive_asset_uri(&abs), "asset://fs/file.csv");

        let rel = parse_external_url("./local/dir/").unwrap();
        assert!(rel.is_prefix);

        let prev_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", "/Users/tester");
        let tilde = parse_external_url("~/docs/note.md").unwrap();
        assert_eq!(tilde.path, "/Users/tester/docs/note.md");

        std::env::remove_var("HOME");
        let tilde_fallback = parse_external_url("~/docs/note.md").unwrap();
        assert_eq!(tilde_fallback.path, "./docs/note.md");
        crate::config::tests::restore_env("HOME", prev_home);

        // S3 HTTPS with explicit region and without region (defaults to us-east-1)
        let s3_reg =
            parse_external_url("https://my-bkt.s3.eu-west-1.amazonaws.com/metrics/a.parquet")
                .unwrap();
        assert_eq!(s3_reg.backend, ExternalBackend::S3);
        assert_eq!(s3_reg.region, "eu-west-1");
        assert_eq!(derive_asset_uri(&s3_reg), "asset://my-bkt/metrics-a.parquet");

        let s3_default = parse_external_url("https://my-bkt.s3.amazonaws.com/").unwrap();
        assert_eq!(s3_default.backend, ExternalBackend::S3);
        assert_eq!(s3_default.region, "us-east-1");
        assert!(s3_default.is_prefix);
        assert_eq!(derive_asset_uri(&s3_default), "dataset://my-bkt/my-bkt");

        // Plain HTTP/HTTPS
        let plain_http = parse_external_url("https://example.com/files/report.pdf").unwrap();
        assert_eq!(plain_http.backend, ExternalBackend::Http);
        assert!(!plain_http.is_presigned);

        // Presigned S3 / generic Signature variants
        let presigned_amz =
            parse_external_url("https://example.com/a.bin?X-Amz-Signature=xyz").unwrap();
        assert!(presigned_amz.is_presigned);
        let presigned_sig = parse_external_url("https://example.com/a.bin?Signature=xyz").unwrap();
        assert!(presigned_sig.is_presigned);

        // derive_asset_uri edge cases: root fs path (no file_name) and punctuation-only slug
        let root_fs = parse_external_url("/").unwrap();
        assert_eq!(derive_asset_uri(&root_fs), "dataset://fs/local-asset");

        let empty_slug_parsed = ParsedAssetUrl {
            backend: ExternalBackend::S3,
            bucket: "bkt".to_string(),
            region: String::new(),
            endpoint: String::new(),
            path: "---".to_string(),
            is_prefix: false,
            is_presigned: false,
        };
        assert_eq!(derive_asset_uri(&empty_slug_parsed), "asset://bkt/asset");
    }
}
