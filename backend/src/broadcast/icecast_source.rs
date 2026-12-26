//! The source side of the Icecast protocol: delivers one encoded stream to
//! one mount.

use std::fmt;
use std::time::Duration;

use base64::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

use super::output::MountOutput;
use crate::icecast::connection::{ConnectError, IcecastStream, Server};
use crate::streamer::pipeline::TrackMetadata;

const USER_AGENT: &str = concat!("Surcast/", env!("CARGO_PKG_VERSION"));
const MAX_ANSWER_BYTES: usize = 16 * 1024;
/// Icecast 2.4 closes the socket a moment before it frees the mount.
const RELEASE_GRACE: Duration = Duration::from_millis(50);

/// The text form is `<code>: <detail in English>`. The panel translates the
/// codes, so they must stay stable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SourceError {
    InvalidAddress(String),
    Unreachable(String),
    /// Of the server, which therefore may be somebody else.
    Certificate(String),
    Unauthorized,
    MountInUse,
    Refused(String),
    Lost(String),
    /// Connected, but the request was not answered.
    NoAnswer,
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidAddress(detail) => write!(f, "invalid_address: {detail}"),
            Self::Unreachable(detail) => write!(f, "unreachable: cannot connect to Icecast, {detail}"),
            Self::Certificate(detail) => write!(f, "certificate: the certificate of the server is not trusted, {detail}"),
            Self::Unauthorized => f.write_str("unauthorized: Icecast rejected the source password"),
            Self::MountInUse => f.write_str("mount_in_use: another source is connected to this mount"),
            Self::Refused(detail) => write!(f, "refused: {detail}"),
            Self::Lost(detail) => write!(f, "connection_lost: {detail}"),
            Self::NoAnswer => f.write_str("timeout: Icecast does not answer"),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Timing {
    /// For resolving the host and connecting.
    pub connect: Duration,
    /// For the answer to the source request.
    pub answer: Duration,
    /// For a write to make any progress. Less than the backlog the encoder
    /// tolerates, so that a dead connection is not taken for a slow one.
    pub stall: Duration,
    /// For the server to finish after the end of the stream.
    pub close: Duration,
}

/// The address of one mount. Holds the password, hence no `Debug`.
pub(super) struct SourceTarget {
    server: Server,
    /// Percent-encoded, for the request line.
    request_path: String,
    /// As Icecast stores it.
    mount: String,
    password: String,
}

impl SourceTarget {
    pub fn new(output: &MountOutput) -> Result<Self, SourceError> {
        let server = Server::new(&output.endpoint, output.accept_any_certificate)
            .ok_or_else(|| SourceError::InvalidAddress("expected host:port, http://host:port or https://host:port".to_owned()))?;
        let mut request_path = String::new();
        let mut mount = String::new();
        for segment in output.path.split('/').filter(|segment| !segment.is_empty()) {
            request_path.push('/');
            request_path.push_str(&crate::util::url_encode(segment));
            mount.push('/');
            mount.push_str(segment);
        }
        if mount.is_empty() {
            return Err(SourceError::InvalidAddress("the mount path is empty".to_owned()));
        }
        Ok(Self {
            server,
            request_path,
            mount,
            password: output.source_password.clone(),
        })
    }
}

