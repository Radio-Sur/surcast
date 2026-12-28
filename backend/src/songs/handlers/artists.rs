//! How credits are split, and the names that never are.

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::api::AppState;
use crate::errors::AppError;
use crate::songs::artist_lists;
use crate::songs::artists::{split_artists, ArtistNames};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/songs/artists/split", get(split_credit))
        .route("/api/admin/artist-names", get(list_names).put(save_names))
}

#[derive(Debug, Deserialize)]
struct SplitParams {
    #[serde(default)]
    credit: String,
}

#[derive(Debug, Serialize)]
struct SplitCredit {
    artists: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Names {
    names: Vec<String>,
}

#[derive(Debug, Serialize)]
struct SavedNames {
    names: Vec<String>,
    changed_songs: usize,
}

async fn split_credit(State(db): State<PgPool>, Query(params): Query<SplitParams>) -> Result<Json<SplitCredit>, AppError> {
    let names = ArtistNames::load(&db).await?;
    Ok(Json(SplitCredit {
        artists: split_artists(&params.credit, &names),
    }))
}

async fn list_names(State(db): State<PgPool>) -> Result<Json<Names>, AppError> {
    let names = artist_lists::load_names(&db).await?;
    Ok(Json(Names { names }))
}

async fn save_names(State(db): State<PgPool>, Json(request): Json<Names>) -> Result<Json<SavedNames>, AppError> {
    let (names, changed_songs) = artist_lists::save_names(&db, &request.names).await?;
    Ok(Json(SavedNames { names, changed_songs }))
}
