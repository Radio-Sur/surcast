use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::postgres::types::Oid;
use sqlx::postgres::{PgTypeInfo, PgValueRef};
use sqlx::{Decode, Encode, Postgres, Type};
use uuid::Uuid;

use super::holidays::{HolidayRule, Holidays};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceType {
    #[serde(rename = "playlist")]
    Playlist,
    #[serde(rename = "station_library")]
    StationLibrary,
    #[serde(rename = "global_library")]
    GlobalLibrary,
    #[serde(rename = "weighted_playlists")]
    WeightedPlaylists,
    #[serde(rename = "clock")]
    Clock,
}

impl Type<Postgres> for SourceType {
    fn type_info() -> PgTypeInfo {
        PgTypeInfo::with_name("varchar")
    }

    fn compatible(ty: &PgTypeInfo) -> bool {
        matches!(
            ty.oid(),
            Some(Oid(25)) | Some(Oid(1043)) | Some(Oid(1042)) | Some(Oid(19)) | Some(Oid(705))
        )
    }
}

impl Encode<'_, Postgres> for SourceType {
    fn encode_by_ref(
        &self,
        buf: &mut sqlx::postgres::PgArgumentBuffer,
    ) -> Result<sqlx::encode::IsNull, Box<dyn std::error::Error + Send + Sync>> {
        let s = self.to_string();
        <String as Encode<Postgres>>::encode(s, buf)
    }
}

impl<'r> Decode<'r, Postgres> for SourceType {
    fn decode(value: PgValueRef<'r>) -> Result<Self, Box<dyn std::error::Error + Send + Sync + 'static>> {
        let s = <&str as Decode<'r, Postgres>>::decode(value)?;
        s.parse::<SourceType>().map_err(|_| {
            Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid source type"))
                as Box<dyn std::error::Error + Send + Sync + 'static>
        })
    }
}

impl std::fmt::Display for SourceType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceType::Playlist => write!(f, "playlist"),
            SourceType::StationLibrary => write!(f, "station_library"),
            SourceType::GlobalLibrary => write!(f, "global_library"),
            SourceType::WeightedPlaylists => write!(f, "weighted_playlists"),
            SourceType::Clock => write!(f, "clock"),
        }
    }
}

impl std::str::FromStr for SourceType {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "playlist" => Ok(SourceType::Playlist),
            "station_library" => Ok(SourceType::StationLibrary),
            "global_library" => Ok(SourceType::GlobalLibrary),
            "weighted_playlists" => Ok(SourceType::WeightedPlaylists),
            "clock" => Ok(SourceType::Clock),
            _ => Err(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecurrenceType {
    #[serde(rename = "none")]
    None,
    #[serde(rename = "daily")]
    Daily,
    #[serde(rename = "every_n_days")]
    EveryNDays,
    #[serde(rename = "weekly")]
    Weekly,
    #[serde(rename = "biweekly")]
    Biweekly,
    #[serde(rename = "monthly")]
    Monthly,
    #[serde(rename = "custom_days")]
    CustomDays,
}

impl Type<Postgres> for RecurrenceType {
    fn type_info() -> PgTypeInfo {
        PgTypeInfo::with_name("varchar")
    }

    fn compatible(ty: &PgTypeInfo) -> bool {
        matches!(
            ty.oid(),
            Some(Oid(25)) | Some(Oid(1043)) | Some(Oid(1042)) | Some(Oid(19)) | Some(Oid(705))
        )
    }
}

impl Encode<'_, Postgres> for RecurrenceType {
    fn encode_by_ref(
        &self,
        buf: &mut sqlx::postgres::PgArgumentBuffer,
    ) -> Result<sqlx::encode::IsNull, Box<dyn std::error::Error + Send + Sync>> {
        let s = self.to_string();
        <String as Encode<Postgres>>::encode(s, buf)
    }
}

impl<'r> Decode<'r, Postgres> for RecurrenceType {
    fn decode(value: PgValueRef<'r>) -> Result<Self, Box<dyn std::error::Error + Send + Sync + 'static>> {
        let s = <&str as Decode<'r, Postgres>>::decode(value)?;
        s.parse::<RecurrenceType>().map_err(|_| {
            Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid recurrence type"))
                as Box<dyn std::error::Error + Send + Sync + 'static>
        })
    }
}

impl std::fmt::Display for RecurrenceType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RecurrenceType::None => write!(f, "none"),
            RecurrenceType::Daily => write!(f, "daily"),
            RecurrenceType::EveryNDays => write!(f, "every_n_days"),
            RecurrenceType::Weekly => write!(f, "weekly"),
            RecurrenceType::Biweekly => write!(f, "biweekly"),
            RecurrenceType::Monthly => write!(f, "monthly"),
            RecurrenceType::CustomDays => write!(f, "custom_days"),
        }
    }
}

