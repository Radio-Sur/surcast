//! Texts of chat messages: a Handlebars template of the user, or a built-in
//! one per event. Templates only see the flat list of [`TAGS`], and have no
//! loops, partials or file access, so rendering is short and bounded.

use std::sync::LazyLock;

use chrono::{DateTime, Local, TimeDelta, Utc};
use handlebars::template::{HelperTemplate, Parameter, TemplateElement};
use handlebars::{no_escape, Handlebars, Renderable, Template};
use serde_json::{json, Value};
use uuid::Uuid;

use super::models::Kind;
use crate::events::{EventData, OnAirKind};
use crate::tts::template::{helper, raw, Form, TemplateError, REGISTRY};

/// Bytes.
const MAX_TEMPLATE: usize = 2000;
/// Checked before parsing. Bounds how deep the parsed tree can get.
const MAX_TAGS: usize = 100;
const MAX_PARENTHESES: usize = 50;
/// Titles come from files and DJs and can be arbitrarily long.
const MAX_VALUE_CHARS: usize = 300;
/// Discord and Telegram refuse longer messages than 4096 characters.
const MAX_MESSAGE_CHARS: usize = 4000;

/// Values a template can read. The ones an event does not have are empty.
/// The panel lists them in `lib/webhook-events.ts`.
const TAGS: [&str; 21] = [
    "event",
    "station",
    "time",
    "date",
    "kind",
    "title",
    "artist",
    "artists",
    "album",
    "playlist",
    "duration",
    "dj",
    "listeners",
    "unique_listeners",
    "listeners_before",
    "songs_ahead",
    "mount",
    "file_name",
    "size",
    "format",
    "error",
];

/// How values are escaped, so that a title cannot format the message or
/// mention people. The text of the template itself may do both.
#[derive(Clone, Copy)]
pub enum Escape {
    /// For the preview.
    None,
    Discord,
    Slack,
    /// Messages are sent with `parse_mode: HTML`.
    Telegram,
}

impl Escape {
    pub fn of(kind: Kind) -> Self {
        match kind {
            Kind::Discord => Self::Discord,
            Kind::Slack => Self::Slack,
            Kind::Telegram => Self::Telegram,
            Kind::Generic | Kind::Tunein => Self::None,
        }
    }
}

fn escape_discord(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '\\' | '*' | '_' | '~' | '`' | '|' | '<' | '>' | '#' | '[' | ']' | '@') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn escape_slack(text: &str) -> String {
    escape_html(text)
        .replace("&quot;", "\"")
        // Mattermost reads `@channel` even in plain text.
        .replace('@', "@\u{200b}")
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// By [`Escape`].
static REGISTRIES: LazyLock<[Handlebars<'static>; 4]> = LazyLock::new(|| {
    let escapes: [fn(&str) -> String; 4] = [no_escape, escape_discord, escape_slack, escape_html];
    escapes.map(|escape| {
        let mut registry = REGISTRY.clone();
        registry.register_escape_fn(escape);
        registry
    })
});

/// The message for a stored event. An empty `template` means the built-in text.
pub fn render(template: &str, payload: &Value, escape: Escape) -> Result<String, TemplateError> {
    let template = match template {
        "" => builtin(payload["type"].as_str().unwrap_or_default()),
        template => template,
    };
    let template = parse(template)?;
    let context = handlebars::Context::from(context(payload));
    let text = template
        .renders(&REGISTRIES[escape as usize], &context, &mut handlebars::RenderContext::new(None))
        .map_err(|error| TemplateError(error.reason().to_string()))?;
    if text.chars().count() > MAX_MESSAGE_CHARS {
        return Err(TemplateError(format!("the message is longer than {MAX_MESSAGE_CHARS} characters")));
    }
    Ok(text.trim().to_owned())
}

/// Tries the template with a sample of every chosen event.
pub fn validate(template: &str, events: &[String]) -> Result<(), TemplateError> {
    for event in events {
        if let Some(payload) = sample(event, None, None) {
            render(template, &payload, Escape::None)?;
        }
    }
    Ok(())
}

