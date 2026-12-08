use bytes::Bytes;
use http::{header, Method, Request, Response, StatusCode};
use http_body_util::{combinators::BoxBody, BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

pub struct FaultServerConfig {
    pub payload: Vec<u8>,
    pub filename: String,
    pub etag: String,
    pub drop_after_bytes: usize,
    pub throttle_delay: Duration,
    pub max_concurrent_conns: usize,
}

impl Default for FaultServerConfig {
    fn default() -> Self {
        let mut payload = vec![0u8; 512 * 1024]; // 512 KiB deterministic pattern
        for (i, b) in payload.iter_mut().enumerate() {
            *b = ((i * 31 + 17) & 0xFF) as u8;
        }
        Self {
            payload,
            filename: "sample-artifact.bin".to_string(),
            etag: "\"gravix-v1\"".to_string(),
            drop_after_bytes: 128 * 1024,
            throttle_delay: Duration::from_millis(5),
            max_concurrent_conns: 2,
        }
    }
}

struct SharedState {
    payload: Vec<u8>,
    filename: String,
    etag: String,
    drop_after_bytes: usize,
    throttle_delay: Duration,
    max_concurrent_conns: usize,
    drop_once_triggered: AtomicBool,
    slow_tail_triggered: AtomicBool,
    expire_enabled: AtomicBool,
    etag_swapped: AtomicBool,
    mirror_hops: AtomicUsize,
    active_get_conns: AtomicUsize,
    request_count: AtomicUsize,
    cap_rejections: AtomicUsize,
    allowed_ip: Mutex<Option<IpAddr>>,
    per_ip_next_slot: Mutex<HashMap<IpAddr, Instant>>,
}

pub struct FaultServer {
    addr: SocketAddr,
    state: Arc<SharedState>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl FaultServer {
    pub async fn start(cfg: FaultServerConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test server");
        let addr = listener.local_addr().expect("local addr");

        let state = Arc::new(SharedState {
            payload: cfg.payload,
            filename: cfg.filename,
            etag: cfg.etag,
            drop_after_bytes: cfg.drop_after_bytes,
            throttle_delay: cfg.throttle_delay,
            max_concurrent_conns: cfg.max_concurrent_conns,
            drop_once_triggered: AtomicBool::new(false),
            slow_tail_triggered: AtomicBool::new(false),
            expire_enabled: AtomicBool::new(false),
            etag_swapped: AtomicBool::new(false),
            mirror_hops: AtomicUsize::new(0),
            active_get_conns: AtomicUsize::new(0),
            request_count: AtomicUsize::new(0),
            cap_rejections: AtomicUsize::new(0),
            allowed_ip: Mutex::new(None),
            per_ip_next_slot: Mutex::new(HashMap::new()),
        });

        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let server_state = state.clone();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accept_res = listener.accept() => {
                        let Ok((stream, peer_addr)) = accept_res else { break; };
                        let st = server_state.clone();
                        tokio::spawn(async move {
                            let io = TokioIo::new(stream);
                            let svc = service_fn(move |req| handle_request(req, peer_addr.ip(), st.clone()));
                            let _ = hyper::server::conn::http1::Builder::new()
                                .serve_connection(io, svc)
                                .await;
                        });
                    }
                }
            }
        });

        Self {
            addr,
            state,
            shutdown_tx: Some(shutdown_tx),
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    pub fn payload(&self) -> &[u8] {
        &self.state.payload
    }

    pub fn request_count(&self) -> usize {
        self.state.request_count.load(Ordering::SeqCst)
    }

    pub fn cap_rejections(&self) -> usize {
        self.state.cap_rejections.load(Ordering::SeqCst)
    }

    pub fn set_expired(&self, expired: bool) {
        self.state.expire_enabled.store(expired, Ordering::SeqCst);
    }

    pub fn set_etag_swapped(&self, swapped: bool) {
        self.state.etag_swapped.store(swapped, Ordering::SeqCst);
    }
}