/// The request that opens the stream.
///
/// `PUT` with `Expect: 100-continue` works on Icecast 2.4 and 2.5 and lets the
/// server refuse before any audio is sent; the older `SOURCE` method is
/// deprecated in both. The body is the raw stream without a length or
/// chunks, which both accept.
fn source_request(target: &SourceTarget, output: &MountOutput) -> String {
    let spec = &output.spec;
    let credentials = base64::engine::general_purpose::STANDARD.encode(format!("source:{}", target.password));
    let mut request = format!(
        "PUT {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Basic {credentials}\r\nUser-Agent: {USER_AGENT}\r\n\
         Content-Type: {}\r\nExpect: 100-continue\r\nIce-Public: {}\r\n",
        target.request_path,
        target.server.authority(),
        spec.format.content_type(),
        u8::from(output.is_public),
    );
    // Icecast 2.4 drops requests longer than 4 KiB.
    for (name, value) in [
        ("Ice-Name", header_value(&output.station_name, 256)),
        ("Ice-Description", header_value(&output.description, 1024)),
    ] {
        if !value.is_empty() {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    let mut audio_info = format!("ice-samplerate={};ice-channels={}", spec.sample_rate, spec.channels);
    if !spec.format.bitrates().is_empty() {
        request.push_str(&format!("Ice-Bitrate: {}\r\n", spec.bitrate_kbps));
        audio_info.push_str(&format!(";ice-bitrate={}", spec.bitrate_kbps));
    }
    request.push_str(&format!("ice-audio-info: {audio_info}\r\n\r\n"));
    request
}

/// One line of at most `max_bytes`.
fn header_value(text: &str, max_bytes: usize) -> String {
    let mut value = String::new();
    for char in text.trim().chars() {
        if value.len() + char.len_utf8() > max_bytes {
            break;
        }
        value.push(if char.is_control() { ' ' } else { char });
    }
    value.truncate(value.trim_end().len());
    value
}

pub(super) struct SourceConnection {
    stream: Box<dyn IcecastStream>,
    /// Received, not interpreted yet.
    inbox: Vec<u8>,
    timing: Timing,
}

impl SourceConnection {
    pub async fn open(target: &SourceTarget, timing: Timing) -> Result<Self, SourceError> {
        let stream = target.server.connect(timing.connect).await.map_err(|error| match error {
            ConnectError::Unreachable(detail) => SourceError::Unreachable(detail),
            ConnectError::Certificate(detail) => SourceError::Certificate(detail),
        })?;
        Ok(Self {
            stream,
            inbox: Vec::new(),
            timing,
        })
    }

    /// Asks for the mount. Afterwards the server expects audio.
    pub async fn claim(&mut self, target: &SourceTarget, output: &MountOutput) -> Result<(), SourceError> {
        self.write(source_request(target, output).as_bytes()).await?;
        self.stream.flush().await.map_err(lost)?;
        // 2.5 sends only `100 Continue`, 2.4 sends `200 OK` right behind it,
        // and without support for `Expect` there is just the 200.
        match timeout(self.timing.answer, self.answer())
            .await
            .map_err(|_| SourceError::NoAnswer)??
        {
            100..=299 => Ok(()),
            status => Err(self.refusal(status).await),
        }
    }

    pub async fn write(&mut self, mut bytes: &[u8]) -> Result<(), SourceError> {
        while !bytes.is_empty() {
            let written = timeout(self.timing.stall, self.stream.write(bytes))
                .await
                .map_err(|_| SourceError::Lost("the server stopped accepting audio".to_owned()))?
                .map_err(lost)?;
            bytes = &bytes[written..];
        }
        Ok(())
    }

    /// Resolves when the server ends the stream. Cancel-safe.
    pub async fn failed(&mut self) -> SourceError {
        loop {
            match self.answer().await {
                // The final answer to the request, sent early.
                Ok(100..=299) => {}
                Ok(status) => return self.refusal(status).await,
                Err(error) => return error,
            }
        }
    }

    /// Ends the stream and waits until the server has let go of the mount.
    pub async fn close(mut self) {
        let finish = async {
            if self.stream.shutdown().await.is_ok() {
                self.inbox.clear();
                while matches!(self.stream.read_buf(&mut self.inbox).await, Ok(1..)) {
                    self.inbox.clear();
                }
                tokio::time::sleep(RELEASE_GRACE).await;
            }
        };
        let _ = timeout(self.timing.close, finish).await;
    }

    /// The status of the next answer. Cancel-safe.
    async fn answer(&mut self) -> Result<u16, SourceError> {
        loop {
            if let Some(end) = self.inbox.windows(4).position(|window| window == b"\r\n\r\n") {
                let status = std::str::from_utf8(&self.inbox[..end])
                    .ok()
                    .and_then(|head| head.strip_prefix("HTTP/")?.split_whitespace().nth(1)?.parse().ok());
                self.inbox.drain(..end + 4);
                return status.ok_or_else(not_icecast);
            }
            if self.inbox.len() > MAX_ANSWER_BYTES {
                return Err(not_icecast());
            }
            if self.stream.read_buf(&mut self.inbox).await.map_err(lost)? == 0 {
                return Err(SourceError::Lost("the server closed the connection".to_owned()));
            }
        }
    }

    /// Reads the explanation that follows a refusing status.
    async fn refusal(&mut self, status: u16) -> SourceError {
        let _ = timeout(Duration::from_millis(500), async {
            while self.inbox.len() < MAX_ANSWER_BYTES && matches!(self.stream.read_buf(&mut self.inbox).await, Ok(1..)) {}
        })
        .await;
        let reason = plain_text(&String::from_utf8_lossy(&self.inbox));
        if status == 401 {
            SourceError::Unauthorized
        } else if status == 409 || reason.to_ascii_lowercase().contains("mountpoint in use") {
            // 409 from 2.5; 2.4 uses 403 for every refusal.
            SourceError::MountInUse
        } else if reason.is_empty() {
            SourceError::Refused(format!("HTTP {status}"))
        } else {
            SourceError::Refused(format!("HTTP {status}, {reason}"))
        }
    }
}

fn lost(error: std::io::Error) -> SourceError {
    SourceError::Lost(error.to_string())
}

fn not_icecast() -> SourceError {
    SourceError::Refused("the server at this address is not Icecast".to_owned())
}

/// The readable part of an error page: plain text in 2.4, XML in 2.5.
fn plain_text(page: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    for char in page.chars() {
        match char {
            '<' => {
                in_tag = true;
                text.push(' ');
            }
            '>' if in_tag => in_tag = false,
            _ if !in_tag => text.push(char),
            _ => {}
        }
    }
    header_value(&text.split_whitespace().collect::<Vec<_>>().join(" "), 200)
}

/// How the track is shown to listeners.
pub(super) fn song_title(track: &TrackMetadata) -> String {
    // TTS blocks have no artist, and a DJ may send no title.
    match (track.artist.as_str(), track.title.as_str()) {
        ("", only) | (only, "") => only.to_owned(),
        (artist, title) => format!("{artist} - {title}"),
    }
}

/// Changes the title of a connected mount.
pub(super) async fn update_title(client: &reqwest::Client, target: &SourceTarget, song: &str) -> Result<(), reqwest::Error> {
    // GET with query parameters, not POST: Icecast 2.4 rejects POST on
    // /admin/metadata with `400 unknown request` (2.5 accepts both).
    //
    // The mount is not percent-encoded here beyond the query itself: Icecast
    // decodes the path of the source request and looks for the plain name.
    //
    // No `charset`: Icecast passes the UTF-8 bytes on as they are, while with
    // the parameter it converts them to ISO 8859-1.
    client
        .get(format!("{}/admin/metadata", target.server.url()))
        .basic_auth("source", Some(&target.password))
        // An empty song is ignored by 2.5, a space clears the title.
        .query(&[
            ("mode", "updinfo"),
            ("mount", &target.mount),
            ("song", if song.is_empty() { " " } else { song }),
        ])
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

/// An Icecast that follows a script, for tests.
#[cfg(test)]
pub(super) mod fake {
    use std::collections::{HashSet, VecDeque};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::icecast::connection::fake::self_signed;
    use tokio::io::{AsyncRead, AsyncWrite};
    use tokio::net::{TcpListener, TcpSocket};
    use tokio::sync::watch;
    use tokio::task::JoinSet;
    use tokio_rustls::TlsAcceptor;

    /// What happens to one source request. Unscripted requests get
    /// `Accept`.
    #[derive(Clone, Copy)]
    pub enum Reply {
        /// `100 Continue` and `200 OK` together, like 2.4. A mount that is
        /// still taken is refused.
        Accept,
        /// Sends this and reads the stream.
        Stream(&'static str),
        /// Sends this and closes.
        Refuse(&'static str),
        /// Accepts and never reads again.
        Freeze,
        Silence,
    }

    #[derive(Default)]
    pub struct Log {
        /// Heads of the source requests.
        pub sources: Vec<String>,
        /// Audio received per source request.
        pub audio: Vec<Vec<u8>>,
        /// Request heads of title updates, including failed ones.
        pub titles: Vec<String>,
        pub active: HashSet<String>,
        replies: VecDeque<Reply>,
        failing_titles: usize,
    }

    pub struct FakeIcecast {
        pub port: u16,
        pub log: Arc<Mutex<Log>>,
        kick: watch::Sender<()>,
        server: tokio::task::JoinHandle<()>,
    }

    impl Drop for FakeIcecast {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    impl FakeIcecast {
        pub async fn start(replies: &[Reply]) -> Self {
            Self::listen(0, replies).await
        }

        /// Speaks TLS with a certificate it signed itself.
        pub async fn start_tls() -> Self {
            Self::listen_with(0, &[], Some(self_signed())).await
        }

        /// On port 0 any free one is taken.
        pub async fn listen(port: u16, replies: &[Reply]) -> Self {
            Self::listen_with(port, replies, None).await
        }

        async fn listen_with(port: u16, replies: &[Reply], tls: Option<TlsAcceptor>) -> Self {
            let socket = TcpSocket::new_v4().unwrap();
            socket.set_reuseaddr(true).unwrap();
            socket.bind(([127, 0, 0, 1], port).into()).unwrap();
            let listener = socket.listen(16).unwrap();
            let port = listener.local_addr().unwrap().port();
            let log = Arc::new(Mutex::new(Log {
                replies: replies.iter().copied().collect(),
                ..Log::default()
            }));
            let (kick, kicked) = watch::channel(());
            let server = tokio::spawn(serve(listener, tls, log.clone(), kicked));
            Self { port, log, kick, server }
        }

        /// Closes all connections at once and frees the port, like a killed
        /// process.
        pub async fn kill(mut self) {
            self.server.abort();
            let _ = (&mut self.server).await;
        }

        /// Drops the connected sources, keeps listening.
        pub fn kick_sources(&self) {
            self.kick.send_replace(());
        }

        pub fn fail_titles(&self, count: usize) {
            self.log.lock().unwrap().failing_titles = count;
        }

        /// Waits until the log satisfies `condition`.
        pub async fn until(&self, what: &str, condition: impl Fn(&Log) -> bool) {
            for _ in 0..1000 {
                if condition(&self.log.lock().unwrap()) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("timed out waiting until {what}");
        }
    }

    async fn serve(listener: TcpListener, tls: Option<TlsAcceptor>, log: Arc<Mutex<Log>>, kicked: watch::Receiver<()>) {
        // Owned here, so that aborting the server closes the connections.
        let mut connections = JoinSet::new();
        while let Ok((stream, _)) = listener.accept().await {
            let mut kicked = kicked.clone();
            kicked.mark_unchanged();
            let (log, tls) = (log.clone(), tls.clone());
            connections.spawn(async move {
                match tls {
                    None => handle(stream, log, kicked).await,
                    Some(tls) => {
                        if let Ok(stream) = tls.accept(stream).await {
                            handle(stream, log, kicked).await;
                        }
                    }
                }
            });
        }
    }

    async fn handle(mut stream: impl AsyncRead + AsyncWrite + Unpin, log: Arc<Mutex<Log>>, mut kicked: watch::Receiver<()>) {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            match stream.read_u8().await {
                Ok(byte) => head.push(byte),
                Err(_) => return,
            }
        }
        let head = String::from_utf8(head).unwrap();
        if head.starts_with("GET ") {
            let status = {
                let mut log = log.lock().unwrap();
                log.titles.push(head);
                if log.failing_titles > 0 {
                    log.failing_titles -= 1;
                    "404 Not Found"
                } else {
                    "200 OK"
                }
            };
            let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(answer.as_bytes()).await;
            return;
        }

        let path = head.split(' ').nth(1).unwrap().to_owned();
        let (index, reply) = {
            let mut log = log.lock().unwrap();
            log.sources.push(head);
            log.audio.push(Vec::new());
            let reply = match log.replies.pop_front().unwrap_or(Reply::Accept) {
                Reply::Accept if log.active.contains(&path) => Reply::Refuse("HTTP/1.0 403 Forbidden\r\n\r\nMountpoint in use"),
                reply => reply,
            };
            if matches!(reply, Reply::Accept | Reply::Stream(_)) {
                log.active.insert(path.clone());
            }
            (log.sources.len() - 1, reply)
        };
        let answer = match reply {
            Reply::Accept => "HTTP/1.1 100 Continue\r\nContent-Length: 0\r\n\r\nHTTP/1.0 200 OK\r\n\r\n",
            Reply::Stream(answer) => answer,
            Reply::Refuse(answer) => {
                let _ = stream.write_all(answer.as_bytes()).await;
                return;
            }
            Reply::Freeze => {
                let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await;
                return std::future::pending().await;
            }
            Reply::Silence => return std::future::pending().await,
        };
        let _ = stream.write_all(answer.as_bytes()).await;
        let receive = async {
            let mut chunk = vec![0; 4096];
            while let Ok(length @ 1..) = stream.read(&mut chunk).await {
                log.lock().unwrap().audio[index].extend_from_slice(&chunk[..length]);
            }
            // The mount is taken a little longer than the stream lasts.
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        tokio::select! {
            () = receive => {}
            _ = kicked.changed() => {}
        }
        log.lock().unwrap().active.remove(&path);
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{FakeIcecast, Reply};
    use super::*;
    use crate::broadcast::format::{AudioFormat, Container, EncoderSpec};
    use crate::icecast::connection::http_client;
    use std::time::Instant;
    use uuid::Uuid;

    const TIMING: Timing = Timing {
        connect: Duration::from_secs(2),
        answer: Duration::from_millis(300),
        stall: Duration::from_millis(300),
        close: Duration::from_millis(500),
    };

    fn output(endpoint: &str) -> MountOutput {
        MountOutput {
            mount_id: Uuid::new_v4(),
            endpoint: endpoint.to_owned(),
            accept_any_certificate: false,
            source_password: "secret".to_owned(),
            path: "/daily mix.mp3".to_owned(),
            spec: EncoderSpec {
                format: AudioFormat::Mp3,
                container: Container::Stream,
                bitrate_kbps: 192,
                sample_rate: 44_100,
                channels: 2,
            },
            station_name: "Zażółć\r\nX-Evil: 1".to_owned(),
            description: "d".repeat(10_000),
            is_public: false,
        }
    }

    async fn connect(server: &FakeIcecast) -> Result<SourceConnection, SourceError> {
        let output = output(&format!("127.0.0.1:{}", server.port));
        let target = SourceTarget::new(&output)?;
        let mut connection = SourceConnection::open(&target, TIMING).await?;
        connection.claim(&target, &output).await.map(|()| connection)
    }

    #[test]
    fn addresses_are_parsed_and_the_mount_is_encoded_per_segment() {
        let mut settings = output("http://example.com");
        settings.path = "//live/daily mix.mp3".to_owned();
        let target = SourceTarget::new(&settings).ok().unwrap();
        assert_eq!(target.server.authority(), "example.com:80");
        assert_eq!(target.request_path, "/live/daily%20mix.mp3");
        assert_eq!(target.mount, "/live/daily mix.mp3");
        let error = SourceTarget::new(&output("")).err();
        assert!(matches!(error, Some(SourceError::InvalidAddress(_))));
        settings.path = "/".to_owned();
        assert!(SourceTarget::new(&settings).is_err());
    }

    #[tokio::test]
    async fn the_request_describes_the_stream_and_cannot_be_split() {
        let server = FakeIcecast::start(&[]).await;
        connect(&server).await.ok().unwrap();
        let request = server.log.lock().unwrap().sources[0].clone();

        assert!(request.starts_with("PUT /daily%20mix.mp3 HTTP/1.1\r\n"));
        for header in [
            &format!("Host: 127.0.0.1:{}", server.port),
            "Authorization: Basic c291cmNlOnNlY3JldA==",
            "Content-Type: audio/mpeg",
            "Expect: 100-continue",
            "Ice-Name: Zażółć  X-Evil: 1",
            "Ice-Public: 0",
            "Ice-Bitrate: 192",
            "ice-audio-info: ice-samplerate=44100;ice-channels=2;ice-bitrate=192",
        ] {
            assert!(request.contains(&format!("\r\n{header}\r\n")), "{header} is missing in {request}");
        }
        assert!(request.len() < 4096, "Icecast 2.4 would drop the request");
    }

    #[tokio::test]
    async fn every_way_to_accept_leads_to_a_stream() {
        for answer in [
            "HTTP/1.1 100 Continue\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.0 200 OK\r\n\r\n",
            "HTTP/1.0 200 OK\r\n\r\n",
        ] {
            let server = FakeIcecast::start(&[Reply::Stream(answer)]).await;
            let mut connection = connect(&server).await.ok().unwrap();
            connection.write(b"audio").await.unwrap();
            // A late 200 is not the end of the stream.
            assert!(timeout(Duration::from_millis(100), connection.failed()).await.is_err());
            connection.write(b" more").await.unwrap();
            server.until("the audio arrived", |log| log.audio[0] == b"audio more").await;
        }
    }

    #[tokio::test]
    async fn refusals_are_told_apart() {
        let too_many = "HTTP/1.1 503 Service Unavailable\r\nConnection: Keep-Alive\r\n\r\n<?xml version=\"1.0\"?>\n<report><state \
                        definition=\"x\"><text>too many sources connected</text></state></report>\n";
        for (answer, expected) in [
            (
                "HTTP/1.0 401 Authentication Required\r\n\r\nYou need to authenticate\r\n",
                SourceError::Unauthorized,
            ),
            ("HTTP/1.0 403 Forbidden\r\n\r\nMountpoint in use", SourceError::MountInUse),
            ("HTTP/1.1 409 Conflict\r\n\r\n<report/>", SourceError::MountInUse),
            (too_many, SourceError::Refused("HTTP 503, too many sources connected".to_owned())),
            ("HTTP/1.1 404 Not Found\r\n\r\n", SourceError::Refused("HTTP 404".to_owned())),
            ("SSH-2.0-OpenSSH_9.9\r\n\r\n", not_icecast()),
            (
                "HTTP/1.1 100 Continue\r\n",
                SourceError::Lost("the server closed the connection".to_owned()),
            ),
        ] {
            let server = FakeIcecast::start(&[Reply::Refuse(answer)]).await;
            assert_eq!(connect(&server).await.err(), Some(expected), "{answer}");
        }
    }

    #[tokio::test]
    async fn a_closed_port_is_unreachable_and_a_silent_server_times_out() {
        let server = FakeIcecast::start(&[Reply::Silence]).await;
        assert_eq!(connect(&server).await.err(), Some(SourceError::NoAnswer));

        let port = server.port;
        server.kill().await;
        let target = SourceTarget::new(&output(&format!("127.0.0.1:{port}"))).ok().unwrap();
        let error = SourceConnection::open(&target, TIMING).await.err();
        assert!(matches!(error, Some(SourceError::Unreachable(_))), "{error:?}");
    }

    #[tokio::test]
    async fn a_server_that_stops_reading_is_a_lost_connection() {
        let server = FakeIcecast::start(&[Reply::Freeze]).await;
        let mut connection = connect(&server).await.ok().unwrap();
        let chunk = [0; 4096];
        let mut accepted = 0;
        let error = loop {
            match connection.write(&chunk).await {
                Ok(()) => accepted += chunk.len(),
                Err(error) => break error,
            }
        };
        assert!(matches!(error, SourceError::Lost(_)), "{error:?}");
        // Both ends have buffers, but not for minutes of audio.
        assert!(accepted < 8 << 20, "{accepted} bytes vanished");
    }

    #[tokio::test]
    async fn a_dropped_connection_is_noticed_without_writing() {
        let server = FakeIcecast::start(&[]).await;
        let mut connection = connect(&server).await.ok().unwrap();
        server.kick_sources();
        let error = timeout(Duration::from_secs(1), connection.failed()).await.unwrap();
        assert!(matches!(error, SourceError::Lost(_)), "{error:?}");
    }

    #[tokio::test]
    async fn closing_waits_for_the_server_but_not_forever() {
        let server = FakeIcecast::start(&[Reply::Accept, Reply::Freeze]).await;
        connect(&server).await.ok().unwrap().close().await;
        assert!(server.log.lock().unwrap().active.is_empty());

        let frozen = connect(&server).await.ok().unwrap();
        let started = Instant::now();
        frozen.close().await;
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn titles_name_the_plain_mount() {
        let server = FakeIcecast::start(&[]).await;
        let target = SourceTarget::new(&output(&format!("127.0.0.1:{}", server.port))).ok().unwrap();
        update_title(&reqwest::Client::new(), &target, "Artist - Title").await.unwrap();
        server.fail_titles(1);
        assert!(update_title(&reqwest::Client::new(), &target, "").await.is_err());

        let log = server.log.lock().unwrap();
        assert!(log.titles[0].starts_with("GET /admin/metadata?mode=updinfo&mount=%2Fdaily+mix.mp3&song=Artist+-+Title HTTP/1.1\r\n"));
        assert!(log.titles[0].contains("\r\nauthorization: Basic c291cmNlOnNlY3JldA==\r\n"));
        assert!(log.titles[1].contains("&song=+ "));
    }

    #[tokio::test]
    async fn a_self_signed_certificate_is_accepted_only_on_request() {
        let server = FakeIcecast::start_tls().await;
        let mut output = output(&format!("https://localhost:{}", server.port));
        let target = SourceTarget::new(&output).ok().unwrap();
        let error = SourceConnection::open(&target, TIMING).await.err().unwrap();
        assert!(matches!(error, SourceError::Certificate(_)), "{error}");
        assert!(error.to_string().starts_with("certificate: "));
        let http = http_client(false).build().unwrap();
        assert!(update_title(&http, &target, "Title").await.is_err());

        output.accept_any_certificate = true;
        let target = SourceTarget::new(&output).ok().unwrap();
        let mut connection = SourceConnection::open(&target, TIMING).await.ok().unwrap();
        connection.claim(&target, &output).await.unwrap();
        let audio: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
        for chunk in audio.chunks(4096) {
            connection.write(chunk).await.unwrap();
        }
        let http = http_client(true).build().unwrap();
        update_title(&http, &target, "Title").await.unwrap();
        assert_eq!(server.log.lock().unwrap().titles.len(), 1);
        connection.close().await;
        assert!(server.log.lock().unwrap().audio[0] == audio);
    }

    #[tokio::test]
    #[ignore = "starts a real Icecast"]
    async fn a_real_icecast_takes_a_source_over_tls() {
        let dir = tempfile::tempdir().unwrap();
        let signed = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let root = dir.path().display();
        std::fs::write(dir.path().join("cert.pem"), signed.cert.pem() + &signed.signing_key.serialize_pem()).unwrap();
        let config = format!(
            "<icecast><authentication><source-password>secret</source-password></authentication>\
             <listen-socket><port>{port}</port><tls>1</tls></listen-socket>\
             <paths><logdir>{root}</logdir><webroot>{root}</webroot><adminroot>{root}</adminroot>\
             <tls-certificate>{root}/cert.pem</tls-certificate></paths></icecast>"
        );
        std::fs::write(dir.path().join("icecast.xml"), config).unwrap();
        let _icecast = tokio::process::Command::new("icecast")
            .arg("-c")
            .arg(dir.path().join("icecast.xml"))
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("Icecast is on PATH");

        let mut output = output(&format!("https://localhost:{port}"));
        let target = SourceTarget::new(&output).ok().unwrap();
        let mut attempts = 0;
        let refused = loop {
            match SourceConnection::open(&target, TIMING).await.err() {
                Some(SourceError::Unreachable(_)) if attempts < 50 => attempts += 1,
                error => break error,
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert!(matches!(refused, Some(SourceError::Certificate(_))), "{refused:?}");

        output.accept_any_certificate = true;
        let target = SourceTarget::new(&output).ok().unwrap();
        let mut connection = SourceConnection::open(&target, TIMING)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        connection.claim(&target, &output).await.unwrap();
        for _ in 0..20 {
            connection.write(&[7; 4096]).await.unwrap();
        }
        let http = http_client(true).build().unwrap();
        update_title(&http, &target, "Title").await.unwrap();
        let url = format!("https://localhost:{port}/daily%20mix.mp3");
        let http = http_client(true).build().unwrap();
        let mut listener = http.get(url).send().await.unwrap().error_for_status().unwrap();
        connection.write(&[7; 4096]).await.unwrap();
        assert!(listener.chunk().await.unwrap().unwrap().iter().all(|byte| *byte == 7));
        connection.close().await;
    }

    #[tokio::test]
    async fn a_server_without_tls_is_not_a_certificate_problem() {
        let server = FakeIcecast::start(&[Reply::Refuse("HTTP/1.0 400 Bad Request\r\n\r\n")]).await;
        let target = SourceTarget::new(&output(&format!("https://127.0.0.1:{}", server.port)))
            .ok()
            .unwrap();
        let error = SourceConnection::open(
            &target,
            Timing {
                connect: Duration::from_millis(300),
                ..TIMING
            },
        )
        .await
        .err();
        assert!(matches!(error, Some(SourceError::Unreachable(_))), "{error:?}");
    }

    #[test]
    fn a_missing_artist_or_title_leaves_no_separator() {
        let title = |artist: &str, title: &str| {
            song_title(&TrackMetadata {
                title: title.to_owned(),
                artist: artist.to_owned(),
            })
        };
        assert_eq!(title("Artist", "Title"), "Artist - Title");
        assert_eq!(title("", "News"), "News");
        assert_eq!(title("DJ", ""), "DJ");
    }
}