fn builtin(event_type: &str) -> &'static str {
    match event_type {
        "song.changed" => {
            "{{#if (eq kind \"live\")}}{{artist}} is live on {{station}}{{#if title}}: {{title}}{{/if}}\
             {{else}}Now playing on {{station}}: {{#if artist}}{{artist}} – {{/if}}{{title}}{{/if}}"
        }
        "queue.changed" => "Songs waiting in the queue of {{station}}: {{songs_ahead}}",
        "station.started" => "{{station}} is on air.",
        "station.stopped" => "{{station}} is off air.",
        "playback.paused" => "{{station}} is paused.",
        "playback.resumed" => "{{station}} is playing again.",
        "playback.failed" => "Playback on {{station}} has failed and is being restored: {{error}}",
        "playback.recovered" => "Playback on {{station}} has been restored.",
        "emergency.started" => "{{station}} has nothing to play. Emergency audio is on: {{#if artist}}{{artist}} – {{/if}}{{title}}",
        "emergency.ended" => "Emergency audio on {{station}} is off.",
        "live.started" => "{{dj}} is live on {{station}} now.",
        "live.ended" => "{{dj}} has finished the show on {{station}} after {{duration}}.",
        "recording.ready" => "The recording of {{dj}} on {{station}} is ready ({{size}}).",
        "listeners.changed" => "Listeners of {{station}}: {{listeners}} (before: {{listeners_before}})",
        "mount.connected" => "The stream {{mount}} of {{station}} is online.",
        "mount.disconnected" => "The stream {{mount}} of {{station}} is offline{{#if error}}: {{error}}{{else}}.{{/if}}",
        "backup.completed" => "The backup {{file_name}} is complete ({{size}}).",
        "backup.failed" => "The backup has failed: {{error}}",
        _ => "{{event}}",
    }
}

fn context(payload: &Value) -> Value {
    let data = &payload["data"];
    let text = |value: &Value| -> Value {
        let Some(text) = value.as_str() else { return Value::Null };
        let clean = |c: char| if c.is_control() { ' ' } else { c };
        text.chars().take(MAX_VALUE_CHARS).map(clean).collect::<String>().into()
    };
    // A list reads as a text, so that templates need no loops.
    let names = |value: &Value| -> Value {
        let names: Vec<&str> = value.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        text(&names.join(", ").into())
    };
    let at = |value: &Value| value.as_str().and_then(|time| time.parse::<DateTime<Utc>>().ok());
    let time = at(&payload["time"]).map(|time| time.with_timezone(&Local));
    let duration = match (at(&data["started_at"]), at(&data["ended_at"])) {
        (Some(started), Some(ended)) => Some(ended - started),
        // A DJ has no planned end.
        _ => data["duration"].as_i64().filter(|seconds| *seconds > 0).map(TimeDelta::seconds),
    };
    json!({
        "event": payload["type"],
        "station": text(&payload["station"]["name"]),
        "time": time.map(|time| time.format("%H:%M").to_string()),
        "date": time.map(|time| time.format("%Y-%m-%d").to_string()),
        "kind": data["kind"],
        "title": text(&data["title"]),
        "artist": text(&data["artist"]),
        "artists": names(&data["artists"]),
        "album": text(&data["album"]),
        "playlist": text(&data["playlist_name"]),
        "duration": duration.map(clock),
        "dj": text(&data["streamer_name"]),
        "listeners": data["listeners"],
        "unique_listeners": data["unique"],
        "listeners_before": data["previous"],
        "songs_ahead": data["songs_ahead"],
        "mount": text(&data["path"]),
        "file_name": text(&data["file_name"]),
        "size": data["bytes"].as_f64().map(size),
        "format": data["format"],
        "error": text(&data["error"]),
    })
}

