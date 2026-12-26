//! The certificate in use, and the HTTPS port that follows the settings.

use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use axum::Router;
use chrono::Utc;
use sqlx::PgPool;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_rustls::rustls::ServerConfig;

use super::certificate::{Certificate, CertificateDetails, Problem};
use super::https::Listening;
use super::models::{CertificateSource, Settings, Stored};
use super::redirect::Target;
use super::repository;
use crate::errors::AppError;

/// How often certificate files are looked at, and an unavailable port is
/// tried again.
const REFRESH_INTERVAL: Duration = Duration::from_secs(10);
/// No certificate chain is this long.
const MAX_FILE_SIZE: u64 = 1024 * 1024;

/// The certificate in use, shared by every listener that speaks TLS.
pub struct TlsService {
    view: RwLock<View>,
    work: Mutex<Work>,
}

/// What requests and connections need to know at once.
#[derive(Default)]
struct View {
    /// The last good one, also while a newer one is broken.
    certificate: Option<Arc<Certificate>>,
    certificate_problem: Option<Problem>,
    port_problem: Option<Problem>,
    https_port: Option<u16>,
    redirect: Option<Target>,
}

/// Changed by one task at a time.
#[derive(Default)]
struct Work {
    settings: Option<Settings>,
    files: Option<Files>,
    server: Option<Server>,
    listening: Option<Listening>,
}

struct Server {
    app: Router,
    host: String,
    port: u16,
    refresh: JoinHandle<()>,
}

/// Certificate and key on disk, with what they looked like when last read.
struct Files {
    paths: [String; 2],
    seen: Option<[Option<Stamp>; 2]>,
}

/// Changes whenever a file is written, replaced, or made readable.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    inode: u64,
    size: u64,
    changed: (i64, i64),
}

async fn stamp(path: &str) -> Option<Stamp> {
    let metadata = tokio::fs::metadata(path).await.ok()?;
    Some(Stamp {
        inode: metadata.ino(),
        size: metadata.size(),
        changed: (metadata.ctime(), metadata.ctime_nsec()),
    })
}

async fn read_file(path: &Path) -> std::io::Result<Vec<u8>> {
    // Opening a pipe would wait for its other end.
    if !tokio::fs::metadata(path).await?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut data = Vec::new();
    let file = tokio::fs::File::open(path).await?;
    file.take(MAX_FILE_SIZE).read_to_end(&mut data).await?;
    Ok(data)
}

impl Files {
    /// `None` when they are still the same.
    async fn read_changed(&mut self) -> Option<Result<Certificate, Problem>> {
        let [certificate, key] = &self.paths;
        // Taken before reading: a change in between is noticed next time.
        let stamps = [stamp(certificate).await, stamp(key).await];
        if self.seen == Some(stamps) {
            return None;
        }
        self.seen = Some(stamps);
        let read = async {
            let certificate = read_file(certificate.as_ref()).await.map_err(|_| Problem::CertificateUnreadable)?;
            let key = read_file(key.as_ref()).await.map_err(|_| Problem::KeyUnreadable)?;
            Certificate::parse(&certificate, &key)
        };
        Some(read.await)
    }
}

