// SPDX-License-Identifier: GPL-3.0-only
//! The command line of CONTRACT.md, and what it changes for the game.

use std::path::{Path, PathBuf};

use crate::recorder::check_name;
use crate::route::Light;

pub const USAGE: &str = "\
meridian-runner fly --route <file.json> --build <exe> --game <exe> --console <series-s|series-x>
                    --prefix <NAME_> [--prefix <NAME_>] --cache <folder> --data <folder>
                    --out <empty or missing folder> [--settings <file>] [--presentmon <exe>]
meridian-runner fly --track <file.json> and the options of fly from --build on
meridian-runner --record-route <name> --routes <folder> [--time <HH:MM>] [--weather <name>]
                    and the options of fly from --build on
See CONTRACT.md.";

/// Both take over the camera or the title.
const REMOVED: [&str; 2] = ["VICTORY_BENCH", "LARP_TRAINER"];

/// What the runner is asked to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Asked {
    Fly {
        route: PathBuf,
        /// None: the one that comes with the runner.
        presentmon: Option<PathBuf>,
    },
    Track {
        track: PathBuf,
        /// None: the one that comes with the runner.
        presentmon: Option<PathBuf>,
    },
    Record {
        name: String,
        routes: PathBuf,
        light: Light,
    },
}

/// Is this the command line of a recording, whatever else is wrong with it?
pub fn is_recording(args: &[String]) -> bool {
    args.first().is_some_and(|a| a != "fly") && args.iter().any(|a| a == "--record-route")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub asked: Asked,
    pub build: PathBuf,
    pub game: PathBuf,
    pub console: String,
    pub prefixes: Vec<String>,
    pub cache: PathBuf,
    pub data: PathBuf,
    pub settings: Option<PathBuf>,
    pub out: PathBuf,
}

/// The value of `--out`, even if the rest can't be used: the result file goes
/// there.
pub fn out_of(args: &[String]) -> Option<PathBuf> {
    let at = args.iter().position(|a| a == "--out")?;
    args.get(at + 1).filter(|v| !v.starts_with("--")).and_then(|v| absolute(v).ok())
}

/// The game runs in another folder than the runner, so every path is made
/// whole here.
fn absolute(path: &str) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|e| format!("{path:?} is no path: {e}"))
}

