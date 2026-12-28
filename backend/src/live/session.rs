//! The connection of one DJ: from the first byte of audio until they are gone.
//! Their show is recorded from the program, see `shows`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use tokio::io::AsyncReadExt;
use tokio::time::Instant;
use uuid::Uuid;

use super::decoder::{Decoded, DecodedStream, DecoderInput};
use super::harbor::{admit, send, Connection, Harbor, OnAir};
use super::models::slot_end;
use super::protocol::{Body, Head};
use super::repository::{self, Dj};
use crate::broadcast::{PcmBlock, CHANNELS, SAMPLE_RATE};
use crate::events::EventData;

const READ_SIZE: usize = 4096;
/// A connection that yields no audio for this long is dead.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(10);
/// How far a DJ may be ahead of real time before the connection is slowed
/// down. Without a limit, software that sends a file as fast as it can would
/// have most of it thrown away.
const MAX_AHEAD: Duration = Duration::from_secs(4);
/// How often the account and the schedule are looked at again.
const ADMISSION_INTERVAL: Duration = Duration::from_secs(30);

pub(super) struct Session {
    pub harbor: std::sync::Arc<Harbor>,
    pub broadcast_id: Uuid,
    pub started_at: DateTime<Utc>,
    pub dj: Dj,
    pub on_air: Box<dyn OnAir>,
    pub decoder: (DecoderInput, DecodedStream),
}

impl Session {
    /// `rest` is audio that arrived together with the request.
    pub async fn run(self, stream: Connection, head: &Head, rest: Vec<u8>) {
        let Self {
            harbor,
            broadcast_id,
            started_at,
            dj,
            on_air,
            decoder: (input, decoded),
        } = self;
        tracing::info!(station_id = %dj.station_id, dj = dj.name, %broadcast_id, "DJ connected");
        // The DJ is heard, and announced as such, only after the first audio.
        harbor.events.publish(
            Some(dj.station_id),
            EventData::LiveStarted {
                broadcast_id,
                streamer_id: dj.id,
                streamer_name: dj.name.clone(),
                started_at,
            },
        );
        let received = AtomicBool::new(false);
        let reason = {
            let feed = receive(stream, head, rest, &input, &received);
            let play = play(&harbor, &dj, broadcast_id, &*on_air, decoded, &received);
            tokio::pin!(feed, play);
            let mut feeding = true;
            let mut transport = "the DJ disconnected";
            loop {
                tokio::select! {
                    ended = &mut feed, if feeding => {
                        feeding = false;
                        transport = ended;
                    }
                    failure = &mut play => break failure.unwrap_or_else(|| transport.to_owned()),
                    () = on_air.closed() => break "disconnected by the station".to_owned(),
                    refusal = watch_admission(&harbor, &dj) => break refusal.to_owned(),
                    () = harbor.stopped() => break "the server is stopping".to_owned(),
                }
            }
        };
        let ended_at = Utc::now().max(started_at);
        // Precedes the song that follows the show.
        harbor.events.publish(
            Some(dj.station_id),
            EventData::LiveEnded {
                broadcast_id,
                streamer_id: dj.id,
                streamer_name: dj.name.clone(),
                started_at,
                ended_at,
            },
        );
        // AutoDJ returns now.
        drop(on_air);
        harbor.leave(dj.station_id, broadcast_id);
        tracing::info!(station_id = %dj.station_id, dj = dj.name, %broadcast_id, reason, "DJ left");
        // Errors are logged where they are made; the next start closes the row.
        let _ = repository::end_broadcast(&harbor.db, broadcast_id, ended_at).await;
    }
}

/// Passes the audio on to the decoder until the sender stops. Returns why it
/// did.
async fn receive(mut stream: Connection, head: &Head, rest: Vec<u8>, input: &DecoderInput, received: &AtomicBool) -> &'static str {
    let mut body = head.body();
    let mut data = rest;
    let reason = loop {
        if !data.is_empty() {
            received.store(true, Ordering::Relaxed);
        }
        match body.unwrap(data) {
            Ok(audio) if audio.is_empty() => {}
            Ok(audio) => {
                if input.push(audio).await.is_err() {
                    break "the decoder stopped";
                }
            }
            Err(_) => break "the chunked encoding is broken",
        }
        if body.is_complete() {
            if head.expects_continue() || matches!(body, Body::Sized(_)) {
                let _ = send(&mut stream, &head.response(200, "OK", "", "")).await;
            }
            break "the DJ finished";
        }
        data = Vec::with_capacity(READ_SIZE);
        match stream.read_buf(&mut data).await {
            Ok(0) => break "the DJ disconnected",
            Ok(_) => {}
            Err(_) => break "the connection was lost",
        }
    };
    input.finish();
    reason
}

/// Plays what the decoder delivers. Returns `None` at the regular end, or what
/// went wrong.
async fn play(
    harbor: &Harbor,
    dj: &Dj,
    broadcast_id: Uuid,
    on_air: &dyn OnAir,
    mut decoded: DecodedStream,
    received: &AtomicBool,
) -> Option<String> {
    let mut samples = Vec::new();
    let mut frames = 0;
    let mut began = None;
    let mut deadline = Instant::now() + SILENCE_TIMEOUT;
    loop {
        let next = match tokio::time::timeout_at(deadline, decoded.next()).await {
            Ok(next) => next?,
            Err(_) if received.load(Ordering::Relaxed) => return Some("no audio could be decoded for 10 seconds".into()),
            Err(_) => return Some("no data for 10 seconds".into()),
        };
        match next {
            Ok(Decoded::Audio(block)) => {
                copy_samples(&block, &mut samples);
                on_air.push(&samples);

                let began = *began.get_or_insert_with(Instant::now);
                frames += (samples.len() / CHANNELS) as u64;
                let played = Duration::from_micros(frames * 1_000_000 / u64::from(SAMPLE_RATE));
                tokio::time::sleep_until(began + played.saturating_sub(MAX_AHEAD)).await;
                received.store(false, Ordering::Relaxed);
                deadline = Instant::now() + SILENCE_TIMEOUT;
            }
            Ok(Decoded::Title(title)) => harbor.stations.set_title(dj.station_id, broadcast_id, title),
            Err(error) => {
                tracing::warn!(station_id = %dj.station_id, dj = dj.name, error, "cannot decode what the DJ sends");
                return Some(format!("undecodable audio: {error}"));
            }
        }
    }
}

fn copy_samples(block: &PcmBlock, samples: &mut Vec<i16>) {
    samples.clear();
    if let Ok(map) = block.map_readable() {
        samples.extend(map.chunks_exact(2).map(|sample| i16::from_le_bytes([sample[0], sample[1]])));
    }
}

/// Resolves when the DJ may not be on air any more: the slot is over, or the
/// account was changed.
async fn watch_admission(harbor: &Harbor, dj: &Dj) -> &'static str {
    let mut known = dj.clone();
    loop {
        let now = Local::now().naive_local();
        let slot = slot_end(&known.schedule, now).and_then(|end| (end - now).to_std().ok());
        let pause = slot.filter(|_| known.enforce_schedule).unwrap_or(ADMISSION_INTERVAL);
        tokio::time::sleep(pause.min(ADMISSION_INTERVAL)).await;
        match repository::find_dj(&harbor.db, dj.id).await {
            Ok(Some(saved)) if saved.password_hash != dj.password_hash => return "the DJ account got a new password",
            Ok(Some(saved)) => known = saved,
            Ok(None) => return "the DJ account was deleted",
            // Judged by what was known last.
            Err(_) => {}
        }
        if let Err(refusal) = admit(&known) {
            return refusal.reason();
        }
    }
}
