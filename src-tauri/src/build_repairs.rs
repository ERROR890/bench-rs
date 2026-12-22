//! Fixes around a build that its own setup does not make: source that is missing from the repository, and
//! runtime files that have to be beside the program. Everything here runs only for a build the user started.
use super::*;
use build_files::{read_json, write_file, BuildFiles};

/// A temporary folder that is deleted when it goes out of scope.
pub struct ScratchFolder(pub PathBuf);

impl ScratchFolder {
    pub fn new(label: &str) -> Result<Self, String> {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let number = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("dora-{label}-{}-{}-{number}", std::process::id(), next_id()));
        fs::create_dir(&path).map_err(|e| format!("Could not create {}: {e}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for ScratchFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `owner/name` of a GitHub address, or `None` for any other address.
pub fn github_repo(url: &str) -> Option<String> {
    let (scheme, address) = url.trim().split_once("://")?;
    let mut parts = address.split('/').filter(|part| !part.is_empty());
    let on_github = matches!(scheme, "https" | "http") && parts.next()?.eq_ignore_ascii_case("github.com");
    let (owner, name) = (parts.next()?, parts.next()?);
    on_github.then(|| format!("{owner}/{}", name.strip_suffix(".git").unwrap_or(name)))
}

fn download(url: &str, target: &Path) -> Result<(), String> {
    let curl = if cfg!(windows) { "curl.exe" } else { "curl" };
    let output = no_window(&mut Command::new(curl))
        .args(["--silent", "--show-error", "--fail", "--location", "--proto", "=https", "--proto-redir", "=https"])
        .args(["--retry", "3", "--connect-timeout", "20", "--output"])
        .arg(target)
        .args(["--url", url])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("Could not start curl: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!("Could not download {url}: {}", String::from_utf8_lossy(&output.stderr).trim()))
}

fn download_json(url: &str, scratch: &ScratchFolder) -> Result<Value, String> {
    let file = scratch.0.join("answer.json");
    download(url, &file)?;
    read_json(&file).ok_or_else(|| format!("{url} did not answer with JSON."))
}

/// Unpacks the files of `archive` for which `place` gives a path below `target`.
fn unpack(archive: &Path, target: &Path, place: impl Fn(&Path) -> Option<PathBuf>) -> Result<(), String> {
    let file = fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| e.to_string())?;
        // `enclosed_name` is empty for entries that would land outside the target.
        let Some(relative) = entry.enclosed_name().filter(|_| entry.is_file()).and_then(|name| place(&name)) else {
            continue;
        };
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes).map_err(|e| e.to_string())?;
        write_file(&target.join(relative), &bytes)?;
    }
    Ok(())
}

/// Copies the files of a folder over another one. Leaves a `.git` at its top alone.
fn copy_files(from: &Path, to: &Path) -> Result<(), String> {
    for entry in walkdir::WalkDir::new(from) {
        let entry = entry.map_err(|e| e.to_string())?;
        let relative = entry.path().strip_prefix(from).map_err(|e| e.to_string())?;
        if entry.file_type().is_file() && !relative.starts_with(".git") {
            write_file(&to.join(relative), &fs::read(entry.path()).map_err(|e| e.to_string())?)?;
        }
    }
    Ok(())
}

/// A Cargo project at the top of the source, or one program per folder in `apps`.
fn has_cargo_project(source: &Path) -> bool {
    let apps = fs::read_dir(source.join("apps")).into_iter().flatten().flatten().map(|app| app.path());
    std::iter::once(source.to_owned()).chain(apps).any(|folder| folder.join("Cargo.toml").is_file())
}

/// Some projects keep only notes in their repository and attach the source to each release. When the checkout
/// has no Cargo project, this unpacks the latest release's source zip over it, but only if the zip matches the
/// release's SHA-256 list. Returns whether source was added.
pub fn add_release_source(build: &BuildFiles, url: &str) -> Result<bool, String> {
    let source = build.source();
    let Some(repo) = github_repo(url).filter(|_| source.is_dir() && !has_cargo_project(&source)) else {
        return Ok(false);
    };
    let scratch = ScratchFolder::new("release")?;
    let release = download_json(&format!("https://api.github.com/repos/{repo}/releases/latest"), &scratch)?;
    let assets: Vec<(&str, &str)> = release["assets"].as_array().into_iter().flatten()
        .filter_map(|asset| Some((asset["name"].as_str()?, asset["browser_download_url"].as_str()?)))
        .collect();
    let zip = assets.iter().find(|(name, _)| name.contains("source") && name.ends_with(".zip"));
    let sums = assets.iter().find(|(name, _)| name.to_ascii_uppercase().contains("SHA256"));
    let (Some((zip_name, zip_url)), Some((_, sums_url))) = (zip, sums) else {
        return Ok(false);
    };
    let (zip_file, sums_file) = (scratch.0.join("source.zip"), scratch.0.join("sums.txt"));
    download(sums_url, &sums_file)?;
    download(zip_url, &zip_file)?;
    let sums = fs::read_to_string(&sums_file).map_err(|e| e.to_string())?;
    if !listed_sum(&sums, zip_name).is_some_and(|sum| sum.eq_ignore_ascii_case(&sha256_file(&zip_file))) {
        return Err(format!("{zip_name} does not match the SHA-256 list of {repo}'s release, so it was not used."));
    }
    let unpacked = scratch.0.join("unpacked");
    unpack(&zip_file, &unpacked, |name| Some(name.to_owned()))?;
    let top = project_top(&unpacked).ok_or_else(|| format!("{zip_name} has no Rust project in it."))?;
    copy_files(&top, &source)?;
    Ok(true)
}

/// The sum for `name` in `sha256sum` output: `<sum>  <name>` or `<sum> *<name>`.
fn listed_sum<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines()
        .filter_map(|line| line.trim().split_once(char::is_whitespace))
        .find(|(sum, file)| sum.len() == 64 && file.trim_start().trim_start_matches('*') == name)
        .map(|(sum, _)| sum)
}