impl Options {
    /// `args` without the program's own name.
    pub fn parse(args: &[String]) -> Result<Options, String> {
        let record = is_recording(args);
        let (own, rest): (&[&str], _) = match args.split_first() {
            _ if record => (&["--record-route", "--routes", "--time", "--weather"], args),
            Some((fly, rest)) if fly == "fly" => (&["--route", "--track"], rest),
            _ => return Err("the commands are fly and --record-route".into()),
        };
        let mut given: Vec<(&str, &str)> = vec![];
        for pair in rest.chunks(2) {
            // PresentMon is not needed for a recording, and not an error.
            const COMMON: [&str; 9] = [
                "--build",
                "--game",
                "--console",
                "--prefix",
                "--cache",
                "--data",
                "--settings",
                "--out",
                "--presentmon",
            ];
            let name = pair[0].as_str();
            if !COMMON.contains(&name) && !own.contains(&name) {
                return Err(format!("unknown option {name}"));
            }
            let value = pair.get(1).map(String::as_str).filter(|v| !v.is_empty());
            let value = value.filter(|v| !v.starts_with("--"));
            let value = value.ok_or_else(|| format!("{name} has no value"))?;
            if name != "--prefix" && given.iter().any(|g| g.0 == name) {
                return Err(format!("{name} is given twice"));
            }
            given.push((name, value));
        }
        let get = |name: &str| given.iter().find(|g| g.0 == name).map(|g| g.1);
        let need = |name: &str| get(name).ok_or_else(|| format!("{name} is missing"));
        let path = |name: &str| need(name).and_then(absolute);
        let console = need("--console")?;
        if !matches!(console, "series-s" | "series-x") {
            return Err(format!("--console is series-s or series-x, not {console}"));
        }
        let prefixes: Vec<String> =
            given.iter().filter(|g| g.0 == "--prefix").map(|g| g.1.to_string()).collect();
        let sound = |p: &String| {
            let name = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
            p.len() > 1 && p.ends_with('_') && p.bytes().all(name)
        };
        if prefixes.is_empty() || !prefixes.iter().all(sound) {
            return Err("--prefix is needed, in the form NAME_".into());
        }
        let asked = if record {
            let name = need("--record-route")?;
            check_name(name).map_err(|e| format!("--record-route: {e}"))?;
            let (time, weather) = (get("--time"), get("--weather"));
            let light = Light::parse(time.unwrap_or("12:00"), weather.unwrap_or("CLEAR"));
            Asked::Record {
                name: name.into(),
                routes: path("--routes")?,
                light: light.map_err(|e| format!("--time or --weather: {e}"))?,
            }
        } else {
            let presentmon = get("--presentmon").map(absolute).transpose()?;
            match (get("--route"), get("--track")) {
                (Some(r), None) => Asked::Fly { route: absolute(r)?, presentmon },
                (None, Some(t)) => Asked::Track { track: absolute(t)?, presentmon },
                (Some(_), Some(_)) => {
                    return Err("--route and --track cannot be given together".into());
                }
                (None, None) => return Err("--route or --track is missing".into()),
            }
        };
        Ok(Options {
            asked,
            build: path("--build")?,
            game: path("--game")?,
            console: console.into(),
            prefixes,
            cache: path("--cache")?,
            data: path("--data")?,
            settings: get("--settings").map(absolute).transpose()?,
            out: path("--out")?,
        })
    }

    /// The build's arguments. `-skipToIIS` leaves out the title's intro
    /// films; every run of our probe had it.
    pub fn arguments(&self) -> Vec<String> {
        let game = self.game.display().to_string();
        let args = ["run", &game, "--execute", "--console", &self.console, "--", "-skipToIIS"];
        args.map(String::from).to_vec()
    }

    /// Everything that is changed in the environment; `None` removes a name.
    pub fn environment(&self) -> Vec<(String, Option<String>)> {
        let mut env: Vec<_> = REMOVED.map(|n| (n.to_string(), None)).to_vec();
        for prefix in &self.prefixes {
            for (name, folder) in [("CACHE_DIR", &self.cache), ("DATA_DIR", &self.data)] {
                env.push((format!("{prefix}{name}"), Some(folder.display().to_string())));
            }
        }
        env
    }

    /// Where a given `settings.ini` has to be.
    pub fn settings_target(&self) -> PathBuf {
        self.data.join("7952987A").join("settings.ini")
    }
}