impl TlsService {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            view: RwLock::default(),
            work: Mutex::default(),
        })
    }

    /// Loads the certificate and serves `app` over HTTPS while the settings
    /// say so.
    pub async fn start(self: &Arc<Self>, db: &PgPool, app: Router, host: &str, port: u16) -> Result<(), AppError> {
        let service = self.clone();
        self.work.lock().await.server = Some(Server {
            app,
            host: host.to_owned(),
            port,
            refresh: tokio::spawn(async move {
                let mut interval = tokio::time::interval(REFRESH_INTERVAL);
                loop {
                    interval.tick().await;
                    service.refresh().await;
                }
            }),
        });
        self.reload(db).await
    }

    /// Closes the HTTPS port and waits until open requests are answered.
    pub async fn shutdown(self: &Arc<Self>) {
        let listening = {
            let mut work = self.work.lock().await;
            if let Some(server) = work.server.take() {
                server.refresh.abort();
            }
            work.listening.take()
        };
        self.change_view(|view| view.https_port = None);
        if let Some(listening) = listening {
            let _ = listening.stop().await.await;
        }
    }

    /// Puts the stored settings into effect.
    pub async fn reload(self: &Arc<Self>, db: &PgPool) -> Result<(), AppError> {
        let mut work = self.work.lock().await;
        // Read under the lock, so that the latest settings win.
        let Stored {
            settings,
            self_signed,
            uploaded,
        } = repository::load(db).await?;
        work.files = None;
        let pair = match settings.certificate_source {
            CertificateSource::SelfSigned => self_signed,
            CertificateSource::Uploaded => uploaded,
            CertificateSource::Files => {
                work.files = Some(Files {
                    paths: [settings.certificate_path.clone(), settings.private_key_path.clone()],
                    seen: None,
                });
                None
            }
        };
        work.settings = Some(settings);
        match pair {
            Some(pair) => self.adopt(Certificate::parse(pair.certificate.as_bytes(), pair.key.as_bytes())),
            None => self.change_view(|view| view.certificate_problem = None),
        }
        self.update(&mut work).await;
        Ok(())
    }

    /// Notices changed files and a port that became available.
    pub(super) async fn refresh(self: &Arc<Self>) {
        self.update(&mut *self.work.lock().await).await;
    }

    async fn update(self: &Arc<Self>, work: &mut Work) {
        if let Some(files) = &mut work.files {
            if let Some(read) = files.read_changed().await {
                self.adopt(read);
            }
        }
        self.open_or_close(work).await;
        let settings = work.settings.as_ref().filter(|settings| settings.redirect_to_https);
        self.change_view(|view| view.redirect = settings.and_then(|settings| Target::new(settings, view.https_port)));
    }

    /// Takes a new certificate, unless the current one is better.
    fn adopt(&self, read: Result<Certificate, Problem>) {
        let now = Utc::now();
        let problem = self.change_view(|view| {
            let current_is_valid = view.certificate.as_ref().is_some_and(|current| current.check_validity(now).is_ok());
            let usable = read.and_then(|new| match new.check_validity(now) {
                Err(problem) if current_is_valid => Err(problem),
                _ => Ok(new),
            });
            view.certificate_problem = match usable {
                Ok(new) => {
                    tracing::info!(names = ?new.details.names, expires = %new.details.not_after, "using a new certificate");
                    view.certificate = Some(Arc::new(new));
                    None
                }
                Err(problem) => Some(problem),
            };
            view.certificate_problem
        });
        if let Some(problem) = problem {
            tracing::warn!("the configured certificate is not used: {}", problem.describe());
        }
    }

    async fn open_or_close(self: &Arc<Self>, work: &mut Work) {
        let enabled = work.settings.as_ref().is_some_and(|settings| settings.https_enabled) && self.certificate().is_some();
        let Some(server) = work.server.as_ref().filter(|_| enabled) else {
            if let Some(listening) = work.listening.take() {
                // What is open may finish on its own.
                drop(listening.stop().await);
                tracing::info!("HTTPS is turned off");
            }
            self.change_view(|view| (view.https_port, view.port_problem) = (None, None));
            return;
        };
        if work.listening.is_some() {
            return;
        }
        let opened = Listening::open(&server.host, server.port, server.app.clone(), self.clone()).await;
        let was_unavailable = self.read_view(|view| view.port_problem.is_some());
        match opened {
            Ok(listening) => {
                tracing::info!(port = listening.port, "serving HTTPS");
                self.change_view(|view| (view.https_port, view.port_problem) = (Some(listening.port), None));
                work.listening = Some(listening);
            }
            Err(error) => {
                if !was_unavailable {
                    tracing::error!(port = server.port, %error, "cannot open the HTTPS port");
                }
                self.change_view(|view| view.port_problem = Some(Problem::PortUnavailable));
            }
        }
    }

    fn read_view<T>(&self, read: impl FnOnce(&View) -> T) -> T {
        read(&self.view.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn change_view<T>(&self, change: impl FnOnce(&mut View) -> T) -> T {
        change(&mut self.view.write().unwrap_or_else(PoisonError::into_inner))
    }

    fn certificate(&self) -> Option<Arc<Certificate>> {
        self.read_view(|view| view.certificate.clone())
    }

    /// The port HTTPS is served on right now.
    pub fn https_port(&self) -> Option<u16> {
        self.read_view(|view| view.https_port)
    }

    pub(super) fn redirect_target(&self) -> Option<Target> {
        self.read_view(|view| view.redirect.clone())
    }

    pub(super) fn https_config(&self) -> Option<Arc<ServerConfig>> {
        self.read_view(|view| view.certificate.as_ref().map(|certificate| certificate.https.clone()))
    }

    /// For the port of DJ software. `None` without a certificate.
    pub(crate) fn live_config(&self) -> Option<Arc<ServerConfig>> {
        self.read_view(|view| view.certificate.as_ref().map(|certificate| certificate.live.clone()))
    }

    pub(super) fn status(&self) -> (Option<CertificateDetails>, Option<Problem>) {
        self.read_view(|view| {
            let certificate = view.certificate.as_ref();
            let expired = certificate.and_then(|certificate| certificate.check_validity(Utc::now()).err());
            (
                certificate.map(|certificate| certificate.details.clone()),
                view.certificate_problem.or(view.port_problem).or(expired),
            )
        })
    }
}

/// Whether the client begins with a TLS handshake. No other protocol here
/// starts with this byte. Waits for the first data without taking it.
pub(crate) async fn starts_with_tls(stream: &TcpStream) -> std::io::Result<bool> {
    const HANDSHAKE: u8 = 0x16;
    let mut first = [0];
    Ok(stream.peek(&mut first).await? == 1 && first[0] == HANDSHAKE)
}