impl std::str::FromStr for RecurrenceType {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "none" => Ok(RecurrenceType::None),
            "daily" => Ok(RecurrenceType::Daily),
            "every_n_days" => Ok(RecurrenceType::EveryNDays),
            "weekly" => Ok(RecurrenceType::Weekly),
            "biweekly" => Ok(RecurrenceType::Biweekly),
            "monthly" => Ok(RecurrenceType::Monthly),
            "custom_days" => Ok(RecurrenceType::CustomDays),
            _ => Err(()),
        }
    }
}

/// The order songs are chosen in from a source.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutoDjMode {
    #[default]
    #[serde(rename = "random")]
    Random,
    /// Every song once before any is repeated.
    #[serde(rename = "shuffle")]
    Shuffle,
    /// Whatever has not been on air for longest.
    #[serde(rename = "oldest")]
    Oldest,
    #[serde(rename = "sequential")]
    Sequential,
    #[serde(rename = "reverse")]
    Reverse,
}

impl Type<Postgres> for AutoDjMode {
    fn type_info() -> PgTypeInfo {
        PgTypeInfo::with_name("varchar")
    }

    fn compatible(ty: &PgTypeInfo) -> bool {
        matches!(
            ty.oid(),
            Some(Oid(25)) | Some(Oid(1043)) | Some(Oid(1042)) | Some(Oid(19)) | Some(Oid(705))
        )
    }
}

impl Encode<'_, Postgres> for AutoDjMode {
    fn encode_by_ref(
        &self,
        buf: &mut sqlx::postgres::PgArgumentBuffer,
    ) -> Result<sqlx::encode::IsNull, Box<dyn std::error::Error + Send + Sync>> {
        let s = self.to_string();
        <String as Encode<Postgres>>::encode(s, buf)
    }
}

impl<'r> Decode<'r, Postgres> for AutoDjMode {
    fn decode(value: PgValueRef<'r>) -> Result<Self, Box<dyn std::error::Error + Send + Sync + 'static>> {
        let s = <&str as Decode<'r, Postgres>>::decode(value)?;
        s.parse::<AutoDjMode>().map_err(|_| {
            Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid auto-dj mode"))
                as Box<dyn std::error::Error + Send + Sync + 'static>
        })
    }
}

impl std::fmt::Display for AutoDjMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AutoDjMode::Random => write!(f, "random"),
            AutoDjMode::Shuffle => write!(f, "shuffle"),
            AutoDjMode::Oldest => write!(f, "oldest"),
            AutoDjMode::Sequential => write!(f, "sequential"),
            AutoDjMode::Reverse => write!(f, "reverse"),
        }
    }
}

impl std::str::FromStr for AutoDjMode {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "random" => Ok(AutoDjMode::Random),
            "shuffle" => Ok(AutoDjMode::Shuffle),
            "oldest" => Ok(AutoDjMode::Oldest),
            "sequential" => Ok(AutoDjMode::Sequential),
            "reverse" => Ok(AutoDjMode::Reverse),
            _ => Err(()),
        }
    }
}

/// How a schedule slot takes over from whatever is queued when it begins.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum StartMode {
    /// After everything already queued.
    #[default]
    Queue,
    /// After the item on air.
    Next,
    /// At the start time, fading out the item on air.
    Exact,
}

/// What a schedule or an event plays, and how it begins.
#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct SlotProgram {
    pub source_type: SourceType,
    pub playlist_id: Option<Uuid>,
    pub clock_id: Option<Uuid>,
    pub start_mode: StartMode,
    pub auto_dj_mode: Option<AutoDjMode>,
    pub auto_dj_avoid_repeat: Option<bool>,
    pub auto_dj_min_gap: Option<i32>,
    pub auto_dj_songs_ahead: Option<i32>,
}

