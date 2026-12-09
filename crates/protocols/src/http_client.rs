use crate::cookies::{Cookie, CookieJar};
use crate::error::{ProtocolError, ProtocolResult};
use crate::filename::{filename_from_content_disposition, filename_from_url};
use crate::pq_tls::{classical_crypto_provider, is_pq_hybrid_group, pq_hybrid_crypto_provider};
use crate::range::{parse_content_range, validate_content_range, ByteRange};
use crate::source::{
    BoxFuture, DownloadSource, OpenStreamResult, ProbeMetadata, StreamBody, Validators,
};
use bytes::Bytes;
use futures_util::stream;
use gravix_net_bind::BoundConnector;
use http::{header, HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode};
use http_body_util::{BodyExt, Empty};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use std::sync::{Arc, OnceLock};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::TlsConnector;
use url::Url;

const MAX_REDIRECTS: usize = 10;
// Kept honest on purpose: a faked browser User-Agent gets bot-challenged (SourceForge's
// Cloudflare returns 403). Links from the extension carry the real browser's instead.
const USER_AGENT: &str = "GravixDownloader/0.1";

#[derive(Debug, Clone)]
pub struct HttpClientConfig {
    pub extra_headers: Vec<(String, String)>,
    /// Browser cookies for the link's site; each goes only to the hosts it belongs to.
    pub cookies: Vec<Cookie>,
    /// Offer post-quantum hybrid `X25519MLKEM768` (`0x11ec`) in TLS 1.3 ClientHello.
    pub enable_pq_hybrid_tls: bool,
    /// Block unencrypted `http://` URLs.
    pub https_only: bool,
    /// Block `https://` -> `http://` redirect downgrade attacks.
    pub block_https_downgrade: bool,
}

impl Default for HttpClientConfig {
    fn default() -> Self {
        Self {
            extra_headers: Vec::new(),
            cookies: Vec::new(),
            enable_pq_hybrid_tls: true,
            https_only: false,
            block_https_downgrade: true,
        }
    }
}

pub struct HttpSource {
    url: Url,
    config: HttpClientConfig,
    /// Where the probe's redirects ended. Chunks go straight there, so a redirector that
    /// picks a random mirror per request (VideoLAN, SourceForge) serves every chunk from one.
    resolved: std::sync::Mutex<Option<Url>>,
    /// Browser cookies plus any set during redirects (login hops like accounts.google.com).
    jar: CookieJar,
}

impl HttpSource {
    pub fn new(url: &str, config: HttpClientConfig) -> ProtocolResult<Self> {
        if url.chars().any(|c| c.is_control()) {
            return Err(ProtocolError::InvalidUrl(
                "URL contains disallowed control characters".into(),
            ));
        }
        let parsed = Url::parse(url).map_err(|e| ProtocolError::InvalidUrl(e.to_string()))?;
        let parsed = crate::gdrive::drive_direct_url(&parsed).unwrap_or(parsed);
        match parsed.scheme() {
            "http" if config.https_only => {
                Err(ProtocolError::InsecureSchemeBlocked(url.to_string()))
            }
            "https" | "http" => Ok(Self {
                url: parsed,
                resolved: Default::default(),
                jar: CookieJar::new(config.cookies.clone()),
                config,
            }),
            other => Err(ProtocolError::UnsupportedScheme(other.to_string())),
        }
    }

    async fn send_request(
        &self,
        method: Method,
        target_url: &Url,
        extra_headers: &[(HeaderName, HeaderValue)],
        connector: &BoundConnector,
    ) -> ProtocolResult<(Url, hyper::Response<Incoming>, bool)> {
        let mut current_url = target_url.clone();
        // Cookies and auth go only to the site the user gave, wherever the request starts.
        let initial_origin = origin_tuple(&self.url);

        for _ in 0..=MAX_REDIRECTS {
            let same_origin = origin_tuple(&current_url) == initial_origin;
            let (resp, pq_negotiated) = self
                .send_single(
                    method.clone(),
                    &current_url,
                    extra_headers,
                    same_origin,
                    connector,
                )
                .await?;
            for sc in resp.headers().get_all(header::SET_COOKIE) {
                if let Ok(sc) = sc.to_str() {
                    self.jar.store(&current_url, sc);
                }
            }
            let status = resp.status();
            // Host and path only: queries and cookies can carry login tokens.
            tracing::debug!(
                "{method} {}{} -> {status}",
                current_url.host_str().unwrap_or(""),
                current_url.path()
            );

            if matches!(
                status,
                StatusCode::MOVED_PERMANENTLY
                    | StatusCode::FOUND
                    | StatusCode::SEE_OTHER
                    | StatusCode::TEMPORARY_REDIRECT
                    | StatusCode::PERMANENT_REDIRECT
            ) {
                if let Some(loc) = resp.headers().get(header::LOCATION) {
                    let loc_str = loc.to_str().map_err(|_| {
                        ProtocolError::Http("invalid non-ASCII Location header".into())
                    })?;
                    if loc_str.chars().any(|c| c.is_control()) {
                        return Err(ProtocolError::Http(
                            "Location header contains control characters".into(),
                        ));
                    }
                    let next_url = current_url
                        .join(loc_str)
                        .map_err(|e| ProtocolError::InvalidUrl(e.to_string()))?;

                    // Prevent HTTPS -> HTTP downgrade attacks
                    if self.config.block_https_downgrade
                        && current_url.scheme() == "https"
                        && next_url.scheme() == "http"
                    {
                        return Err(ProtocolError::SchemeDowngradeBlocked {
                            from: current_url.to_string(),
                            to: next_url.to_string(),
                        });
                    }
                    if self.config.https_only && next_url.scheme() != "https" {
                        return Err(ProtocolError::InsecureSchemeBlocked(next_url.to_string()));
                    }

                    current_url = next_url;
                    continue;
                }
            }

            return Ok((current_url, resp, pq_negotiated));
        }

        Err(ProtocolError::TooManyRedirects(MAX_REDIRECTS))
    }

