//! The API documentation, one file per area in `static/`. It also decides what
//! belongs to the public API, see [`super::public`].

use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

use axum::http::Method;
use serde_json::{json, Map, Value};

use super::rate_limit;
use crate::auth::permissions::{requirement, Requirement};
use crate::auth::scopes::{required_scope, Scope};
use crate::events::EventData;

const PARTS: &[&str] = &[
    include_str!("../../static/openapi.json"),
    include_str!("../../static/openapi/auto-dj.json"),
    include_str!("../../static/openapi/azuracast.json"),
    include_str!("../../static/openapi/backups.json"),
    include_str!("../../static/openapi/campaigns.json"),
    include_str!("../../static/openapi/dj.json"),
    include_str!("../../static/openapi/duplicates.json"),
    include_str!("../../static/openapi/emergency.json"),
    include_str!("../../static/openapi/gateway.json"),
    include_str!("../../static/openapi/jingles.json"),
    include_str!("../../static/openapi/logs.json"),
    include_str!("../../static/openapi/program-recording.json"),
    include_str!("../../static/openapi/sessions.json"),
    include_str!("../../static/openapi/shows.json"),
    include_str!("../../static/openapi/stereo-tool.json"),
    include_str!("../../static/openapi/master-me.json"),
    include_str!("../../static/openapi/two-factor.json"),
    include_str!("../../static/openapi/web.json"),
    include_str!("../../static/openapi/webhooks.json"),
];

/// The first section of the public documentation. `{scopes}` and `{limit}` are
/// filled in.
const INTRODUCTION: &str = include_str!("../../static/openapi/introduction.md");

static DOCUMENT: LazyLock<Value> = LazyLock::new(|| {
    let mut parts = PARTS
        .iter()
        .map(|part| serde_json::from_str::<Value>(part).expect("the API documentation is valid JSON"));
    let mut document = parts.next().unwrap_or_default();
    for part in parts {
        merge(&mut document, part, "");
    }
    let webhooks = webhooks(&document["components"]["schemas"]);
    merge(&mut document, json!({ "webhooks": webhooks }), "");
    document
});

/// All areas together, as they are written.
pub fn document() -> &'static Value {
    &DOCUMENT
}

/// Adds what `part` defines. Nothing may be defined twice.
fn merge(target: &mut Value, part: Value, place: &str) {
    match (target, part) {
        (Value::Object(target), Value::Object(part)) => {
            for (key, value) in part {
                let place = format!("{place}/{key}");
                match target.get_mut(&key) {
                    Some(existing) => merge(existing, value, &place),
                    None => {
                        target.insert(key, value);
                    }
                }
            }
        }
        _ => panic!("{place} is documented twice"),
    }
}

/// Documented paths with a route of their own below `/api/v1`, and none
/// without the version.
const VERSIONED: &[&str] = &["/gateway", "/openapi.json"];

/// The route behind a documented path.
pub fn route(path: &str) -> String {
    let version = if VERSIONED.contains(&path) { "/v1" } else { "" };
    format!("/api{version}{path}")
}

/// What the server has to know about a documented operation.
#[derive(Debug)]
pub struct Operation {
    /// Not part of `/api/v1`.
    pub internal: bool,
    /// See [`VERSIONED`].
    pub versioned: bool,
    /// Also takes the token as `?token=`.
    pub token_in_query: bool,
}

type Index = matchit::Router<HashMap<Method, Operation>>;

static INDEX: LazyLock<Index> = LazyLock::new(|| {
    let mut paths: HashMap<&str, HashMap<Method, Operation>> = HashMap::new();
    for (path, method, operation) in operations(&DOCUMENT) {
        let known = Operation {
            internal: operation["x-internal"] == true,
            versioned: VERSIONED.contains(&path),
            token_in_query: operation["parameters"]
                .as_array()
                .is_some_and(|parameters| parameters.iter().any(is_token_parameter)),
        };
        paths.entry(path).or_default().insert(method, known);
    }
    let mut index = Index::new();
    for (path, operations) in paths {
        index.insert(path, operations).expect("documented paths do not collide");
    }
    index
});

