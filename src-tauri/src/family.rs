//! Build-family detection and environment isolation helpers.
//!
//! Families group builds that share an environment variable prefix. Unknown
//! builds resolve to `"unknown"` and must remain runnable: detection never
//! returns an error.

/// Metadata for one build family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Family {
    /// Canonical family name returned by [`resolve_family`].
    pub name: &'static str,
    /// Environment variable prefix owned by the family.
    pub env_prefix: &'static str,
    /// Lowercase markers used to detect the family. Always includes `name`.
    pub aliases: &'static [&'static str],
}

/// All known build families.
pub const FAMILIES: &[Family] = &[
    Family {
        name: "victory",
        env_prefix: "VICTORY_",
        aliases: &[
            "victory", "vertex", "qfv", "revive", "hyphen", "miranda", "foxhound", "leila",
            "echidna", "vividia", "vicious", "minixs",
        ],
    },
    Family {
        name: "larp",
        env_prefix: "LARP_",
        aliases: &[
            "larp",
            "mothercore",
            "soncore",
            "leonida",
            "kelvaroq",
            "ocean-drive",
            "clancy",
            "dagorhir",
            "funk",
            "kaixabank",
            "gimzzy",
            "rafx",
        ],
    },
    Family {
        name: "larp_neo",
        env_prefix: "LARP_NEO_",
        aliases: &["larp_neo", "larpcity-neo", "larpcity"],
    },
    Family {
        name: "vodka",
        env_prefix: "VODKA_",
        aliases: &["vodka"],
    },
    Family {
        name: "tequila",
        env_prefix: "TEQUILA_",
        aliases: &["tequila"],
    },
    Family {
        name: "jaxe",
        env_prefix: "JAXE_",
        aliases: &["jaxe"],
    },
    Family {
        name: "vesper",
        env_prefix: "VESPER_",
        aliases: &["vesper"],
    },
    Family {
        name: "xel",
        env_prefix: "XEL_",
        aliases: &["xel"],
    },
    Family {
        name: "xcl",
        env_prefix: "XCL_",
        aliases: &["xcl"],
    },
    Family {
        name: "cnf",
        env_prefix: "CNF_",
        aliases: &["cnf"],
    },
    Family {
        name: "vibox",
        env_prefix: "VIBOX_",
        aliases: &["vibox"],
    },
    Family {
        name: "legend",
        env_prefix: "LEGEND_",
        aliases: &["legend"],
    },
    Family {
        name: "shadder",
        env_prefix: "SHADDER_",
        aliases: &["shadder"],
    },
    Family {
        name: "mandy",
        env_prefix: "MANDY_",
        aliases: &["mandy"],
    },
    Family {
        name: "sixmoon",
        env_prefix: "SIXMOON_",
        aliases: &["sixmoon"],
    },
    Family {
        name: "darner",
        env_prefix: "DARNER_",
        aliases: &["darner"],
    },
];

/// Returns the lowercase file stem of `path`, without directory or extension.
pub fn exe_stem(path: &str) -> String {
    let file_name = path
        .rsplit(|c| c == '/' || c == '\\')
        .next()
        .unwrap_or(path);
    let stem = match file_name.rfind('.') {
        Some(idx) if idx > 0 => &file_name[..idx],
        _ => file_name,
    };
    stem.to_lowercase()
}

/// Resolves the build family from lowercase candidates (exe stems, slug,
/// repo, package). The longest alias contained in any candidate wins, and an
/// unmatched set of candidates resolves to `"unknown"`.
pub fn resolve_family(candidates: &[&str]) -> &'static str {
    let lowered: Vec<String> = candidates.iter().map(|c| c.to_lowercase()).collect();
    let mut best: Option<(usize, &'static str)> = None;
    for family in FAMILIES {
        for alias in family.aliases {
            let alias_len = alias.len();
            if alias_len == 0 {
                continue;
            }
            let matched = lowered.iter().any(|c| c.contains(*alias));
            if matched && best.map_or(true, |(best_len, _)| alias_len > best_len) {
                best = Some((alias_len, family.name));
            }
        }
    }
    match best {
        Some((_, name)) => name,
        None => "unknown",
    }
}

/// Returns the environment variable prefix for a family name, if known.
pub fn env_prefix_for(family: &str) -> Option<&'static str> {
    FAMILIES
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case(family))
        .map(|f| f.env_prefix)
}

/// Returns the environment variable prefixes of all known families.
pub fn family_env_prefixes() -> Vec<&'static str> {
    FAMILIES.iter().map(|f| f.env_prefix).collect()
}

/// Returns the names of family-prefixed variables found in `vars`, matching
/// prefixes case-insensitively. Non-family variables are left untouched.
pub fn family_env_names_to_clear(vars: impl IntoIterator<Item = (String, String)>) -> Vec<String> {
    let prefixes = family_env_prefixes();
    let mut names = Vec::new();
    for (key, _value) in vars {
        let upper = key.to_ascii_uppercase();
        if prefixes.iter().any(|p| upper.starts_with(p)) {
            names.push(key);
        }
    }
    names
}

/// Removes family-prefixed variables inherited from the current process.
///
/// Call this before setting the run's own variables so stale values from a
/// previous build's family cannot leak into the child process.
#[allow(dead_code)]
pub fn clear_family_env_std(cmd: &mut std::process::Command) {
    for name in family_env_names_to_clear(std::env::vars()) {
        cmd.env_remove(name);
    }
}