/// `3:34`, `1:02:03`
fn clock(duration: TimeDelta) -> String {
    let seconds = duration.num_seconds();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match hours {
        0 => format!("{minutes}:{seconds:02}"),
        _ => format!("{hours}:{minutes:02}:{seconds:02}"),
    }
}

fn size(bytes: f64) -> String {
    match bytes / 1_000_000.0 {
        megabytes if megabytes < 1000.0 => format!("{megabytes:.1} MB"),
        megabytes => format!("{:.1} GB", megabytes / 1000.0),
    }
}

fn parse(content: &str) -> Result<Template, TemplateError> {
    for (count, limit, what) in [
        (content.len(), MAX_TEMPLATE, "bytes"),
        (content.matches("{{").count(), MAX_TAGS, "tags"),
        (content.matches('(').count(), MAX_PARENTHESES, "parentheses"),
    ] {
        if count > limit {
            return Err(TemplateError(format!("the message has more than {limit} {what}")));
        }
    }
    let template = Template::compile(content).map_err(|error| TemplateError(error.reason().to_string()))?;
    check(&template)?;
    Ok(template)
}

/// Finds unknown tags and helpers also in branches that a sample skips.
fn check(template: &Template) -> Result<(), TemplateError> {
    for element in &template.elements {
        match element {
            TemplateElement::RawString(_) | TemplateElement::Comment(_) => {}
            TemplateElement::Expression(tag) => match &tag.name {
                Parameter::Path(path) if helper(raw(path)).is_none() => check_parameter(&tag.name)?,
                _ => check_call(tag)?,
            },
            TemplateElement::HelperBlock(block) => {
                check_call(block)?;
                for branch in [&block.template, &block.inverse].into_iter().flatten() {
                    check(branch)?;
                }
            }
            TemplateElement::HtmlExpression(_) => {
                return Err(TemplateError("write tags with two braces: {{title}}".into()));
            }
            _ => return Err(TemplateError("partials and decorators are not supported".into())),
        }
    }
    Ok(())
}

fn check_call(call: &HelperTemplate) -> Result<(), TemplateError> {
    let name = call.name.as_name().unwrap_or_default();
    // Every tag is a plain value, so these have nothing to work with.
    let Some((form, arity)) = helper(name).filter(|_| !matches!(name, "each" | "with" | "join")) else {
        return Err(TemplateError(format!("unknown helper \"{name}\"")));
    };
    let misplaced = match form {
        Form::Block => !call.block,
        Form::Inline => call.block,
        Form::Any => false,
    };
    if misplaced || !arity.contains(&call.params.len()) {
        return Err(TemplateError(format!("\"{name}\" is used the wrong way")));
    }
    call.params.iter().chain(call.hash.values()).try_for_each(check_parameter)
}

fn check_parameter(parameter: &Parameter) -> Result<(), TemplateError> {
    match parameter {
        Parameter::Path(path) if !TAGS.contains(&raw(path)) => Err(TemplateError(format!("unknown tag \"{}\"", raw(path)))),
        Parameter::Subexpression(sub) => match sub.as_element() {
            TemplateElement::Expression(call) => check_call(call),
            _ => Ok(()),
        },
        _ => Ok(()),
    }
}

