use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::types::Json;
use uuid::Uuid;

use super::{message, target};
use crate::errors::AppError;
use crate::events::EventData;

const MAX_NAME_CHARS: usize = 255;
const MAX_FIELD_CHARS: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The event as JSON, for programs.
    Generic,
    Discord,
    /// Also Mattermost, which accepts the same messages.
    Slack,
    Telegram,
    /// TuneIn AIR: the song a station is playing.
    Tunein,
}

impl Kind {
    pub fn is_chat(self) -> bool {
        matches!(self, Self::Discord | Self::Slack | Self::Telegram)
    }
}

/// Which fields are used depends on the kind. Holds secrets, so it is neither
/// printable nor part of any answer.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Generic, Discord and Slack; for the last two it is a secret.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// Signs generic webhooks.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub secret: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub chat_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub token: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub partner_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub partner_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub station_key_id: String,
}

impl Config {
    /// What clients may see.
    fn public(&self, kind: Kind) -> Value {
        match kind {
            Kind::Generic => json!({ "url": self.url, "has_secret": !self.secret.is_empty() }),
            Kind::Discord | Kind::Slack => json!({ "has_url": !self.url.is_empty() }),
            Kind::Telegram => json!({ "chat_id": self.chat_id, "has_token": !self.token.is_empty() }),
            Kind::Tunein => json!({
                "partner_id": self.partner_id,
                "station_key_id": self.station_key_id,
                "has_partner_key": !self.partner_key.is_empty(),
            }),
        }
    }

    fn changed_by(mut self, changes: ConfigChanges) -> Self {
        for (field, change) in [
            (&mut self.url, changes.url),
            (&mut self.secret, changes.secret),
            (&mut self.chat_id, changes.chat_id),
            (&mut self.token, changes.token),
            (&mut self.partner_id, changes.partner_id),
            (&mut self.partner_key, changes.partner_key),
            (&mut self.station_key_id, changes.station_key_id),
        ] {
            if let Some(change) = change {
                *field = change.trim().to_owned();
            }
        }
        self
    }

    /// Keeps the fields of the kind, if they are usable.
    fn validated(self, kind: Kind, allow_private: bool) -> Result<Self, AppError> {
        let fields = [
            &self.url,
            &self.secret,
            &self.chat_id,
            &self.token,
            &self.partner_id,
            &self.partner_key,
            &self.station_key_id,
        ];
        if fields
            .iter()
            .any(|field| field.chars().count() > MAX_FIELD_CHARS || field.chars().any(char::is_control))
        {
            return Err(invalid("A setting is too long or contains control characters"));
        }
        Ok(match kind {
            Kind::Generic | Kind::Discord | Kind::Slack => {
                target::validate_url(&self.url, allow_private)?;
                Self {
                    url: self.url,
                    secret: if kind == Kind::Generic { self.secret } else { String::new() },
                    ..Self::default()
                }
            }
            Kind::Telegram => {
                if !is_chat_id(&self.chat_id) {
                    return Err(invalid("The chat is a number or a name like @channel"));
                }
                if !is_bot_token(&self.token) {
                    return Err(invalid("The bot token looks like 123456:ABC-def"));
                }
                Self {
                    chat_id: self.chat_id,
                    token: self.token,
                    ..Self::default()
                }
            }
            Kind::Tunein => {
                if self.partner_id.is_empty() || self.partner_key.is_empty() || !is_tunein_station(&self.station_key_id) {
                    return Err(invalid("TuneIn needs a partner ID, a partner key and a station ID like s12345"));
                }
                Self {
                    partner_id: self.partner_id,
                    partner_key: self.partner_key,
                    station_key_id: self.station_key_id,
                    ..Self::default()
                }
            }
        })
    }
}

fn all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_chat_id(text: &str) -> bool {
    match text.strip_prefix('@') {
        Some(name) => !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
        None => all_digits(text.strip_prefix('-').unwrap_or(text)),
    }
}

/// The token becomes a part of the path, so nothing else may get through.
fn is_bot_token(text: &str) -> bool {
    text.split_once(':').is_some_and(|(bot, key)| {
        all_digits(bot) && !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    })
}

fn is_tunein_station(text: &str) -> bool {
    text.strip_prefix('s').is_some_and(all_digits)
}

#[derive(sqlx::FromRow)]
pub struct Webhook {
    pub id: Uuid,
    /// `None`: events of every station and of the server.
    pub station_id: Option<Uuid>,
    pub name: String,
    pub kind: Kind,
    pub enabled: bool,
    pub events: Vec<String>,
    pub config: Json<Config>,
    pub message: String,
    pub allow_private_targets: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize)]
pub struct WebhookResponse {
    id: Uuid,
    station_id: Option<Uuid>,
    name: String,
    kind: Kind,
    enabled: bool,
    events: Vec<String>,
    config: Value,
    message: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    last_delivery: Option<Delivery>,
}

