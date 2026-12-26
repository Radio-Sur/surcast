//! Names of players, from what they send as their user agent.

/// Checked in order: many players name the one they are built on, and every
/// browser names its competitors.
const PLAYERS: [(&str, &str); 33] = [
    ("vlc", "VLC"),
    ("itunes", "iTunes"),
    ("winamp", "Winamp"),
    ("foobar2000", "foobar2000"),
    ("aimp", "AIMP"),
    ("nsplayer", "Windows Media Player"),
    ("windows-media-player", "Windows Media Player"),
    ("tunein", "TuneIn"),
    ("sonos", "Sonos"),
    ("kodi", "Kodi"),
    ("audacious", "Audacious"),
    ("clementine", "Clementine"),
    ("strawberry", "Strawberry"),
    ("rhythmbox", "Rhythmbox"),
    ("mplayer", "MPlayer"),
    ("mpv", "mpv"),
    ("exoplayer", "ExoPlayer"),
    ("applecoremedia", "Apple CoreMedia"),
    ("gstreamer", "GStreamer"),
    ("lavf", "FFmpeg"),
    ("ffmpeg", "FFmpeg"),
    ("crkey", "Chromecast"),
    ("edg/", "Edge"),
    ("edga/", "Edge"),
    ("edgios/", "Edge"),
    ("opr/", "Opera"),
    ("vivaldi", "Vivaldi"),
    ("samsungbrowser", "Samsung Internet"),
    ("firefox", "Firefox"),
    ("fxios", "Firefox"),
    ("crios", "Chrome"),
    ("chrome", "Chrome"),
    ("safari", "Safari"),
];

/// Unknown players are named by their product token: `Foo/1.2 (x)` is `Foo`.
pub(super) fn player_name(user_agent: &str) -> &str {
    let lower = user_agent.to_ascii_lowercase();
    if let Some((_, name)) = PLAYERS.iter().find(|(needle, _)| lower.contains(needle)) {
        return name;
    }
    let token = user_agent
        .trim_start()
        .split(|c: char| c == '/' || c.is_whitespace())
        .next()
        .unwrap_or_default();
    // What Icecast 2.4 reports for a player that does not name itself.
    if token.is_empty() {
        "Unknown"
    } else {
        token
    }
}

#[cfg(test)]
mod tests {
    use super::player_name;

    #[test]
    fn names_players_by_their_user_agent() {
        for (user_agent, name) in [
            ("VLC/3.0.20 LibVLC/3.0.20", "VLC"),
            ("iTunes/12.12 (Windows; Microsoft Windows 10) AppleWebKit/7613", "iTunes"),
            ("Lavf/60.16.100", "FFmpeg"),
            (
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36",
                "Chrome",
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36 Edg/126.0",
                "Edge",
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_5) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15",
                "Safari",
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5) AppleWebKit/605.1.15 (KHTML, like Gecko) FxiOS/127.0 Mobile Safari/605.1.15",
                "Firefox",
            ),
            ("Mozilla/5.0 (X11; Linux x86_64; rv:127.0) Gecko/20100101 Firefox/127.0", "Firefox"),
            ("curl/8.7.1", "curl"),
            ("MyRadio 2.0 (Android)", "MyRadio"),
            ("Unknown", "Unknown"),
            ("  ", "Unknown"),
            ("", "Unknown"),
        ] {
            assert_eq!(player_name(user_agent), name, "{user_agent}");
        }
    }
}