impl Default for SlotProgram {
    fn default() -> Self {
        Self {
            source_type: SourceType::Playlist,
            playlist_id: None,
            clock_id: None,
            start_mode: StartMode::Queue,
            auto_dj_mode: None,
            auto_dj_avoid_repeat: None,
            auto_dj_min_gap: None,
            auto_dj_songs_ahead: None,
        }
    }
}

/// The program fields of a request. Absent ones keep their value, null clears
/// it.
#[derive(Debug, Deserialize)]
pub struct SlotProgramChange {
    pub source_type: Option<SourceType>,
    #[serde(default, deserialize_with = "nullable")]
    pub playlist_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "nullable")]
    pub clock_id: Option<Option<Uuid>>,
    pub start_mode: Option<StartMode>,
    #[serde(default, deserialize_with = "nullable")]
    pub auto_dj_mode: Option<Option<AutoDjMode>>,
    #[serde(default, deserialize_with = "nullable")]
    pub auto_dj_avoid_repeat: Option<Option<bool>>,
    #[serde(default, deserialize_with = "nullable")]
    pub auto_dj_min_gap: Option<Option<i32>>,
    #[serde(default, deserialize_with = "nullable")]
    pub auto_dj_songs_ahead: Option<Option<i32>>,
}

impl SlotProgramChange {
    pub fn apply(self, program: SlotProgram) -> SlotProgram {
        SlotProgram {
            source_type: self.source_type.unwrap_or(program.source_type),
            playlist_id: self.playlist_id.unwrap_or(program.playlist_id),
            clock_id: self.clock_id.unwrap_or(program.clock_id),
            start_mode: self.start_mode.unwrap_or(program.start_mode),
            auto_dj_mode: self.auto_dj_mode.unwrap_or(program.auto_dj_mode),
            auto_dj_avoid_repeat: self.auto_dj_avoid_repeat.unwrap_or(program.auto_dj_avoid_repeat),
            auto_dj_min_gap: self.auto_dj_min_gap.unwrap_or(program.auto_dj_min_gap),
            auto_dj_songs_ahead: self.auto_dj_songs_ahead.unwrap_or(program.auto_dj_songs_ahead),
        }
    }
}

/// The dates a schedule or an event is left out on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct DateLimits {
    pub holiday_rule: HolidayRule,
    /// Occurrences that would begin on these dates do not take place.
    pub excluded_dates: Vec<NaiveDate>,
}

impl DateLimits {
    /// Whether an occurrence may begin on `date`.
    pub fn allow(&self, date: NaiveDate, holidays: &Holidays) -> bool {
        self.holiday_rule.allows(holidays.contains(date)) && !self.excluded_dates.contains(&date)
    }
}

/// The date limits of a request. Absent ones keep their value.
#[derive(Debug, Deserialize)]
pub struct DateLimitsChange {
    pub holiday_rule: Option<HolidayRule>,
    pub excluded_dates: Option<Vec<NaiveDate>>,
}

impl DateLimitsChange {
    pub fn apply(self, limits: DateLimits) -> DateLimits {
        let mut excluded_dates = self.excluded_dates.unwrap_or(limits.excluded_dates);
        excluded_dates.sort_unstable();
        excluded_dates.dedup();
        DateLimits {
            holiday_rule: self.holiday_rule.unwrap_or(limits.holiday_rule),
            excluded_dates,
        }
    }
}