    async fn send_single(
        &self,
        method: Method,
        url: &Url,
        extra_headers: &[(HeaderName, HeaderValue)],
        include_sensitive_headers: bool,
        connector: &BoundConnector,
    ) -> ProtocolResult<(hyper::Response<Incoming>, bool)> {
        let host = url
            .host_str()
            .ok_or_else(|| ProtocolError::InvalidUrl("URL missing host".into()))?;
        let is_https = url.scheme() == "https";
        let port = url
            .port_or_known_default()
            .unwrap_or(if is_https { 443 } else { 80 });

        let tcp = connector.connect_tcp(host, port).await?;

        let path_and_query = match url.query() {
            Some(q) => format!("{}?{}", url.path(), q),
            None => url.path().to_string(),
        };

        let host_header = match url.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_string(),
        };

        let mut req_builder = Request::builder()
            .method(method)
            .uri(path_and_query)
            .header(header::HOST, host_header)
            .header(header::ACCEPT, "*/*")
            .header(header::CONNECTION, "close");
        if !self
            .config
            .extra_headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
        {
            req_builder = req_builder.header(header::USER_AGENT, USER_AGENT);
        }

        for (k, v) in &self.config.extra_headers {
            if k.chars().any(|c| c.is_control()) || v.chars().any(|c| c.is_control()) {
                continue;
            }
            if !include_sensitive_headers && is_sensitive_header(k) {
                continue;
            }
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                req_builder = req_builder.header(name, val);
            }
        }
        for (name, val) in extra_headers {
            req_builder = req_builder.header(name, val);
        }
        if let Some(c) = self
            .jar
            .header_for(url)
            .and_then(|c| HeaderValue::from_str(&c).ok())
        {
            req_builder = req_builder.header(header::COOKIE, c);
        }

        let req = req_builder
            .body(Empty::<Bytes>::new())
            .map_err(|e| ProtocolError::Http(e.to_string()))?;

        if is_https {
            let tls_cfg = shared_tls_config(self.config.enable_pq_hybrid_tls)?;
            let server_name = ServerName::try_from(host.to_string())
                .map_err(|_| ProtocolError::Tls(format!("invalid TLS server name: {host}")))?;
            let tls_stream = TlsConnector::from(tls_cfg)
                .connect(server_name, tcp)
                .await
                .map_err(|e| ProtocolError::Tls(e.to_string()))?;

            let pq_negotiated = tls_stream
                .get_ref()
                .1
                .negotiated_key_exchange_group()
                .is_some_and(|g| is_pq_hybrid_group(g.name()));

            let resp = execute_http1(tls_stream, req).await?;
            Ok((resp, pq_negotiated))
        } else {
            let resp = execute_http1(tcp, req).await?;
            Ok((resp, false))
        }
    }
}

fn origin_tuple(url: &Url) -> (&str, Option<&str>, Option<u16>) {
    (url.scheme(), url.host_str(), url.port_or_known_default())
}

fn is_sensitive_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("cookie")
        || name.eq_ignore_ascii_case("proxy-authorization")
}

async fn execute_http1<IO>(
    io: IO,
    req: Request<Empty<Bytes>>,
) -> ProtocolResult<hyper::Response<Incoming>>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let io = TokioIo::new(io);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| ProtocolError::Http(e.to_string()))?;

    tokio::spawn(async move {
        if let Err(err) = conn.await {
            tracing::debug!("HTTP/1.1 connection closed: {err}");
        }
    });

    sender
        .send_request(req)
        .await
        .map_err(|e| ProtocolError::Http(e.to_string()))
}

