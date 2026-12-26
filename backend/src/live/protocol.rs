//! The parts of HTTP and of the older Icecast source protocol that DJ
//! software uses. Real clients bend the rules, so parsing is lenient.

use base64::prelude::{Engine, BASE64_STANDARD};
use tokio::io::{AsyncRead, AsyncReadExt};

const MAX_HEAD: usize = 16 * 1024;
/// Longest accepted line with the size of a chunk.
const MAX_CHUNK_LINE: usize = 1024;

#[derive(Debug)]
pub(super) enum HeadError {
    /// Closed before a request was complete.
    Closed,
    TooLarge,
    Malformed,
}

/// A request line with its headers.
#[derive(Debug)]
pub(super) struct Head {
    pub method: String,
    target: Vec<u8>,
    /// `HTTP/1.1` clients get an answer in that version, all others
    /// (`ICE/1.0`) in `HTTP/1.0`.
    http11: bool,
    /// Names in lower case.
    headers: Vec<(String, String)>,
}

/// Reads up to the end of the headers. Also returns what already arrived of
/// the body.
pub(super) async fn read_head(reader: &mut (impl AsyncRead + Unpin)) -> Result<(Head, Vec<u8>), HeadError> {
    let mut data = Vec::with_capacity(1024);
    let mut searched = 0;
    loop {
        if reader.read_buf(&mut data).await.map_err(|_| HeadError::Closed)? == 0 {
            return Err(HeadError::Closed);
        }
        if let Some((head, body)) = find_end(&data, searched) {
            let rest = data.split_off(body);
            data.truncate(head);
            return parse(&data).map(|head| (head, rest)).ok_or(HeadError::Malformed);
        }
        if data.len() > MAX_HEAD {
            return Err(HeadError::TooLarge);
        }
        // The end marker may be split between two reads.
        searched = data.len().saturating_sub(3);
    }
}

/// Where the headers end and the body begins. Bare line feeds count, too.
fn find_end(data: &[u8], from: usize) -> Option<(usize, usize)> {
    (from..data.len())
        .filter(|&at| data[at] == b'\n')
        .find_map(|at| match &data[at + 1..] {
            [b'\n', ..] => Some((at, at + 2)),
            [b'\r', b'\n', ..] => Some((at, at + 3)),
            _ => None,
        })
}

fn parse(head: &[u8]) -> Option<Head> {
    let mut lines = head
        .split(|&byte| byte == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    let request = lines.next()?;
    // The target may contain unescaped spaces, for example in song titles.
    let method_end = request.iter().position(|&byte| byte == b' ')?;
    let version_start = request.iter().rposition(|&byte| byte == b' ')?;
    if version_start <= method_end {
        return None;
    }
    let version = &request[version_start + 1..];
    if !(version.starts_with(b"HTTP/") || version.starts_with(b"ICE/")) {
        return None;
    }
    Some(Head {
        method: std::str::from_utf8(&request[..method_end]).ok()?.to_ascii_uppercase(),
        target: request[method_end + 1..version_start].to_vec(),
        http11: version == b"HTTP/1.1",
        headers: lines
            .filter_map(|line| {
                let colon = line.iter().position(|&byte| byte == b':')?;
                Some((
                    text(&line[..colon]).trim().to_ascii_lowercase(),
                    text(&line[colon + 1..]).trim().to_owned(),
                ))
            })
            .collect(),
    })
}

/// UTF-8, or Latin-1 as sent by older software.
fn text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|&byte| char::from(byte)).collect(),
    }
}

fn percent_decode(bytes: &[u8], plus_is_space: bool) -> String {
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = bytes.get(at + 1..at + 3).and_then(|digits| {
            let digit = |byte: u8| char::from(byte).to_digit(16);
            Some((digit(digits[0])? * 16 + digit(digits[1])?) as u8)
        });
        match (bytes[at], escaped) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                at += 3;
                continue;
            }
            (b'+', _) if plus_is_space => decoded.push(b' '),
            (byte, _) => decoded.push(byte),
        }
        at += 1;
    }
    text(&decoded)
}