/// The unpacked folder itself, or the single folder zips often wrap everything in.
fn project_top(unpacked: &Path) -> Option<PathBuf> {
    let inner = fs::read_dir(unpacked).ok()?.flatten().map(|entry| entry.path());
    std::iter::once(unpacked.to_owned()).chain(inner).find(|folder| has_cargo_project(folder))
}

/// The texture tables larp builds compile in, and their SHA-256. Some forks leave the file out.
const TEXTURE_TABLES: &str = "crates/larp-formats/src/bcpack-tables.bin";
const TEXTURE_TABLES_SHA256: &str = "1f1d4760419202bb5672f0c428ce51e456b5d08fbaec8f371d043fd94e01c36b";

/// Copies the texture tables from another build's source when this one lacks them. Does nothing before the
/// source is there: a folder made in advance would look like a broken checkout to Setup.
pub fn add_texture_tables(build: &BuildFiles) -> bool {
    let missing = build.source().join(TEXTURE_TABLES);
    if missing.exists() || !missing.parent().is_some_and(Path::is_dir) {
        return false;
    }
    fs::read_dir(build.base()).into_iter().flatten().flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with("-src"))
        .map(|entry| entry.path().join(TEXTURE_TABLES))
        .find(|copy| copy.is_file() && sha256_file(copy).eq_ignore_ascii_case(TEXTURE_TABLES_SHA256))
        .is_some_and(|copy| fs::copy(copy, &missing).is_ok())
}

/// Some builds compile replacement shaders into `target/shader-replace` but look for them beside the program.
/// Makes them show up there: as a link, or as a copy where links do not work.
pub fn expose_compiled_shaders(build: &BuildFiles) -> Result<(), String> {
    const FOLDER: &str = "shader-replace";
    let compiled = build.source().join("target").join(FOLDER);
    let Some(wanted) = build.program().map(|program| program.with_file_name(FOLDER)) else {
        return Ok(());
    };
    if !compiled.is_dir() || wanted.exists() || link_folder(&compiled, &wanted) {
        return Ok(());
    }
    copy_files(&compiled, &wanted)
}

