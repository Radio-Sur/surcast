//! Reads embedded cover art straight from the audio file's tags.
//!
//! Nothing is persisted: covers live in the music file, so serving one is a
//! cheap tag read (no audio decode). Only properties parsing is skipped, so
//! files without audio frames still work.

use std::path::Path;
use std::time::Duration;

use lofty::config::ParseOptions;
use lofty::file::TaggedFileExt;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::probe::Probe;
use tokio::sync::Semaphore;
use tokio::time::error::Elapsed;

use crate::songs::handlers::cover_extension_from_mime;

/// Cover art pulled from an audio file's tags.
pub(crate) struct EmbeddedCover {
    pub data: Vec<u8>,
    pub mime: String,
}

/// Reads the cover from `path`. Returns `None` when the file has no tag, no
/// picture, an unsupported image format, or cannot be read.
pub(crate) async fn read_embedded_cover(path: String) -> Option<EmbeddedCover> {
    tokio::task::spawn_blocking(move || read_embedded_cover_blocking(Path::new(&path)))
        .await
        .ok()
        .flatten()
}

/// Files that may be read at once for [`read_requested_cover`]. When a share
/// hangs, that many threads are lost, while passwords, encoders and the rest
/// of the server share 512.
const READERS: usize = 16;

/// Even a list with hundreds of covers is through long before.
const PATIENCE: Duration = Duration::from_secs(10);

/// The same as [`read_embedded_cover`] for requests, which anybody can send in
/// any number. An error when the disk does not answer in time.
pub(crate) async fn read_requested_cover(path: String) -> Result<Option<EmbeddedCover>, Elapsed> {
    static TURNS: Semaphore = Semaphore::const_new(READERS);
    in_turn(&TURNS, PATIENCE, move || read_embedded_cover_blocking(Path::new(&path))).await
}

/// `patience` is for the turn and the reading together.
async fn in_turn<T: Send + 'static>(
    turns: &'static Semaphore,
    patience: Duration,
    read: impl FnOnce() -> Option<T> + Send + 'static,
) -> Result<Option<T>, Elapsed> {
    tokio::time::timeout(patience, async {
        let turn = turns.acquire().await;
        let reading = tokio::task::spawn_blocking(move || {
            // Ends with the reading, not with the request.
            let _turn = turn;
            read()
        });
        reading.await.ok().flatten()
    })
    .await
}

pub(super) fn read_embedded_cover_blocking(path: &Path) -> Option<EmbeddedCover> {
    let tagged = Probe::open(path)
        .ok()?
        .options(ParseOptions::new().read_properties(false))
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let picture = shown(tag.pictures())?;
    // Not every format has a name for every type.
    let mime = image_type(picture.data())
        .or(picture.mime_type().map(MimeType::as_str))
        .unwrap_or("image/jpeg");
    cover_extension_from_mime(mime)?;
    Some(EmbeddedCover {
        data: picture.data().to_vec(),
        mime: mime.to_string(),
    })
}

/// The front cover, or else the first picture.
fn shown(pictures: &[Picture]) -> Option<&Picture> {
    let mut present = pictures.iter().filter(|picture| !picture.data().is_empty());
    let first = present.clone().next();
    present.find(|picture| picture.pic_type() == PictureType::CoverFront).or(first)
}

/// The type of an image that can be stored as a cover, by its content.
pub(crate) fn image_type(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\xFF\xD8\xFF") {
        Some("image/jpeg")
    } else if data.starts_with(b"\x89PNG\r\n\x1A\n") {
        Some("image/png")
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP".as_slice()) {
        Some("image/webp")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use id3::TagLike;
    use std::io::Write;

    const COVER_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Zl1sAAAAASUVORK5CYII=";

    fn cover_bytes() -> Vec<u8> {
        base64::engine::general_purpose::STANDARD.decode(COVER_BASE64).unwrap()
    }

    fn write_mp3_with_cover(path: &std::path::Path) {
        let mut tag = id3::Tag::new();
        tag.set_title("Title");
        tag.add_frame(id3::frame::Picture {
            mime_type: "image/png".to_string(),
            picture_type: id3::frame::PictureType::CoverFront,
            description: String::new(),
            data: cover_bytes(),
        });
        tag.write_to_path(path, id3::Version::Id3v24).unwrap();
        // A minimal, silent MPEG frame so the file is a valid MP3 container.
        std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(&mpeg_silent_frame())
            .unwrap();
    }

    /// One 128 kbps, 44.1 kHz MPEG-1 Layer III frame of silence.
    fn mpeg_silent_frame() -> Vec<u8> {
        let mut frame = vec![0xFF, 0xFB, 0x90, 0x64];
        frame.resize(417, 0);
        frame
    }

    #[test]
    fn reads_embedded_cover() {
        let file = tempfile::Builder::new().suffix(".mp3").tempfile().unwrap();
        write_mp3_with_cover(file.path());

        let cover = read_embedded_cover_blocking(file.path()).expect("cover should be found");
        assert_eq!(cover.data, cover_bytes());
        assert_eq!(cover.mime, "image/png");
    }

    #[tokio::test]
    async fn files_that_hang_take_only_a_few_threads() {
        static TURNS: Semaphore = Semaphore::const_new(2);
        const SHORT: Duration = Duration::from_millis(20);
        let mut hanging = Vec::new();
        for _ in 0..2 {
            let (resume, answer) = std::sync::mpsc::channel::<()>();
            hanging.push(resume);
            assert!(in_turn(&TURNS, SHORT, move || answer.recv().ok()).await.is_err());
        }
        // Nobody waits for the two any more, but they still have a thread.
        assert!(in_turn(&TURNS, SHORT, || Some(1)).await.is_err());
        drop(hanging);
        assert_eq!(in_turn(&TURNS, Duration::from_secs(30), || Some(2)).await.unwrap(), Some(2));
    }

    #[test]
    fn missing_cover_returns_none() {
        let file = tempfile::Builder::new().suffix(".mp3").tempfile().unwrap();
        std::fs::write(file.path(), mpeg_silent_frame()).unwrap();

        assert!(read_embedded_cover_blocking(file.path()).is_none());
    }
}