impl Head {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    }

    /// The decoded path without the query.
    pub fn path(&self) -> String {
        let path = self.target.split(|&byte| byte == b'?').next().unwrap_or_default();
        percent_decode(path, false)
    }

    /// A decoded query parameter.
    pub fn query(&self, name: &str) -> Option<String> {
        let start = self.target.iter().position(|&byte| byte == b'?')? + 1;
        self.target[start..].split(|&byte| byte == b'&').find_map(|pair| {
            let value = pair.strip_prefix(name.as_bytes())?.strip_prefix(b"=")?;
            Some(percent_decode(value, true))
        })
    }

    /// Username and password of the Basic authentication.
    pub fn credentials(&self) -> Option<(String, String)> {
        let (scheme, encoded) = self.header("authorization")?.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("basic") {
            return None;
        }
        let decoded = text(&BASE64_STANDARD.decode(encoded.trim()).ok()?);
        let (username, password) = decoded.split_once(':')?;
        Some((username.to_owned(), password.to_owned()))
    }

    pub fn expects_continue(&self) -> bool {
        self.header("expect")
            .is_some_and(|value| value.eq_ignore_ascii_case("100-continue"))
    }

    pub fn body(&self) -> Body {
        let chunked = self
            .header("transfer-encoding")
            .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
        if chunked {
            return Body::Chunked(Chunked::default());
        }
        match self.header("content-length").and_then(|value| value.parse().ok()) {
            // Streams have no length; software that sends one at all sends 0.
            None | Some(0) => Body::UntilClosed,
            Some(length) => Body::Sized(length),
        }
    }

    /// A complete answer after which the connection is closed.
    pub fn response(&self, status: u16, reason: &str, headers: &str, body: &str) -> String {
        format!(
            "{} {status} {reason}\r\nServer: Surcast\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            self.version(),
            body.len()
        )
    }

    /// Tells the DJ software to start sending.
    pub fn go_ahead(&self) -> String {
        if self.expects_continue() {
            "HTTP/1.1 100 Continue\r\n\r\n".to_owned()
        } else {
            format!("{} 200 OK\r\nServer: Surcast\r\n\r\n", self.version())
        }
    }

    fn version(&self) -> &'static str {
        if self.http11 {
            "HTTP/1.1"
        } else {
            "HTTP/1.0"
        }
    }
}

/// How the audio is wrapped inside the connection.
#[derive(Debug)]
pub(super) enum Body {
    UntilClosed,
    /// Bytes left.
    Sized(u64),
    Chunked(Chunked),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct MalformedChunk;

impl Body {
    /// Takes the audio out of what was received.
    pub fn unwrap(&mut self, mut received: Vec<u8>) -> Result<Vec<u8>, MalformedChunk> {
        match self {
            Self::UntilClosed => Ok(received),
            Self::Sized(left) => {
                received.truncate(usize::try_from(*left).unwrap_or(usize::MAX));
                *left -= received.len() as u64;
                Ok(received)
            }
            Self::Chunked(chunked) => chunked.unwrap(&received),
        }
    }

