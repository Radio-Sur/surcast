//! Shows: the broadcast of a DJ, or a run of a playlist that is recorded or has
//! a track list. One worker per station follows what is on air and keeps them,
//! as rows of `live_broadcasts`.

mod journal;
mod repository;
mod splice;
pub(crate) mod tracklist;
mod worker;

pub(crate) use worker::{News, Notice, ShowRecorder};