/// The results go into an empty folder of their own, so that nothing old is
/// overwritten or mistaken for new. Makes the folder.
pub fn use_out(out: &Path) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut inside = std::fs::read_dir(out).map_err(|e| format!("{}: {e}", out.display()))?;
    match inside.next() {
        None => Ok(()),
        Some(_) => Err(format!("{} is not empty", out.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "fly --route r.json --build C:\\b\\victory.exe --game C:\\g\\g.exe \
                        --console series-s --prefix VICTORY_ --cache C:\\c --data C:\\d --out C:\\o";

    fn parse(line: &str) -> Result<Options, String> {
        Options::parse(&line.split_whitespace().map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn a_whole_command_line_is_read() {
        let o = parse(&format!("{GOOD} --prefix LARP_ --settings C:\\s.ini")).unwrap();
        let Asked::Fly { route, presentmon: None } = &o.asked else { panic!("{o:?}") };
        assert!(route.is_absolute() && route.ends_with("r.json") && o.settings.is_some());
        assert_eq!(o.settings_target(), Path::new("C:\\d\\7952987A\\settings.ini"));
        let wanted = "run C:\\g\\g.exe --execute --console series-s -- -skipToIIS";
        assert_eq!(o.arguments().join(" "), wanted);
        let env = o.environment();
        let set = |n: &str, v: &str| env.contains(&(n.to_string(), Some(v.to_string())));
        assert!(set("VICTORY_CACHE_DIR", "C:\\c") && set("LARP_DATA_DIR", "C:\\d"));
        assert!(env.contains(&("VICTORY_BENCH".into(), None)));
        assert!(env.contains(&("LARP_TRAINER".into(), None)));
        assert_eq!(env.len(), 6);
    }

    #[test]
    fn a_recording_has_options_of_its_own() {
        let common = GOOD.strip_prefix("fly --route r.json ").unwrap();
        let line = format!("--record-route pier --routes C:\\r {common}");
        let light = |o: Options| match o.asked {
            Asked::Record { name, routes, light } => {
                assert_eq!((name.as_str(), routes.as_path()), ("pier", Path::new("C:\\r")));
                (light.time_of_day, light.weather)
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(light(parse(&line).unwrap()), ("12:00".into(), "CLEAR".into()));
        // The order does not matter, and PresentMon is accepted.
        let line = format!(
            "{common} --presentmon C:\\p.exe --weather RAIN --time 06:30 \
                            --routes C:\\r --record-route pier"
        );
        assert_eq!(light(parse(&line).unwrap()), ("06:30".into(), "RAIN".into()));
        for (from, to, why) in [
            ("pier", "a?b", "can't be a file name"),
            ("pier", "nul.x", "device"),
            ("--record-route pier", "--record-route", "--record-route has no value"),
            ("--routes C:\\r ", "", "--routes is missing"),
            ("06:30", "6:30", "HH:MM"),
            ("RAIN", "a-b", "neither a name"),
            ("--time", "--route", "unknown option --route"),
        ] {
            let e = parse(&line.replacen(from, to, 1)).unwrap_err();
            assert!(e.contains(why), "{from} to {to}: {e}");
        }
        let e = parse(&format!("{GOOD} --time 12:00")).unwrap_err();
        assert!(e.contains("unknown option --time"), "{e}");
    }

    #[test]
    fn a_track_command_line_is_read() {
        let line = GOOD.replace("--route r.json", "--track t.json");
        let o = parse(&line).unwrap();
        let Asked::Track { track, presentmon: None } = &o.asked else { panic!("{o:?}") };
        assert!(track.is_absolute() && track.ends_with("t.json"));
        let both = format!("{GOOD} --track t.json");
        assert!(parse(&both).unwrap_err().contains("cannot be given together"));
        let neither = GOOD.replace("--route r.json ", "");
        assert!(parse(&neither).unwrap_err().contains("--route or --track is missing"));
    }

    #[test]
    fn bad_command_lines_are_refused() {
        for (line, why) in [
            (String::new(), "commands are"),
            ("fly --record-route a".into(), "unknown option --record-route"),
            ("--record-route a --routes b".into(), "--console is missing"),
            (GOOD.replace(" --out C:\\o", ""), "--out is missing"),
            (GOOD.replace("C:\\o", ""), "--out has no value"),
            (GOOD.replace("--route r.json", "--route --build"), "--route has no value"),
            (GOOD.replace("series-s", "series-z"), "series-s or series-x"),
            (GOOD.replace("VICTORY_", "VICTORY"), "NAME_"),
            (GOOD.replace("--prefix VICTORY_ ", ""), "--prefix is needed"),
            (format!("{GOOD} --out C:\\p"), "twice"),
            (format!("{GOOD} --fast yes"), "unknown option --fast"),
        ] {
            let e = parse(&line).unwrap_err();
            assert!(e.contains(why), "{line}: {e}");
        }
        let args = |line: &str| line.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(out_of(&args("fly --out C:\\o")), Some("C:\\o".into()));
        assert_eq!(out_of(&args("fly --out")), None);
    }
}