#[derive(Debug, sqlx::FromRow)]
pub struct StationSchedule {
    pub id: Uuid,
    pub station_id: Uuid,
    pub day_of_week: i16,
    pub start_time: NaiveTime,
    pub end_time: NaiveTime,
    #[sqlx(flatten)]
    pub program: SlotProgram,
    #[sqlx(flatten)]
    pub limits: DateLimits,
    pub playlist_name: Option<String>,
    pub clock_name: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Everything a schedule is saved with.
#[derive(Debug)]
pub struct ScheduleInput {
    pub day_of_week: i16,
    pub start_time: NaiveTime,
    pub end_time: NaiveTime,
    pub program: SlotProgram,
    pub limits: DateLimits,
}

#[derive(Debug, Deserialize)]
pub struct CreateScheduleRequest {
    pub day_of_week: i16,
    pub start_time: String,
    pub end_time: String,
    #[serde(flatten)]
    pub program: SlotProgramChange,
    #[serde(flatten)]
    pub limits: DateLimitsChange,
}

#[derive(Debug, Deserialize)]
pub struct UpdateScheduleRequest {
    pub day_of_week: Option<i16>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    #[serde(flatten)]
    pub program: SlotProgramChange,
    #[serde(flatten)]
    pub limits: DateLimitsChange,
}

#[derive(Debug, Serialize)]
pub struct ScheduleResponse {
    pub id: Uuid,
    pub station_id: Uuid,
    pub day_of_week: i16,
    pub start_time: String,
    pub end_time: String,
    #[serde(flatten)]
    pub program: SlotProgram,
    #[serde(flatten)]
    pub limits: DateLimits,
    pub playlist_name: Option<String>,
    pub clock_name: Option<String>,
}

/// The dates an event takes place on.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Recurrence {
    pub recurrence_type: RecurrenceType,
    pub recurrence_interval: Option<i32>,
    pub recurrence_days: Option<String>,
    pub recurrence_end_date: Option<NaiveDate>,
    pub recurrence_count: Option<i32>,
}

#[derive(Debug, sqlx::FromRow)]
pub struct StationScheduleEvent {
    pub id: Uuid,
    pub station_id: Uuid,
    pub title: Option<String>,
    pub start_date: NaiveDate,
    pub start_time: NaiveTime,
    pub end_time: NaiveTime,
    #[sqlx(flatten)]
    pub program: SlotProgram,
    pub playlist_name: Option<String>,
    pub clock_name: Option<String>,
    #[sqlx(flatten)]
    pub recurrence: Recurrence,
    #[sqlx(flatten)]
    pub limits: DateLimits,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Everything an event is saved with.
#[derive(Debug)]
pub struct EventInput {
    pub title: Option<String>,
    pub start_date: NaiveDate,
    pub start_time: NaiveTime,
    pub end_time: NaiveTime,
    pub program: SlotProgram,
    pub recurrence: Recurrence,
    pub limits: DateLimits,
}

#[derive(Debug, Deserialize)]
pub struct CreateScheduleEventRequest {
    pub title: Option<String>,
    pub start_date: String,
    pub start_time: String,
    pub end_time: String,
    #[serde(flatten)]
    pub program: SlotProgramChange,
    #[serde(flatten)]
    pub limits: DateLimitsChange,
    pub recurrence_type: Option<RecurrenceType>,
    pub recurrence_interval: Option<i32>,
    pub recurrence_days: Option<Vec<i32>>,
    pub recurrence_end_date: Option<String>,
    pub recurrence_count: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateScheduleEventRequest {
    #[serde(default, deserialize_with = "nullable")]
    pub title: Option<Option<String>>,
    pub start_date: Option<String>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    #[serde(flatten)]
    pub program: SlotProgramChange,
    #[serde(flatten)]
    pub limits: DateLimitsChange,
    pub recurrence_type: Option<RecurrenceType>,
    #[serde(default, deserialize_with = "nullable")]
    pub recurrence_interval: Option<Option<i32>>,
    #[serde(default, deserialize_with = "nullable")]
    pub recurrence_days: Option<Option<Vec<i32>>>,
    #[serde(default, deserialize_with = "nullable")]
    pub recurrence_end_date: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub recurrence_count: Option<Option<i32>>,
}

#[derive(Debug, Serialize)]
pub struct ScheduleEventResponse {
    pub id: Uuid,
    pub station_id: Uuid,
    pub title: Option<String>,
    pub start_date: String,
    pub start_time: String,
    pub end_time: String,
    #[serde(flatten)]
    pub program: SlotProgram,
    #[serde(flatten)]
    pub limits: DateLimits,
    pub playlist_name: Option<String>,
    pub clock_name: Option<String>,
    pub recurrence_type: RecurrenceType,
    pub recurrence_interval: Option<i32>,
    pub recurrence_days: Option<Vec<i32>>,
    pub recurrence_end_date: Option<String>,
    pub recurrence_count: Option<i32>,
    pub created_at: DateTime<Utc>,
}

/// The station's AutoDJ settings.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct StationAutoFill {
    pub enabled: bool,
    pub mode: AutoDjMode,
    pub source_type: SourceType,
    pub source_playlist_id: Option<Uuid>,
    pub clock_id: Option<Uuid>,
    pub avoid_artist_repeat: bool,
    pub min_song_gap: i32,
    pub songs_ahead: i32,
    pub song_separation_minutes: i32,
    pub artist_separation_minutes: i32,
    pub album_separation_minutes: i32,
}

impl Default for StationAutoFill {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: AutoDjMode::Random,
            source_type: SourceType::StationLibrary,
            source_playlist_id: None,
            clock_id: None,
            avoid_artist_repeat: false,
            min_song_gap: 3,
            songs_ahead: 4,
            song_separation_minutes: 0,
            artist_separation_minutes: 0,
            album_separation_minutes: 0,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateAutoFillRequest {
    pub enabled: Option<bool>,
    pub mode: Option<AutoDjMode>,
    pub source_type: Option<SourceType>,
    #[serde(default, deserialize_with = "nullable")]
    pub source_playlist_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "nullable")]
    pub clock_id: Option<Option<Uuid>>,
    pub avoid_artist_repeat: Option<bool>,
    pub min_song_gap: Option<i32>,
    pub songs_ahead: Option<i32>,
    pub song_separation_minutes: Option<i32>,
    pub artist_separation_minutes: Option<i32>,
    pub album_separation_minutes: Option<i32>,
}

