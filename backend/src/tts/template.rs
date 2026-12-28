//! Handlebars rendering and the analysis deciding whether a template can be
//! rendered ahead of time.
use std::collections::BTreeSet;
use std::ops::RangeInclusive;
use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Local, Locale, Timelike};
use handlebars::template::{BlockParam, HelperTemplate, Parameter, TemplateElement};
use handlebars::{handlebars_helper, no_escape, Handlebars, JsonRender, Path, PathSeg, Renderable, Template};
use serde::Serialize;
use serde_json::json;

use super::models::{Pregenerate, TemplateKind};
use crate::blocks::models::{Placement, Trigger};

const CLOCK_TAGS: [&str; 8] = ["time", "hour", "minute", "date", "day", "month", "year", "weekday"];

/// Bytes. The parser counts lines from the start for every tag.
const MAX_LENGTH: usize = 50_000;
/// Checked before parsing to bound how deep the parsed tree can get. Building
/// and dropping it recurses outside the parser's stack guard: once per
/// `else if` branch and once, with large frames, per nested parenthesis.
const MAX_TAGS: usize = 500;
const MAX_PARENTHESES: usize = 200;
/// Rendering recurses once per nested block, `else if` or subexpression.
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError(pub String);

impl std::fmt::Display for TemplateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TemplateError {}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SongContext {
    pub title: String,
    pub artist: String,
    /// The names behind `artist`, the main one first.
    pub artists: Vec<String>,
    pub album: String,
    /// Seconds.
    pub duration: i32,
    /// File name without directory and extension.
    pub file_name: String,
    /// 1-based place in the playlist the song was queued from.
    pub position: Option<i64>,
    /// The same place counted from the end (countdown charts).
    pub countdown: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StationContext {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PlaylistContext {
    pub name: String,
    pub description: String,
    pub count: i64,
    pub songs: Vec<SongContext>,
}

/// Everything a template or script can read.
#[derive(Debug, Clone)]
pub struct RenderContext {
    pub prev: Option<SongContext>,
    pub next: Option<SongContext>,
    /// Songs after this block, nearest first.
    pub upcoming: Vec<SongContext>,
    pub station: StationContext,
    /// The playlist the neighbouring song was queued from.
    pub playlist: Option<PlaylistContext>,
    pub listeners: Option<i64>,
    /// Estimated air time; source of all clock tags.
    pub plays_at: DateTime<Local>,
}

/// Which parts of the context a template reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub prev: bool,
    pub next: bool,
    pub upcoming: bool,
    pub playlist: bool,
    pub clock: bool,
    pub listeners: bool,
}

/// The place of a block, as far as pregeneration cares.
#[derive(Debug, Clone, Copy)]
pub struct PregenerateScope {
    pub pregenerate: Pregenerate,
    pub trigger: Trigger,
    pub placement: Placement,
    pub has_playlist: bool,
    /// The playlist is a chart, so its order is guaranteed.
    pub playlist_ordered: bool,
}

/// The JSON object templates and scripts see.
pub fn context_json(context: &RenderContext, language: &str) -> serde_json::Value {
    let at = &context.plays_at;
    let locale = locale(language);
    let localized = |format| at.format_localized(format, locale).to_string();
    json!({
        "prev": context.prev,
        "next": context.next,
        "upcoming": context.upcoming,
        "station": context.station,
        "playlist": context.playlist,
        "listeners": context.listeners,
        "time": at.format("%H:%M").to_string(),
        "hour": at.hour(),
        "minute": at.minute(),
        "date": localized(date_format(locale)),
        "day": at.day(),
        "month": localized("%B"),
        "year": at.year(),
        "weekday": localized("%A"),
    })
}

/// Resolves a BCP 47 tag (`pl-PL`, `pl`, `zh-Hans-CN`), falling back to the
/// main region of the language and then to English.
fn locale(language: &str) -> Locale {
    let mut subtags = language.split(['-', '_']);
    let language = subtags.next().unwrap_or_default().to_ascii_lowercase();
    let exact = subtags
        .find(|subtag| subtag.len() == 2)
        .and_then(|region| Locale::try_from(format!("{language}_{}", region.to_ascii_uppercase()).as_str()).ok());
    exact.unwrap_or_else(|| Locale::try_from(main_locale(&language).as_str()).unwrap_or(Locale::en_US))
}

fn main_locale(language: &str) -> String {
    let region = match language {
        "af" => "ZA",
        "ar" => "EG",
        "be" => "BY",
        "bn" => "BD",
        "bs" => "BA",
        "ca" | "eu" | "gl" => "ES",
        "cs" => "CZ",
        "cy" => "GB",
        "da" => "DK",
        "el" => "GR",
        "en" => "US",
        "et" => "EE",
        "fa" => "IR",
        "fil" => "PH",
        "ga" => "IE",
        "he" => "IL",
        "hi" | "ta" | "te" | "mr" | "gu" | "kn" | "ml" => "IN",
        "hy" => "AM",
        "ja" => "JP",
        "ka" => "GE",
        "kk" => "KZ",
        "ko" => "KR",
        "ms" => "MY",
        "no" | "nb" => return "nb_NO".into(),
        "nn" => "NO",
        "sl" => "SI",
        "sq" => "AL",
        "sr" => "RS",
        "sv" => "SE",
        "sw" => "KE",
        "uk" => "UA",
        "ur" => "PK",
        "vi" => "VN",
        "zh" => "CN",
        _ => return format!("{language}_{}", language.to_ascii_uppercase()),
    };
    format!("{language}_{region}")
}

/// Full date as it is read aloud. The locale's own `%x` is numeric; its month
/// names already carry the case used after a day number.
fn date_format(locale: Locale) -> &'static str {
    let name = locale.to_string();
    let language = name.split('_').next().unwrap_or_default();
    match language {
        _ if locale == Locale::en_US => "%B %-d, %Y",
        "de" | "da" | "nb" | "nn" | "fi" | "is" | "et" | "cs" | "sk" | "sl" | "hr" | "bs" | "sr" => "%-d. %B %Y",
        "es" | "pt" | "gl" => "%-d de %B de %Y",
        "ca" => "%-d %B de %Y",
        "hu" => "%Y. %B %-d.",
        "ja" | "zh" | "yue" => "%Y年%-m月%-d日",
        "ko" => "%Y년 %-m월 %-d일",
        _ => "%-d %B %Y",
    }
}