impl Drop for FaultServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

type RespBody = BoxBody<Bytes, std::io::Error>;

fn full_body(data: impl Into<Bytes>) -> RespBody {
    Full::new(data.into())
        .map_err(|never: Infallible| match never {})
        .boxed()
}

struct ActiveConnGuard {
    counter: Arc<SharedState>,
}

impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        self.counter.active_get_conns.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn handle_request(
    req: Request<Incoming>,
    peer_ip: IpAddr,
    state: Arc<SharedState>,
) -> Result<Response<RespBody>, Infallible> {
    state.request_count.fetch_add(1, Ordering::SeqCst);
    let path = req.uri().path();
    let method = req.method().clone();

    match path {
        // Like download.videolan.org: each request goes to a different mirror. Only the
        // first answer leads to a mirror that supports ranges.
        "/random-mirror" => {
            let first = state.mirror_hops.fetch_add(1, Ordering::SeqCst) == 0;
            Ok(Response::builder()
                .status(StatusCode::FOUND)
                .header(
                    header::LOCATION,
                    if first { "/normal" } else { "/no-range" },
                )
                .body(full_body(""))
                .unwrap())
        }
        "/redirect" => Ok(Response::builder()
            .status(StatusCode::FOUND)
            .header(header::LOCATION, "/redirect2")
            .body(full_body(""))
            .unwrap()),
        "/redirect2" => Ok(Response::builder()
            .status(StatusCode::TEMPORARY_REDIRECT)
            .header(header::LOCATION, "/normal")
            .body(full_body(""))
            .unwrap()),
        "/expired" => {
            if state.expire_enabled.load(Ordering::SeqCst) {
                return Ok(Response::builder()
                    .status(StatusCode::GONE)
                    .body(full_body("Link expired"))
                    .unwrap());
            }
            Ok(serve_range_payload(&req, &state, true, false, None, None))
        }
        "/no-range" => Ok(serve_no_range(&method, &state)),
        // Like signed S3/CDN links: HEAD is refused, GET works.
        "/head-forbidden" => {
            if method == Method::HEAD {
                return Ok(Response::builder()
                    .status(StatusCode::FORBIDDEN)
                    .body(full_body(""))
                    .unwrap());
            }
            Ok(serve_range_payload(&req, &state, true, false, None, None))
        }
        "/bad-range" => {
            if method == Method::HEAD {
                return Ok(serve_range_payload(&req, &state, true, false, None, None));
            }
            Ok(Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_RANGE, "bytes 999-1000/999999")
                .header(header::CONTENT_LENGTH, "2")
                .body(full_body("xx"))
                .unwrap())
        }
        "/drop-once" => {
            let should_drop =
                method == Method::GET && !state.drop_once_triggered.swap(true, Ordering::SeqCst);
            Ok(serve_range_payload(
                &req,
                &state,
                true,
                should_drop,
                None,
                None,
            ))
        }
        "/throttle" => Ok(serve_range_payload(
            &req,
            &state,
            true,
            false,
            Some(state.throttle_delay),
            None,
        )),
        "/slow-tail" => {
            let mut per_frame_delay = None;
            if method == Method::GET {
                if let Some((start, _)) = req
                    .headers()
                    .get(header::RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| parse_simple_range(s, state.payload.len()))
                {
                    let tail_threshold = (state.payload.len() * 3) / 4;
                    if start >= tail_threshold
                        && !state.slow_tail_triggered.swap(true, Ordering::SeqCst)
                    {
                        // Very slow first attempt on the tail chunk so tail-racing fires and wins
                        per_frame_delay = Some(Duration::from_millis(80));
                    }
                }
            }
            Ok(serve_range_payload(
                &req,
                &state,
                true,
                false,
                per_frame_delay,
                None,
            ))
        }
        "/cap-conns" => {
            if method == Method::HEAD {
                return Ok(serve_range_payload(&req, &state, true, false, None, None));
            }
            let current = state.active_get_conns.fetch_add(1, Ordering::SeqCst) + 1;
            let guard = ActiveConnGuard {
                counter: state.clone(),
            };
            if current > state.max_concurrent_conns {
                state.cap_rejections.fetch_add(1, Ordering::SeqCst);
                drop(guard);
                return Ok(Response::builder()
                    .status(StatusCode::SERVICE_UNAVAILABLE)
                    .body(full_body("Too many concurrent connections"))
                    .unwrap());
            }
            Ok(serve_range_payload(
                &req,
                &state,
                true,
                false,
                Some(Duration::from_millis(8)),
                Some(guard),
            ))
        }
        "/reject-ip" => {
            if method == Method::HEAD {
                return Ok(serve_range_payload(&req, &state, true, false, None, None));
            }
            let mut guard = state.allowed_ip.lock().unwrap();
            let allowed = *guard.get_or_insert(peer_ip);
            drop(guard);
            if peer_ip != allowed {
                return Ok(Response::builder()
                    .status(StatusCode::FORBIDDEN)
                    .body(full_body(
                        "Requests from a different client IP are rejected",
                    ))
                    .unwrap());
            }
            Ok(serve_range_payload(
                &req,
                &state,
                true,
                false,
                Some(Duration::from_millis(2)),
                None,
            ))
        }
        "/per-ip-cap" => {
            if method == Method::HEAD {
                return Ok(serve_range_payload(&req, &state, true, false, None, None));
            }
            Ok(serve_per_ip_paced(&req, peer_ip, &state))
        }
        "/normal" | "/etag-swap" => Ok(serve_range_payload(&req, &state, true, false, None, None)),
        _ => Ok(Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(full_body("not found"))
            .unwrap()),
    }
}

