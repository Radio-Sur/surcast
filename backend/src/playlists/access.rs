//! Which playlists an account may use, by its [`Access`].

use sqlx::PgPool;
use uuid::Uuid;

use super::repository;
use crate::auth::permissions::{Access, PlaylistPermission};
use crate::errors::AppError;

/// The playlist in the path of a request, found and checked by
/// `auth::permissions::enforce`. A second look at the slug could find another one.
#[derive(Clone, Copy, Debug)]
pub struct RequestedPlaylist(pub Uuid);

/// Hidden playlists look like missing ones.
fn not_found() -> AppError {
    AppError::not_found("Playlist not found".into())
}

/// The playlist with this id or slug, if the account may do this with it. Slugs
/// are not unique, so hidden playlists must not stand in front of visible ones.
pub async fn find_playlist(db: &PgPool, access: &Access, id_or_slug: &str, permission: PlaylistPermission) -> Result<Uuid, AppError> {
    let candidates = repository::find_playlist_ids(db, id_or_slug).await?;
    let id = candidates.into_iter().find(|id| access.sees_playlist(*id)).ok_or_else(not_found)?;
    if access.allows_playlist(id, permission) {
        Ok(id)
    } else {
        Err(crate::auth::permissions::forbidden())
    }
}

/// Whoever puts a playlist on air must see it. One that the station uses already
/// can be kept by everybody who may change the program.
pub async fn check_use(db: &PgPool, access: &Access, station_id: Uuid, playlist_id: Option<Uuid>) -> Result<(), AppError> {
    let Some(hidden) = playlist_id.filter(|id| !access.sees_playlist(*id)) else {
        return Ok(());
    };
    let uses = repository::find_playlist_uses(db, hidden).await?;
    if uses.iter().any(|used| used.station_id == station_id) {
        Ok(())
    } else {
        Err(not_found())
    }
}
