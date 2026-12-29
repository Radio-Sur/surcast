//! Hands the overlays of the queue to the engine shortly before they are due,
//! and takes them back when what they lie over is not going to be heard.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::pipeline::LoudnessConfig;
use super::{OverlayPlace, SongInfo};
use crate::blocks::models::Placement;
use crate::blocks::plan::BEGINNING_GRACE;
use crate::broadcast::clip::{frames, ClipSource};
use crate::broadcast::engine::ProgramEngine;
use crate::broadcast::overlay::Cue;

/// The part of [`ProgramEngine`] needed here.
pub(crate) trait OverlayDeck: Send + Sync {
    fn add(&self, id: Uuid, source: ClipSource, cue: Cue, duck: f32, keep: bool);
    fn remove(&self, id: Uuid);
}

impl OverlayDeck for ProgramEngine {
    fn add(&self, id: Uuid, source: ClipSource, cue: Cue, duck: f32, keep: bool) {
        self.add_overlay(id, source, cue, duck, keep);
    }
    fn remove(&self, id: Uuid) {
        self.remove_overlay(id);
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Start {
    At(DateTime<Utc>),
    On(Cue),
}

/// An overlay as the engine should have it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Wanted {
    source: ClipSource,
    start: Start,
    duck: f32,
    /// See [`SongInfo::keep_in_recordings`].
    keep: bool,
}

impl Wanted {
    /// `below` is what an anchored overlay lies over.
    pub(crate) fn new(item: &SongInfo, place: &OverlayPlace, below: Option<Uuid>, loudness: &LoudnessConfig) -> Self {
        let start = match (below, place.airs_at) {
            (None, airs_at) => Start::At(airs_at.unwrap_or_default()),
            (Some(item), _) => {
                let offset = frames(Duration::from_millis(place.play.overlay_offset_ms.unsigned_abs().into())) as u32;
                Start::On(match place.placement {
                    Placement::Before => Cue::Beginning {
                        item,
                        offset,
                        grace: place.by_rule.then(|| frames(BEGINNING_GRACE.to_std().unwrap_or_default()) as u32),
                    },
                    Placement::After => Cue::End { item, offset },
                })
            }
        };
        Self::starting(item, place, start, loudness)
    }

    /// A bridge that starts `start_ms` after the end of the item `previous`,
    /// or before it when negative.
    pub(crate) fn bridge(item: &SongInfo, place: &OverlayPlace, previous: Uuid, start_ms: i64, loudness: &LoudnessConfig) -> Self {
        let start = frames(Duration::from_millis(start_ms.unsigned_abs())) as i64 * start_ms.signum();
        Self::starting(item, place, Start::On(Cue::Bridge { item: previous, start }), loudness)
    }

    fn starting(item: &SongInfo, place: &OverlayPlace, start: Start, loudness: &LoudnessConfig) -> Self {
        Self {
            source: ClipSource {
                path: PathBuf::from(&item.file_path),
                start: Duration::from_secs_f64(item.cue_in.max(0.0)),
                length: Duration::from_secs_f64((item.cue_out - item.cue_in).max(0.0)),
                gain: loudness.gain(item.loudness, item.true_peak_db).factor,
            },
            start,
            duck: place.play.duck_gain(),
            keep: item.keep_in_recordings,
        }
    }
}

/// What the engine has at the moment.
pub(super) struct Overlays {
    deck: Arc<dyn OverlayDeck>,
    waiting: HashMap<Uuid, Wanted>,
}

impl Overlays {
    pub fn new(deck: Arc<dyn OverlayDeck>) -> Self {
        Self {
            deck,
            waiting: HashMap::new(),
        }
    }

    pub fn update(&mut self, wanted: Vec<(Uuid, Wanted)>) {
        let deck = &self.deck;
        self.waiting.retain(|id, waiting| {
            let keep = wanted.iter().any(|(other, wanted)| other == id && wanted == waiting);
            if !keep {
                deck.remove(*id);
            }
            keep
        });
        for (id, wanted) in wanted {
            if self.waiting.contains_key(&id) {
                continue;
            }
            let cue = match wanted.start {
                Start::At(at) => Cue::After(frames((at - Utc::now()).to_std().unwrap_or_default())),
                Start::On(cue) => cue,
            };
            deck.add(id, wanted.source.clone(), cue, wanted.duck, wanted.keep);
            self.waiting.insert(id, wanted);
        }
    }

    /// The engine plays it, very soon or after another one, or gave it up. It
    /// is out of reach.
    pub fn taken(&mut self, id: Uuid) {
        self.waiting.remove(&id);
    }
}