fn is_token_parameter(parameter: &Value) -> bool {
    parameter["$ref"] == "#/components/parameters/Token" || (parameter["in"] == "query" && parameter["name"] == "token")
}

/// The operations of a document as path, method and content.
fn operations(document: &Value) -> impl Iterator<Item = (&str, Method, &Value)> {
    let paths = document["paths"].as_object().into_iter().flatten();
    paths.flat_map(|(path, item)| {
        let operations = item.as_object().into_iter().flatten();
        operations.filter_map(move |(method, operation)| Some((path.as_str(), method_of(method)?, operation)))
    })
}

/// `None` for the other fields of a path, like `parameters`.
fn method_of(field: &str) -> Option<Method> {
    match field {
        "get" => Some(Method::GET),
        "put" => Some(Method::PUT),
        "post" => Some(Method::POST),
        "delete" => Some(Method::DELETE),
        "patch" => Some(Method::PATCH),
        _ => None,
    }
}

/// The operation documented as `/<path>`.
fn find(method: &Method, path: &str) -> Option<&'static Operation> {
    let method = if *method == Method::HEAD { &Method::GET } else { method };
    INDEX.at(&format!("/{path}")).ok()?.value.get(method)
}

/// The operation behind `/api/<path>`.
pub fn find_unversioned(method: &Method, path: &str) -> Option<&'static Operation> {
    find(method, path).filter(|operation| !operation.versioned)
}

/// The operation behind `/api/v1/<path>`.
pub fn find_public(method: &Method, path: &str) -> Option<&'static Operation> {
    find(method, path).filter(|operation| !operation.internal)
}

static PUBLIC: LazyLock<Value> = LazyLock::new(|| {
    let mut document = DOCUMENT.clone();
    let introduction = INTRODUCTION
        .replace("{scopes}", &scope_table())
        .replace("{limit}", &rate_limit::LIMIT.to_string());
    document["info"]["description"] = introduction.into();
    document["servers"] = json!([{ "url": "/api/v1" }]);

    let paths = std::mem::take(&mut document["paths"]);
    let mut public = Map::new();
    let mut tags = BTreeSet::from([EVENTS_TAG.to_owned()]);
    let mut internal = BTreeSet::new();
    for (path, item) in into_object(paths) {
        let mut item = into_object(item);
        item.retain(|field, operation| {
            let public = method_of(field).is_none() || operation["x-internal"] != true;
            if !public {
                collect_references(&DOCUMENT, operation, &mut internal);
            }
            public
        });
        for (field, operation) in &mut item {
            if let Some(method) = method_of(field) {
                complete(&method, &path, operation);
                tags.extend(
                    operation["tags"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned),
                );
            }
        }
        if item.keys().any(|field| method_of(field).is_some()) {
            public.insert(path, item.into());
        }
    }
    document["paths"] = public.into();
    if let Some(declared) = document["tags"].as_array_mut() {
        declared.retain(|tag| tag["name"].as_str().is_some_and(|name| tags.contains(name)));
    }
    let mut used = BTreeSet::new();
    for section in ["paths", "webhooks"] {
        collect_references(&DOCUMENT, &document[section], &mut used);
    }
    for reference in internal.difference(&used) {
        if let Some((kind, name)) = reference.strip_prefix("#/components/").and_then(|rest| rest.split_once('/')) {
            if let Some(components) = document["components"][kind].as_object_mut() {
                components.remove(name);
            }
        }
    }
    document
});

/// The documentation of `/api/v1`.
pub fn public_document() -> &'static Value {
    &PUBLIC
}

fn into_object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(object) => object,
        _ => Map::new(),
    }
}