fn current_etag(state: &SharedState) -> String {
    if state.etag_swapped.load(Ordering::SeqCst) {
        "\"gravix-v2-changed\"".to_string()
    } else {
        state.etag.clone()
    }
}

fn serve_no_range(method: &Method, state: &SharedState) -> Response<RespBody> {
    let total = state.payload.len();
    let builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_LENGTH, total.to_string())
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", state.filename),
        );

    if *method == Method::HEAD {
        builder.body(full_body("")).unwrap()
    } else {
        builder.body(full_body(state.payload.clone())).unwrap()
    }
}

fn serve_range_payload(
    req: &Request<Incoming>,
    state: &SharedState,
    allow_range: bool,
    drop_mid_stream: bool,
    frame_delay: Option<Duration>,
    conn_guard: Option<ActiveConnGuard>,
) -> Response<RespBody> {
    let total = state.payload.len();
    let etag = current_etag(state);

    let mut range_req = if allow_range {
        req.headers()
            .get(header::RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| parse_simple_range(s, total))
    } else {
        None
    };

    // Enforce If-Range per RFC 9110: if mismatch, fall back to 200 OK full payload.
    if range_req.is_some() {
        if let Some(if_range) = req
            .headers()
            .get(header::IF_RANGE)
            .and_then(|v| v.to_str().ok())
        {
            if if_range.trim() != etag {
                range_req = None;
            }
        }
    }

    let (status, start, end_inclusive) = match range_req {
        Some((s, e)) => (StatusCode::PARTIAL_CONTENT, s, e),
        None => (StatusCode::OK, 0, total.saturating_sub(1)),
    };

    let slice_len = if total == 0 {
        0
    } else {
        end_inclusive - start + 1
    };

    let mut builder = Response::builder()
        .status(status)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, etag)
        .header(header::CONTENT_LENGTH, slice_len.to_string())
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", state.filename),
        );

    if status == StatusCode::PARTIAL_CONTENT {
        builder = builder.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end_inclusive}/{total}"),
        );
    }

    if *req.method() == Method::HEAD {
        return builder.body(full_body("")).unwrap();
    }

    let slice = state.payload[start..=end_inclusive].to_vec();
    let drop_at = state.drop_after_bytes;

    if !drop_mid_stream && frame_delay.is_none() && conn_guard.is_none() {
        return builder.body(full_body(slice)).unwrap();
    }

    let stream = futures_util::stream::unfold(
        (
            slice,
            0usize,
            drop_mid_stream,
            drop_at,
            frame_delay,
            conn_guard,
        ),
        |(buf, pos, drop_mid, drop_at, delay, guard)| async move {
            if pos >= buf.len() {
                drop(guard);
                return None;
            }
            if drop_mid && pos >= drop_at {
                tokio::time::sleep(Duration::from_millis(20)).await;
                drop(guard);
                return Some((
                    Err(std::io::Error::new(
                        std::io::ErrorKind::ConnectionReset,
                        "simulated mid-stream connection drop",
                    )),
                    (buf, usize::MAX, drop_mid, drop_at, delay, None),
                ));
            }
            if let Some(d) = delay {
                tokio::time::sleep(d).await;
            }
            let chunk_len = 16 * 1024;
            let next = (pos + chunk_len).min(buf.len());
            let bytes = Bytes::copy_from_slice(&buf[pos..next]);
            Some((
                Ok(Frame::data(bytes)),
                (buf, next, drop_mid, drop_at, delay, guard),
            ))
        },
    );

    builder
        .body(BodyExt::boxed(StreamBody::new(stream)))
        .unwrap()
}