/// Parses the template and rejects unknown tags, fields and helpers.
pub fn validate(kind: TemplateKind, content: &str) -> Result<(), TemplateError> {
    if content.trim().is_empty() {
        return Err(TemplateError("the template is empty".into()));
    }
    match kind {
        TemplateKind::Python => Ok(()),
        TemplateKind::Handlebars => used_tags(&parse(content)?).map(drop),
    }
}

/// Python scripts are opaque: they count as using everything.
pub fn usage(kind: TemplateKind, content: &str) -> Result<Usage, TemplateError> {
    if kind == TemplateKind::Python {
        return Ok(Usage {
            prev: true,
            next: true,
            upcoming: true,
            playlist: true,
            clock: true,
            listeners: true,
        });
    }
    let mut usage = Usage::default();
    for tag in used_tags(&parse(content)?)? {
        match root_tag(&tag) {
            "prev" => usage.prev = true,
            "next" => usage.next = true,
            "upcoming" => usage.upcoming = true,
            "playlist" => usage.playlist = true,
            "listeners" => usage.listeners = true,
            root => usage.clock |= CLOCK_TAGS.contains(&root),
        }
    }
    Ok(usage)
}

handlebars_helper!(upper: |text: Json| text.render().to_uppercase());
handlebars_helper!(lower: |text: Json| text.render().to_lowercase());
// The analysis has checked the parameters.
handlebars_helper!(join_helper: |*args| join_names(&args));

/// `args`: the names, what goes between them, and optionally what goes before
/// the last one instead.
fn join_names(args: &[&serde_json::Value]) -> String {
    let names: Vec<String> = args
        .first()
        .and_then(|names| names.as_array())
        .into_iter()
        .flatten()
        .map(|name| name.render())
        .collect();
    let separator = |index: usize| args.get(index).map(|text| text.render());
    let between = separator(1).unwrap_or_default();
    match names.split_last() {
        None => String::new(),
        Some((only, [])) => only.clone(),
        Some((last, rest)) => format!("{}{}{last}", rest.join(&between), separator(2).as_ref().unwrap_or(&between)),
    }
}

pub(crate) static REGISTRY: LazyLock<Handlebars<'static>> = LazyLock::new(|| {
    let mut registry = Handlebars::new();
    // The analysis cannot see which field `lookup` reads, `log` writes to the
    // server log and `raw` speaks template source.
    for name in ["lookup", "log", "raw"] {
        registry.unregister_helper(name);
    }
    registry.register_escape_fn(no_escape);
    registry.register_helper("upper", Box::new(upper));
    registry.register_helper("lower", Box::new(lower));
    registry.register_helper("join", Box::new(join_helper));
    registry
});

/// Renders a Handlebars template to whitespace-normalized speech text.
pub fn render(content: &str, context: &RenderContext, language: &str) -> Result<String, TemplateError> {
    let template = parse(content)?;
    // Also what keeps rendering bounded: no partials, no loops over songs in
    // one another, no separators that grow, no deep nesting.
    used_tags(&template)?;
    let data = handlebars::Context::from(context_json(context, language));
    let text = template
        .renders(&REGISTRY, &data, &mut handlebars::RenderContext::new(None))
        .map_err(|e| TemplateError(e.reason().to_string()))?;

    let mut speech = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !speech.is_empty() {
            speech.push(' ');
        }
        speech.push_str(word);
    }
    Ok(speech)
}

/// Reasons this template cannot be rendered ahead of time in `scope`.
pub fn pregenerate_conflicts(kind: TemplateKind, content: &str, scope: PregenerateScope) -> Result<Vec<String>, TemplateError> {
    if scope.pregenerate == Pregenerate::None {
        return Ok(Vec::new());
    }
    let whole_playlist = scope.pregenerate == Pregenerate::Playlist;
    let mut conflicts = match kind {
        TemplateKind::Python => BTreeSet::from(["python".to_owned()]),
        TemplateKind::Handlebars => {
            let mut tags = used_tags(&parse(content)?)?;
            tags.retain(|tag| match root_tag(tag) {
                "listeners" | "upcoming" => true,
                "prev" => whole_playlist && !neighbour_known(scope, Placement::Before),
                "next" => whole_playlist && !neighbour_known(scope, Placement::After),
                root => CLOCK_TAGS.contains(&root),
            });
            tags
        }
    };
    if matches!(scope.trigger, Trigger::Schedule | Trigger::Interval) {
        conflicts.insert("schedule".into());
    }
    if whole_playlist && !scope.has_playlist {
        conflicts.insert("playlist".into());
    }
    Ok(conflicts.into_iter().collect())
}

/// Whether the song on the given side of the block (`prev` lies before it) is
/// certain while the whole playlist is still ahead.
fn neighbour_known(scope: PregenerateScope, side: Placement) -> bool {
    let is_anchor = scope.placement != side;
    let outside_playlist = matches!(
        (scope.trigger, side),
        (Trigger::PlaylistStart, Placement::Before) | (Trigger::PlaylistEnd, Placement::After)
    );
    is_anchor || (scope.playlist_ordered && !outside_playlist)
}

/// Made-up songs for the editor preview.
pub fn sample_context() -> RenderContext {
    const SONGS: [(&str, &[&str], &str, i32); 5] = [
        ("Midnight Signal", &["Paper Lanterns"], "City Lights", 214),
        ("Slow Tide", &["Marta Wolna"], "Coastline", 187),
        ("Glass & Gold", &["The Northern Line", "Ada Blum"], "Departures", 243),
        ("Echo Park", &["Velvet Static"], "Afterglow", 201),
        ("First Train Home", &["Oskar Lind"], "Postcards", 176),
    ];
    let count = SONGS.len() as i64;
    let songs: Vec<SongContext> = (1..)
        .zip(SONGS)
        .map(|(position, (title, artists, album, duration))| SongContext {
            title: title.into(),
            artist: artists.join(" & "),
            artists: artists.iter().map(|&name| name.into()).collect(),
            album: album.into(),
            duration,
            file_name: format!("{} - {title}", artists.join(" & ")),
            position: Some(position),
            countdown: Some(count - position + 1),
        })
        .collect();
    RenderContext {
        prev: Some(songs[1].clone()),
        next: Some(songs[2].clone()),
        upcoming: songs[2..].to_vec(),
        station: StationContext {
            name: "Radio Surcast".into(),
            description: "Music around the clock".into(),
        },
        playlist: Some(PlaylistContext {
            name: "Top 5".into(),
            description: "Chart of the week".into(),
            count,
            songs,
        }),
        listeners: Some(128),
        plays_at: Local::now(),
    }
}