/// Windows needs no extra rights for a junction, unlike for a symbolic link.
#[cfg(windows)]
fn link_folder(existing: &Path, link: &Path) -> bool {
    // mklink takes "/" for the start of an option.
    let native = |path: &Path| path.to_string_lossy().replace('/', "\\");
    no_window(&mut Command::new("cmd"))
        .args(["/D", "/C", "mklink", "/J", &native(link), &native(existing)])
        .stdin(std::process::Stdio::null())
        .output()
        .is_ok_and(|output| output.status.success())
}

#[cfg(not(windows))]
fn link_folder(existing: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(existing, link).is_ok()
}

const RUNTIME_FILES: [&str; 2] = ["D3D12Core.dll", "d3d12SDKLayers.dll"];
const RUNTIME_PACKAGE: &str = "https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.d3d12";

/// A program that names a DirectX 12 Agility SDK version only starts with that version in its `D3D12` folder.
/// Setup puts one version beside every build, so this swaps it where the source asks for another one.
pub fn match_directx_runtime(build: &BuildFiles) -> Result<(), String> {
    let source = build.source();
    let engine = source.join("larp");
    let engine_output = engine.join("target").join("release");
    let mut places = Vec::new();
    if let Some(folder) = build.program().as_deref().and_then(Path::parent) {
        places.push((folder.to_owned(), requested_sdk(&source, Some(&engine))));
    }
    if engine_output.is_dir() {
        places.push((engine_output, requested_sdk(&engine, None)));
    }
    for (folder, wanted) in places {
        let folder = folder.join("D3D12");
        let Some(wanted) = wanted.filter(|wanted| runtime_sdk(&folder) != Some(*wanted)) else {
            continue;
        };
        let runtime = find_runtime(build.base(), wanted)?;
        for name in RUNTIME_FILES {
            if let Ok(bytes) = fs::read(runtime.join(name)) {
                write_file(&folder.join(name), &bytes)?;
            }
        }
    }
    Ok(())
}

/// The SDK number the Rust source exports as `D3D12SDKVersion`. Skips compiled output and the `except` folder.
fn requested_sdk(source: &Path, except: Option<&Path>) -> Option<u32> {
    walkdir::WalkDir::new(source).max_depth(7).into_iter()
        .filter_entry(|entry| {
            let output = matches!(entry.file_name().to_str(), Some("target" | ".git"));
            !output && Some(entry.path()) != except
        })
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "rs"))
        .find_map(|entry| sdk_in_code(&fs::read_to_string(entry.path()).ok()?))
}

fn sdk_in_code(code: &str) -> Option<u32> {
    code.split("D3D12SDKVersion").skip(1).find_map(|after| {
        let statement = after.split(';').next()?;
        statement.split_once('=')?.1.trim().parse().ok()
    })
}

/// The SDK number of the 64-bit runtime in `folder`: the second part of its file version, 620 for 1.620.2.
/// A runtime for another processor counts as none.
fn runtime_sdk(folder: &Path) -> Option<u32> {
    const X64: usize = 0x8664;
    const VERSION_INFO: [u8; 4] = 0xFEEF_04BD_u32.to_le_bytes();
    let bytes = fs::read(folder.join(RUNTIME_FILES[0])).ok()?;
    let number = |at: usize, size: usize| -> Option<usize> {
        let field = bytes.get(at..at.checked_add(size)?)?;
        Some(field.iter().rev().fold(0, |sum, byte| sum << 8 | usize::from(*byte)))
    };
    let header = number(0x3C, 4)?;
    if number(header + 4, 2)? != X64 {
        return None;
    }
    // The signature, the structure's own version, then the file version as its minor and its major half.
    let info = bytes.windows(4).position(|window| window == VERSION_INFO)?;
    u32::try_from(number(info + 8, 2)?).ok()
}