impl WebhookResponse {
    pub fn new(webhook: Webhook, last_delivery: Option<Delivery>) -> Self {
        Self {
            config: webhook.config.public(webhook.kind),
            id: webhook.id,
            station_id: webhook.station_id,
            name: webhook.name,
            kind: webhook.kind,
            enabled: webhook.enabled,
            events: webhook.events,
            message: webhook.message,
            created_at: webhook.created_at,
            updated_at: webhook.updated_at,
            last_delivery,
        }
    }
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Delivery {
    pub id: i64,
    #[serde(skip)]
    pub webhook_id: Uuid,
    pub event_type: String,
    pub state: String,
    pub attempts: i32,
    /// HTTP status of the last answer.
    pub response_status: Option<i32>,
    /// See [`super::sender::Problem`].
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
pub struct DeliveryPage {
    pub deliveries: Vec<Delivery>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

/// Absent fields keep their value.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct ConfigChanges {
    pub url: Option<String>,
    pub secret: Option<String>,
    pub chat_id: Option<String>,
    pub token: Option<String>,
    pub partner_id: Option<String>,
    pub partner_key: Option<String>,
    pub station_key_id: Option<String>,
}

/// Absent fields keep their value, or get their default in a new webhook.
#[derive(Deserialize)]
pub struct SaveWebhookRequest {
    pub name: Option<String>,
    pub kind: Option<Kind>,
    pub enabled: Option<bool>,
    pub events: Option<Vec<String>>,
    #[serde(default)]
    pub config: ConfigChanges,
    pub message: Option<String>,
}

/// What the user decides about a webhook, validated.
pub struct Settings {
    pub name: String,
    pub kind: Kind,
    pub enabled: bool,
    pub events: Vec<String>,
    pub config: Json<Config>,
    pub message: String,
    pub allow_private_targets: bool,
}

impl SaveWebhookRequest {
    /// `for_server`: the webhook may also get events of the server itself.
    pub fn into_settings(self, current: Option<Webhook>, for_server: bool, allow_private_targets: bool) -> Result<Settings, AppError> {
        let kind = match (&current, self.kind) {
            (Some(webhook), Some(kind)) if webhook.kind != kind => return Err(invalid("The kind of a webhook cannot be changed")),
            (Some(webhook), _) => webhook.kind,
            (None, kind) => kind.ok_or_else(|| invalid("The kind is missing"))?,
        };
        let (name, enabled, events, config, message) = match current {
            Some(webhook) => (webhook.name, webhook.enabled, webhook.events, webhook.config.0, webhook.message),
            None => (String::new(), true, Vec::new(), Config::default(), String::new()),
        };

        let name = self.name.map_or(name, |name| name.trim().to_owned());
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
            return Err(invalid("The name is empty, too long or contains control characters"));
        }
        let events = match kind {
            Kind::Tunein if for_server => return Err(invalid("TuneIn shows the songs of one station")),
            Kind::Tunein => vec!["song.changed".to_owned()],
            _ => validate_events(self.events.unwrap_or(events), for_server)?,
        };
        let message = match kind.is_chat() {
            true => self.message.unwrap_or(message).trim().to_owned(),
            false => String::new(),
        };
        if !message.is_empty() {
            message::validate(&message, &events).map_err(|error| AppError::bad_request(error.0).with_code("WEBHOOK_TEMPLATE_INVALID"))?;
        }
        let enabled = self.enabled.unwrap_or(enabled);
        // Everyone may switch off what an administrator has set up.
        let config = config.changed_by(self.config).validated(kind, allow_private_targets || !enabled)?;
        Ok(Settings {
            name,
            kind,
            enabled,
            events,
            config: Json(config),
            message,
            allow_private_targets,
        })
    }
}

/// In the order of the documentation, each type once.
fn validate_events(chosen: Vec<String>, for_server: bool) -> Result<Vec<String>, AppError> {
    let known = |event: &str| EventData::TYPES.contains(&event) && (for_server || !EventData::is_system(event));
    if chosen.is_empty() || !chosen.iter().all(|event| known(event)) {
        return Err(invalid("Choose at least one event, and only events that exist here"));
    }
    Ok(EventData::TYPES
        .iter()
        .filter(|event| chosen.iter().any(|chosen| chosen == *event))
        .map(|event| (*event).to_owned())
        .collect())
}

pub fn invalid(message: &str) -> AppError {
    AppError::bad_request(message.into()).with_code("WEBHOOK_INVALID")
}

#[derive(Deserialize)]
pub struct TestRequest {
    /// The first selected one when absent.
    pub event_type: Option<String>,
}

#[derive(Deserialize)]
pub struct PreviewRequest {
    pub event_type: String,
    #[serde(default)]
    pub message: String,
}

/// Exactly one is set.
#[derive(Serialize)]
pub struct PreviewResponse {
    pub text: Option<String>,
    pub error: Option<String>,
}

#[derive(Deserialize)]
pub struct DeliveryQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}