fn parse(content: &str) -> Result<Template, TemplateError> {
    if content.len() > MAX_LENGTH {
        return Err(TemplateError(format!("the template is longer than {MAX_LENGTH} bytes")));
    }
    if content.matches("{{").count() > MAX_TAGS {
        return Err(TemplateError(format!("the template has more than {MAX_TAGS} tags")));
    }
    if content.matches('(').count() > MAX_PARENTHESES {
        return Err(TemplateError(format!("the template has more than {MAX_PARENTHESES} parentheses")));
    }
    Template::compile(content).map_err(|e| match e.pos() {
        Some((line, column)) => located(line, column, e.reason()),
        None => TemplateError(e.reason().to_string()),
    })
}

fn located(line: usize, column: usize, message: impl std::fmt::Display) -> TemplateError {
    TemplateError(format!("line {line}, column {column}: {message}"))
}

fn root_tag(tag: &str) -> &str {
    tag.split_once('.').map_or(tag, |(root, _)| root)
}

/// Dotted names of the context values a template reads (`prev.title`, `time`).
/// Everything reached through a list is reported as the list.
fn used_tags(template: &Template) -> Result<BTreeSet<String>, TemplateError> {
    let mut analysis = Analysis {
        scopes: vec![Scope {
            value: Value {
                shape: Shape::Root,
                tag: String::new(),
            },
            params: Vec::new(),
            looped: None,
        }],
        position: (1, 1),
        depth: 0,
        tags: BTreeSet::new(),
    };
    analysis.template(template)?;
    Ok(analysis.tags)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Root,
    /// `prev` or `next`.
    Neighbour,
    Songs,
    /// An element of `Songs`.
    ListedSong,
    /// The artists of a song.
    Names,
    Station,
    Playlist,
    /// Anything that can be spoken.
    Text,
}

#[derive(Clone)]
struct Value {
    shape: Shape,
    /// Empty for the root and for literals, helper results and `@index`.
    tag: String,
}

impl Value {
    fn computed() -> Self {
        Self {
            shape: Shape::Text,
            tag: String::new(),
        }
    }

    fn field(&self, name: &str) -> Option<Self> {
        let shape = match (self.shape, name) {
            (Shape::Root, "prev" | "next") => Shape::Neighbour,
            (Shape::Root, "upcoming") => Shape::Songs,
            (Shape::Root, "station") => Shape::Station,
            (Shape::Root, "playlist") => Shape::Playlist,
            (Shape::Root, "listeners") => Shape::Text,
            (Shape::Root, _) if CLOCK_TAGS.contains(&name) => Shape::Text,
            (Shape::Neighbour | Shape::ListedSong, "title" | "artist" | "album" | "duration" | "file_name" | "position" | "countdown") => {
                Shape::Text
            }
            (Shape::Neighbour | Shape::ListedSong, "artists") => Shape::Names,
            (Shape::Station, "name" | "description") => Shape::Text,
            (Shape::Playlist, "name" | "description" | "count") => Shape::Text,
            (Shape::Playlist, "songs") => Shape::Songs,
            (Shape::Songs, _) if name.parse::<usize>().is_ok() => Shape::ListedSong,
            (Shape::Names, _) if name.parse::<usize>().is_ok() => Shape::Text,
            _ => return None,
        };
        let tag = match self.shape {
            Shape::Root => name.to_owned(),
            Shape::Songs | Shape::ListedSong | Shape::Names => self.tag.clone(),
            _ => format!("{}.{name}", self.tag),
        };
        Some(Self { shape, tag })
    }
}

/// Mirrors a block context of the renderer: only `each` and `with` open one.
struct Scope<'t> {
    value: Value,
    params: Vec<(&'t str, Value)>,
    /// The kind of list that the innermost loop here goes through.
    looped: Option<Shape>,
}

struct Analysis<'t> {
    scopes: Vec<Scope<'t>>,
    /// Line and column of the tag being checked.
    position: (usize, usize),
    depth: usize,
    tags: BTreeSet<String>,
}

impl<'t> Analysis<'t> {
    fn error(&self, message: impl std::fmt::Display) -> TemplateError {
        located(self.position.0, self.position.1, message)
    }