/// A made-up event as it would be stored, for tests and previews. `None` for
/// an unknown type.
pub fn sample(event_type: &str, station_id: Option<Uuid>, station: Option<(String, String)>) -> Option<Value> {
    let now = Utc::now();
    let (broadcast_id, streamer_id, mount_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let streamer_name = "DJ Nova".to_owned();
    let started_at = now - TimeDelta::minutes(90);
    let path = "/radio.mp3".to_owned();
    let data = match event_type {
        "song.changed" => EventData::SongChanged {
            kind: OnAirKind::Song,
            queue_item_id: Some(Uuid::new_v4()),
            song_id: Some(Uuid::new_v4()),
            title: "Midnight Signal".into(),
            artist: "Paper Lanterns".into(),
            artists: vec!["Paper Lanterns".into(), "Marta Wolna".into()],
            album: "City Lights".into(),
            playlist_name: "Evening".into(),
            duration: 214,
            started_at: now,
        },
        "queue.changed" => EventData::QueueChanged { songs_ahead: 12 },
        "station.started" => EventData::StationStarted {},
        "station.stopped" => EventData::StationStopped {},
        "playback.paused" => EventData::PlaybackPaused {},
        "playback.resumed" => EventData::PlaybackResumed {},
        "playback.failed" => EventData::PlaybackFailed {
            error: "GStreamer pipeline failure: Internal data stream error.".into(),
            retry_in: 1,
        },
        "playback.recovered" => EventData::PlaybackRecovered {},
        "emergency.started" => EventData::EmergencyStarted {
            song_id: Uuid::new_v4(),
            title: "Open Window".into(),
            artist: "Paper Lanterns".into(),
            artists: vec!["Paper Lanterns".into()],
        },
        "emergency.ended" => EventData::EmergencyEnded {},
        "live.started" => EventData::LiveStarted {
            broadcast_id,
            streamer_id,
            streamer_name,
            started_at: now,
        },
        "live.ended" => EventData::LiveEnded {
            broadcast_id,
            streamer_id,
            streamer_name,
            started_at,
            ended_at: now,
        },
        "recording.ready" => EventData::RecordingReady {
            broadcast_id,
            streamer_name,
            format: "mp3".into(),
            bytes: 86_400_000,
        },
        "listeners.changed" => EventData::ListenersChanged {
            listeners: 128,
            unique: 117,
            previous: 126,
        },
        "mount.connected" => EventData::MountConnected { mount_id, path },
        "mount.disconnected" => EventData::MountDisconnected {
            mount_id,
            path,
            error: Some("connection_lost".into()),
        },
        "backup.completed" => EventData::BackupCompleted {
            file_name: "surcast-backup.tar".into(),
            bytes: 1_300_000_000,
        },
        "backup.failed" => EventData::BackupFailed {
            error: "No space left on the disk".into(),
        },
        _ => return None,
    };
    let system = EventData::is_system(event_type);
    let (name, slug) = station.unwrap_or_else(|| ("Radio Surcast".into(), "radio-surcast".into()));
    let mut payload = json!(data);
    payload["id"] = json!(Uuid::new_v4());
    payload["seq"] = json!(0);
    payload["time"] = json!(now);
    payload["station_id"] = json!((!system).then(|| station_id.unwrap_or_else(Uuid::new_v4)));
    payload["station"] = if system {
        Value::Null
    } else {
        json!({ "name": name, "slug": slug })
    };
    payload["test"] = json!(true);
    Some(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(template: &str, event: &str) -> String {
        render(template, &sample(event, None, None).unwrap(), Escape::None).unwrap()
    }

    fn problem(template: &str) -> String {
        validate(template, &["song.changed".into()]).unwrap_err().0
    }

    #[test]
    fn every_event_has_a_sample_and_its_own_text() {
        let mut texts = std::collections::HashSet::new();
        for event in EventData::TYPES {
            let text = text("", event);
            assert!(text != *event && text.len() > 10, "{event}: {text}");
            assert!(!text.contains("null") && !text.contains("  "), "{event}: {text}");
            assert!(texts.insert(text));
        }
        assert_eq!(
            text("", "song.changed"),
            "Now playing on Radio Surcast: Paper Lanterns – Midnight Signal"
        );
        assert_eq!(
            text("", "live.ended"),
            "DJ Nova has finished the show on Radio Surcast after 1:30:00."
        );
        assert_eq!(text("", "backup.completed"), "The backup surcast-backup.tar is complete (1.3 GB).");
    }

    #[test]
    fn every_tag_is_filled_by_some_event() {
        let contexts: Vec<Value> = EventData::TYPES
            .iter()
            .map(|event| context(&sample(event, None, None).unwrap()))
            .collect();
        assert!(contexts.iter().all(|context| context.as_object().unwrap().len() == TAGS.len()));
        for tag in TAGS {
            assert!(contexts.iter().any(|context| !context[tag].is_null()), "{tag}");
        }
    }

    #[test]
    fn missing_values_are_empty_and_conditions_work() {
        assert_eq!(
            text("{{#if dj}}{{dj}}{{else}}nobody{{/if}} {{upper title}}", "song.changed"),
            "nobody MIDNIGHT SIGNAL"
        );
        assert_eq!(text("a{{title}}b", "station.started"), "ab");
        assert_eq!(text("{{#if (gt listeners 100)}}many{{/if}}", "listeners.changed"), "many");
    }

    #[test]
    fn artists_read_as_a_text() {
        assert_eq!(text("{{artists}}", "song.changed"), "Paper Lanterns, Marta Wolna");
        assert_eq!(text("{{#if artists}}x{{else}}nobody{{/if}}", "live.started"), "nobody");
        let mut payload = sample("song.changed", None, None).unwrap();
        payload["data"]["artists"] = json!(["*A*", "<B>"]);
        assert_eq!(render("{{artists}}", &payload, Escape::Discord).unwrap(), "\\*A\\*, \\<B\\>");
        assert_eq!(problem("{{join artists \" & \"}}"), "unknown helper \"join\"");
    }

    #[test]
    fn mistakes_are_found_before_saving() {
        assert_eq!(problem("{{titel}}"), "unknown tag \"titel\"");
        // Also where no sample gets to.
        assert_eq!(problem("{{#if dj}}{{nope}}{{/if}}"), "unknown tag \"nope\"");
        assert_eq!(problem("{{#if (eq nope 1)}}x{{/if}}"), "unknown tag \"nope\"");
        assert_eq!(problem("{{#if dj}}{{eq title}}{{/if}}"), "\"eq\" is used the wrong way");
        assert_eq!(problem("{{#each title}}x{{/each}}"), "unknown helper \"each\"");
        assert_eq!(problem("{{#title}}x{{/title}}"), "unknown helper \"title\"");
        for template in [
            "{{title",
            "{{#if title}}",
            "{{> /etc/passwd}}",
            "{{lookup this \"title\"}}",
            "{{log title}}",
            "{{@root.title}}",
            "{{{title}}}",
            "{{&title}}",
            &"{{title}}".repeat(MAX_TAGS + 1),
            &"x".repeat(MAX_TEMPLATE + 1),
        ] {
            problem(template);
        }
    }

    #[test]
    fn a_long_message_is_an_error_and_long_values_are_cut() {
        let mut payload = sample("song.changed", None, None).unwrap();
        payload["data"]["title"] = json!("x".repeat(10_000));
        assert_eq!(render("{{title}}", &payload, Escape::None).unwrap().len(), MAX_VALUE_CHARS);
        assert!(render(&"{{title}}".repeat(20), &payload, Escape::None).is_err());
    }

    #[test]
    fn values_cannot_format_or_mention() {
        let mut payload = sample("song.changed", None, None).unwrap();
        payload["data"]["title"] = json!("<!channel> *A* & @here\n\"x\"");
        let render = |escape| render("*{{title}}* {{lower title}}", &payload, escape).unwrap();
        assert_eq!(render(Escape::None), "*<!channel> *A* & @here \"x\"* <!channel> *a* & @here \"x\"");
        assert_eq!(
            render(Escape::Discord),
            "*\\<!channel\\> \\*A\\* & \\@here \"x\"* \\<!channel\\> \\*a\\* & \\@here \"x\""
        );
        assert_eq!(
            render(Escape::Slack),
            "*&lt;!channel&gt; *A* &amp; @\u{200b}here \"x\"* &lt;!channel&gt; *a* &amp; @\u{200b}here \"x\""
        );
        assert_eq!(
            render(Escape::Telegram),
            "*&lt;!channel&gt; *A* &amp; @here &quot;x&quot;* &lt;!channel&gt; *a* &amp; @here &quot;x&quot;"
        );
    }
}
