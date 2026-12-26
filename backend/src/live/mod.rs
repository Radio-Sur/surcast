//! Live DJs.

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

/// The DJ on air, as every client sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LiveStatus {
    pub broadcast_id: Uuid,
    pub streamer_id: Uuid,
    pub streamer_name: String,
    /// The title sent by the DJ's software; empty when it sends none.
    pub title: String,
    pub started_at: DateTime<Utc>,
}