    fn enter(&mut self) -> Result<(), TemplateError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.error("the template is nested too deeply"));
        }
        Ok(())
    }

    fn template(&mut self, template: &'t Template) -> Result<(), TemplateError> {
        self.enter()?;
        for (index, element) in template.elements.iter().enumerate() {
            if let Some(mapping) = template.mapping.get(index) {
                self.position = (mapping.0, mapping.1);
            }
            match element {
                TemplateElement::RawString(_) | TemplateElement::Comment(_) => {}
                TemplateElement::Expression(tag) | TemplateElement::HtmlExpression(tag) => self.expression(tag)?,
                TemplateElement::HelperBlock(block) => self.block(block)?,
                _ => return Err(self.error("partials and decorators are not supported")),
            }
        }
        self.depth -= 1;
        Ok(())
    }

    fn expression(&mut self, tag: &'t HelperTemplate) -> Result<(), TemplateError> {
        match &tag.name {
            // The renderer prefers a helper over a value of the same name.
            Parameter::Path(path) if helper(raw(path)).is_none() => {
                let value = self.path(path)?;
                self.require_text(&value, raw(path))
            }
            // It would look for a helper named like the result, e.g. a song title.
            Parameter::Subexpression(_) => Err(self.error("a tag cannot start with a parenthesis")),
            _ => self.call(tag).map(drop),
        }
    }

    fn block(&mut self, block: &'t HelperTemplate) -> Result<(), TemplateError> {
        let position = self.position;
        let subject = self.call(block)?;
        let looped = self.scopes.last().and_then(|scope| scope.looped);
        let scope = match block.name.as_name() {
            Some("each") => {
                let Some(item) = subject.field("0").filter(|_| matches!(subject.shape, Shape::Songs | Shape::Names)) else {
                    return Err(self.error("\"each\" needs a list: upcoming, playlist.songs or the artists of a song"));
                };
                // Bounds rendering time: playlists have many songs, songs only
                // a few artists.
                let is_nested = self.scopes.iter().any(|scope| match scope.looped {
                    Some(Shape::Names) => true,
                    Some(_) => subject.shape == Shape::Songs,
                    None => false,
                });
                if is_nested {
                    return Err(self.error("loops cannot be nested, except one over the artists of a song in one over songs"));
                }
                let params = match &block.block_param {
                    Some(BlockParam::Single(name)) => vec![(name, item.clone())],
                    Some(BlockParam::Pair((name, index))) => vec![(name, item.clone()), (index, Value::computed())],
                    _ => Vec::new(),
                };
                Some((item, params, Some(subject.shape)))
            }
            Some("with") => {
                let params = match &block.block_param {
                    Some(BlockParam::Single(name)) => vec![(name, subject.clone())],
                    _ => Vec::new(),
                };
                Some((subject, params, looped))
            }
            _ => None,
        };

        let scoped = scope.is_some();
        if let Some((value, params, looped)) = scope {
            let params = params
                .into_iter()
                .filter_map(|(name, value)| Some((name.as_name()?, value)))
                .collect();
            self.scopes.push(Scope { value, params, looped });
        }
        if let Some(body) = &block.template {
            self.template(body)?;
        }
        if scoped {
            self.scopes.pop();
        }
        // `else if` tags carry no position of their own.
        self.position = position;
        block.inverse.as_ref().map_or(Ok(()), |inverse| self.template(inverse))
    }

    /// Checks a helper call and returns the value of its first parameter.
    fn call(&mut self, call: &'t HelperTemplate) -> Result<Value, TemplateError> {
        self.enter()?;
        let name = call.name.as_name().unwrap_or_default();
        let Some((form, arity)) = helper(name) else {
            return Err(self.error(format_args!("unknown helper \"{name}\"")));
        };
        match form {
            Form::Block if !call.block => return Err(self.error(format_args!("\"{name}\" must be a block: {{{{#{name} ...}}}}"))),
            Form::Inline if call.block => return Err(self.error(format_args!("\"{name}\" cannot be a block"))),
            _ => {}
        }
        if name == "join" {
            self.join(call)?;
            self.depth -= 1;
            return Ok(Value::computed());
        }
        if !arity.contains(&call.params.len()) {
            return Err(self.error(format_args!("wrong number of parameters for \"{name}\"")));
        }

        let mut first = None;
        for param in &call.params {
            let value = self.parameter(param)?;
            if matches!(name, "upper" | "lower") {
                self.require_text(&value, param.as_name().unwrap_or_default())?;
            }
            first.get_or_insert(value);
        }
        for param in call.hash.values() {
            self.parameter(param)?;
        }
        self.depth -= 1;
        Ok(first.unwrap_or_else(Value::computed))
    }

    fn join(&mut self, call: &'t HelperTemplate) -> Result<(), TemplateError> {
        let Some(list) = call.params.first() else {
            return Err(self.error(JOIN_USAGE));
        };
        if self.parameter(list)?.shape != Shape::Names {
            let list = list
                .as_name()
                .map_or_else(|| "its first parameter".to_owned(), |name| format!("\"{name}\""));
            return Err(self.error(format_args!(
                "\"join\" needs a list of names such as next.artists, but {list} is not one"
            )));
        }
        if let Some(name) = call.hash.keys().min() {
            return Err(self.error(format_args!("\"join\" does not know \"{name}\". {JOIN_USAGE}")));
        }
        if !(2..=3).contains(&call.params.len()) {
            return Err(self.error(JOIN_USAGE));
        }
        // A separator that was joined itself would multiply the text with
        // every level of nesting.
        let is_quoted = |separator: &Parameter| matches!(separator, Parameter::Literal(serde_json::Value::String(_)));
        if !call.params[1..].iter().all(is_quoted) {
            return Err(self.error("the separators of \"join\" must be texts in quotes, such as \", \""));
        }
        Ok(())
    }

    fn parameter(&mut self, parameter: &'t Parameter) -> Result<Value, TemplateError> {
        match parameter {
            Parameter::Path(path) => self.path(path),
            Parameter::Subexpression(sub) => {
                if let TemplateElement::Expression(call) = sub.as_element() {
                    self.call(call)?;
                }
                Ok(Value::computed())
            }
            _ => Ok(Value::computed()),
        }
    }

    fn require_text(&self, value: &Value, name: &str) -> Result<(), TemplateError> {
        match value.shape {
            Shape::Text => Ok(()),
            Shape::Names => Err(self.error(format_args!("\"{name}\" is not text but a list of names, use \"join\" or \"each\""))),
            _ => Err(self.error(format_args!("\"{name}\" is not text, use one of its fields"))),
        }
    }

    /// Resolves a path the way the renderer does and records what it reads.
    fn path(&mut self, path: &Path) -> Result<Value, TemplateError> {
        let value = self.resolve(path).map_err(|parent| self.unknown(raw(path), parent))?;
        if !value.tag.is_empty() {
            self.tags.insert(value.tag.clone());
        }
        Ok(value)
    }

    /// `parent` is what was found to have no such field.
    fn unknown(&self, tag: &str, parent: Option<Shape>) -> TemplateError {
        let in_names = self.scopes.last().is_some_and(|scope| scope.looped == Some(Shape::Names));
        let hint = match parent {
            Some(Shape::Names) => ": a list of names has no fields, use \"each\", \"join\", \"len\" or a number such as [0]",
            Some(Shape::Text) if in_names && !tag.starts_with(['.', '@']) => {
                ": inside \"each\" over artists \"this\" is a text and has no fields, \"../\" leads out of the list"
            }
            _ => "",
        };
        self.error(format_args!("unknown tag \"{tag}\"{hint}"))
    }

    /// Fails with the value that lacks the rest of the path, if one does.
    fn resolve(&self, path: &Path) -> Result<Value, Option<Shape>> {
        let (segments, raw) = match path {
            Path::Relative((segments, raw)) => (segments, raw),
            Path::Local((level, name, _)) => {
                let in_loop = self.scopes.iter().rev().nth(*level).is_some_and(|scope| scope.looped.is_some());
                let is_known = in_loop && matches!(name.as_str(), "index" | "first" | "last");
                return is_known.then(Value::computed).ok_or(None);
            }
        };
        // The rule inside `Ruled` is private to the crate. Apart from `@root`
        // and `../` it only stands for a malformed local such as `@this`.
        let ups = segments.iter().take_while(|segment| matches!(segment, PathSeg::Ruled(_))).count();
        let mut names = segments.iter().filter_map(|segment| match segment {
            PathSeg::Named(name) => Some(name.as_str()),
            _ => None,
        });

        let param = names.clone().next().and_then(|name| self.block_param(name));
        let base = if raw.contains('@') {
            let root = self.scopes.first().filter(|_| raw.contains("@root"));
            &root.ok_or(None::<Shape>)?.value
        } else if let Some(value) = param {
            names.next();
            value
        } else {
            &self.scopes.iter().rev().nth(ups).ok_or(None::<Shape>)?.value
        };
        names.try_fold(base.clone(), |value, name| value.field(name).ok_or(Some(value.shape)))
    }

    /// Block parameters stay visible in nested scopes, whatever the `../` depth.
    fn block_param(&self, name: &str) -> Option<&Value> {
        let mut params = self.scopes.iter().rev().flat_map(|scope| &scope.params);
        params.find(|(param, _)| *param == name).map(|(_, value)| value)
    }
}