/// The folder with runtime `sdk`: the one Setup downloaded, one from an earlier build, or a new download.
fn find_runtime(base: &Path, sdk: u32) -> Result<PathBuf, String> {
    let runtimes = base.join("runtimes");
    let own = runtimes.join(format!("D3D12-{sdk}-x64"));
    if let Some(ready) = [runtimes.join("D3D12"), own.clone()].into_iter().find(|dir| runtime_sdk(dir) == Some(sdk)) {
        return Ok(ready);
    }
    let scratch = ScratchFolder::new("directx")?;
    let index = download_json(&format!("{RUNTIME_PACKAGE}/index.json"), &scratch)?;
    let versions = index["versions"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let version = newest_package(versions, sdk).ok_or_else(|| format!("NuGet has no DirectX 12 Agility SDK {sdk}."))?;
    let package = scratch.0.join("package.zip");
    download(&format!("{RUNTIME_PACKAGE}/{version}/microsoft.direct3d.d3d12.{version}.nupkg"), &package)?;
    // The package has the same files for three processors.
    unpack(&package, &own, |name| {
        let mut parts = name.iter().rev().filter_map(|part| part.to_str());
        let (file, folder) = (parts.next()?, parts.next()?);
        let wanted = RUNTIME_FILES.into_iter().find(|wanted| wanted.eq_ignore_ascii_case(file))?;
        folder.eq_ignore_ascii_case("x64").then(|| PathBuf::from(wanted))
    })?;
    if runtime_sdk(&own) == Some(sdk) {
        Ok(own)
    } else {
        Err(format!("NuGet's DirectX 12 Agility SDK {version} has no 64-bit runtime {sdk}."))
    }
}

/// The newest `1.<sdk>.x` package. Previews count only when there is no finished one.
fn newest_package<'a>(versions: impl Iterator<Item = &'a str>, sdk: u32) -> Option<&'a str> {
    let start = format!("1.{sdk}.");
    let ranked = versions.filter_map(|version| {
        let rest = version.strip_prefix(&start)?;
        let (patch, finished) = rest.split_once('-').map_or((rest, true), |(patch, _)| (patch, false));
        Some((finished, patch.parse::<u32>().ok()?, version))
    });
    ranked.max().map(|(_, _, version)| version)
}