/// Adds what follows from the code instead of being written down: who may use
/// the operation, and the shape of its errors.
fn complete(method: &Method, path: &str, operation: &mut Value) {
    let route = route(path);
    let open = operation["security"].as_array().is_some_and(Vec::is_empty);
    let mut statuses = vec![("429", "RateLimited")];
    if !open {
        statuses.extend([("401", "Unauthorized"), ("403", "Forbidden")]);
        let scope = required_scope(method, &route).map_or("", Scope::as_str);
        let permission = match requirement(method, &route) {
            Requirement::SignedIn => "none".into(),
            Requirement::Admin => "administrators only".into(),
            Requirement::Global(permission) => format!("`{}`", permission.as_str()),
            Requirement::Station(permission) => format!("`{}`", permission.as_str()),
            Requirement::Playlist(permission) => format!("`{}`", permission.as_str()),
        };
        let access = format!("Token scope: `{scope}`. Account permission: {permission}.");
        operation["description"] = match operation["description"].as_str() {
            Some(description) => format!("{description}\n\n{access}").into(),
            None => access.into(),
        };
        operation["security"] = json!([{ "BearerAuth": [scope] }]);
    }
    let Some(responses) = operation["responses"].as_object_mut() else {
        return;
    };
    for (status, name) in statuses {
        responses
            .entry(status)
            .or_insert_with(|| json!({ "$ref": format!("#/components/responses/{name}") }));
    }
    for (status, response) in responses {
        let failed = status.starts_with('4') || status.starts_with('5');
        if failed && response.get("$ref").is_none() && response.get("content").is_none() {
            let example = error_example(status, response["description"].as_str().unwrap_or_default());
            response["content"] = json!({ "application/json": {
                "schema": { "$ref": "#/components/schemas/Error" },
                "example": example,
            } });
        }
    }
}

/// An error as the client gets it. Specific codes are named in the description
/// of the response.
fn error_example(status: &str, description: &str) -> Value {
    let named = description
        .split('`')
        .skip(1)
        .step_by(2)
        .find(|word| word.len() > 3 && word.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'));
    let (code, category) = match status {
        "401" => ("UNAUTHORIZED", "auth"),
        "403" => ("FORBIDDEN", "auth"),
        "404" => ("NOT_FOUND", "not_found"),
        "409" => ("CONFLICT", "conflict"),
        "413" => ("PAYLOAD_TOO_LARGE", "validation"),
        "500" => ("STREAM_ERROR", "stream"),
        _ => ("BAD_REQUEST", "validation"),
    };
    json!({ "error": "What went wrong, in English", "code": named.unwrap_or(code), "category": category })
}

/// Everything `value` refers to, directly or through other components.
fn collect_references(document: &Value, value: &Value, references: &mut BTreeSet<String>) {
    match value {
        Value::Object(object) => {
            if let Some(Value::String(reference)) = object.get("$ref") {
                if references.insert(reference.clone()) {
                    if let Some(target) = document.pointer(reference.trim_start_matches('#')) {
                        collect_references(document, target, references);
                    }
                }
            }
            object.values().for_each(|value| collect_references(document, value, references));
        }
        Value::Array(values) => values.iter().for_each(|value| collect_references(document, value, references)),
        _ => {}
    }
}

fn scope_table() -> String {
    let mut table = String::from("| Scope | Allows |\n| --- | --- |\n");
    for scope in Scope::ALL {
        table.push_str(&format!("| `{}` | {} |\n", scope.as_str(), describe_scope(*scope)));
    }
    table
}

fn describe_scope(scope: Scope) -> &'static str {
    match scope {
        Scope::MetadataRead => "Read stations, what is on air and who is live. Included in every other scope",
        Scope::PlaybackWrite => "Start, stop, pause and skip",
        Scope::QueueRead => "Read the queue",
        Scope::QueueWrite => "Add, move and remove songs, speech and jingles in the queue",
        Scope::StationsRead => "Read the sound processing of stations",
        Scope::StationsWrite => "Create, change and delete stations and their settings",
        Scope::ProgrammingRead => "Read station libraries, schedules, AutoDJ, clocks, jingles, advertising and speech rules",
        Scope::ProgrammingWrite => "Change them, and decide which songs belong to a station",
        Scope::LibraryRead => "Read, search and download songs and files",
        Scope::LibraryWrite => "Upload, edit and move songs and files",
        Scope::LibraryDelete => "Delete songs, files and folders",
        Scope::PlaylistsRead => "Read playlists",
        Scope::PlaylistsWrite => "Create, change and delete playlists",
        Scope::MountsRead => "Read mounts",
        Scope::MountsWrite => "Create, change and delete mounts",
        Scope::LiveRead => "Read live settings and DJ accounts",
        Scope::LiveWrite => "Change them, and disconnect the DJ on air",
        Scope::RecordingsRead => "List broadcasts, download recordings and track lists",
        Scope::RecordingsWrite => "Delete recordings, and set how the program is recorded",
        Scope::ReportsRead => "Read listener numbers, play history and reports",
        Scope::WebhooksRead => "Read webhooks and their deliveries",
        Scope::WebhooksWrite => "Create, change, test and delete webhooks",
        Scope::SystemRead => "Receive events about backups through the gateway",
        Scope::SystemWrite => "Reserved for settings of the server, which are not part of this API",
    }
}