    /// Whether the sender announced the end, instead of just disconnecting.
    pub fn is_complete(&self) -> bool {
        matches!(
            self,
            Self::Sized(0)
                | Self::Chunked(Chunked {
                    state: ChunkState::End,
                    ..
                })
        )
    }
}

#[derive(Debug, Default)]
pub(super) struct Chunked {
    state: ChunkState,
    line: Vec<u8>,
}

#[derive(Debug, Default, PartialEq, Eq)]
enum ChunkState {
    #[default]
    Size,
    Data(u64),
    /// The line break after the data.
    DataEnd,
    /// Headers after the last chunk.
    Trailer,
    End,
}

impl Chunked {
    fn unwrap(&mut self, mut received: &[u8]) -> Result<Vec<u8>, MalformedChunk> {
        let mut audio = Vec::with_capacity(received.len());
        while !received.is_empty() && self.state != ChunkState::End {
            if let ChunkState::Data(left) = &mut self.state {
                let take = received.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                audio.extend_from_slice(&received[..take]);
                received = &received[take..];
                *left -= take as u64;
                if *left == 0 {
                    self.state = ChunkState::DataEnd;
                }
                continue;
            }
            let end = received.iter().position(|&byte| byte == b'\n');
            self.line.extend_from_slice(&received[..end.unwrap_or(received.len())]);
            if self.line.len() > MAX_CHUNK_LINE {
                return Err(MalformedChunk);
            }
            let Some(end) = end else { break };
            received = &received[end + 1..];
            let line = std::mem::take(&mut self.line);
            let line = line.strip_suffix(b"\r").unwrap_or(&line);
            self.state = match self.state {
                ChunkState::Size => match parse_size(line)? {
                    0 => ChunkState::Trailer,
                    size => ChunkState::Data(size),
                },
                ChunkState::DataEnd if line.is_empty() => ChunkState::Size,
                ChunkState::Trailer if line.is_empty() => ChunkState::End,
                ChunkState::Trailer => ChunkState::Trailer,
                _ => return Err(MalformedChunk),
            };
        }
        Ok(audio)
    }
}

fn parse_size(line: &[u8]) -> Result<u64, MalformedChunk> {
    let digits = line.split(|&byte| byte == b';').next().unwrap_or_default().trim_ascii();
    if !digits.first().is_some_and(u8::is_ascii_hexdigit) {
        return Err(MalformedChunk);
    }
    std::str::from_utf8(digits)
        .ok()
        .and_then(|digits| u64::from_str_radix(digits, 16).ok())
        .ok_or(MalformedChunk)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn head(request: &[u8]) -> Result<(Head, Vec<u8>), HeadError> {
        read_head(&mut &request[..]).await
    }

    #[tokio::test]
    async fn the_beginning_of_the_audio_is_kept_however_the_request_is_split() {
        for request in [
            &b"SOURCE /mix.mp3 ICE/1.0\r\nAuthorization: Basic ZGo6cGE6c3M=\r\nice-name: \xe9t\xe9\r\n\r\n\xff\xfbaudio"[..],
            b"SOURCE /mix.mp3 ICE/1.0\nAuthorization:basic ZGo6cGE6c3M=\nice-name: \xe9t\xe9\n\n\xff\xfbaudio",
        ] {
            for split in 1..request.len() {
                let (first, second) = request.split_at(split);
                let mut reader = tokio_test_reader(first, second);
                let (head, mut rest) = read_head(&mut reader).await.unwrap();
                reader.read_to_end(&mut rest).await.unwrap();
                assert_eq!((head.method.as_str(), head.path().as_str()), ("SOURCE", "/mix.mp3"));
                assert_eq!(head.header("ice-name"), Some("été"));
                assert_eq!(head.credentials(), Some(("dj".into(), "pa:ss".into())));
                assert_eq!(rest, b"\xff\xfbaudio", "split at {split}");
            }
        }
    }

    fn tokio_test_reader<'a>(first: &'a [u8], second: &'a [u8]) -> impl AsyncRead + Unpin + 'a {
        first.chain(second)
    }

    #[tokio::test]
    async fn nonsense_and_endless_headers_are_refused() {
        assert!(matches!(head(b"\x16\x03\x01\x02\n\n").await, Err(HeadError::Malformed)));
        assert!(matches!(head(b"SOURCE /x\r\n\r\n").await, Err(HeadError::Malformed)));
        assert!(matches!(head(b"SOURCE /x ICE/1.0\r\nA: b").await, Err(HeadError::Closed)));
        let endless = [&b"PUT / HTTP/1.1\r\n"[..], &b"a: b\r\n".repeat(10_000)].concat();
        assert!(matches!(head(&endless).await, Err(HeadError::TooLarge)));
    }

    #[tokio::test]
    async fn titles_survive_every_way_of_encoding_them() {
        for (query, expected) in [
            (&b"song=Zg%C5%82o%C5%9B+-+A%26B%2B"[..], "Zgłoś - A&B+"),
            (b"song=Beyonc%E9%20-%20Halo", "Beyoncé - Halo"),
            (b"song=Beyonc\xe9 - Halo", "Beyoncé - Halo"),
            (b"song=100% pure%", "100% pure%"),
        ] {
            let request = [
                b"GET /admin/metadata?mode=updinfo&mount=%2Fmy-station&",
                query,
                b" HTTP/1.0\r\n\r\n",
            ]
            .concat();
            let (head, _) = head(&request).await.unwrap();
            assert_eq!(head.query("song").as_deref(), Some(expected));
            assert_eq!(head.query("mount").as_deref(), Some("/my-station"));
            assert_eq!(head.query("title"), None);
        }
    }

    #[test]
    fn chunks_are_joined_wherever_the_packets_end() {
        let wire = b"5\r\nhello\r\n00006;x=y\r\n world\r\n0\r\nX: y\r\n\r\nignored";
        for size in 1..wire.len() {
            let mut body = Body::Chunked(Chunked::default());
            let mut audio = Vec::new();
            for packet in wire.chunks(size) {
                audio.extend(body.unwrap(packet.to_vec()).unwrap());
            }
            assert_eq!(audio, b"hello world", "packets of {size}");
            assert!(body.is_complete());
        }
    }

    #[test]
    fn broken_chunks_are_errors() {
        for wire in [
            &b"hello\r\n"[..],
            b"-5\r\n",
            b"+5\r\n",
            b"3\r\nabcd\r\n",
            b"fffffffffffffffff\r\n",
            &[b'1'; 5000],
        ] {
            assert_eq!(
                Body::Chunked(Chunked::default()).unwrap(wire.to_vec()),
                Err(MalformedChunk),
                "{wire:?}"
            );
        }
    }

    #[test]
    fn an_announced_length_ends_the_stream() {
        let mut body = Body::Sized(5);
        assert_eq!(body.unwrap(b"abc".to_vec()).unwrap(), b"abc");
        assert!(!body.is_complete());
        assert_eq!(body.unwrap(b"defg".to_vec()).unwrap(), b"de");
        assert!(body.is_complete());
    }
}