fn parse_simple_range(header: &str, total: usize) -> Option<(usize, usize)> {
    let rest = header.trim().strip_prefix("bytes=")?;
    let (s, e) = rest.split_once('-')?;
    let start: usize = s.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if e.is_empty() {
        total - 1
    } else {
        e.parse::<usize>().ok()?.min(total - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

/// Serve a ranged payload with an independent bandwidth cap per distinct client IP
/// (each IP gets 16 KiB per 10ms = ~1.6 MiB/s ceiling per IP, regardless of connection count).
fn serve_per_ip_paced(
    req: &Request<Incoming>,
    peer_ip: IpAddr,
    state: &Arc<SharedState>,
) -> Response<RespBody> {
    let total = state.payload.len();
    let etag = current_etag(state);

    let range_req = req
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| parse_simple_range(s, total));

    let (status, start, end_inclusive) = match range_req {
        Some((s, e)) => (StatusCode::PARTIAL_CONTENT, s, e),
        None => (StatusCode::OK, 0, total.saturating_sub(1)),
    };
    let slice_len = if total == 0 {
        0
    } else {
        end_inclusive - start + 1
    };

    let mut builder = Response::builder()
        .status(status)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, etag)
        .header(header::CONTENT_LENGTH, slice_len.to_string())
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", state.filename),
        );

    if status == StatusCode::PARTIAL_CONTENT {
        builder = builder.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end_inclusive}/{total}"),
        );
    }

    let slice = state.payload[start..=end_inclusive].to_vec();
    let st = state.clone();

    let stream = futures_util::stream::unfold(
        (slice, 0usize, st, peer_ip),
        |(buf, pos, st, ip)| async move {
            if pos >= buf.len() {
                return None;
            }
            let slot_delay = Duration::from_millis(8);
            let wait_until = {
                let mut map = st.per_ip_next_slot.lock().unwrap();
                let now = Instant::now();
                let next = map.entry(ip).or_insert(now);
                let scheduled = (*next).max(now);
                *next = scheduled + slot_delay;
                scheduled
            };
            let now = Instant::now();
            if wait_until > now {
                tokio::time::sleep(wait_until - now).await;
            }
            let chunk_len = 16 * 1024;
            let next_pos = (pos + chunk_len).min(buf.len());
            let bytes = Bytes::copy_from_slice(&buf[pos..next_pos]);
            Some((Ok(Frame::data(bytes)), (buf, next_pos, st, ip)))
        },
    );

    builder
        .body(BodyExt::boxed(StreamBody::new(stream)))
        .unwrap()
}