#[derive(Debug, Serialize)]
pub struct AutoFillResponse {
    pub station_id: Uuid,
    pub enabled: bool,
    pub mode: AutoDjMode,
    pub source_type: SourceType,
    pub source_playlist_id: Option<Uuid>,
    pub source_playlist_name: Option<String>,
    pub clock_id: Option<Uuid>,
    pub clock_name: Option<String>,
    pub avoid_artist_repeat: bool,
    pub min_song_gap: i32,
    pub songs_ahead: i32,
    pub song_separation_minutes: i32,
    pub artist_separation_minutes: i32,
    pub album_separation_minutes: i32,
    pub weighted_playlists: Vec<AutoFillPlaylistResponse>,
}

#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct StationAutoFillPlaylist {
    pub id: Uuid,
    pub station_id: Uuid,
    pub playlist_id: Uuid,
    pub weight: i32,
}

#[derive(Debug, Deserialize)]
pub struct UpdateAutoFillPlaylistRequest {
    pub weight: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct AddAutoFillPlaylistRequest {
    pub playlist_id: Uuid,
    pub weight: Option<i32>,
}

#[derive(Debug, Serialize)]
pub struct AutoFillPlaylistResponse {
    pub id: Uuid,
    pub playlist_id: Uuid,
    pub playlist_name: String,
    pub weight: i32,
}

/// Where a clock takes the songs or jingles of one of its items from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum ClockSource {
    Playlist,
    StationLibrary,
    GlobalLibrary,
    JingleSet,
}

#[derive(Debug, Serialize)]
pub struct Clock {
    #[serde(flatten)]
    pub clock: ClockRow,
    pub items: Vec<ClockItem>,
}

#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct ClockRow {
    pub id: Uuid,
    pub station_id: Uuid,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct ClockItem {
    pub id: Uuid,
    #[serde(skip)]
    pub clock_id: Uuid,
    pub source_type: ClockSource,
    pub playlist_id: Option<Uuid>,
    pub playlist_name: Option<String>,
    pub jingle_set_id: Option<Uuid>,
    pub jingle_set_name: Option<String>,
    pub count: i32,
    pub mode: AutoDjMode,
}

#[derive(Debug, Deserialize)]
pub struct SaveClockRequest {
    pub name: String,
    pub items: Vec<SaveClockItem>,
}

#[derive(Debug, Deserialize)]
pub struct SaveClockItem {
    pub source_type: ClockSource,
    pub playlist_id: Option<Uuid>,
    pub jingle_set_id: Option<Uuid>,
    #[serde(default = "one")]
    pub count: i32,
    #[serde(default = "shuffled")]
    pub mode: AutoDjMode,
}