fn shared_tls_config(enable_pq_hybrid: bool) -> ProtocolResult<Arc<ClientConfig>> {
    static PQ_CONFIG: OnceLock<Result<Arc<ClientConfig>, String>> = OnceLock::new();
    static CLASSICAL_CONFIG: OnceLock<Result<Arc<ClientConfig>, String>> = OnceLock::new();

    let slot = if enable_pq_hybrid {
        &PQ_CONFIG
    } else {
        &CLASSICAL_CONFIG
    };

    let res = slot.get_or_init(|| {
        let mut root_store = RootCertStore::empty();
        let native = rustls_native_certs::load_native_certs();
        for cert in native.certs {
            let _ = root_store.add(cert);
        }
        if root_store.is_empty() {
            return Err("no native TLS root certificates available".into());
        }
        let provider = if enable_pq_hybrid {
            pq_hybrid_crypto_provider()
        } else {
            classical_crypto_provider()
        };
        let cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_root_certificates(root_store)
            .with_no_client_auth();
        Ok(Arc::new(cfg))
    });
    res.clone().map_err(ProtocolError::Tls)
}

fn header_string(headers: &HeaderMap, name: HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn header_u64(headers: &HeaderMap, name: HeaderName) -> Option<u64> {
    header_string(headers, name).and_then(|s| s.parse::<u64>().ok())
}

fn map_error_status(status: StatusCode) -> ProtocolError {
    let code = status.as_u16();
    let msg = status
        .canonical_reason()
        .unwrap_or("HTTP error")
        .to_string();
    if matches!(
        status,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::GONE
    ) {
        ProtocolError::LinkExpired {
            status: code,
            message: msg,
        }
    } else {
        ProtocolError::HttpStatus {
            status: code,
            message: msg,
        }
    }
}

impl DownloadSource for HttpSource {
    fn probe<'a>(
        &'a self,
        connector: &'a BoundConnector,
    ) -> BoxFuture<'a, ProtocolResult<ProbeMetadata>> {
        Box::pin(async move {
            let head_attempt = self
                .send_request(Method::HEAD, &self.url, &[], connector)
                .await;

            match head_attempt {
                Ok((final_url, resp, tls_pq_hybrid)) => {
                    let status = resp.status();
                    if status.is_success() {
                        let headers = resp.headers();
                        let total_size = header_u64(headers, header::CONTENT_LENGTH);
                        let accept_ranges_hdr = header_string(headers, header::ACCEPT_RANGES);
                        let accepts_ranges = accept_ranges_hdr
                            .as_deref()
                            .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
                        let explicitly_no_ranges = accept_ranges_hdr
                            .as_deref()
                            .is_some_and(|v| v.eq_ignore_ascii_case("none"));
                        let etag = header_string(headers, header::ETAG);
                        let last_modified = header_string(headers, header::LAST_MODIFIED);
                        let content_type = header_string(headers, header::CONTENT_TYPE);
                        let suggested_filename =
                            header_string(headers, header::CONTENT_DISPOSITION)
                                .and_then(|cd| filename_from_content_disposition(&cd))
                                .unwrap_or_else(|| filename_from_url(&final_url));

                        if total_size.is_some() && (accepts_ranges || explicitly_no_ranges) {
                            return Ok(ProbeMetadata {
                                final_url: {
                                    *self.resolved.lock().expect("resolved mutex poisoned") =
                                        Some(final_url.clone());
                                    final_url.to_string()
                                },
                                total_size,
                                accepts_ranges,
                                etag,
                                last_modified,
                                suggested_filename,
                                content_type,
                                tls_pq_hybrid,
                            });
                        }
                    }
                    // Any failed HEAD falls through to a GET probe: signed links (S3, CDN
                    // tokens) and many file hosts refuse HEAD with 403/404 but serve GET.
                }
                Err(
                    err @ (ProtocolError::SchemeDowngradeBlocked { .. }
                    | ProtocolError::InsecureSchemeBlocked(_)
                    | ProtocolError::Tls(_)),
                ) => {
                    return Err(err);
                }
                Err(_) => {}
            }

            let range_hdr = [(header::RANGE, HeaderValue::from_static("bytes=0-0"))];
            let (final_url, resp, tls_pq_hybrid) = self
                .send_request(Method::GET, &self.url, &range_hdr, connector)
                .await?;
            let status = resp.status();

            if !status.is_success() {
                return Err(map_error_status(status));
            }

            let headers = resp.headers();
            let etag = header_string(headers, header::ETAG);
            let last_modified = header_string(headers, header::LAST_MODIFIED);
            let content_type = header_string(headers, header::CONTENT_TYPE);
            let suggested_filename = header_string(headers, header::CONTENT_DISPOSITION)
                .and_then(|cd| filename_from_content_disposition(&cd))
                .unwrap_or_else(|| filename_from_url(&final_url));

            let (total_size, accepts_ranges) = if status == StatusCode::PARTIAL_CONTENT {
                let cr_hdr = header_string(headers, header::CONTENT_RANGE).ok_or_else(|| {
                    ProtocolError::ContentRangeMismatch(
                        "206 Partial Content response missing Content-Range header".into(),
                    )
                })?;
                let cr = parse_content_range(&cr_hdr)?;
                (cr.total_size, true)
            } else {
                let len = header_u64(headers, header::CONTENT_LENGTH);
                let ar = header_string(headers, header::ACCEPT_RANGES)
                    .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
                (len, ar)
            };

            Ok(ProbeMetadata {
                final_url: {
                    *self.resolved.lock().expect("resolved mutex poisoned") =
                        Some(final_url.clone());
                    final_url.to_string()
                },
                total_size,
                accepts_ranges,
                etag,
                last_modified,
                suggested_filename,
                content_type,
                tls_pq_hybrid,
            })
        })
    }

    fn open_stream<'a>(
        &'a self,
        range: Option<ByteRange>,
        validators: &'a Validators,
        connector: &'a BoundConnector,
    ) -> BoxFuture<'a, ProtocolResult<OpenStreamResult>> {
        Box::pin(async move {
            let mut extra = Vec::new();
            if let Some(r) = range {
                let val = HeaderValue::from_str(&r.to_http_header())
                    .map_err(|e| ProtocolError::Http(e.to_string()))?;
                extra.push((header::RANGE, val));

                if let Some(if_range) = validators.if_range_value() {
                    if let Ok(val) = HeaderValue::from_str(if_range) {
                        extra.push((header::IF_RANGE, val));
                    }
                }
            }

            let pinned = self
                .resolved
                .lock()
                .expect("resolved mutex poisoned")
                .clone()
                .filter(|u| *u != self.url);
            let pinned_resp = match &pinned {
                Some(u) => match self.send_request(Method::GET, u, &extra, connector).await {
                    Ok((_, resp, _)) if resp.status().is_success() => Some(resp),
                    _ => None, // mirror or signed link expired: start over from the original
                },
                None => None,
            };
            let resp = match pinned_resp {
                Some(resp) => resp,
                None => {
                    self.send_request(Method::GET, &self.url, &extra, connector)
                        .await?
                        .1
                }
            };
            let status = resp.status();

            if !status.is_success() {
                return Err(map_error_status(status));
            }

            let headers = resp.headers();
            let etag = header_string(headers, header::ETAG);
            let last_modified = header_string(headers, header::LAST_MODIFIED);
            let content_length = header_u64(headers, header::CONTENT_LENGTH);

            let (start_offset, is_full_restart, content_range) = match (range, status) {
                (Some(req_range), StatusCode::PARTIAL_CONTENT) => {
                    let cr_str =
                        header_string(headers, header::CONTENT_RANGE).ok_or_else(|| {
                            ProtocolError::ContentRangeMismatch(
                                "206 Partial Content missing Content-Range header".into(),
                            )
                        })?;
                    let cr = parse_content_range(&cr_str)?;
                    validate_content_range(req_range, cr, validators.expected_total_size)?;
                    (cr.start, false, Some(cr))
                }
                (Some(req_range), StatusCode::OK) => (0, req_range.start > 0, None),
                (None, StatusCode::OK) => (0, false, None),
                (None, StatusCode::PARTIAL_CONTENT) => {
                    return Err(ProtocolError::ContentRangeMismatch(
                        "unexpected 206 Partial Content for non-ranged request".into(),
                    ));
                }
                _ => return Err(map_error_status(status)),
            };

            let body: StreamBody = Box::pin(stream::unfold(resp.into_body(), |mut body| async {
                loop {
                    match body.frame().await {
                        Some(Ok(frame)) => {
                            if let Ok(data) = frame.into_data() {
                                if !data.is_empty() {
                                    return Some((Ok(data), body));
                                }
                            }
                        }
                        Some(Err(e)) => {
                            return Some((Err(ProtocolError::StreamIo(e.to_string())), body));
                        }
                        None => return None,
                    }
                }
            }));

            Ok(OpenStreamResult {
                start_offset,
                is_full_restart,
                content_range,
                content_length,
                etag,
                last_modified,
                body,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_https_only_and_rejects_control_chars() {
        let strict = HttpClientConfig {
            https_only: true,
            ..Default::default()
        };
        assert!(matches!(
            HttpSource::new("http://example.com/file.bin", strict.clone()),
            Err(ProtocolError::InsecureSchemeBlocked(_))
        ));
        assert!(HttpSource::new("https://example.com/file.bin", strict).is_ok());
        assert!(HttpSource::new(
            "https://example.com/evil\r\n.bin",
            HttpClientConfig::default()
        )
        .is_err());
    }
}
