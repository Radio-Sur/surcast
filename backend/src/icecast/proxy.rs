//! Streams through the panel's own address: `/listen/<mount>`.

use std::io;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures::Stream;
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

use super::connection::{ConnectError, IcecastStream, Server};
use super::models::get_connection_config;
use crate::api::AppState;
use crate::auth::throttle::ClientAddress;
use crate::config::Config;
use crate::errors::AppError;
use crate::listeners::ListenerKey;
use crate::mounts::models::encode_path;
use crate::mounts::repository::is_on_offer;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HEAD_BYTES: usize = 16 * 1024;
const CHUNK_BYTES: usize = 8 * 1024;
const ICY_METADATA: &str = "icy-metadata";

/// `HEAD` is answered from a `GET` that is dropped after the headers, because
/// Icecast knows no `HEAD` for streams.
pub fn routes() -> Router<AppState> {
    Router::new().route("/listen/{*mount}", get(listen))
}

async fn listen(
    State(db): State<PgPool>,
    State(config): State<Config>,
    ClientAddress(address): ClientAddress,
    Path(mount): Path<String>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    // Also keeps everything else Icecast serves out of reach.
    let path = format!("/{mount}");
    if !is_on_offer(&db, &path).await? {
        return Err(AppError::not_found("Mount not found".into()));
    }
    let icecast = get_connection_config(&db).await?;
    let Some(server) = Server::new(&icecast.endpoint, icecast.accept_any_certificate) else {
        tracing::warn!("The Icecast address in the settings is invalid");
        return Ok(StatusCode::BAD_GATEWAY.into_response());
    };

    let address = address.map(|address| address.to_string()).unwrap_or_default();
    let user_agent = headers
        .get(header::USER_AGENT)
        .map(|agent| String::from_utf8_lossy(agent.as_bytes()))
        .unwrap_or_default();
    let mut request = format!(
        "GET {} HTTP/1.0\r\nHost: {}\r\nConnection: close\r\nUser-Agent: {}\r\n",
        encode_path(&path),
        server.authority(),
        ListenerKey::new(&config.jwt_secret).tag(&address, &user_agent),
    );
    if !address.is_empty() {
        request.push_str(&format!("X-Forwarded-For: {address}\r\n"));
    }
    if let Some(wanted) = headers.get(ICY_METADATA).and_then(|value| value.to_str().ok()) {
        request.push_str(&format!("Icy-MetaData: {wanted}\r\n"));
    }
    request.push_str("\r\n");

    let upstream = match Upstream::open(&server, &request).await {
        Ok(upstream) => upstream,
        Err(reason) => {
            tracing::warn!(mount = %path, "Icecast did not serve a listener: {reason}");
            return Ok(StatusCode::BAD_GATEWAY.into_response());
        }
    };
    if upstream.status.is_client_error() || upstream.status.is_server_error() {
        return Ok(upstream.status.into_response());
    }
    if !upstream.is_audio() {
        tracing::warn!(mount = %path, status = %upstream.status, "Icecast answered a listener with something else than audio");
        return Ok(StatusCode::BAD_GATEWAY.into_response());
    }
    Ok(upstream.into_response())
}

/// The answer of Icecast to one listener. Dropping it closes the connection.
struct Upstream {
    status: StatusCode,
    /// Those that are passed on.
    headers: HeaderMap,
    /// Audio that arrived together with the headers.
    received: Vec<u8>,
    stream: Box<dyn IcecastStream>,
}

impl Upstream {
    /// An HTTP library would not do: some servers answer `ICY 200 OK`. The
    /// request is HTTP/1.0, so the body is the bare stream, never chunked.
    async fn open(server: &Server, request: &str) -> Result<Self, String> {
        let mut stream = server.connect(CONNECT_TIMEOUT).await.map_err(|error| match error {
            ConnectError::Unreachable(reason) => reason,
            ConnectError::Certificate(reason) => format!("the certificate is not trusted, {reason}"),
        })?;
        let exchange = async {
            stream.write_all(request.as_bytes()).await?;
            stream.flush().await?;
            let mut received = Vec::with_capacity(CHUNK_BYTES);
            loop {
                if let Some(end) = received.windows(4).position(|window| window == b"\r\n\r\n") {
                    let audio = received.split_off(end + 4);
                    return Ok((received, audio));
                }
                if received.len() > MAX_HEAD_BYTES {
                    return Err(io::Error::other("the answer has no end of headers"));
                }
                if stream.read_buf(&mut received).await? == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
        };
        let (head, received) = timeout(ANSWER_TIMEOUT, exchange)
            .await
            .map_err(|_| "no answer".to_owned())?
            .map_err(|error| error.to_string())?;
        let (status, headers) = parse_head(&head).ok_or("the server at this address is not Icecast")?;
        Ok(Self {
            status,
            headers,
            received,
            stream,
        })
    }

    /// Whatever else is served must not run in the origin of the panel.
    fn is_audio(&self) -> bool {
        let content_type = self.headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok());
        self.status == StatusCode::OK
            && content_type.is_some_and(|content_type| {
                let content_type = content_type.to_ascii_lowercase();
                ["audio/", "video/", "application/ogg"]
                    .iter()
                    .any(|kind| content_type.starts_with(kind))
            })
    }
}

impl IntoResponse for Upstream {
    fn into_response(self) -> Response {
        let mut response = Response::new(Body::from_stream(chunks(self.stream, self.received)));
        *response.headers_mut() = self.headers;
        let headers = response.headers_mut();
        headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        // nginx would collect the stream before passing it on.
        headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
        response
    }
}

/// Reads on only when the listener has taken the previous chunk. Icecast
/// drops listeners who fall too far behind, as it does without the proxy.
fn chunks(stream: Box<dyn IcecastStream>, received: Vec<u8>) -> impl Stream<Item = io::Result<Bytes>> {
    futures::stream::try_unfold((stream, received), |(mut stream, mut chunk)| async move {
        if chunk.is_empty() {
            chunk.reserve(CHUNK_BYTES);
            if stream.read_buf(&mut chunk).await? == 0 {
                return Ok(None);
            }
        }
        Ok(Some((Bytes::from(chunk), (stream, Vec::new()))))
    })
}

fn parse_head(head: &[u8]) -> Option<(StatusCode, HeaderMap)> {
    let mut lines = head.split(|byte| *byte == b'\n').map(<[u8]>::trim_ascii);
    let status_line = std::str::from_utf8(lines.next()?).ok()?;
    let mut words = status_line.split_whitespace();
    if !words
        .next()
        .is_some_and(|protocol| protocol == "ICY" || protocol.starts_with("HTTP/"))
    {
        return None;
    }
    let status = words.next()?.parse().ok()?;
    let headers = lines
        .filter_map(|line| {
            let colon = line.iter().position(|byte| *byte == b':')?;
            let name = HeaderName::from_bytes(line[..colon].trim_ascii()).ok()?;
            // Station names are UTF-8, which header values may contain.
            let value = HeaderValue::from_bytes(line[colon + 1..].trim_ascii()).ok()?;
            is_passed_on(&name).then_some((name, value))
        })
        .collect();
    Some((status, headers))
}

fn is_passed_on(name: &HeaderName) -> bool {
    let name = name.as_str();
    name.starts_with("icy-") || name.starts_with("ice-") || matches!(name, "content-type" | "cache-control" | "expires" | "pragma")
}
