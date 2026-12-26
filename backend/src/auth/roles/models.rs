use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::permissions::{GlobalPermission, StationPermission};
use crate::errors::AppError;

#[derive(Debug, Serialize, Deserialize)]
pub struct StationGrant {
    pub station_id: Uuid,
    pub permissions: Vec<String>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct RoleResponse {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub permissions: Vec<String>,
    pub all_stations_permissions: Vec<String>,
    #[sqlx(json)]
    pub stations: Vec<StationGrant>,
    pub user_count: i64,
}

/// Replaces the whole role, so a forgotten list is an error and not "none".
#[derive(Debug, Deserialize)]
pub struct SaveRoleRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub permissions: Vec<String>,
    pub all_stations_permissions: Vec<String>,
    pub stations: Vec<StationGrant>,
}

/// A checked [`SaveRoleRequest`]: known names, each once.
#[derive(Debug)]
pub struct RoleDefinition {
    pub name: String,
    pub description: String,
    pub permissions: Vec<&'static str>,
    pub all_stations_permissions: Vec<&'static str>,
    /// Without empty grants.
    pub stations: BTreeMap<Uuid, Vec<&'static str>>,
}

fn known_names(names: &[String], known: impl Fn(&str) -> Option<&'static str>) -> Result<Vec<&'static str>, AppError> {
    let mut names = names
        .iter()
        .map(|name| known(name).ok_or_else(|| AppError::bad_request(format!("Unknown permission: {name}")).with_code("PERMISSION_UNKNOWN")))
        .collect::<Result<Vec<_>, _>>()?;
    names.sort_unstable();
    names.dedup();
    Ok(names)
}

impl TryFrom<SaveRoleRequest> for RoleDefinition {
    type Error = AppError;

    fn try_from(request: SaveRoleRequest) -> Result<Self, AppError> {
        let name = request.name.trim();
        if name.is_empty() || name.chars().count() > 255 {
            return Err(AppError::bad_request("Role name must contain 1-255 characters".into()).with_code("ROLE_NAME_INVALID"));
        }
        let global = |name: &str| GlobalPermission::parse(name).map(GlobalPermission::as_str);
        let station = |name: &str| StationPermission::parse(name).map(StationPermission::as_str);

        let mut stations: BTreeMap<Uuid, Vec<&'static str>> = BTreeMap::new();
        for grant in &request.stations {
            let names = known_names(&grant.permissions, station)?;
            if names.is_empty() {
                continue;
            }
            let granted = stations.entry(grant.station_id).or_default();
            granted.extend(names);
            granted.sort_unstable();
            granted.dedup();
        }
        Ok(Self {
            name: name.to_owned(),
            description: request.description.trim().to_owned(),
            permissions: known_names(&request.permissions, global)?,
            all_stations_permissions: known_names(&request.all_stations_permissions, station)?,
            stations,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(permissions: &[&str], all: &[&str], stations: &[(Uuid, &[&str])]) -> SaveRoleRequest {
        let names = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        SaveRoleRequest {
            name: " Editors ".into(),
            description: String::new(),
            permissions: names(permissions),
            all_stations_permissions: names(all),
            stations: stations
                .iter()
                .map(|(station_id, permissions)| StationGrant {
                    station_id: *station_id,
                    permissions: names(permissions),
                })
                .collect(),
        }
    }

    #[test]
    fn grants_are_merged_and_empty_ones_dropped() {
        let (one, two) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let role = RoleDefinition::try_from(request(
            &["library.view", "library.view"],
            &[],
            &[
                (one, &["station.queue"]),
                (two, &[]),
                (one, &["station.broadcast", "station.queue"]),
            ],
        ))
        .unwrap();
        assert_eq!(role.name, "Editors");
        assert_eq!(role.permissions, ["library.view"]);
        assert_eq!(role.stations, BTreeMap::from([(one, vec!["station.broadcast", "station.queue"])]));
    }

    #[test]
    fn a_permission_is_only_valid_in_its_own_list() {
        for wrong in [
            request(&["station.view"], &[], &[]),
            request(&[], &["library.view"], &[]),
            request(&[], &[], &[(Uuid::from_u128(1), &["stations.create"])]),
            request(&["admin"], &[], &[]),
        ] {
            assert_eq!(RoleDefinition::try_from(wrong).unwrap_err().code(), "PERMISSION_UNKNOWN");
        }
    }
}
