//! Local endpoint the Gravix browser extension sends links to.
//!
//! Listens on `127.0.0.1:17892` only. Requests must come from a browser extension
//! (`Origin: chrome-extension://…` or `moz-extension://…`) with a JSON body, so a
//! web page can't add downloads: browsers set `Origin` themselves, and a cross-site
//! JSON POST needs a CORS preflight this server never approves.

use bytes::Bytes;
use gravix_core_engine::{AddDownloadRequest, Cookie, DownloadEngine};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{header, Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use std::convert::Infallible;
use std::path::PathBuf;
use tokio::net::TcpListener;

pub const PORT: u16 = 17892;
// A Google account sends ~100 cookies across its hosts.
const MAX_BODY: usize = 512 * 1024;

#[derive(Debug, Deserialize, PartialEq)]
pub struct LinkRequest {
    pub url: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub referrer: Option<String>,
    /// `name=value; name2=value2`, as the browser would send it.
    #[serde(default)]
    pub cookies: Option<String>,
    /// The site's cookies with their scope, so login redirects (accounts.google.com)
    /// get the cookies a browser would send there. Preferred over `cookies`.
    #[serde(default, rename = "cookieList")]
    pub cookie_list: Vec<Cookie>,
    /// The browser's own User-Agent; sites often tie login cookies to it.
    #[serde(default, rename = "userAgent")]
    pub user_agent: Option<String>,
}

impl LinkRequest {
    fn headers(&self) -> Vec<(String, String)> {
        let mut h = Vec::new();
        if let Some(ua) = self.user_agent.as_deref().filter(|u| !u.is_empty()) {
            h.push(("User-Agent".to_string(), ua.to_string()));
        }
        if let Some(c) = self
            .cookies
            .as_deref()
            .filter(|c| !c.is_empty() && self.cookie_list.is_empty())
        {
            h.push(("Cookie".to_string(), c.to_string()));
        }
        if let Some(r) = self.referrer.as_deref().filter(|r| !r.is_empty()) {
            h.push(("Referer".to_string(), r.to_string()));
        }
        h
    }
}

fn is_extension_origin(origin: Option<&str>) -> bool {
    origin
        .is_some_and(|o| o.starts_with("chrome-extension://") || o.starts_with("moz-extension://"))
}

/// Validate one `/add` request. Pure, so the security rules are unit-tested.
pub fn parse_add(
    origin: Option<&str>,
    content_type: Option<&str>,
    body: &[u8],
) -> Result<LinkRequest, (StatusCode, &'static str)> {
    if !is_extension_origin(origin) {
        return Err((
            StatusCode::FORBIDDEN,
            "only the Gravix extension may add links",
        ));
    }
    if !content_type.is_some_and(|c| c.starts_with("application/json")) {
        return Err((
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "expected application/json",
        ));
    }
    let req: LinkRequest =
        serde_json::from_slice(body).map_err(|_| (StatusCode::BAD_REQUEST, "invalid JSON"))?;
    if !(req.url.starts_with("https://") || req.url.starts_with("http://")) {
        return Err((
            StatusCode::BAD_REQUEST,
            "only http and https links are supported",
        ));
    }
    Ok(req)
}

/// Serve until the app exits. If the port is taken (another Gravix is running),
/// the extension keeps talking to that one and this returns quietly.
pub async fn serve(engine: DownloadEngine, save_dir: PathBuf) {
    let listener = match TcpListener::bind(("127.0.0.1", PORT)).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("browser extension endpoint not started on port {PORT}: {e}");
            return;
        }
    };
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        let engine = engine.clone();
        let save_dir = save_dir.clone();
        tokio::spawn(async move {
            let service = service_fn(move |req| handle(req, engine.clone(), save_dir.clone()));
            let _ = http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

async fn handle(
    req: Request<Incoming>,
    engine: DownloadEngine,
    save_dir: PathBuf,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let header_str = |name| {
        req.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let origin = header_str(header::ORIGIN);
    let content_type = header_str(header::CONTENT_TYPE);

    let (status, msg) = match (req.method(), req.uri().path()) {
        (&Method::GET, "/ping") if is_extension_origin(origin.as_deref()) => {
            (StatusCode::OK, "gravix".to_string())
        }
        (&Method::POST, "/add") => {
            let body = match Limited::new(req.into_body(), MAX_BODY).collect().await {
                Ok(b) => b.to_bytes(),
                Err(_) => return Ok(reply(StatusCode::PAYLOAD_TOO_LARGE, "body too large")),
            };
            match parse_add(origin.as_deref(), content_type.as_deref(), &body) {
                Err((status, msg)) => (status, msg.to_string()),
                Ok(link) => {
                    let headers = link.headers();
                    let cookies = link.cookie_list;
                    let add = AddDownloadRequest {
                        url: link.url,
                        save_dir,
                        filename: link.filename.filter(|f| !f.is_empty()),
                        expected_sha256: None,
                        auto_start: true,
                        streams: None,
                        adapters: None,
                    };
                    match engine
                        .add_download_with_headers(add, headers, cookies)
                        .await
                    {
                        Ok(_) => (StatusCode::OK, "added".to_string()),
                        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()),
                    }
                }
            }
        }
        _ => (StatusCode::NOT_FOUND, "not found".to_string()),
    };
    Ok(reply(status, &msg))
}

fn reply(status: StatusCode, msg: &str) -> Response<Full<Bytes>> {
    let body = serde_json::json!({ "ok": status.is_success(), "message": msg }).to_string();
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .expect("static response parts are valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXT: Option<&str> = Some("chrome-extension://abcdef");
    const JSON: Option<&str> = Some("application/json");

    #[test]
    fn accepts_only_extension_json_http_links() {
        let body = br#"{"url":"https://example.com/a.zip","cookies":"sid=1","referrer":"https://example.com/","userAgent":"UA/1"}"#;
        let ok = parse_add(EXT, JSON, body).unwrap();
        assert_eq!(
            ok.headers(),
            vec![
                ("User-Agent".into(), "UA/1".into()),
                ("Cookie".into(), "sid=1".into()),
                ("Referer".into(), "https://example.com/".into())
            ]
        );
        assert!(parse_add(Some("moz-extension://x"), JSON, body).is_ok());

        // Scoped cookies replace the flat Cookie header.
        let scoped = br#"{"url":"https://a.example/f","cookies":"sid=1","cookieList":[{"name":"sid","value":"1","domain":".example","hostOnly":false,"path":"/","secure":true}]}"#;
        let link = parse_add(EXT, JSON, scoped).unwrap();
        assert_eq!(link.cookie_list.len(), 1);
        assert!(link.headers().iter().all(|(k, _)| k != "Cookie"));

        // Web pages, missing origin, wrong content type, bad scheme, bad JSON
        assert_eq!(
            parse_add(Some("https://evil.example"), JSON, body)
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            parse_add(None, JSON, body).unwrap_err().0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            parse_add(EXT, Some("text/plain"), body).unwrap_err().0,
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        assert_eq!(
            parse_add(EXT, JSON, br#"{"url":"file:///etc/passwd"}"#)
                .unwrap_err()
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            parse_add(EXT, JSON, b"nope").unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
    }
}
