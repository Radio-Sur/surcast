//! One attempt to tell a target about an event. The addresses contain secrets
//! (Discord, Telegram, TuneIn), so nothing here passes on a `reqwest` error:
//! its text names the address.

use std::error::Error;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use hmac::{Hmac, KeyInit, Mac};
use reqwest::header::{HeaderMap, CONTENT_TYPE, RETRY_AFTER};
use reqwest::{redirect, Client, ClientBuilder, RequestBuilder, StatusCode, Url};
use serde_json::{json, Value};
use sha2::Sha256;

use super::message::{self, Escape};
use super::models::{Kind, Webhook};
use super::target::{is_refused, AddressRefused, PublicResolver};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(10);
const TELEGRAM_URL: &str = "https://api.telegram.org";
const TUNEIN_URL: &str = "https://air.radiotime.com";

/// Why a delivery did not arrive. The panel translates these names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// No answer in time.
    Timeout,
    /// Unknown host, refused connection, broken certificate, ...
    Connection,
    /// An address inside the server's network, see [`super::target`].
    AddressRefused,
    /// The target answered with another address. It is not followed.
    Redirect,
    /// The target answered with an error status.
    Status,
    /// The message template failed.
    Template,
    /// The message template gave no text.
    EmptyMessage,
    /// Waited until nobody was interested any more.
    Outdated,
    /// The webhook was switched off while the delivery waited.
    Disabled,
}

impl Problem {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Connection => "connection",
            Self::AddressRefused => "address_refused",
            Self::Redirect => "redirect",
            Self::Status => "status",
            Self::Template => "template",
            Self::EmptyMessage => "empty_message",
            Self::Outdated => "outdated",
            Self::Disabled => "disabled",
        }
    }
}

/// How an attempt ended. Without a `problem` the target accepted it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub status: Option<u16>,
    pub problem: Option<Problem>,
    /// The target asked for this pause.
    pub retry_after: Option<TimeDelta>,
}

impl Outcome {
    pub fn failed(problem: Problem) -> Self {
        Self {
            problem: Some(problem),
            ..Self::default()
        }
    }

    /// Whether another attempt may succeed.
    pub fn is_temporary(&self) -> bool {
        match self.problem {
            Some(Problem::Timeout | Problem::Connection) => true,
            Some(Problem::Status) => matches!(self.status, Some(408 | 429 | 500..)),
            _ => false,
        }
    }

    pub fn error(&self) -> Option<&'static str> {
        self.problem.map(Problem::as_str)
    }
}

pub struct Sender {
    /// Connects to public addresses only.
    public: Client,
    any: Client,
    telegram_url: String,
    tunein_url: String,
}

/// The process-wide sender with the real addresses of the services.
pub fn shared() -> &'static Sender {
    static SENDER: LazyLock<Sender> = LazyLock::new(|| Sender::new(TELEGRAM_URL, TUNEIN_URL));
    &SENDER
}

impl Sender {
    pub fn new(telegram_url: &str, tunein_url: &str) -> Self {
        let build = |builder: ClientBuilder| builder.build().expect("the HTTP client can be built");
        Self {
            public: build(builder().dns_resolver(Arc::new(PublicResolver))),
            any: build(builder()),
            telegram_url: telegram_url.into(),
            tunein_url: tunein_url.into(),
        }
    }

    pub async fn send(&self, webhook: &Webhook, delivery_id: i64, payload: &Value) -> Outcome {
        let request = match self.request(webhook, delivery_id, payload) {
            Ok(request) => request,
            Err(problem) => return Outcome::failed(problem),
        };
        match request.send().await {
            Ok(response) => {
                let status = response.status();
                Outcome {
                    status: Some(status.as_u16()),
                    problem: problem_of(status),
                    retry_after: retry_after(response.headers()),
                }
            }
            Err(error) => Outcome::failed(classify(&error)),
        }
    }

