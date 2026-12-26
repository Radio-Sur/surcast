//! How the panel and the streams are reached: public address and HTTPS.

use std::sync::Arc;

use axum::Router;

use crate::api::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
}

/// The certificate in use, shared by every listener that speaks TLS.
pub struct TlsService {}

impl TlsService {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {})
    }
}
