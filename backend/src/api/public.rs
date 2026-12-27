//! What happens to a request before it is routed: `/api/v1`, API tokens and
//! the limit of requests.
//!
//! `/api/v1/<path>` has no routes of its own. A request for an operation the
//! documentation calls public goes on to `/api/<path>`; everything else does
//! not exist.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::uri::PathAndQuery;
use axum::http::{header, HeaderValue, Request, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use sqlx::PgPool;

use super::openapi::{self, Operation};
use super::rate_limit::RateLimiter;
use crate::auth::middleware::{authenticate_api_token, verify_token};
use crate::auth::throttle::ClientAddress;
use crate::errors::AppError;

pub struct Gate {
    db: PgPool,
    jwt_secret: String,
    limiter: RateLimiter,
}

impl Gate {
    pub fn new(db: PgPool, jwt_secret: String) -> Arc<Self> {
        Arc::new(Self {
            db,
            jwt_secret,
            limiter: RateLimiter::default(),
        })
    }
}

/// Areas that manage accounts and sessions, belong to DJs, run code on the
/// server or replace its data. A stolen token must not turn into more than it
/// is.
fn needs_session(path: &str) -> bool {
    let mut parts = path.split('/');
    match parts.next().unwrap_or_default() {
        "auth" | "account" | "api-keys" | "setup" | "users" | "roles" | "dj" => true,
        "admin" => !matches!(parts.next(), Some("icecast" | "settings" | "web" | "webhooks")),
        _ => false,
    }
}

/// Runs around the whole router. A request with an API token leaves it with an
/// `AuthUser`.
pub async fn enter(
    State(gate): State<Arc<Gate>>,
    ClientAddress(address): ClientAddress,
    mut request: Request<Body>,
    next: Next,
) -> Response {
    let Some(path) = request.uri().path().strip_prefix("/api/") else {
        return next.run(request).await;
    };
    let versioned = path.strip_prefix("v1/");
    let operation = match versioned {
        Some(path) => match find_public(&request, path) {
            Ok(operation) => Some(operation),
            Err(error) => return error.into_response(),
        },
        None => openapi::find_unversioned(request.method(), path),
    };
    let needs_session = needs_session(path);
    let versioned = versioned.is_some();
    if let Some(target) = operation
        .filter(|operation| versioned && !operation.versioned)
        .map(|_| unversioned(request.uri()))
    {
        *request.uri_mut() = target;
    }
    if operation.is_some_and(|operation| operation.token_in_query) {
        take_token_from_query(&mut request);
    }

    let bearer = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let budget = match bearer {
        Some(token) if token.starts_with("sur_") => match authenticate_api_token(&gate.db, token).await {
            Ok(user) => {
                let budget = user.token.as_ref().map(|grant| gate.limiter.token(grant.id));
                if needs_session {
                    return AppError::forbidden("API tokens cannot be used here".into())
                        .with_code("TOKEN_NOT_ALLOWED")
                        .into_response();
                }
                request.extensions_mut().insert(user);
                budget
            }
            Err(error) => {
                let refusal = gate.limiter.address(address).refusal();
                return refusal.unwrap_or_else(|| error.into_response());
            }
        },
        // The account behind it is checked where it matters.
        Some(token) if verify_token(token, &gate.jwt_secret).is_ok() => None,
        _ => versioned.then(|| gate.limiter.address(address)),
    };
    if let Some(refusal) = budget.and_then(|budget| budget.refusal()) {
        return refusal;
    }
    let mut response = next.run(request).await;
    if let Some(budget) = budget {
        budget.describe(response.headers_mut());
    }
    response
}

fn find_public(request: &Request<Body>, path: &str) -> Result<&'static Operation, AppError> {
    openapi::find_public(request.method(), path)
        .ok_or_else(|| AppError::not_found(format!("Not part of the public API: {} {}", request.method(), request.uri().path())))
}

/// `/api/v1/<path>` as `/api/<path>`.
fn unversioned(uri: &Uri) -> Uri {
    let target = uri.path_and_query().map(PathAndQuery::as_str).unwrap_or_default();
    let target = target.replacen("/api/v1/", "/api/", 1);
    target.parse().expect("a part of a valid address is valid")
}

/// Players and links cannot send a header.
fn take_token_from_query(request: &mut Request<Body>) {
    if request.headers().contains_key(header::AUTHORIZATION) {
        return;
    }
    let Ok(Query(query)) = Query::<HashMap<String, String>>::try_from_uri(request.uri()) else {
        return;
    };
    if let Some(Ok(value)) = query.get("token").map(|token| HeaderValue::try_from(format!("Bearer {token}"))) {
        request.headers_mut().insert(header::AUTHORIZATION, value);
    }
}