const EVENTS_TAG: &str = "Events";

/// The calls webhooks make, one per event type. The payloads are described in
/// `gateway.json`, because the gateway sends the same.
fn webhooks(schemas: &Value) -> Value {
    let mut webhooks = Map::new();
    for event_type in EventData::TYPES {
        let name = event_schema(event_type);
        let mut call = json!({
            "tags": [EVENTS_TAG],
            "operationId": format!("on{}", name.trim_start_matches("Event")),
            "summary": event_type,
            "security": [],
            "parameters": [
                { "$ref": "#/components/parameters/EventType" },
                { "$ref": "#/components/parameters/EventDelivery" },
                { "$ref": "#/components/parameters/EventSignature" },
            ],
            "requestBody": {
                "required": true,
                "content": { "application/json": { "schema": { "allOf": [
                    { "$ref": format!("#/components/schemas/{name}") },
                    { "$ref": "#/components/schemas/WebhookAdditions" },
                ] } } },
            },
            "responses": {
                "2XX": { "description": "Received" },
                "default": { "description": "After 408, 429, 5xx or no answer the event is sent again. Other answers are final" },
            },
        });
        if let Some(description) = schemas[&name]["description"].as_str() {
            call["description"] = description.into();
        }
        webhooks.insert((*event_type).into(), json!({ "post": call }));
    }
    webhooks.into()
}

/// `song.changed` is described by the schema `EventSongChanged`.
fn event_schema(event_type: &str) -> String {
    let mut name = String::from("Event");
    for word in event_type.split(['.', '_']) {
        let (first, rest) = word.split_at(1);
        name.push_str(&first.to_uppercase());
        name.push_str(rest);
    }
    name
}

