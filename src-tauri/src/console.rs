//! The console profiles and the fixed values that a receipt is checked against. `meridian-audit` for Linux
//! (`audit/`) is built from this file too, so it must not need anything else of the app.

pub const TRACK: &str = "virage-reference";
/// SHA-256 of the composite reference track; a different digest means the
/// numbers are not comparable with reference flights.
pub const REFERENCE_TRACK_SHA256: &str =
    "2bac4a4037b3751c0e63d00b4e2539532c882459bea67dd40f024c6a37cb428c";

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