    fn request(&self, webhook: &Webhook, delivery_id: i64, payload: &Value) -> Result<RequestBuilder, Problem> {
        let client = if webhook.allow_private_targets { &self.any } else { &self.public };
        let config = &webhook.config;
        let text = || match message::render(&webhook.message, payload, Escape::of(webhook.kind)) {
            Ok(text) if text.is_empty() => Err(Problem::EmptyMessage),
            Ok(text) => Ok(text),
            Err(_) => Err(Problem::Template),
        };
        let url = match webhook.kind {
            Kind::Generic | Kind::Discord | Kind::Slack => config.url.clone(),
            Kind::Telegram => format!("{}/bot{}/sendMessage", self.telegram_url, config.token),
            Kind::Tunein => format!("{}/Playing.ashx", self.tunein_url),
        };
        let url = Url::parse(&url).map_err(|_| Problem::Connection)?;
        if !webhook.allow_private_targets && is_refused(&url) {
            return Err(Problem::AddressRefused);
        }
        Ok(match webhook.kind {
            Kind::Generic => {
                let body = payload.to_string();
                let mut request = client
                    .post(url)
                    .header(CONTENT_TYPE, "application/json")
                    .header("X-Surcast-Event", payload["type"].as_str().unwrap_or_default())
                    .header("X-Surcast-Delivery", delivery_id);
                if !config.secret.is_empty() {
                    request = request.header("X-Surcast-Signature", signature(&config.secret, body.as_bytes()));
                }
                request.body(body)
            }
            Kind::Discord => client.post(url).json(&json!({
                "embeds": [{ "description": text()?, "color": color(payload), "timestamp": payload["time"] }],
                "allowed_mentions": { "parse": [] },
            })),
            Kind::Slack => client.post(url).json(&json!({ "text": text()? })),
            Kind::Telegram => client.post(url).json(&json!({
                "chat_id": config.chat_id,
                "text": text()?,
                "parse_mode": "HTML",
                "link_preview_options": { "is_disabled": true },
            })),
            Kind::Tunein => client.get(url).query(&[
                ("partnerId", config.partner_id.as_str()),
                ("partnerKey", config.partner_key.as_str()),
                ("id", config.station_key_id.as_str()),
                ("title", payload["data"]["title"].as_str().unwrap_or_default()),
                ("artist", payload["data"]["artist"].as_str().unwrap_or_default()),
            ]),
        })
    }
}

fn builder() -> ClientBuilder {
    Client::builder()
        .user_agent(concat!("Surcast/", env!("CARGO_PKG_VERSION")))
        // The checks of `target` apply to the host in the address only.
        .redirect(redirect::Policy::none())
        .no_proxy()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(TIMEOUT)
        // Targets close idle connections long before the next event.
        .pool_max_idle_per_host(0)
}

fn signature(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

/// The stripe next to a Discord message.
fn color(payload: &Value) -> u32 {
    match payload["type"].as_str().unwrap_or_default() {
        "station.started" | "playback.resumed" | "live.started" | "mount.connected" | "backup.completed" => 0x2e_7d32,
        "station.stopped" | "mount.disconnected" | "backup.failed" => 0xc6_2828,
        "playback.paused" | "live.ended" => 0xed_6c02,
        _ => 0x19_76d2,
    }
}

fn problem_of(status: StatusCode) -> Option<Problem> {
    match status {
        _ if status.is_success() => None,
        _ if status.is_redirection() => Some(Problem::Redirect),
        _ => Some(Problem::Status),
    }
}

fn classify(error: &reqwest::Error) -> Problem {
    let mut source: Option<&(dyn Error + 'static)> = error.source();
    while let Some(cause) = source {
        if cause.is::<AddressRefused>() {
            return Problem::AddressRefused;
        }
        source = cause.source();
    }
    match error.is_timeout() {
        true => Problem::Timeout,
        false => Problem::Connection,
    }
}

/// Seconds or a date.
fn retry_after(headers: &HeaderMap) -> Option<TimeDelta> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    match value.parse::<u32>() {
        Ok(seconds) => Some(TimeDelta::seconds(seconds.into())),
        Err(_) => DateTime::parse_from_rfc2822(value)
            .ok()
            .map(|at| at.with_timezone(&Utc) - Utc::now()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signature_is_a_plain_hmac_sha256() {
        // RFC 4231, test case 2.
        assert_eq!(
            signature("Jefe", b"what do ya want for nothing?"),
            "sha256=5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn retry_after_is_seconds_or_a_date() {
        let parse = |value: &str| retry_after(&HeaderMap::from_iter([(RETRY_AFTER, value.parse().unwrap())]));
        assert_eq!(parse("90"), Some(TimeDelta::seconds(90)));
        let date = (Utc::now() + TimeDelta::seconds(120))
            .format("%a, %d %b %Y %H:%M:%S GMT")
            .to_string();
        let pause = parse(&date).unwrap();
        assert!((118..=120).contains(&pause.num_seconds()), "{pause}");
        assert_eq!(parse("soon"), None);
        assert_eq!(parse("-5"), None);
    }
}