/// The scopes of which an account with these permissions can use at least one
/// operation. `allows` tells whether it meets a requirement anywhere.
pub fn usable_scopes(allows: impl Fn(Requirement) -> bool) -> Vec<Scope> {
    let mut usable = vec![Scope::MetadataRead];
    for (path, method, _) in operations(&DOCUMENT) {
        let route = route(path);
        if let Some(scope) = required_scope(&method, &route) {
            let requirement = requirement(&method, &route);
            if !usable.contains(&scope) && requirement != Requirement::SignedIn && allows(requirement) {
                usable.push(scope);
            }
        }
    }
    Scope::ALL.iter().copied().filter(|scope| usable.contains(scope)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{router, AppState, Services};
    use crate::config::Config;

    fn method_and_path(path: &str, method: &Method) -> String {
        format!("{method} {path}")
    }

    /// The routes below `/api`, read from the debug output of the router,
    /// which axum offers no other way to list.
    fn routes() -> BTreeSet<String> {
        let config = Config::for_tests("/nonexistent");
        let db = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@localhost/none")
            .unwrap();
        let state = AppState {
            auth_db: db.clone(),
            demos: Default::default(),
            sandbox: None,
            db,
            services: Services::new(&config),
            icecast_manager: crate::icecast::IcecastManager::new("/nonexistent".into()),
            config,
            streamers: Default::default(),
            lifecycle: Default::default(),
            listeners: crate::listeners::ListenersState::new(),
        };
        let router = format!("{:?}", router::router_for_state(state));
        let router = &router[..router.find("fallback_router").unwrap()];
        let (endpoints, node) = router.split_once("node: Node").unwrap();
        // Both parts are maps with `RouteId(1): ` as keys.
        let entries = |map: &'_ str| -> HashMap<String, String> {
            let entries = map.split("RouteId(").skip(1);
            entries
                .map(|entry| entry.split_once("): ").unwrap())
                .map(|(id, value)| (id.to_owned(), value.to_owned()))
                .collect()
        };
        let paths = entries(node);
        let mut routes = BTreeSet::new();
        for (id, endpoint) in entries(endpoints) {
            let path = paths[&id].split('"').nth(1).unwrap();
            for field in ["get", "put", "post", "delete", "patch"] {
                if path.starts_with("/api/") && !endpoint.contains(&format!("{field}: None")) {
                    routes.insert(method_and_path(path, &method_of(field).unwrap()));
                }
            }
        }
        routes
    }

    #[tokio::test]
    async fn every_route_is_documented_and_every_documented_route_exists() {
        let routes = routes();
        assert!(routes.len() > 100, "only {} routes found", routes.len());
        let documented: BTreeSet<String> = operations(document())
            .map(|(path, method, _)| method_and_path(&route(path), &method))
            .collect();
        let undocumented: Vec<_> = routes.difference(&documented).collect();
        let gone: Vec<_> = documented.difference(&routes).collect();
        assert!(
            undocumented.is_empty() && gone.is_empty(),
            "Routes missing in the documentation (add them to static/openapi/<area>.json, parameters named as in the router): \
             {undocumented:#?}\nDocumented, but not in the router: {gone:#?}"
        );
    }

    /// Everything a stranger needs, for every operation of every area.
    #[test]
    fn operations_are_described_completely() {
        let document = document();
        let tags: Vec<&str> = document["tags"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tag| tag["name"].as_str())
            .collect();
        let mut ids = BTreeSet::new();
        let mut problems = Vec::new();
        for (path, method, operation) in operations(document) {
            let mut problem = |text: String| problems.push(format!("{method} {path}: {text}"));
            match operation["operationId"].as_str() {
                None => problem("no operationId".into()),
                Some(id) if !ids.insert(id) => problem(format!("operationId {id} is used twice")),
                Some(_) => {}
            }
            if operation["summary"].as_str().unwrap_or_default().is_empty() {
                problem("no summary".into());
            }
            match operation["tags"].as_array().map(Vec::as_slice) {
                Some([tag]) if tags.contains(&tag.as_str().unwrap_or_default()) => {}
                _ => problem(format!("needs exactly one tag out of {tags:?}, which static/openapi.json lists")),
            }
            if path.starts_with("/admin/") && operation["x-internal"] != true {
                problem("administration of the server is not public: \"x-internal\": true is missing".into());
            }
            for name in path.split('/').filter_map(|part| part.strip_prefix('{')?.strip_suffix('}')) {
                let shared = document["paths"][path]["parameters"].as_array();
                let described = operation["parameters"]
                    .as_array()
                    .into_iter()
                    .chain(shared)
                    .flatten()
                    .any(|parameter| {
                        let parameter = resolve(document, parameter);
                        parameter["in"] == "path" && parameter["name"] == name
                    });
                if !described {
                    problem(format!("the parameter {name} of the path is not described"));
                }
            }
            let responses = operation["responses"].as_object();
            let succeeds = |status: &String| status.starts_with('1') || status.starts_with('2') || status.starts_with('3');
            if !responses.is_some_and(|responses| responses.keys().any(succeeds)) {
                problem("no response for success".into());
            }
            let takes_body = operation.get("requestBody").is_some();
            if takes_body && !responses.is_some_and(|responses| responses.contains_key("400")) {
                problem("has a request body, but no response 400".into());
            }
            if path.contains('{') && !responses.is_some_and(|responses| responses.contains_key("404")) {
                problem("has a parameter in the path, but no response 404".into());
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    /// Every path parameter, reference and schema must mean something in 3.1.
    #[test]
    fn the_document_is_openapi_3_1() {
        fn check(document: &Value, value: &Value, place: &str, problems: &mut Vec<String>) {
            match value {
                Value::Object(object) => {
                    if object.contains_key("nullable") {
                        problems.push(format!("{place}: `nullable` is gone in 3.1, use \"type\": [\"string\", \"null\"]"));
                    }
                    if let Some(Value::String(reference)) = object.get("$ref") {
                        let target = reference.strip_prefix('#').and_then(|pointer| document.pointer(pointer));
                        if target.is_none() {
                            problems.push(format!("{place}: {reference} does not exist"));
                        }
                    }
                    for (key, value) in object {
                        check(document, value, &format!("{place}/{key}"), problems);
                    }
                }
                Value::Array(values) => {
                    for (index, value) in values.iter().enumerate() {
                        check(document, value, &format!("{place}/{index}"), problems);
                    }
                }
                _ => {}
            }
        }
        for document in [document(), public_document()] {
            let mut problems = Vec::new();
            assert_eq!(document["openapi"], "3.1.0");
            check(document, document, "", &mut problems);
            assert!(problems.is_empty(), "{}", problems.join("\n"));
        }
    }

    fn resolve<'a>(document: &'a Value, value: &'a Value) -> &'a Value {
        match value["$ref"].as_str() {
            Some(reference) => document.pointer(&reference[1..]).unwrap_or(&Value::Null),
            None => value,
        }
    }

    #[test]
    fn every_public_operation_can_be_reached_with_a_scope() {
        let without: Vec<String> = operations(document())
            .filter(|(_, _, operation)| operation["x-internal"] != true && !operation["security"].as_array().is_some_and(Vec::is_empty))
            .filter(|(path, method, _)| required_scope(method, &route(path)).is_none())
            .map(|(path, method, _)| method_and_path(path, &method))
            .collect();
        assert!(
            without.is_empty(),
            "Public operations without a scope (add them to auth/scopes.rs, or mark them \"x-internal\": true): {without:#?}"
        );
    }

    #[test]
    fn accounts_and_the_server_are_not_public() {
        for path in [
            "auth/login",
            "auth/me",
            "setup/init",
            "account",
            "api-keys",
            "users",
            "roles",
            "users/{id}/sandbox",
            "admin/icecast",
            "admin/settings",
            "ws",
            "docs",
        ] {
            for method in [Method::GET, Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
                assert!(find_public(&method, path).is_none(), "{method} {path}");
            }
        }
        let public = public_document()["paths"].as_object().unwrap();
        assert!(public.contains_key("/stations/{id}/queue") && !public.contains_key("/users"));
        // Schemas of internal operations do not leak either.
        assert!(public_document()["components"]["schemas"].get("CreateUserRequest").is_none());
    }

    #[test]
    fn a_public_path_is_found_like_the_router_finds_it() {
        assert!(find_public(&Method::GET, "stations/my-radio/queue").is_some());
        assert!(find_public(&Method::HEAD, "songs/1/file").is_some_and(|operation| operation.token_in_query));
        assert!(find_public(&Method::PATCH, "stations/my-radio/queue").is_none());
        assert!(find_public(&Method::GET, "openapi.json").is_some_and(|operation| operation.versioned));
        assert!(find_unversioned(&Method::GET, "openapi.json").is_none());
        assert!(find_public(&Method::GET, "v1/openapi.json").is_none());
        assert!(find_public(&Method::GET, "").is_none());
    }

    #[test]
    fn every_event_type_has_a_payload_in_the_documentation() {
        let document = public_document();
        for name in EventData::TYPES {
            let body = &document["webhooks"][*name]["post"]["requestBody"]["content"]["application/json"]["schema"];
            let event = &body["allOf"][0];
            assert!(
                resolve(document, event)["properties"].is_object(),
                "static/openapi/gateway.json has no {} for {name}",
                event["$ref"]
            );
        }
        assert_eq!(event_schema("song.changed"), "EventSongChanged");
    }

    #[test]
    fn an_account_can_only_hand_out_what_it_can_use() {
        use crate::auth::permissions::{GlobalPermission, StationPermission};
        let usable = usable_scopes(|requirement| {
            matches!(
                requirement,
                Requirement::Global(GlobalPermission::LibraryView) | Requirement::Station(StationPermission::View)
            )
        });
        for (scope, expected) in [
            (Scope::MetadataRead, true),
            (Scope::QueueRead, true),
            (Scope::QueueWrite, false),
            (Scope::LibraryRead, true),
            (Scope::LibraryWrite, false),
            (Scope::ProgrammingWrite, false),
            (Scope::LiveRead, false),
        ] {
            assert_eq!(usable.contains(&scope), expected, "{scope:?}");
        }
    }
}