/// Removes family-prefixed variables inherited from the current process.
///
/// Call this before setting the run's own variables so stale values from a
/// previous build's family cannot leak into the child process.
pub fn clear_family_env_tokio(cmd: &mut tokio::process::Command) {
    for name in family_env_names_to_clear(std::env::vars()) {
        cmd.env_remove(name);
    }
}

/// Returns true when `path` names a GUI launcher, installer, updater or
/// uninstaller rather than the game engine executable.
pub fn is_gui_launcher(path: &str) -> bool {
    let stem = exe_stem(path);
    const MARKERS: &[&str] = &[
        "launcher",
        "-gui",
        "_gui",
        "setup",
        "installer",
        "updater",
        "unins",
    ];
    MARKERS.iter().any(|m| stem.contains(m))
}

/// Picks the first candidate that is not a GUI launcher.
///
/// Returns an error when the list is empty or every candidate is a launcher.
pub fn pick_engine_exe(candidates: &[std::path::PathBuf]) -> Result<std::path::PathBuf, String> {
    if candidates.is_empty() {
        return Err("no executable found".to_string());
    }
    for candidate in candidates {
        let as_str = candidate.to_string_lossy();
        if !is_gui_launcher(&as_str) {
            return Ok(candidate.clone());
        }
    }
    let first_name = candidates[0]
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| candidates[0].to_string_lossy().into_owned());
    Err(format!(
        "{} is a GUI launcher. Select the game engine executable instead.",
        first_name
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn resolves_larp_from_soncore_and_mothercore() {
        assert_eq!(resolve_family(&["soncore"]), "larp");
        assert_eq!(resolve_family(&[&exe_stem("mothercore.exe")]), "larp");
    }

    #[test]
    fn longest_alias_wins_for_larp_neo() {
        assert_eq!(resolve_family(&["larpcity-neo"]), "larp_neo");
    }

    #[test]
    fn resolves_tequila_with_suffix() {
        assert_eq!(resolve_family(&["tequila-0242fc"]), "tequila");
    }

    #[test]
    fn resolves_victory_alias() {
        assert_eq!(resolve_family(&["vertex"]), "victory");
    }

    #[test]
    fn resolves_funk_larp_as_larp() {
        assert_eq!(resolve_family(&["funk-larp"]), "larp");
    }

    #[test]
    fn unknown_build_is_unknown_not_error() {
        assert_eq!(resolve_family(&["random"]), "unknown");
        assert_eq!(resolve_family(&[]), "unknown");
    }

    #[test]
    fn every_family_name_and_prefix_is_registered() {
        for family in FAMILIES {
            assert!(family.aliases.contains(&family.name));
            assert_eq!(resolve_family(&[family.name]), family.name);
            assert_eq!(env_prefix_for(family.name), Some(family.env_prefix));
        }
        assert_eq!(env_prefix_for("unknown"), None);
        assert_eq!(family_env_prefixes().len(), FAMILIES.len());
    }

    #[test]
    fn prefix_clearing_keeps_non_family_vars() {
        let vars = vec![
            ("VICTORY_MODE".to_string(), "1".to_string()),
            ("larp_bench_dir".to_string(), "x".to_string()),
            ("LARP_NEO_FLAG".to_string(), "y".to_string()),
            ("PATH".to_string(), "C:/bin".to_string()),
            ("TEQUILA".to_string(), "no underscore".to_string()),
            ("HOME".to_string(), "h".to_string()),
        ];
        let cleared = family_env_names_to_clear(vars);
        assert_eq!(
            cleared,
            vec![
                "VICTORY_MODE".to_string(),
                "larp_bench_dir".to_string(),
                "LARP_NEO_FLAG".to_string(),
            ]
        );
        assert!(!cleared.iter().any(|n| n == "PATH" || n == "HOME"));
    }

    #[test]
    fn exe_stem_is_lowercase_without_extension() {
        assert_eq!(exe_stem("C:/Games/SonCore.EXE"), "soncore");
        assert_eq!(exe_stem("mothercore.exe"), "mothercore");
    }

    #[test]
    fn launcher_detection() {
        assert!(is_gui_launcher("soncore-launcher.exe"));
        assert!(!is_gui_launcher("mothercore.exe"));
        assert!(is_gui_launcher("game_gui.exe"));
        assert!(is_gui_launcher("setup.exe"));
        assert!(is_gui_launcher("unins000.exe"));
    }

    #[test]
    fn pick_engine_exe_skips_launchers() {
        let candidates = vec![
            PathBuf::from("C:/game/SonCore-launcher.exe"),
            PathBuf::from("C:/game/SonCore.exe"),
        ];
        assert_eq!(
            pick_engine_exe(&candidates),
            Ok(PathBuf::from("C:/game/SonCore.exe"))
        );
    }

    #[test]
    fn pick_engine_exe_reports_launcher_and_empty() {
        let only_launchers = vec![
            PathBuf::from("C:/game/SonCore-launcher.exe"),
            PathBuf::from("C:/game/setup.exe"),
        ];
        assert_eq!(
            pick_engine_exe(&only_launchers),
            Err("SonCore-launcher.exe is a GUI launcher. Select the game engine executable instead.".to_string())
        );
        assert_eq!(pick_engine_exe(&[]), Err("no executable found".to_string()));
    }
}