/// When a rotation is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Pace {
    /// After `every` songs.
    Songs,
    /// After `every` minutes.
    Minutes,
    /// Once an hour, from `minute_of_hour` on.
    Hourly,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct Rotation {
    pub id: Uuid,
    pub station_id: Uuid,
    pub playlist_id: Uuid,
    pub playlist_name: String,
    pub name: String,
    pub enabled: bool,
    pub position: i32,
    pub pace: Pace,
    pub every: i32,
    pub minute_of_hour: i16,
    pub mode: AutoDjMode,
    pub days: Vec<i16>,
    pub window_start: Option<NaiveTime>,
    pub window_end: Option<NaiveTime>,
    #[serde(skip)]
    pub songs_counter: i32,
    #[serde(skip)]
    pub last_fired_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct SaveRotationRequest {
    pub playlist_id: Uuid,
    #[serde(default)]
    pub name: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
    pub pace: Pace,
    #[serde(default = "one")]
    pub every: i32,
    #[serde(default)]
    pub minute_of_hour: i16,
    #[serde(default = "shuffled")]
    pub mode: AutoDjMode,
    #[serde(default)]
    pub days: Vec<i16>,
    pub window_start: Option<NaiveTime>,
    pub window_end: Option<NaiveTime>,
}

#[derive(Debug, Deserialize)]
pub struct RotationOrderRequest {
    pub rotation_ids: Vec<Uuid>,
}

/// Tells null (`Some(None)`) from an absent field, which needs `default`.
pub(crate) fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

fn one() -> i32 {
    1
}

fn shuffled() -> AutoDjMode {
    AutoDjMode::Shuffle
}

fn enabled() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn test_source_type_from_str_playlist() {
        assert_eq!(SourceType::from_str("playlist"), Ok(SourceType::Playlist));
    }

    #[test]
    fn test_source_type_from_str_station_library() {
        assert_eq!(SourceType::from_str("station_library"), Ok(SourceType::StationLibrary));
    }

    #[test]
    fn test_source_type_from_str_global_library() {
        assert_eq!(SourceType::from_str("global_library"), Ok(SourceType::GlobalLibrary));
    }

    #[test]
    fn test_source_type_from_str_weighted_playlists() {
        assert_eq!(SourceType::from_str("weighted_playlists"), Ok(SourceType::WeightedPlaylists));
    }

    #[test]
    fn test_source_type_from_str_invalid() {
        assert_eq!(SourceType::from_str("invalid"), Err(()));
    }

    #[test]
    fn test_recurrence_type_from_str_none() {
        assert_eq!(RecurrenceType::from_str("none"), Ok(RecurrenceType::None));
    }

    #[test]
    fn test_recurrence_type_from_str_daily() {
        assert_eq!(RecurrenceType::from_str("daily"), Ok(RecurrenceType::Daily));
    }

    #[test]
    fn test_recurrence_type_from_str_every_n_days() {
        assert_eq!(RecurrenceType::from_str("every_n_days"), Ok(RecurrenceType::EveryNDays));
    }

    #[test]
    fn test_recurrence_type_from_str_weekly() {
        assert_eq!(RecurrenceType::from_str("weekly"), Ok(RecurrenceType::Weekly));
    }

    #[test]
    fn test_recurrence_type_from_str_biweekly() {
        assert_eq!(RecurrenceType::from_str("biweekly"), Ok(RecurrenceType::Biweekly));
    }

    #[test]
    fn test_recurrence_type_from_str_monthly() {
        assert_eq!(RecurrenceType::from_str("monthly"), Ok(RecurrenceType::Monthly));
    }

    #[test]
    fn test_recurrence_type_from_str_custom_days() {
        assert_eq!(RecurrenceType::from_str("custom_days"), Ok(RecurrenceType::CustomDays));
    }

    #[test]
    fn test_recurrence_type_from_str_invalid() {
        assert_eq!(RecurrenceType::from_str("invalid"), Err(()));
    }

    #[test]
    fn test_auto_dj_mode_from_str_random() {
        assert_eq!(AutoDjMode::from_str("random"), Ok(AutoDjMode::Random));
    }

    #[test]
    fn test_auto_dj_mode_from_str_sequential() {
        assert_eq!(AutoDjMode::from_str("sequential"), Ok(AutoDjMode::Sequential));
    }

    #[test]
    fn test_auto_dj_mode_from_str_reverse() {
        assert_eq!(AutoDjMode::from_str("reverse"), Ok(AutoDjMode::Reverse));
    }

    #[test]
    fn test_auto_dj_mode_from_str_invalid() {
        assert_eq!(AutoDjMode::from_str("invalid"), Err(()));
    }
}