const JOIN_USAGE: &str = "\"join\" takes a list, a separator and optionally another one before the last name: \
     {{join next.artists \", \" \" and \"}}";

pub(crate) enum Form {
    Block,
    Inline,
    Any,
}

/// How a helper may be written and how many parameters it takes.
pub(crate) fn helper(name: &str) -> Option<(Form, RangeInclusive<usize>)> {
    Some(match name {
        "if" | "unless" | "each" | "with" => (Form::Block, 1..=1),
        "upper" | "lower" | "len" => (Form::Inline, 1..=1),
        "join" => (Form::Inline, 2..=3),
        "not" => (Form::Any, 1..=1),
        "eq" | "ne" | "gt" | "gte" | "lt" | "lte" => (Form::Any, 2..=2),
        "and" | "or" => (Form::Any, 1..=usize::MAX),
        _ => return None,
    })
}

pub(crate) fn raw(path: &Path) -> &str {
    match path {
        Path::Relative((_, raw)) | Path::Local((_, _, raw)) => raw,
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    const HBS: TemplateKind = TemplateKind::Handlebars;

    fn context() -> RenderContext {
        RenderContext {
            plays_at: Local.with_ymd_and_hms(2026, 12, 26, 14, 5, 0).unwrap(),
            ..sample_context()
        }
    }

    fn say(content: &str) -> String {
        render(content, &context(), "pl-PL").unwrap()
    }

    fn problem(content: &str) -> String {
        let error = validate(HBS, content).unwrap_err();
        assert_eq!(render(content, &context(), "pl-PL"), Err(error.clone()));
        error.0
    }

    fn tags(content: &str) -> Vec<String> {
        used_tags(&parse(content).unwrap()).unwrap().into_iter().collect()
    }

    fn scope(pregenerate: Pregenerate, trigger: Trigger, placement: Placement, playlist_ordered: bool) -> PregenerateScope {
        PregenerateScope {
            pregenerate,
            trigger,
            placement,
            has_playlist: true,
            playlist_ordered,
        }
    }

    fn conflicts(content: &str, scope: PregenerateScope) -> Vec<String> {
        pregenerate_conflicts(HBS, content, scope).unwrap()
    }

    const NEIGHBOURS: &str = "{{prev.title}} {{next.artist}} {{next.title}}";

    #[test]
    fn just_in_time_never_conflicts() {
        let scope = PregenerateScope {
            has_playlist: false,
            ..scope(Pregenerate::None, Trigger::Schedule, Placement::Before, false)
        };
        assert!(conflicts("{{time}} {{listeners}} {{prev.title}}", scope).is_empty());
        assert!(pregenerate_conflicts(TemplateKind::Python, "print(1)", scope).unwrap().is_empty());
    }

    #[test]
    fn songs_ahead_conflicts_with_values_unknown_in_advance() {
        let ahead = scope(Pregenerate::SongsAhead, Trigger::Song, Placement::Before, false);
        let playlist = scope(Pregenerate::Playlist, Trigger::Song, Placement::Before, true);
        for tag in CLOCK_TAGS.into_iter().chain(["listeners"]) {
            assert_eq!(conflicts(&format!("{{{{{tag}}}}}"), ahead), [tag]);
            assert_eq!(conflicts(&format!("{{{{{tag}}}}}"), playlist), [tag]);
        }
        assert_eq!(conflicts("{{#each upcoming}}{{title}}{{/each}}", ahead), ["upcoming"]);
        assert!(conflicts(&format!("{NEIGHBOURS} {{{{playlist.name}}}} {{{{station.name}}}}"), ahead).is_empty());
        assert_eq!(
            conflicts("{{year}}{{#if (lt hour 12)}}{{time}}{{else}}{{time}}{{/if}}", ahead),
            ["hour", "time", "year"]
        );
    }

    #[test]
    fn python_and_clock_rules_conflict_with_any_pregeneration() {
        for mode in [Pregenerate::SongsAhead, Pregenerate::Playlist] {
            let song = scope(mode, Trigger::Song, Placement::Before, true);
            assert_eq!(pregenerate_conflicts(TemplateKind::Python, "print(1)", song).unwrap(), ["python"]);
            for trigger in [Trigger::Schedule, Trigger::Interval] {
                let clock = scope(mode, trigger, Placement::Before, true);
                assert_eq!(
                    pregenerate_conflicts(TemplateKind::Python, "print(1)", clock).unwrap(),
                    ["python", "schedule"]
                );
                assert_eq!(conflicts("{{station.name}}", clock), ["schedule"]);
            }
        }
    }

    #[test]
    fn playlist_mode_needs_a_playlist() {
        let scope = PregenerateScope {
            has_playlist: false,
            ..scope(Pregenerate::Playlist, Trigger::Song, Placement::Before, false)
        };
        assert_eq!(conflicts("{{next.title}}", scope), ["playlist"]);
    }

    #[test]
    fn playlist_mode_rejects_uncertain_neighbours() {
        use Placement::{After, Before};
        use Trigger::{PlaylistEnd, PlaylistStart, Song};
        const PREV: &[&str] = &["prev.title"];
        const NEXT: &[&str] = &["next.artist", "next.title"];
        let cases = [
            (Song, Before, false, PREV),
            (Song, After, false, NEXT),
            (Song, Before, true, &[]),
            (Song, After, true, &[]),
            (PlaylistStart, Before, false, PREV),
            (PlaylistStart, Before, true, PREV),
            (PlaylistStart, After, false, NEXT),
            (PlaylistStart, After, true, &[]),
            (PlaylistEnd, After, false, NEXT),
            (PlaylistEnd, After, true, NEXT),
            (PlaylistEnd, Before, false, PREV),
            (PlaylistEnd, Before, true, &[]),
        ];
        for (trigger, placement, ordered, expected) in cases {
            let scope = scope(Pregenerate::Playlist, trigger, placement, ordered);
            assert_eq!(conflicts(NEIGHBOURS, scope), expected, "{scope:?}");
        }
    }

    #[test]
    fn bare_names_belong_to_the_enclosing_scope() {
        assert_eq!(tags("{{#with prev}}{{title}}{{/with}}"), ["prev", "prev.title"]);
        assert_eq!(
            tags("{{#with prev}}{{title}}{{else}}{{next.title}}{{/with}}"),
            ["next.title", "prev", "prev.title"]
        );
        assert_eq!(tags("{{#if prev}}{{time}}{{/if}}"), ["prev", "time"]);
        assert_eq!(
            tags("{{#each upcoming}}{{@index}} {{title}} {{../time}} {{@root.year}}{{/each}}"),
            ["time", "upcoming", "year"]
        );
        assert_eq!(
            tags("{{#each playlist.songs as |song i|}}{{i}}{{#with ../next as |n|}}{{song.title}}{{n.album}}{{@first}}{{/with}}{{/each}}"),
            ["next", "next.album", "playlist.songs"]
        );
        assert_eq!(
            tags("{{upper (upper prev.title)}}{{#if (and listeners (gt next.duration 60))}}{{/if}}"),
            ["listeners", "next.duration", "prev.title"]
        );
        assert_eq!(tags("{{#if listeners includeZero=(not prev)}}{{/if}}"), ["listeners", "prev"]);
        assert_eq!(
            tags("{{upcoming.[0].title}} {{prev/title}} {{this.time}}"),
            ["prev.title", "time", "upcoming"]
        );
        assert_eq!(tags("{{! {{time}}"), Vec::<String>::new());
    }

    #[test]
    fn scoped_names_render_what_the_analysis_reports() {
        assert_eq!(
            say("{{#each upcoming as |song i|}}{{i}} {{song.title}} {{title}} {{../day}} {{#if @last}}koniec{{/if}} {{/each}}"),
            "0 Glass & Gold Glass & Gold 26 1 Echo Park Echo Park 26 2 First Train Home First Train Home 26 koniec"
        );
        assert_eq!(
            say("{{#with prev}}{{title}}, {{#with ../next}}{{title}} {{../title}} {{@root.year}}{{/with}}{{/with}}"),
            "Slow Tide, Glass & Gold Slow Tide 2026"
        );
        assert_eq!(say("{{upcoming.[1].title}} {{len upcoming}}"), "Echo Park 3");
    }

    #[test]
    fn typos_are_reported_instead_of_being_silent_on_air() {
        for (content, name) in [
            ("{{nxt.title}}", "nxt.title"),
            ("{{prev.tilte}}", "prev.tilte"),
            ("{{title}}", "title"),
            ("{{station.nme}}", "station.nme"),
            ("{{playlist.size}}", "playlist.size"),
            ("{{upcoming.title}}", "upcoming.title"),
            ("{{prev.title.length}}", "prev.title.length"),
            ("{{#if nxt}}{{/if}}", "nxt"),
            ("{{#if prev}}{{else if nxt}}{{/if}}", "nxt"),
            ("{{upper prev.tilte}}", "prev.tilte"),
            ("{{#each upcoming}}{{tilte}}{{/each}}", "tilte"),
            ("{{#each upcoming}}{{time}}{{/each}}", "time"),
            ("{{#each upcoming}}{{else}}{{title}}{{/each}}", "title"),
            ("{{#each upcoming as |song|}}{{/each}}{{song.title}}", "song.title"),
            ("{{../time}}", "../time"),
            ("{{@index}}", "@index"),
            ("{{shout prev.title}}", "shout"),
            ("{{#prev}}{{title}}{{/prev}}", "prev"),
            ("{{lookup prev 'title'}}", "lookup"),
        ] {
            let message = problem(content);
            assert!(message.contains(&format!("\"{name}\"")), "{content}: {message}");
        }
        assert_eq!(problem("Ok\n {{nxt.title}}"), "line 2, column 2: unknown tag \"nxt.title\"");
    }

    #[test]
    fn objects_are_not_spoken() {
        for content in [
            "{{prev}}",
            "{{this}}",
            "{{playlist.songs}}",
            "{{upper next}}",
            "{{#each upcoming}}{{this}}{{/each}}",
        ] {
            assert!(problem(content).contains("not text"), "{content}");
        }
        assert_eq!(say("{{#with prev.title}}{{this}}{{/with}}"), "Slow Tide");
    }

    #[test]
    fn broken_templates_are_rejected() {
        for content in [
            "{{#if prev}}",
            "{{prev.title",
            "{{#if prev}}{{/each}}",
            "{{#if}}{{/if}}",
            "{{upper}}",
            "{{eq hour}}",
            "{{if prev}}",
            "{{#upper prev.title}}{{/upper}}",
            "{{#each prev}}{{/each}}",
            "{{(upper prev.title)}}",
            "{{> other}}",
            "{{#*inline \"a\"}}{{> a}}{{/inline}}{{> a}}",
            "{{#each upcoming}}{{#each @root.upcoming}}{{title}}{{/each}}{{/each}}",
        ] {
            problem(content);
        }
        assert!(problem("Hej\n{{#if prev}}").starts_with("line 2, column "));
        for kind in [HBS, TemplateKind::Python] {
            assert!(validate(kind, " \n\t").is_err());
        }
        assert!(validate(TemplateKind::Python, "print('{{nxt}}')").is_ok());
    }

    #[test]
    fn pathological_nesting_is_an_error() {
        for (open, close) in [("{{#if prev}}", "{{/if}}"), ("{{#if prev}}{{#unless next}}", "{{/unless}}{{/if}}")] {
            for depth in [100, 400] {
                problem(&(open.repeat(depth) + &close.repeat(depth)));
            }
        }
        for depth in [MAX_PARENTHESES - 1, 400] {
            problem(&format!("{{{{upper {}time{}}}}}", "(upper ".repeat(depth), ")".repeat(depth)));
            problem(&format!("{{{{#if prev}}}}{}{{{{/if}}}}", "{{else if next}}".repeat(depth)));
        }
        let literal = format!("{{{{upper {}{}}}}}", "[".repeat(20_000), "]".repeat(20_000));
        assert!(validate(HBS, &literal).is_err());
        problem(&"a".repeat(MAX_LENGTH + 1));
        let depth = MAX_DEPTH - 2;
        assert_eq!(say(&("{{#if prev}}".repeat(depth) + "ok" + &"{{/if}}".repeat(depth))), "ok");
    }

    #[test]
    fn text_is_spoken_as_written() {
        let mut context = context();
        context.prev.as_mut().unwrap().title = "  AC/DC & Friends\n<\"live\">".into();
        assert_eq!(
            render(
                "\n  Teraz:\t{{prev.title}}\n\n{{upper prev.title}} {{lower \"ŻÓŁĆ\"}} \u{a0} ",
                &context,
                "pl-PL"
            )
            .unwrap(),
            "Teraz: AC/DC & Friends <\"live\"> AC/DC & FRIENDS <\"LIVE\"> żółć"
        );
    }

    #[test]
    fn missing_values_render_empty() {
        let context = RenderContext {
            prev: None,
            next: None,
            upcoming: Vec::new(),
            playlist: None,
            listeners: None,
            ..context()
        };
        let say = |content| render(content, &context, "pl-PL").unwrap();
        assert_eq!(
            say("a {{prev.title}} {{next.position}} {{upper next.title}} {{listeners}} b"),
            "a b"
        );
        assert_eq!(say("{{#if next}}{{next.title}}{{else}}koniec{{/if}}"), "koniec");
        assert_eq!(say("{{#with prev}}{{title}}{{else}}start{{/with}}"), "start");
        assert_eq!(say("{{#each playlist.songs}}{{title}}{{/each}}{{upcoming.[0].title}}."), ".");
    }

    #[test]
    fn clock_tags_follow_the_template_language() {
        let content = "{{date}} | {{weekday}} {{day}} {{month}} {{year}} | {{time}} {{hour}} {{minute}}";
        for (language, expected) in [
            ("pl-PL", "26 grudnia 2026 | sobota 26 grudnia 2026 | 14:05 14 5"),
            ("pl", "26 grudnia 2026 | sobota 26 grudnia 2026 | 14:05 14 5"),
            ("pl_pl", "26 grudnia 2026 | sobota 26 grudnia 2026 | 14:05 14 5"),
            ("en-US", "December 26, 2026 | Saturday 26 December 2026 | 14:05 14 5"),
            ("en-GB", "26 December 2026 | Saturday 26 December 2026 | 14:05 14 5"),
            ("de", "26. Dezember 2026 | Samstag 26 Dezember 2026 | 14:05 14 5"),
            ("xx-YY", "December 26, 2026 | Saturday 26 December 2026 | 14:05 14 5"),
            ("", "December 26, 2026 | Saturday 26 December 2026 | 14:05 14 5"),
        ] {
            assert_eq!(render(content, &context(), language).unwrap(), expected, "{language}");
        }
    }

    #[test]
    fn every_context_value_is_a_known_tag() {
        fn leaves(path: &str, value: &serde_json::Value, out: &mut Vec<String>) {
            let join = |name: &str| {
                if path.is_empty() {
                    name.to_owned()
                } else {
                    format!("{path}.{name}")
                }
            };
            match value {
                serde_json::Value::Object(fields) => fields.iter().for_each(|(name, value)| leaves(&join(name), value, out)),
                serde_json::Value::Array(items) => leaves(&join("[0]"), &items[0], out),
                _ => out.push(path.to_owned()),
            }
        }
        let mut paths = Vec::new();
        leaves("", &context_json(&context(), "en"), &mut paths);
        assert!(paths.len() > 30);
        for path in paths {
            assert_ne!(say(&format!("{{{{{path}}}}}")), "", "{path}");
        }
    }

    #[test]
    fn usage_reports_the_parts_that_are_read() {
        let expected = Usage {
            next: true,
            clock: true,
            ..Usage::default()
        };
        assert_eq!(usage(HBS, "{{#if next}}{{station.name}} {{weekday}}{{/if}}").unwrap(), expected);
        let all = Usage {
            prev: true,
            next: true,
            upcoming: true,
            playlist: true,
            clock: true,
            listeners: true,
        };
        assert_eq!(usage(TemplateKind::Python, "print(1)").unwrap(), all);
        let content = "{{prev.title}}{{next.title}}{{#each upcoming}}{{/each}}{{playlist.name}}{{hour}}{{listeners}}";
        assert_eq!(usage(HBS, content).unwrap(), all);
    }

    /// The context with these artists of the next song.
    fn performed_by(artists: &[&str]) -> RenderContext {
        let mut context = context();
        context.next.as_mut().unwrap().artists = artists.iter().map(|&name| name.into()).collect();
        context
    }

    #[test]
    fn artists_are_read_one_by_one() {
        for (content, expected) in [
            (
                "{{#each next.artists}}{{this}}{{#unless @last}}, {{/unless}}{{/each}}",
                "The Northern Line, Ada Blum",
            ),
            (
                "{{#each next.artists}}{{@index}}{{#if @first}}!{{/if}} {{this}} {{../day}} {{/each}}",
                "0! The Northern Line 26 1 Ada Blum 26",
            ),
            (
                "{{#each next.artists as |name i|}}{{i}} {{name}} {{/each}}",
                "0 The Northern Line 1 Ada Blum",
            ),
            (
                "{{#with next}}{{#each artists}}{{upper this}} {{/each}}{{/with}}",
                "THE NORTHERN LINE ADA BLUM",
            ),
            (
                "{{#each upcoming}}{{title}}: {{#each artists}}{{this}}{{#unless @last}} i {{/unless}}{{/each}}. {{/each}}",
                "Glass & Gold: The Northern Line i Ada Blum. Echo Park: Velvet Static. First Train Home: Oskar Lind.",
            ),
            (
                "{{#each upcoming}}{{#each this.artists}}{{../title}} {{/each}}{{@index}} {{/each}}",
                "Glass & Gold Glass & Gold 0 Echo Park 1 First Train Home 2",
            ),
            (
                "{{#each playlist.songs as |song|}}{{join song.artists \"+\"}} {{/each}}",
                "Paper Lanterns Marta Wolna The Northern Line+Ada Blum Velvet Static Oskar Lind",
            ),
            ("{{next.artists.[0]}} / {{next.artists.1}}", "The Northern Line / Ada Blum"),
            ("{{upcoming.[1].artists.[0]}}{{next.artists.[7]}}", "Velvet Static"),
            ("{{#if next.artists}}{{len next.artists}}{{/if}}", "2"),
        ] {
            assert_eq!(say(content), expected, "{content}");
        }
    }

    #[test]
    fn a_song_without_artists_has_an_empty_list() {
        let mut nothing_follows = context();
        nothing_follows.next = None;
        for context in [performed_by(&[]), nothing_follows] {
            let content = "{{#each next.artists}}{{this}}{{else}}nikt{{/each}} {{#if next.artists}}x{{else}}nikt{{/if}} \
                           {{join next.artists \", \" \" i \"}}{{next.artists.[0]}}.";
            assert_eq!(render(content, &context, "pl-PL").unwrap(), "nikt nikt .");
        }
    }

    #[test]
    fn names_are_joined_like_in_speech() {
        for (names, commas, speech) in [
            (&["A"][..], "A", "A"),
            (&[], "", ""),
            (&["A", "B"], "A, B", "A and B"),
            (&["A", "B", "C"], "A, B, C", "A, B and C"),
        ] {
            let context = performed_by(names);
            let say = |content| render(content, &context, "en").unwrap();
            assert_eq!(say("{{join next.artists \", \"}}"), commas);
            assert_eq!(say("{{join next.artists ', ' ' and '}}"), speech);
            assert_eq!(say("{{lower (join next.artists \", \" \" and \")}}"), speech.to_lowercase());
        }
    }

    #[test]
    fn mistakes_with_artists_are_explained() {
        for (content, reasons) in [
            ("{{next.artists}}", &["\"next.artists\"", "not text", "join"][..]),
            ("{{upper next.artists}}", &["not text", "each"]),
            ("{{next.artists.name}}", &["\"next.artists.name\"", "list of names", "no fields"]),
            ("{{next.artists.length}}", &["\"next.artists.length\"", "\"len\""]),
            (
                "{{#each next.artists}}{{this.title}}{{/each}}",
                &["\"this.title\"", "is a text", "no fields"],
            ),
            ("{{#each next.artists}}{{title}}{{/each}}", &["\"title\"", "is a text", "no fields"]),
            (
                "{{#each upcoming}}{{#each artists as |name|}}{{name.title}}{{/each}}{{/each}}",
                &["\"name.title\"", "no fields"],
            ),
            (
                "{{#each next.artists}}{{else}}{{this.nope}}{{/each}}",
                &["unknown tag \"this.nope\""],
            ),
            ("{{#each next.artist}}{{/each}}", &["\"each\" needs a list"]),
            ("{{#each next.artists}}{{#each ../upcoming}}{{/each}}{{/each}}", &["nested"]),
            ("{{#each next.artists}}{{#each @root.prev.artists}}{{/each}}{{/each}}", &["nested"]),
            (
                "{{join next.title \", \"}}",
                &["\"join\" needs a list", "\"next.title\" is not one"],
            ),
            ("{{join next.title}}", &["\"join\" needs a list", "\"next.title\" is not one"]),
            ("{{join upcoming \", \"}}", &["\"upcoming\" is not one"]),
            ("{{join \"A\" \", \"}}", &["its first parameter is not one"]),
            ("{{join next.artits \", \"}}", &["unknown tag \"next.artits\""]),
            ("{{join}}", &["\"join\" takes a list, a separator"]),
            ("{{join next.artists}}", &["\"join\" takes a list, a separator"]),
            ("{{join next.artists \",\" \"&\" \"!\"}}", &["\"join\" takes a list, a separator"]),
            (
                "{{join next.artists \",\" last=\"&\"}}",
                &["does not know \"last\"", "takes a list"],
            ),
            ("{{join next.artists 5}}", &["texts in quotes"]),
            ("{{#join next.artists \",\"}}{{/join}}", &["cannot be a block"]),
        ] {
            let message = problem(content);
            for reason in reasons {
                assert!(message.contains(reason), "{content}: {message}");
            }
        }
    }

    /// It would double the text with every level.
    #[test]
    fn a_joined_text_cannot_separate_names() {
        for content in [
            "{{join next.artists (join next.artists \",\")}}",
            "{{#with (join next.artists \",\")}}{{join @root.next.artists this}}{{/with}}",
        ] {
            assert!(problem(content).contains("texts in quotes"), "{content}");
        }
    }

    #[test]
    fn artists_count_as_their_song() {
        for content in [
            "{{join next.artists \", \"}}",
            "{{next.artists.[0]}}",
            "{{#each next.artists}}{{this}}{{/each}}",
        ] {
            assert_eq!(tags(content), ["next.artists"], "{content}");
            let expected = Usage {
                next: true,
                ..Usage::default()
            };
            assert_eq!(usage(HBS, content).unwrap(), expected, "{content}");
        }
        assert_eq!(tags("{{#each upcoming}}{{#each artists}}{{this}}{{/each}}{{/each}}"), ["upcoming"]);
        let playlist = scope(Pregenerate::Playlist, Trigger::Song, Placement::After, false);
        assert_eq!(conflicts("{{join next.artists \", \"}}", playlist), ["next.artists"]);
    }
}
