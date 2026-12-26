//! Stands in for the proprietary program in tests.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use sha2::{Digest, Sha256};

/// The key the stand-in accepts.
pub const LICENSE_KEY: &str = "<0123456789abcdef>";

/// Behaves like version 11.08 as far as this module depends on it: options,
/// banner on standard error, WAV header passed through, answers aligned with
/// the input. Like the original it ignores what follows `--help`. The preset
/// controls it:
///
/// `gain` multiplies every sample; `delay` is the number of frames held back;
/// `fail` makes it exit (1), hang (2) or flood its output (3) after `after`
/// frames; 0 frames: before it reads anything.
///
/// It appends its process id to `pids` in its home, and there writes the
/// licence key it was given to `key`.
const SOURCE: &str = r#"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static long setting(const char *path, const char *name, long fallback) {
    char line[256];
    FILE *file = path ? fopen(path, "r") : NULL;
    size_t length = strlen(name);
    if (!file) return fallback;
    while (fgets(line, sizeof line, file))
        if (!strncmp(line, name, length) && line[length] == '=') fallback = atol(line + length + 1);
    fclose(file);
    return fallback;
}

static void read_all(void *to, size_t length) {
    size_t done = 0;
    while (done < length) {
        ssize_t count = read(0, (char *)to + done, length - done);
        if (count <= 0) exit(0);
        done += count;
    }
}

static void write_all(const void *from, size_t length) {
    size_t done = 0;
    while (done < length) {
        ssize_t count = write(1, (const char *)from + done, length - done);
        if (count <= 0) exit(1);
        done += count;
    }
}

int main(int argc, char **argv) {
    const char *preset = NULL, *key = NULL;
    int help = 0, files = 0;
    for (int i = 1; i < argc && !help; i++) {
        if (!strcmp(argv[i], "--quiet")) continue;
        else if (!strcmp(argv[i], "-")) files++;
        else if (!strcmp(argv[i], "--help")) help = 1;
        else if (i + 1 == argc) return 2;
        else if (!strcmp(argv[i], "--sts")) preset = argv[++i];
        else if (!strcmp(argv[i], "--key")) key = argv[++i];
        else if (!strcmp(argv[i], "--samplerate") || !strcmp(argv[i], "--lowlatency")) i++;
        else { fprintf(stderr, "\nError: Unknown option %s specified\n", argv[i]); return 1; }
    }
    if (files != 2) return 2;
    if (getenv("DATABASE_URL")) { fprintf(stderr, "Error: the environment leaks\n"); return 1; }
    chdir(getenv("HOME"));
    fprintf(stderr, "Creating processing objects...\n     " BANNER " CONSOLE APPLICATION - (C)\n");
    if (key) {
        FILE *seen = fopen("key", "w");
        fputs(key, seen);
        fclose(seen);
        if (strcmp(key, "<0123456789abcdef>")) {
            fprintf(stderr, "Error: --key: Key %s is invalid.\nUsage:\n", key);
            return 1;
        }
    }
    if (help) { fprintf(stderr, "Usage:\n"); return EXIT; }

    FILE *pids = fopen("pids", "a");
    fprintf(pids, "%d\n", (int)getpid());
    fclose(pids);

    long gain = setting(preset, "gain", 1), delay = setting(preset, "delay", 0);
    long after = setting(preset, "after", -1), fail = setting(preset, "fail", 0);
    enum { PIECE = 64, HISTORY = 1 << 18 };
    static short held[HISTORY][2];
    char header[44];
    if (fail == 2 && !after) for (;;) pause();
    read_all(header, sizeof header);
    write_all(header, sizeof header);
    long written = 0;
    for (long frames = 0;;) {
        short piece[PIECE][2];
        read_all(piece, sizeof piece);
        for (int i = 0; i < PIECE; i++)
            for (int channel = 0; channel < 2; channel++) held[(frames + i) % HISTORY][channel] = piece[i][channel] * gain;
        frames += PIECE;
        if (after >= 0 && frames >= after) {
            if (fail == 1) { fprintf(stderr, "Error: out of ideas, key %s\n", key ? key : "none"); return 3; }
            if (fail == 2) for (;;) pause();
            if (fail == 3) for (;;) write_all(piece, sizeof piece);
        }
        for (; written + PIECE <= frames - delay; written += PIECE) write_all(held[written % HISTORY], sizeof piece);
    }
}
"#;

/// Compiled once per version of the source and kept.
static PROGRAMS: LazyLock<PathBuf> = LazyLock::new(|| {
    let hash = hex::encode(Sha256::digest(SOURCE));
    let dir = std::env::temp_dir().join(format!("surcast-stand-in-{}", &hash[..16]));
    std::fs::create_dir_all(&dir).expect("a directory for the stand-in");
    for (name, banner, exit) in [
        ("good", "THIMEO STEREO TOOL 99.01", "0"),
        ("other", "SOMETHING ELSE 1.0", "0"),
        ("broken", "THIMEO STEREO TOOL 99.02", "7"),
    ] {
        if dir.join(name).exists() {
            continue;
        }
        // Other tests may do the same at this moment.
        let own = dir.join(format!("{name}-{}", std::process::id()));
        let source = own.with_extension("c");
        std::fs::write(&source, SOURCE).expect("the source is written");
        let status = Command::new("cc")
            .args(["-O1", "-w", "-o"])
            .args([&own, &source])
            .arg(format!("-DBANNER=\"{banner}\""))
            .arg(format!("-DEXIT={exit}"))
            .status()
            .expect("the C compiler that links Rust programs");
        assert!(status.success(), "the stand-in does not compile");
        std::fs::remove_file(source).expect("the source is there");
        std::fs::rename(own, dir.join(name)).expect("the program is there");
    }
    dir
});

/// `good`, `other` (a program that is not Stereo Tool) or `broken` (fails to
/// answer the version check).
pub fn stand_in(name: &str) -> PathBuf {
    PROGRAMS.join(name)
}

/// The processes that were started with this home, the oldest first.
pub fn started(home: &Path) -> Vec<u32> {
    std::fs::read_to_string(home.join("pids"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.parse().ok())
        .collect()
}

pub fn is_alive(pid: u32) -> bool {
    // A process that nobody waited for yet is dead, too.
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| !stat.contains(") Z "))
}