/// Microsoft's assembler refuses the very long lines some crates produce in deep build folders (error A1009).
pub fn assembler_line_too_long(build: &BuildFiles, setup_output: &str) -> bool {
    setup_output.contains("A1009") || build.compile_log_mentions("A1009")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_addresses() {
        for url in ["https://github.com/a/b", " https://GitHub.com/a/b.git ", "http://github.com/a/b/releases/"] {
            assert_eq!(github_repo(url).as_deref(), Some("a/b"), "{url}");
        }
        for url in ["", "https://github.com/a", "https://example.com/a/b", "git@github.com:a/b"] {
            assert_eq!(github_repo(url), None, "{url}");
        }
    }

    #[test]
    fn sums_need_the_exact_file_name() {
        let sum = "ab".repeat(32);
        let list = format!("{sum}  other-source.zip\n{sum} *demo-source.zip\r\nshort demo.zip\n");
        assert_eq!(listed_sum(&list, "demo-source.zip"), Some(sum.as_str()));
        assert_eq!(listed_sum(&list, "source.zip"), None);
        assert_eq!(listed_sum(&list, "demo.zip"), None);
    }

    #[test]
    fn release_source_is_not_looked_up_without_a_checkout_or_with_a_project() {
        let dir = ScratchFolder::new("release-source").unwrap();
        let build = BuildFiles::open(&dir.0, "demo");
        assert_eq!(add_release_source(&build, "https://github.com/a/b"), Ok(false));
        write_file(&build.source().join("apps/demo/Cargo.toml"), b"[package]").unwrap();
        assert_eq!(add_release_source(&build, "https://github.com/a/b"), Ok(false));
    }

    #[test]
    fn sdk_number_comes_from_the_export_only() {
        assert_eq!(sdk_in_code("#[no_mangle]\npub static D3D12SDKVersion: u32 = 616;"), Some(616));
        let commented = "// D3D12SDKVersion is exported below; \u{e9}\nstatic D3D12SDKVersion: u32 =\n 621 ;";
        assert_eq!(sdk_in_code(commented), Some(621));
        assert_eq!(sdk_in_code("static D3D12SDKVersion: u32 = SDK; let x = 5;"), None);
    }

    #[test]
    fn sdk_search_skips_output_and_the_engine() {
        let dir = ScratchFolder::new("sdk-search").unwrap();
        let export = |file: &str, sdk: u32| {
            write_file(&dir.0.join(file), format!("pub static D3D12SDKVersion: u32 = {sdk};").as_bytes()).unwrap();
        };
        let engine = dir.0.join("larp");
        export("target/x.rs", 1);
        export("larp/src/main.rs", 2);
        assert_eq!(requested_sdk(&dir.0, Some(&engine)), None);
        assert_eq!(requested_sdk(&engine, None), Some(2));
        export("apps/a/src/main.rs", 3);
        assert_eq!(requested_sdk(&dir.0, Some(&engine)), Some(3));
    }

    #[test]
    fn newest_package_compares_numbers_and_prefers_finished_ones() {
        let all = ["1.616.9", "1.616.10", "1.616.11-preview", "1.6160.1", "1.717.1-preview", "1.717.0-preview"];
        assert_eq!(newest_package(all.into_iter(), 616), Some("1.616.10"));
        assert_eq!(newest_package(all.into_iter(), 717), Some("1.717.1-preview"));
        assert_eq!(newest_package(all.into_iter(), 700), None);
    }

    #[test]
    fn a_runtime_for_another_processor_counts_as_missing() {
        let dir = ScratchFolder::new("runtime-sdk").unwrap();
        let sdk_of = |bytes: &[u8]| {
            fs::write(dir.0.join("D3D12Core.dll"), bytes).unwrap();
            runtime_sdk(&dir.0)
        };
        let dll = |machine: u16| {
            let mut bytes = vec![0u8; 0x100];
            bytes[0x3C] = 0x80;
            bytes[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
            bytes[0xA0..0xA4].copy_from_slice(&0xFEEF_04BD_u32.to_le_bytes());
            bytes[0xA8..0xAC].copy_from_slice(&(1u32 << 16 | 616).to_le_bytes());
            bytes
        };
        assert_eq!(sdk_of(&dll(0x8664)), Some(616));
        assert_eq!(sdk_of(&dll(0xAA64)), None);
        assert_eq!(sdk_of(b"MZ"), None);
    }

    #[test]
    #[ignore = "downloads from NuGet"]
    fn runtime_download_is_the_64_bit_one() {
        let dir = ScratchFolder::new("runtime-download").unwrap();
        let folder = find_runtime(&dir.0, 616).unwrap();
        assert_eq!(runtime_sdk(&folder), Some(616));
        assert!(folder.join(RUNTIME_FILES[1]).is_file());
    }

    #[test]
    fn texture_tables_never_create_a_source_folder() {
        let dir = ScratchFolder::new("tables").unwrap();
        write_file(&dir.0.join("other-src").join(TEXTURE_TABLES), b"wrong content").unwrap();
        let build = BuildFiles::open(&dir.0, "demo");
        assert!(!add_texture_tables(&build));
        assert!(!build.source().exists());
        fs::create_dir_all(build.source().join(TEXTURE_TABLES).parent().unwrap()).unwrap();
        assert!(!add_texture_tables(&build), "a file with another SHA-256 must not be used");
    }

    #[test]
    fn unpack_keeps_only_placed_files() {
        let dir = ScratchFolder::new("unpack").unwrap();
        let archive = dir.0.join("a.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        for name in ["top/keep.txt", "top/skip.txt", "../outside.txt"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(&mut zip, name.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let out = dir.0.join("out");
        unpack(&archive, &out, |name| (!name.ends_with("skip.txt")).then(|| name.to_owned())).unwrap();
        assert!(out.join("top/keep.txt").is_file());
        assert!(!out.join("top/skip.txt").exists() && !dir.0.join("outside.txt").exists());
    }

    #[test]
    fn compiled_shaders_show_up_beside_the_program() {
        let dir = ScratchFolder::new("shaders with space").unwrap();
        write_file(&dir.0.join("build-info/demo.json"), br#"{"exe":"target/release/demo.exe"}"#).unwrap();
        let build = BuildFiles::open(&dir.0, "demo");
        write_file(&build.source().join("target/release/demo.exe"), b"MZ").unwrap();
        write_file(&build.source().join("target/shader-replace/a.bin"), b"x").unwrap();
        expose_compiled_shaders(&build).unwrap();
        assert!(build.source().join("target/release/shader-replace/a.bin").is_file());
    }
}
