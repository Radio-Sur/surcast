//! The API documentation, one file per area in `static/`.

use std::sync::LazyLock;

use serde_json::Value;

const PARTS: &[&str] = &[
    include_str!("../../static/openapi.json"),
    include_str!("../../static/openapi/auto-dj.json"),
    include_str!("../../static/openapi/backups.json"),
    include_str!("../../static/openapi/gateway.json"),
    include_str!("../../static/openapi/jingles.json"),
    include_str!("../../static/openapi/logs.json"),
    include_str!("../../static/openapi/stereo-tool.json"),
    include_str!("../../static/openapi/two-factor.json"),
    include_str!("../../static/openapi/web.json"),
    include_str!("../../static/openapi/webhooks.json"),
];

static DOCUMENT: LazyLock<Value> = LazyLock::new(|| {
    let mut parts = PARTS
        .iter()
        .map(|part| serde_json::from_str::<Value>(part).expect("the API documentation is valid JSON"));
    let mut document = parts.next().unwrap_or_default();
    for part in parts {
        merge(&mut document, part, "");
    }
    document
});

/// All areas together.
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
