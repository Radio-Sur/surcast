//! The HTTPS port.

use std::convert::Infallible;
use std::future::ready;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use axum::Router;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use hyper_util::server::graceful::{GracefulShutdown, Watcher};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tower::Service;

use super::redirect::{answer_plain, OverHttps};
use super::service::{starts_with_tls, TlsService};

/// How long a client may take to get to its first encrypted request.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// The open port.
pub(super) struct Listening {
    pub port: u16,
    stop: oneshot::Sender<()>,
    closed: oneshot::Receiver<()>,
    task: JoinHandle<()>,
}

impl Listening {
    pub async fn open(host: &str, port: u16, app: Router, tls: Arc<TlsService>) -> std::io::Result<Self> {
        let listener = TcpListener::bind((host, port)).await?;
        let port = listener.local_addr()?.port();
        let (stop, stopped) = oneshot::channel();
        let (closing, closed) = oneshot::channel();
        Ok(Self {
            port,
            stop,
            closed,
            task: tokio::spawn(accept(listener, app, tls, stopped, closing)),
        })
    }

    /// Returns once the port is free again. The task ends when all requests
    /// are answered; WebSockets go on without it.
    pub async fn stop(self) -> JoinHandle<()> {
        let _ = self.stop.send(());
        let _ = self.closed.await;
        self.task
    }
}

async fn accept(
    listener: TcpListener,
    app: Router,
    tls: Arc<TlsService>,
    mut stopped: oneshot::Receiver<()>,
    closing: oneshot::Sender<()>,
) {
    let connections = GracefulShutdown::new();
    loop {
        tokio::select! {
            _ = &mut stopped => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, address)) => {
                    tokio::spawn(serve(stream, address, app.clone(), tls.clone(), connections.watcher()));
                }
                Err(error) => {
                    // Out of file descriptors, most likely; retrying at once
                    // would only burn a core.
                    tracing::warn!(%error, "failed to accept an HTTPS connection");
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            },
        }
    }
    drop(listener);
    drop(closing);
    connections.shutdown().await;
}

async fn serve(stream: TcpStream, address: SocketAddr, app: Router, tls: Arc<TlsService>, watcher: Watcher) {
    let handshake = async {
        let _ = stream.set_nodelay(true);
        if !starts_with_tls(&stream).await? {
            serve_plain(stream).await;
            return Ok(None);
        }
        let config = tls.https_config().expect("the port is open only with a certificate");
        TlsAcceptor::from(config).accept(stream).await.map(Some)
    };
    let stream = match tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake).await {
        Ok(Ok(Some(stream))) => stream,
        Ok(Ok(None)) | Err(_) => return,
        Ok(Err(error)) => {
            // Everyday noise: port scanners, and browsers that do not trust
            // the certificate.
            tracing::debug!(%address, %error, "no TLS connection");
            return;
        }
    };
    let service = service_fn(move |request: Request<Incoming>| {
        let mut request = request.map(Body::new);
        request.extensions_mut().insert(ConnectInfo(address));
        request.extensions_mut().insert(OverHttps);
        app.clone().call(request)
    });
    let server = auto::Builder::new(TokioExecutor::new());
    let connection = server.serve_connection_with_upgrades(TokioIo::new(stream), service);
    if let Err(error) = watcher.watch(connection).await {
        tracing::debug!(%address, %error, "an HTTPS connection broke");
    }
}

async fn serve_plain(stream: TcpStream) {
    let service = service_fn(|request: Request<Incoming>| {
        ready(Ok::<_, Infallible>(answer_plain(
            request.method(),
            request.uri(),
            request.headers(),
        )))
    });
    let mut server = hyper::server::conn::http1::Builder::new();
    let _ = server.keep_alive(false).serve_connection(TokioIo::new(stream), service).await;
}
