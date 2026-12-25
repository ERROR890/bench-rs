//! The console profiles and the fixed values that a receipt is checked against. `meridian-audit` for Linux
//! (`audit/`) is built from this file too, so it must not need anything else of the app.

pub const TRACK: &str = "virage-reference";
/// SHA-256 of the composite reference track; a different digest means the
/// numbers are not comparable with reference flights.
pub const REFERENCE_TRACK_SHA256: &str =
    "2bac4a4037b3751c0e63d00b4e2539532c882459bea67dd40f024c6a37cb428c";

/// A VIrage track that Meridian knows. Flights are compared per track, by `sha256`: it is VIrage's own digest of the
/// track file and of every zone file it includes, so it is not the digest of the file alone.
#[derive(Debug, PartialEq, Eq)]
pub struct Track {
    /// VIrage's name for it, and its file in `tracks` without `.toml`.
    pub name: &'static str,
    pub sha256: &'static str,
    pub zones: usize,
    pub label: &'static str,
}

/// The default goes first.
pub static TRACKS: [Track; 2] = [
    Track { name: TRACK, sha256: REFERENCE_TRACK_SHA256, zones: 6, label: "Reference v1" },
    Track {
        name: "virage-reference-v2",
        sha256: "2d8d943d06bdfc0ef27e7195dda781d7503f6a240e3b6ce55ac0dab10abba02e",
        zones: 7,
        label: "Reference v2",
    },
];

impl Track {
    pub fn default_track() -> &'static Track {
        &TRACKS[0]
    }

    pub fn named(name: &str) -> Option<&'static Track> {
        TRACKS.iter().find(|track| track.name == name.trim())
    }

    pub fn with_sha256(sha256: &str) -> Option<&'static Track> {
        TRACKS.iter().find(|track| track.sha256.eq_ignore_ascii_case(sha256.trim()))
    }

    /// The track of a saved setting. An empty or unknown value means the default.
    pub fn stored(name: &str) -> &'static Track {
        Track::named(name).unwrap_or_else(Track::default_track)
    }

    /// The track that someone asked for by name.
    pub fn parse(text: &str) -> Result<&'static Track, String> {
        Track::named(text).ok_or_else(|| {
            let known: Vec<&str> = TRACKS.iter().map(|track| track.name).collect();
            format!("Unknown track '{text}'. Use {}.", known.join(" or "))
        })
    }
}

/// SHA-256 of the Intel PresentMon 2.6.1 that the kit bundles and checks for.
pub(crate) const PRESENTMON_SHA256: &str = "809c339627136cb618b1c702a330045614d90bed42a9a4c74f0d817d8142845a";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Console {
    S,
    X,
}

impl Console {
    /// What a run from the queue flies with. The Freecam page starts with the same one.
    pub const DEFAULT: Console = Console::S;

    pub fn parse(text: &str) -> Result<Console, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "series-s" | "series_s" | "series s" | "s" => Ok(Console::S),
            "series-x" | "series_x" | "series x" | "x" => Ok(Console::X),
            _ => Err(format!("Unknown console profile '{text}'. Use series-s or series-x.")),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Console::S => "Series S",
            Console::X => "Series X",
        }
    }

    pub fn resolution(&self) -> &'static str {
        match self {
            Console::S => "1920x1080",
            Console::X => "3840x2160",
        }
    }

    pub fn id(&self) -> &'static str {
        match self {
            Console::S => "series-s",
            Console::X => "series-x",
        }
    }

    #[allow(dead_code)]
    pub(crate) fn device(&self) -> &'static str {
        match self {
            Console::S => "series_s",
            Console::X => "series_x",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_track_goes_first_and_no_two_are_alike() {
        let [v1, v2] = &TRACKS;
        assert_eq!((v1.name, v1.sha256, v1.zones), (TRACK, REFERENCE_TRACK_SHA256, 6));
        assert_eq!((v2.name, v2.zones), ("virage-reference-v2", 7));
        assert_eq!(Track::default_track(), v1);
        assert!(v1.name != v2.name && v1.sha256 != v2.sha256 && v1.label != v2.label);
        for track in &TRACKS {
            assert!(track.sha256.len() == 64 && track.sha256.chars().all(|c| c.is_ascii_hexdigit()), "{}", track.name);
            assert_eq!((Track::named(track.name), Track::with_sha256(&track.sha256.to_uppercase())), (Some(track), Some(track)));
        }
    }

    #[test]
    fn a_saved_value_falls_back_to_the_default_and_a_typed_one_does_not() {
        for (saved, name) in [("virage-reference-v2", TRACKS[1].name), ("virage-reference", TRACK), ("", TRACK), ("virage-reference-v3", TRACK)] {
            assert_eq!(Track::stored(saved).name, name, "{saved}");
        }
        assert_eq!(Track::parse(" virage-reference-v2 "), Ok(&TRACKS[1]));
        for wrong in ["", "v3", "virage-reference-v3", "../virage-reference"] {
            let error = Track::parse(wrong).unwrap_err();
            assert!(error.contains("virage-reference or virage-reference-v2"), "{error}");
        }
    }
}
