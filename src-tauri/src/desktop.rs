mod flights;
use crate::a11y::controls::{
    button as control, check as checkbox, field as text_input, pick as pick_list, slide as slider,
    toggle as toggler,
};
use crate::a11y::{Accessible, Kind};
use crate::host::{channel, Events, Host};
use crate::AppState;
use iced::widget::canvas::{self, Stroke};
use iced::widget::{
    button, column, container, image as iced_image, progress_bar, responsive, row, scrollable,
    stack, svg, text, text_editor, Space,
};
use iced::{
    Color, ContentFit, Element, Length, Pixels, Point, Rectangle, Size, Subscription, Task, Theme,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const PAGES: [Page; 6] = [
    Page::Benchmarks,
    Page::Builds,
    Page::Freecam,
    Page::Results,
    Page::Gates,
    Page::Settings,
];
const MANUAL_GATE_NOTE: &str =
    "Static code-audit gates are verified manually; missing runtime counters do not fail a build.";
const CATALOG_SEARCH_ID: &str = "catalog-search";
const WINDOW_SIZE: Size = Size::new(1440.0, 900.0);
const WINDOW_MIN_SIZE: Size = Size::new(1080.0, 700.0);
const SPLASH_WINDOW_SIZE: Size = Size::new(380.0, 168.0);
const BUTTON_TEXT: f32 = 12.0;
const REGULAR_BUTTON_TEXT: f32 = 13.0;
const KIT_BUTTON_TEXT: f32 = 12.0;
const QUEUE_ROW_INSET: f32 = 13.0;
// How wide table columns may spread. Raise or lower these to move the columns apart or together.
const CATALOG_COLUMNS_MAX: f32 = 1050.0;
const QUEUE_COLUMNS_MAX: f32 = 820.0;
const SELECT_TEXT: f32 = 13.0;
const STATUS_TEXT: f32 = 13.5;
const PAGE_TITLE_TEXT: f32 = 27.0;
const PAGE_SUBTITLE_TEXT: f32 = 13.0;
const PAGE_TITLE_GAP: f32 = 8.0;
const HEADER_REFRESH_INSET: f32 = 112.0;
const CARD_TITLE_TEXT: f32 = 15.0;
/// The corner illustration of every page is drawn in this same box, so Dora is the same size on
/// Gates, Builds, Results and Settings.
const PAGE_ART_W: f32 = 180.0;
const PAGE_ART_H: f32 = 135.0;
const STATUS_NOTICE_TTL: Duration = Duration::from_secs(5);
const CARD_SUB_TEXT: f32 = 12.5;
const TABLE_HEAD_TEXT: f32 = 12.0;
const TABLE_BODY_TEXT: f32 = 13.5;
const INPUT_TEXT: f32 = 12.5;
const MOONRISE_ORBIT_CROP: Rectangle<u32> = Rectangle {
    x: 0,
    y: 345,
    width: 2560,
    height: 1255,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Benchmarks,
    Freecam,
    Builds,
    Results,
    Gates,
    Settings,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Benchmarks => "Benchmarks",
            Page::Builds => "Builds",
            Page::Freecam => "Freecam",
            Page::Results => "Results",
            Page::Gates => "Gates & Logs",
            Page::Settings => "Settings",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Page::Benchmarks => "Queue, live status, and the runner console",
            Page::Freecam => "VIrage flights, zone measurements and log checks",
            Page::Builds => "Builds, sources and local executables",
            Page::Results => "Run summary, ranking and historical comparison",
            Page::Gates => "Gate checks and failed runs",
            Page::Settings => "Paths, defaults and appearance",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Page::Benchmarks => "benchmarks",
            Page::Builds => "builds",
            Page::Freecam => "freecam",
            Page::Results => "results",
            Page::Gates => "gates",
            Page::Settings => "settings",
        }
    }
}

#[derive(Debug, Clone)]
enum PathChoice {
    FlightTool,
    AddKit,
    ImportExe,
    ImportFolder,
    Background,
    Setting(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArtworkMode {
    Always,
    Idle,
    Hidden,
}

impl ArtworkMode {
    fn current(data: &Value) -> Self {
        match crate::artwork_mode(&data["settings"]["artwork_mode"]) {
            "idle" => Self::Idle,
            "hidden" => Self::Hidden,
            _ => Self::Always,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Idle => "idle",
            Self::Hidden => "hidden",
        }
    }

    fn visible(self, running: bool) -> bool {
        self == Self::Always || (self == Self::Idle && !running)
    }
}

impl std::fmt::Display for ArtworkMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Always => "Always show",
            Self::Idle => "Hide during runs",
            Self::Hidden => "Always hide",
        })
    }
}

#[derive(Debug, Clone)]
enum Message {
    Tick,
    ChooseTool, FlightFolder(String), FlightBuild(String), FlightConsole(String), FlightCap(String), SkipWarmup(bool), StartFlight, FlightsLoaded(u64,Value),
    KitSettings, ChangeRule(String,String), SaveRules, RestoreRules,
    Show(Page),
    Refresh,
    SelectKit(String),
    AddKit,
    RemoveKit,
    PathPicked(PathChoice, Option<String>),
    SetKit(String),
    ToggleQueue(String),
    QueueUp,
    QueueDown,
    QueuePause,
    QueueRemove,
    QueueRunSelected,
    QueueRunAll,
    QueueEdit,
    QueueDuplicate,
    QueueProfile(String),
    QueueKit(String),
    Abort,
    OpenLogs,
    Search(String),
    Filter(String),
    ToggleCatalog(String),
    CatalogAdd,
    CatalogQueue,
    Enqueue(String),
    Build(String),
    RunBuild(String),
    HeapProfile(String, Option<u32>),
    RepairPermissions,
    DeleteBuild(String),
    OpenBuild(String),
    ImportLocal(bool),
    OpenAddBuild,
    AddBuildInput(String),
    AddBuildConfirm,
    AddBuildCancel,
    RunCustom,
    BuildCustom,
    SelectPass(Option<String>),
    RankBy(&'static str),
    SelectRun(String),
    Baseline(String),
    ImportZip,
    ZipPicked(Option<String>),
    ExportCsv,
    ExportPng,
    SaveGraph,
    ShowTraces,
    OpenZip(String),
    OpenZipFolder(String),
    OpenElevated,
    OpenZips,
    OpenFailed(String),
    SettingInput(String, String),
    SaveSettings,
    DetectPaths,
    ResetPaths,
    AdvancedPaths,
    ReusePaths,
    BrowseSetting(String),
    OpenKitFolder,
    CopyZips,
    Theme(String),
    PinTheme,
    Dim(f32),
    Blur(f32),
    ToggleAnimate(bool),
    HighContrast(bool),
    Artwork(ArtworkMode),
    ToggleTelemetry(bool),
    SetBackground,
    ClearBackground,
    OpenThemes,
    ToggleKitRules,
    ToggleManifest,
    LoadManifest,
    ManifestInput(text_editor::Action),
    SaveManifest,
    DismissRun,
    FinishSplash,
    ViewCompleted,
    Done(Result<Value, String>),
    Key(iced::keyboard::Event),
    A11yPoll,
    A11ySnapshot(crate::a11y::Snapshot),
    A11yInstalled(iced::window::Id),
    A11yScale(f32),
    WindowFocus(bool),
}

struct Studio {
    flights:flights::Flights,
    rule_edits:Value,
    backend: Arc<AppState>,
    host: Host,
    events: Arc<Events>,
    data: Value,
    page: Page,
    status: String,
    /// The status text last seen by the tick, and when, so notices can expire.
    status_seen: (String, Instant),
    /// Capture series of the selected run, keyed by ZIP path and timestamp.
    graph_cache: Mutex<Option<(String, Option<Arc<GraphData>>)>>,
    logs: Vec<String>,
    queue_selected: HashSet<String>,
    catalog_search: String,
    catalog_filter: String,
    catalog_selected: HashSet<String>,
    queue_profile: String,
    queue_kit: String,
    result_id: Option<String>,
    pass_filter: Option<String>,
    rank_key: &'static str,
    rank_ascending: bool,
    baseline_id: String,
    settings: HashMap<String, String>,
    dirty_settings: HashSet<String>,
    path_status: HashMap<String, (&'static str, bool)>,
    advanced_paths: bool,
    settings_project: Option<(usize, String)>,
    add_build: bool,
    add_build_text: String,
    manifest_expanded: bool,
    manifest: Option<text_editor::Content>,
    show_kit_rules: bool,
    manifest_original: String,
    traces: String,
    splash: bool,
    completed_zip: Option<String>,
    art: HashMap<String, iced::widget::image::Handle>,
    icons: HashMap<String, iced::widget::svg::Handle>,
    /// Theme whose artwork the window and dock icons currently show.
    icon_theme: Option<String>,
    /// Which control each screen reader node drives.
    a11y_controls: HashMap<accesskit::NodeId, usize>,
    a11y_scale: f32,
    #[cfg(windows)]
    a11y_installing: bool,
}

pub fn run() {
    let splash = crate::read_state()["animate_launcher"]
        .as_bool()
        .unwrap_or(true);
    iced::application(Studio::boot, Studio::update, Studio::view)
        .subscription(Studio::subscription)
        .title("Dora Bench")
        .theme(Studio::theme)
        .window(iced::window::Settings {
            size: window_size(splash),
            min_size: Some(window_min_size(splash)),
            max_size: splash.then_some(SPLASH_WINDOW_SIZE),
            position: iced::window::Position::Centered,
            // Always created resizable: otherwise the maximise button stays disabled after the
            // splash. Equal minimum and maximum sizes already hold the splash at its size.
            resizable: true,
            // Shown once the screen reader adapter is attached.
            visible: !cfg!(windows),
            icon: window_icon(),
            #[cfg(target_os = "linux")]
            platform_specific: iced::window::settings::PlatformSpecific {
                application_id: "dora-bench".into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .run()
        .expect("Dora Bench window");
}

const HEAP_RETRY_BADGE: &str = "2048 MB heap needed (auto-retried)";

/// Upstream's wording for a run that needed the 2048 MB heap retry.
fn heap_retry_note(run: &Value) -> Option<&'static str> {
    if run["heap_retry_used"].as_bool() != Some(true) {
        return None;
    }
    let status = run["status"].as_str().unwrap_or_default().to_ascii_lowercase();
    Some(if status.contains("fail") || status.contains("error") {
        "Retried with 2048 MB heap (failed)"
    } else {
        "Initial run failed; retry succeeded with 2048 MB heap."
    })
}

/// The status line after a run ends, worded as upstream's notifications.
fn completion_notice(payload: &Value, receipt: &Value) -> String {
    if payload["ok"] == true {
        let overall = receipt["overall"].as_str().unwrap_or_default().to_ascii_uppercase();
        let warned = matches!(overall.as_str(), "REJECT" | "HOLD")
            || receipt["consoleValuesHeld"] == false;
        return if warned {
            "Run completed with warnings - results ZIP saved".into()
        } else {
            "Run completed: results updated".into()
        };
    }
    // The cancel marker arrives as a flag or as the marker's text.
    if !matches!(payload["cancelled"], Value::Null | Value::Bool(false)) {
        return "Run cancelled: failed run logged".into();
    }
    payload["reason"]
        .as_str()
        .filter(|reason| !reason.is_empty())
        .unwrap_or("Run completed with issues - check the console/logs")
        .into()
}

/// The theme's crest or mark on a square canvas, or the bundled app icon.
fn theme_app_icon(theme: &Value) -> Option<image::RgbaImage> {
    let art = load_theme_handle(theme, "logo")
        .and_then(|handle| decode_handle(&handle))
        .or_else(|| {
            let png = include_bytes!("../icons/icon.png");
            image::load_from_memory_with_format(png, image::ImageFormat::Png)
                .ok()
                .map(remove_edge_black_matte)
        })?;
    let art = art.resize(256, 256, image::imageops::FilterType::Lanczos3).into_rgba8();
    let mut square = image::RgbaImage::new(256, 256);
    let x = (256 - art.width()) / 2;
    let y = (256 - art.height()) / 2;
    image::imageops::overlay(&mut square, &art, x.into(), y.into());
    Some(square)
}

/// Wayland docks take the icon from the desktop entry matching the app id, not
/// from the window, so the themed icon has to be published there.
#[cfg(all(target_os = "linux", not(test)))]
fn publish_dock_icon(theme: &str, image: &image::RgbaImage) -> Result<(), String> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/share")))
        .ok_or("no home folder")?;
    let entry = data.join("applications/dora-bench.desktop");
    const MARKER: &str = "X-DoraBench-Managed=true";
    // A hand-written entry is left alone.
    if std::fs::read_to_string(&entry).is_ok_and(|text| !text.contains(MARKER)) {
        return Ok(());
    }
    let name: String = theme.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let icons = data.join("dora-bench/icons");
    std::fs::create_dir_all(&icons).map_err(|e| e.to_string())?;
    // One file per theme, so a dock that caches by path sees the change.
    let icon = icons.join(format!("{name}.png"));
    image.save(&icon).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(data.join("applications")).map_err(|e| e.to_string())?;
    std::fs::write(
        entry,
        format!(
            "[Desktop Entry]\nType=Application\nName=Dora Bench\nExec=\"{}\"\nIcon={}\nStartupWMClass=dora-bench\nCategories=Utility;\nTerminal=false\n{MARKER}\n",
            exe.display(),
            icon.display()
        ),
    )
    .map_err(|e| e.to_string())
}

/// Taskbar and title-bar icon, decoded from the bundled app icon.
/// Windows draws the taskbar button from a window's large icon, which iced never sets.
#[cfg(windows)]
fn set_taskbar_icon(window: &dyn iced::window::Window, image: &image::RgbaImage) {
    use raw_window_handle::RawWindowHandle;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIcon, DestroyIcon, SendMessageW, HICON, ICON_BIG, WM_SETICON,
    };
    const SIDE: u32 = 64;
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let mut pixels =
        image::imageops::resize(image, SIDE, SIDE, image::imageops::FilterType::Lanczos3).into_raw();
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2); // Windows wants blue first.
    }
    let mask = [0u8; (SIDE * SIDE / 8) as usize];
    // SAFETY: both buffers cover a SIDE x SIDE icon at the stated depths, the handle is this
    // live window's, and the icon it replaces is one this function made.
    unsafe {
        let side = SIDE as i32;
        let Ok(icon) = CreateIcon(None, side, side, 1, 32, mask.as_ptr(), pixels.as_ptr()) else {
            return;
        };
        let hwnd = HWND(handle.hwnd.get() as *mut std::ffi::c_void);
        let previous = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_BIG as usize)),
            Some(LPARAM(icon.0 as isize)),
        );
        if previous.0 != 0 {
            let _ = DestroyIcon(HICON(previous.0 as *mut std::ffi::c_void));
        }
    }
}

fn window_icon() -> Option<iced::window::Icon> {
    let png = include_bytes!("../icons/icon.png");
    let image = remove_edge_black_matte(
        image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?,
    )
    .into_rgba8();
    let (width, height) = image.dimensions();
    iced::window::icon::from_rgba(image.into_raw(), width, height).ok()
}

impl Studio {
    fn boot() -> (Self, Task<Message>) {
        let (host, events) = channel();
        let backend = Arc::new(AppState::default());
        let mut data = crate::load_project_state(&backend);
        if let Some(theme) = data["settings"]["defaultTheme"]
            .as_str()
            .filter(|id| !id.is_empty())
        {
            if let Ok(saved) = crate::save_project_settings(json!({"theme": theme}), &backend) {
                if let Some(state) = saved.get("state") {
                    data = state.clone();
                }
            }
        }
        let splash = data["settings"]["animate_launcher"]
            .as_bool()
            .unwrap_or(true);
        let mut studio = Self {
            flights:flights::Flights {console:"both".into(),cap:"240".into(),..Default::default()},
            rule_edits:json!({}),
            backend,
            host,
            events,
            data,
            page: Page::Benchmarks,
            status: "Ready".into(),
            status_seen: ("Ready".into(), Instant::now()),
            graph_cache: Mutex::new(None),
            logs: Vec::new(),
            queue_selected: HashSet::new(),
            catalog_search: String::new(),
            catalog_filter: "all".into(),
            catalog_selected: HashSet::new(),
            queue_profile: "both".into(),
            queue_kit: "standard".into(),
            result_id: None,
            pass_filter: None,
            rank_key: "avgFps",
            rank_ascending: false,
            baseline_id: String::new(),
            settings: HashMap::new(),
            dirty_settings: HashSet::new(),
            path_status: HashMap::new(),
            advanced_paths: false,
            settings_project: None,
            add_build: false,
            add_build_text: String::new(),
            manifest_expanded: false,
            manifest: None,
            show_kit_rules: false,
            manifest_original: String::new(),
            traces: String::new(),
            splash,
            completed_zip: None,
            art: HashMap::new(),
            icons: HashMap::new(),
            icon_theme: None,
            a11y_controls: HashMap::new(),
            a11y_scale: 1.0,
            #[cfg(windows)]
            a11y_installing: false,
        };
        studio.sync_settings();
        studio.cache_art();
        #[cfg(all(target_os = "linux", not(test)))]
        crate::a11y::install();
        let startup_task = if splash {
            Task::perform(
                async {
                    tokio::time::sleep(Duration::from_millis(1050)).await;
                },
                |_| Message::FinishSplash,
            )
        } else {
            Task::none()
        };
        (studio, startup_task)
    }

    fn theme(&self) -> Theme {
        Theme::custom(
            self.active_theme()["name"]
                .as_str()
                .unwrap_or("Dora Bench")
                .to_string(),
            iced::theme::Palette {
                background: self.theme_bg(),
                text: self.color("--text", Color::WHITE),
                primary: self.color("--accent", Color::from_rgb(0.78, 0.68, 1.0)),
                success: self.color("--green", Color::from_rgb(0.47, 0.88, 0.76)),
                warning: self.color("--amber", Color::from_rgb(1.0, 0.84, 0.55)),
                danger: self.color("--red", Color::from_rgb(1.0, 0.57, 0.66)),
            },
        )
    }

    fn subscription(&self) -> Subscription<Message> {
        // Refresh the screen reader tree quickly, but only while one is listening.
        let reader = if crate::a11y::active() {
            iced::time::every(Duration::from_millis(200)).map(|_| Message::A11yPoll)
        } else {
            Subscription::none()
        };
        Subscription::batch([
            reader,
            iced::event::listen_with(|event, _, _| match event {
                iced::Event::Window(iced::window::Event::Focused) => {
                    Some(Message::WindowFocus(true))
                }
                iced::Event::Window(iced::window::Event::Unfocused) => {
                    Some(Message::WindowFocus(false))
                }
                _ => None,
            }),
            iced::time::every(Duration::from_millis(400)).map(|_| Message::Tick),
            iced::keyboard::listen().map(Message::Key),
        ])
    }

    fn sync_settings(&mut self) {
        let project = (
            self.data["activeProject"].as_u64().unwrap_or_default() as usize,
            self.data["project"]["root"]
                .as_str()
                .unwrap_or("")
                .to_owned(),
        );
        if self.settings_project.as_ref() != Some(&project) {
            self.settings_project = Some(project);
            self.rule_edits=json!({});
            self.flights.slug=None;
            self.flights.data=Value::Null;
            self.flights.generation+=1;
            self.settings.clear();
            self.catalog_selected.clear();
            self.dirty_settings.clear();
            self.manifest_expanded = false;
            self.manifest = None;
            self.manifest_original.clear();
            self.add_build_text.clear();
        }
        if let Some(fields) = self.data["settings"]["fields"].as_array() {
            for field in fields {
                let key = field["key"].as_str().unwrap_or("").to_string();
                let value = field["value"].as_str().unwrap_or("").to_string();
                if !key.is_empty() && !self.dirty_settings.contains(&key) {
                    self.settings.insert(key, value);
                }
            }
        }
        for key in crate::paths::KEYS {
            self.check_path(key);
        }
    }

    fn check_path(&mut self, key: &str) {
        if !crate::paths::KEYS.contains(&key) {
            return;
        }
        let defaults = &self.data["settings"]["automatic"];
        let manual = self.settings.get(key).map_or("", |v| v.trim());
        let value = if manual.is_empty() {
            defaults[key].as_str().unwrap_or("")
        } else {
            manual
        };
        let status = if key == "game" && value.is_empty() && defaults["ambiguous"] == true {
            ("Multiple games • choose one", false)
        } else {
            crate::paths::status(key, value)
        };
        self.path_status.insert(key.to_string(), status);
    }

    fn edit_setting(&mut self, key: String, value: String) {
        self.dirty_settings.insert(key.clone());
        self.settings.insert(key.clone(), value);
        self.check_path(&key);
    }

    fn detect_paths(&mut self) {
        self.reload();
        let defaults = self.data["settings"]["automatic"].clone();
        let mut changed = 0;
        for key in crate::paths::KEYS {
            let current = self.settings.get(key).map_or("", |v| v.trim());
            if !current.is_empty()
                && (self.path_status[key].1 || self.path_status[key].0 == "Created on use")
            {
                continue;
            }
            let replacement = defaults[key].as_str().unwrap_or("");
            if !current.is_empty()
                && !replacement.is_empty()
                && crate::paths::status(key, replacement).1
            {
                self.edit_setting(key.into(), String::new());
                changed += 1;
            }
        }
        if !self.path_status["game"].1 {
            if defaults["ambiguous"] == true {
                self.status = "Multiple saved games. Browse to select one.".into();
                return;
            }
            match crate::paths::discover_games() {
                Ok(Some(path)) => {
                    self.edit_setting("game".into(), path.to_string_lossy().into_owned());
                    changed += 1;
                }
                Ok(None) => {
                    self.status = "No game found. Browse to game.exe and save the project.".into();
                    return;
                }
                Err(()) => {
                    self.status = "Multiple games found. Browse to select one.".into();
                    return;
                }
            }
        }
        self.status = if changed > 0 {
            "Review detected paths and save the project.".into()
        } else {
            "Automatic paths refreshed. Existing paths kept.".into()
        };
    }

    fn reload(&mut self) {
        let previous_art_context = self.art_context();
        self.data = crate::load_project_state(&self.backend);
        if let Some(status) = self.data["status"].as_str() {
            self.status = status.to_string();
        }
        self.sync_settings();
        self.refresh_art_if_changed(previous_art_context);
    }

    fn apply(&mut self, result: Result<Value, String>) {
        match result {
            Ok(value) => {
                if let Some(state) = value.get("state") {
                    let previous_art_context = self.art_context();
                    self.data = state.clone();
                    self.sync_settings();
                    self.refresh_art_if_changed(previous_art_context);
                } else {
                    self.reload();
                }
                if let Some(message) = value.get("message").and_then(Value::as_str) {
                    self.status = message.to_string();
                }
            }
            Err(err) => self.status = err,
        }
    }

    fn art_context(&self) -> (Value, Value) {
        (
            self.active_theme().clone(),
            self.data["settings"]["background_image"].clone(),
        )
    }

    fn refresh_art_if_changed(&mut self, previous: (Value, Value)) {
        if art_context_changed(previous, self.art_context()) {
            self.cache_art();
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.update_page(message);
        #[cfg(all(windows, not(test)))]
        let task = if self.a11y_installing {
            task
        } else {
            self.a11y_installing = true;
            let install = iced::window::oldest().and_then(|window| {
                iced::window::run(window, |handle| crate::a11y::install(handle))
                    .map(move |()| Message::A11yInstalled(window))
            });
            Task::batch([task, install])
        };
        match self.sync_app_icon() {
            Some(icon) => Task::batch([task, icon]),
            None => task,
        }
    }

    /// Repaints the window and dock icons after the theme changes.
    fn sync_app_icon(&mut self) -> Option<Task<Message>> {
        let theme = self.active_theme();
        let id = theme["id"].as_str().unwrap_or_default().to_string();
        if self.icon_theme.as_deref() == Some(id.as_str()) {
            return None;
        }
        let image = theme_app_icon(theme)?;
        #[cfg(all(target_os = "linux", not(test)))]
        if let Err(error) = publish_dock_icon(&id, &image) {
            eprintln!("[icon] {error}");
        }
        self.icon_theme = Some(id);
        let (width, height) = image.dimensions();
        #[cfg(windows)]
        let large = image.clone();
        let icon = iced::window::icon::from_rgba(image.into_raw(), width, height).ok()?;
        Some(iced::window::oldest().and_then(move |window| {
            let small = iced::window::set_icon(window, icon.clone());
            #[cfg(windows)]
            let small = {
                let large = large.clone();
                small.chain(
                    iced::window::run(window, move |handle| set_taskbar_icon(handle, &large))
                        .discard(),
                )
            };
            small
        }))
    }

    fn update_page(&mut self, message: Message) -> Task<Message> {
        let page=self.page;
        let reload=matches!(message,Message::Refresh|Message::SelectKit(_)|Message::PathPicked(PathChoice::FlightTool,Some(_))|Message::Done(_));
        let running=self.data["live"]["running"]==true;
        let task=self.handle(message);
        if self.page==Page::Freecam && (page!=self.page || reload || (running && self.data["live"]["running"]!=true)) {
            return Task::batch([task,self.load_flights()]);
        }
        task
    }
    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ChooseTool=>self.choose_path(PathChoice::FlightTool,"Choose the folder containing virage.exe"),
            Message::FlightsLoaded(generation,v)=>{if generation==self.flights.generation {self.flights.data=v;} Task::none()}
            Message::FlightFolder(path)=>{self.note(crate::open_folder(path));Task::none()}
            Message::FlightBuild(s)=>{self.flights.slug=Some(s);Task::none()}
            Message::FlightConsole(s)=>{self.flights.console=s;Task::none()}
            Message::FlightCap(s)=>{self.flights.cap=s;Task::none()}
            Message::SkipWarmup(v)=>{self.flights.skip=v;Task::none()}
            Message::StartFlight=>{
                let (Some(slug),Ok(cap))=(self.flights.slug.clone(),self.flights.cap.parse::<u32>()) else{return Task::none()};
                let (host,state,console,skip)=(self.host.clone(),self.backend.clone(),self.flights.console.clone(),self.flights.skip);
                Task::perform(async move{crate::freecam_run::start_freecam(host,&state,slug,console,cap,skip).await},Message::Done)
            }
            Message::KitSettings=>{
                self.show_kit_rules=true;
                self.advanced_paths=true;
                self.handle(Message::Show(Page::Settings)).chain(iced::widget::operation::snap_to("page-scroll",scrollable::RelativeOffset::START))
            }
            Message::ChangeRule(k,v)=>{self.rule_edits[k]=json!(v);Task::none()}
            Message::SaveRules|Message::RestoreRules=>{
                let mut values=json!({});
                if matches!(message,Message::SaveRules) {
                    if self.data["settings"]["kit4_changes"].is_object(){values=self.data["settings"]["kit4_changes"].clone();}
                    for (k,v) in self.rule_edits.as_object().into_iter().flatten(){values[k]=v.clone();}
                }
                let result=crate::save_project_settings(json!({"kit4_changes":values}),&self.backend);
                if result.as_ref().is_ok_and(|v|v["ok"]==true){self.rule_edits=json!({});}
                self.apply(result);
                Task::none()
            }
            Message::Tick => {
                for (name, payload) in self.events.drain() {
                    if name == "run:log" {
                        if let Some(line) = payload.get("line").and_then(Value::as_str) {
                            self.logs.push(line.to_string());
                            if self.logs.len() > 400 {
                                self.logs.drain(0..self.logs.len() - 400);
                            }
                        }
                    } else if name == "run:completed" {
                        self.reload();
                        self.status = completion_notice(&payload, &self.data["latestGateReceipt"]);
                        if payload.get("ok").and_then(Value::as_bool) == Some(true) {
                            self.completed_zip = payload
                                .get("zip")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                        }
                    } else if name == "run:status" {
                        self.reload();
                    }
                }
                let live = crate::get_live_status(&self.backend);
                let running = live["running"].as_bool().unwrap_or(false);
                self.data["live"] = live;

                // Notices such as "Settings saved" fade back to "Ready" after a few seconds.
                if self.status_seen.0 != self.status {
                    self.status_seen = (self.status.clone(), Instant::now());
                } else if !running
                    && self.status != "Ready"
                    && self.status_seen.1.elapsed() >= STATUS_NOTICE_TTL
                {
                    self.status = "Ready".into();
                    self.status_seen = ("Ready".into(), Instant::now());
                }
                Task::none()
            }
            Message::Show(page) => {
                let was_splash = self.splash;
                let page_changed = self.page != page;
                self.page = page;
                self.splash = false;
                if page_changed {
                    self.cache_page_frame();
                }
                if was_splash {
                    set_window_mode(false)
                } else {
                    Task::none()
                }
            }
            Message::Refresh => {
                self.reload();
                self.status = "Ready".into();
                Task::none()
            }
            Message::SelectKit(name) => {
                let index = self.data["projects"]
                    .as_array()
                    .and_then(|rows| {
                        rows.iter()
                            .position(|row| row.as_str() == Some(name.as_str()))
                    })
                    .unwrap_or(0);
                self.apply(crate::select_project(index, &self.backend));
                Task::none()
            }
            Message::AddKit => self.choose_path(PathChoice::AddKit, "Kit folder path"),
            Message::RemoveKit => {
                self.apply(crate::remove_kit(&self.backend));
                Task::none()
            }
            Message::PathPicked(_, None) => Task::none(),
            Message::PathPicked(choice, Some(path)) => {
                match choice {
                    PathChoice::FlightTool => self.apply(crate::freecam_run::set_freecam_tool(path)),
                    PathChoice::AddKit => self.apply(crate::add_kit(Some(path), &self.backend)),
                    PathChoice::ImportExe | PathChoice::ImportFolder => {
                        self.apply(crate::import_local_build(path))
                    }
                    PathChoice::Background => {
                        self.apply(crate::set_background_image(path, &self.backend))
                    }
                    PathChoice::Setting(key) => {
                        self.edit_setting(key, path);
                        self.status = "Path selected. Save project to keep it.".into();
                    }
                }
                Task::none()
            }
            Message::SetKit(label) => {
                let key = crate::normalize_kit(&label);
                self.apply(crate::save_project_settings(
                    json!({"test_kit": key}),
                    &self.backend,
                ));
                Task::none()
            }
            Message::ToggleQueue(id) => {
                if !self.queue_selected.remove(&id) {
                    self.queue_selected.insert(id);
                }
                if self.queue_selected.len() == 1 {
                    if let Some(row) =
                        self.data["queue"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .find(|row| {
                                self.queue_selected
                                    .contains(row["id"].as_str().unwrap_or(""))
                            })
                    {
                        self.queue_profile = row["profile"].as_str().unwrap_or("both").into();
                        self.queue_kit = row["testKitKey"].as_str().unwrap_or("standard").into();
                    }
                }
                Task::none()
            }
            Message::QueueUp => {
                let ids = self.selected_queue();
                self.apply(crate::reorder_queue(ids, -1));
                Task::none()
            }
            Message::QueueDown => {
                let ids = self.selected_queue();
                self.apply(crate::reorder_queue(ids, 1));
                Task::none()
            }
            Message::QueuePause => {
                let ids = self.selected_queue();
                if ids.is_empty() {
                    self.status = "Select a queue item first".into();
                } else {
                    self.apply(crate::pause_resume_queue(ids));
                }
                Task::none()
            }
            Message::QueueRemove => {
                let ids = self.selected_queue();
                if ids.is_empty() {
                    self.status = "Select a queued item first.".into();
                } else {
                    for id in ids {
                        if let Err(err) = crate::remove_queue_item(id) {
                            self.status = err;
                            return Task::none();
                        }
                    }
                    self.queue_selected.clear();
                    self.reload();
                    self.status = "Queue item removed".into();
                }
                Task::none()
            }
            Message::QueueRunSelected => {
                let ids = self.selected_queue();
                if ids.is_empty() {
                    self.status = "Select a queued item first.".into();
                    return Task::none();
                }
                self.spawn_queue(Some(ids))
            }
            Message::QueueRunAll => self.spawn_queue(None),
            Message::QueueEdit => {
                let ids = self.selected_queue();
                self.apply(crate::edit_queue(
                    ids,
                    self.queue_profile.clone(),
                    self.queue_kit.clone(),
                    &self.backend,
                ));
                Task::none()
            }
            Message::QueueDuplicate => {
                let ids = self.selected_queue();
                self.apply(crate::duplicate_queue(ids, &self.backend));
                Task::none()
            }
            Message::QueueProfile(value) => {
                self.queue_profile = value;
                Task::none()
            }
            Message::QueueKit(value) => {
                self.queue_kit = value;
                Task::none()
            }
            Message::Abort => {
                let backend = self.backend.clone();
                Task::perform(
                    async move { crate::abort_active_run(&backend).await },
                    Message::Done,
                )
            }
            Message::OpenLogs | Message::OpenElevated => {
                self.note(crate::open_elevated_logs_folder());
                Task::none()
            }
            Message::Search(value) => {
                self.catalog_search = value;
                Task::none()
            }
            Message::Filter(value) => {
                self.catalog_filter = value;
                Task::none()
            }
            Message::ToggleCatalog(slug) => {
                if !self.catalog_selected.remove(&slug) {
                    self.catalog_selected.insert(slug);
                }
                Task::none()
            }
            Message::CatalogAdd => {
                let slugs = self.catalog_selected.iter().cloned().collect();
                self.apply(crate::add_catalog_rows(slugs, false));
                Task::none()
            }
            Message::CatalogQueue => {
                let slugs = self.catalog_selected.iter().cloned().collect();
                self.apply(crate::add_catalog_rows(slugs, true));
                Task::none()
            }
            Message::Enqueue(slug) => {
                self.apply(crate::enqueue_build(slug));
                Task::none()
            }
            Message::Build(slug) => {
                let host = self.host.clone();
                let backend = self.backend.clone();
                Task::perform(
                    async move { crate::build_selected_build(host, &backend, slug).await },
                    Message::Done,
                )
            }
            Message::RunBuild(slug) => {
                let host = self.host.clone();
                let backend = self.backend.clone();
                Task::perform(
                    async move { crate::run_selected_build(host, &backend, Some(slug)).await },
                    Message::Done,
                )
            }
            Message::HeapProfile(slug, heap) => {
                self.apply(crate::save_build_settings(
                    slug,
                    json!({"nvidia_heap_mb":heap}),
                    &self.backend,
                ));
                Task::none()
            }
            Message::RepairPermissions => {
                self.status = "Waiting for Windows permission repair…".into();
                Task::perform(
                    async {
                        tokio::task::spawn_blocking(|| crate::repair_results_permissions(None))
                            .await
                            .map_err(|e| e.to_string())
                    },
                    Message::Done,
                )
            }
            Message::DeleteBuild(slug) => {
                self.apply(crate::delete_build(slug));
                Task::none()
            }
            Message::OpenBuild(slug) => {
                self.note(crate::open_build_folder(slug));
                Task::none()
            }
            Message::ImportLocal(folder) => {
                if folder {
                    self.choose_path(PathChoice::ImportFolder, "Local build folder path")
                } else {
                    self.choose_path(PathChoice::ImportExe, "Local .exe path")
                }
            }
            Message::OpenAddBuild => {
                let was_splash = self.splash;
                if self.add_build_text.is_empty() {
                    let selected = self.catalog_entries().into_iter().find(|entry| {
                        self.catalog_selected.len() == 1
                            && self.catalog_selected.contains(&entry.select_slug)
                            && !entry.blocked
                            && (entry.source.starts_with("https://")
                                || entry.source.starts_with("git@"))
                    });
                    let (source, reference) = if let Some(entry) = &selected {
                        (
                            entry.source.as_str(),
                            if entry.reference == "latest" {
                                ""
                            } else {
                                entry.reference.as_str()
                            },
                        )
                    } else {
                        (
                            self.settings.get("source").map_or("", |s| s.trim()),
                            self.settings.get("ref").map_or("", |s| s.trim()),
                        )
                    };
                    self.add_build_text = if source.is_empty() || reference.is_empty() {
                        source.to_owned()
                    } else {
                        format!("{source}@{reference}")
                    };
                }
                self.add_build = true;
                self.splash = false;
                if was_splash {
                    set_window_mode(false)
                } else {
                    Task::none()
                }
            }
            Message::AddBuildInput(value) => {
                self.add_build_text = value;
                Task::none()
            }
            Message::AddBuildCancel => {
                self.add_build = false;
                self.add_build_text.clear();
                Task::none()
            }
            Message::AddBuildConfirm => {
                let text = self.add_build_text.trim().to_string();
                if text.is_empty() {
                    self.status = "Paste one or more GitHub or release URLs.".into();
                    return Task::none();
                }
                self.apply(crate::add_builds_batch(text));
                self.add_build = false;
                self.add_build_text.clear();
                self.page = Page::Benchmarks;
                self.cache_page_frame();
                Task::none()
            }
            Message::RunCustom => {
                self.apply(crate::run_custom_kit(self.host.clone(), &self.backend));
                self.page = Page::Benchmarks;
                self.cache_page_frame();
                Task::none()
            }
            Message::BuildCustom => {
                self.apply(crate::build_custom_kit(self.host.clone(), &self.backend));
                Task::none()
            }
            Message::SelectPass(pass) => {
                self.pass_filter = pass;
                Task::none()
            }
            Message::RankBy(key) => {
                self.rank_ascending = if self.rank_key == key {
                    !self.rank_ascending
                } else {
                    key == "frameTimeMs"
                };
                self.rank_key = key;
                Task::none()
            }
            Message::SelectRun(id) => {
                self.pass_filter = None;
                self.traces.clear();
                self.result_id = Some(id);
                Task::none()
            }
            Message::Baseline(id) => {
                self.baseline_id = if id == "None" { String::new() } else { id };
                Task::none()
            }
            Message::ImportZip => Task::perform(
                async {
                    rfd::AsyncFileDialog::new()
                        .set_title("Import benchmark result")
                        .add_filter("Benchmark result (*.zip)", &["zip"])
                        .pick_file()
                        .await
                        .map(|file| file.path().to_string_lossy().into_owned())
                },
                Message::ZipPicked,
            ),
            Message::ZipPicked(Some(path)) => {
                self.apply(crate::import_result_zip(path, &self.backend));
                Task::none()
            }
            Message::ZipPicked(None) => Task::none(),
            Message::ExportCsv => {
                self.apply(crate::export_results_csv());
                Task::none()
            }
            Message::ExportPng => {
                let path = self
                    .selected_run()
                    .and_then(|run| run["zip_path"].as_str().map(str::to_string));
                self.note(crate::export_results_png(path));
                Task::none()
            }
            Message::SaveGraph => {
                match self.comparison_png() {
                    Ok(data_url) => self.apply(crate::save_comparison_png(data_url)),
                    Err(err) => self.status = err,
                }
                Task::none()
            }
            Message::ShowTraces => {
                let path = self
                    .selected_run()
                    .and_then(|run| run["zip_path"].as_str())
                    .unwrap_or("")
                    .to_string();
                match crate::read_result_traces(path, "run".into()) {
                    Ok(value) => self.traces = value.to_string(),
                    Err(err) => self.status = err,
                }
                Task::none()
            }
            Message::OpenZip(path) => {
                self.note(crate::open_result_zip(path));
                Task::none()
            }
            Message::OpenZipFolder(path) => {
                self.note(crate::open_result_zip_folder(path));
                Task::none()
            }
            Message::OpenZips => {
                self.note(crate::open_kit_zips_folder());
                Task::none()
            }
            Message::OpenFailed(path) => {
                self.note(crate::open_folder(path));
                Task::none()
            }
            Message::SettingInput(key, value) => {
                self.edit_setting(key, value);
                Task::none()
            }
            Message::SaveSettings => {
                let mut payload = serde_json::Map::new();
                for (key, value) in &self.settings {
                    payload.insert(key.clone(), json!(value));
                }
                let saved = crate::save_project_settings(Value::Object(payload), &self.backend);
                if saved.is_ok() {
                    self.dirty_settings.clear();
                }
                self.apply(saved);
                Task::none()
            }
            Message::AdvancedPaths => {
                self.advanced_paths = !self.advanced_paths;
                Task::none()
            }
            Message::ResetPaths => {
                for key in crate::paths::KEYS {
                    self.edit_setting(key.into(), String::new());
                }
                self.status = "Path defaults restored. Save project to apply.".into();
                Task::none()
            }
            Message::DetectPaths => {
                self.detect_paths();
                Task::none()
            }
            Message::ReusePaths => {
                let reused = crate::reuse_saved_paths(&self.backend);
                if reused.as_ref().is_ok_and(|v| v["ok"] == true) {
                    self.dirty_settings.remove("game");
                    self.dirty_settings.remove("build_dir");
                }
                self.apply(reused);
                Task::none()
            }
            Message::BrowseSetting(key) => {
                self.choose_path(PathChoice::Setting(key.clone()), &format!("Path for {key}"))
            }
            Message::OpenKitFolder => {
                let path = self.data["settings"]["kitRoot"]
                    .as_str()
                    .or_else(|| self.data["project"]["root"].as_str())
                    .unwrap_or("")
                    .to_string();
                self.note(crate::open_folder(path));
                Task::none()
            }
            Message::CopyZips => {
                self.apply(crate::copy_current_zips(&self.backend));
                Task::none()
            }
            Message::Theme(name) => {
                self.apply(crate::save_project_settings(
                    json!({"theme": name}),
                    &self.backend,
                ));
                Task::none()
            }
            Message::PinTheme => {
                let current = self.data["settings"]["theme"].as_str().unwrap_or("");
                let pinned = self.data["settings"]["defaultTheme"].as_str().unwrap_or("");
                let next = if pinned == current { "" } else { current };
                self.apply(crate::save_project_settings(
                    json!({"default_theme": next}),
                    &self.backend,
                ));
                Task::none()
            }
            Message::Dim(value) => {
                self.apply(crate::save_project_settings(
                    json!({"background_dim": value}),
                    &self.backend,
                ));
                Task::none()
            }
            Message::Blur(value) => {
                self.apply(crate::save_project_settings(
                    json!({"background_blur": value}),
                    &self.backend,
                ));
                Task::none()
            }
            Message::HighContrast(enabled) => {
                self.apply(crate::save_project_settings(
                    json!({"high_contrast": enabled}),
                    &self.backend,
                ));
                Task::none()
            }
            Message::Artwork(mode) => {
                self.apply(crate::save_project_settings(
                    json!({"artwork_mode": mode.key()}),
                    &self.backend,
                ));
                Task::none()
            }
            Message::ToggleAnimate(enabled) => {
                self.apply(crate::save_project_settings(
                    json!({"animate_launcher": enabled}),
                    &self.backend,
                ));
                Task::none()
            }
            Message::ToggleTelemetry(enabled) => {
                self.apply(crate::set_telemetry_enabled(enabled, &self.backend));
                Task::none()
            }
            Message::SetBackground => {
                self.choose_path(PathChoice::Background, "Background image path")
            }
            Message::ClearBackground => {
                self.apply(crate::clear_background_image(&self.backend));
                Task::none()
            }
            Message::OpenThemes => {
                self.note(crate::open_themes_folder());
                Task::none()
            }
            Message::ToggleKitRules => {
                self.show_kit_rules = !self.show_kit_rules;
                Task::none()
            }
            Message::ToggleManifest => {
                if self.manifest.is_none() {
                    return self.update(Message::LoadManifest);
                }
                self.manifest_expanded = !self.manifest_expanded;
                Task::none()
            }
            Message::LoadManifest => {
                match crate::read_kit_manifest() {
                    Ok(value) => {
                        let text = value["text"].as_str().unwrap_or("").to_string();
                        self.manifest_expanded = true;
                        self.manifest_original = text.clone();
                        self.manifest = Some(text_editor::Content::with_text(&text));
                        self.status = "Kit manifest opened".into();
                    }
                    Err(err) => self.status = err,
                }
                Task::none()
            }
            Message::ManifestInput(value) => {
                if let Some(editor) = &mut self.manifest {
                    editor.perform(value);
                }
                Task::none()
            }
            Message::SaveManifest => {
                let Some(editor) = &self.manifest else {
                    return Task::none();
                };
                let text = editor.text();
                let result = crate::save_kit_manifest(
                    text.clone(),
                    self.manifest_original.clone(),
                    &self.backend,
                );
                if result.is_ok() {
                    self.manifest_original = text;
                }
                self.apply(result);
                Task::none()
            }
            Message::DismissRun => {
                self.completed_zip = None;
                Task::none()
            }
            Message::FinishSplash => {
                self.page = Page::Benchmarks;
                self.splash = false;
                set_window_mode(false)
            }
            Message::ViewCompleted => {
                self.completed_zip = None;
                self.page = Page::Results;
                self.cache_page_frame();
                Task::none()
            }
            Message::Done(result) => {
                self.apply(result);
                Task::none()
            }
            Message::Key(iced::keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                if !modifiers.control()
                    && !modifiers.alt()
                    && matches!(
                        key.as_ref(),
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::Tab)
                    )
                {
                    let moved = if modifiers.shift() {
                        iced::widget::operation::focus_previous()
                    } else {
                        iced::widget::operation::focus_next()
                    };
                    // Read back where focus went, to announce it and scroll to it.
                    return moved.chain(crate::a11y::snapshot().map(Message::A11ySnapshot));
                }
                if modifiers.control() && modifiers.shift() && !modifiers.alt() {
                    match key.as_ref() {
                        iced::keyboard::Key::Character("h" | "H") => {
                            return self.update(Message::HighContrast(
                                self.data["settings"]["high_contrast"] != true,
                            ))
                        }
                        iced::keyboard::Key::Character("d" | "D") => {
                            let next = match ArtworkMode::current(&self.data) {
                                ArtworkMode::Always => ArtworkMode::Idle,
                                ArtworkMode::Idle => ArtworkMode::Hidden,
                                ArtworkMode::Hidden => ArtworkMode::Always,
                            };
                            return self.update(Message::Artwork(next));
                        }
                        _ => {}
                    }
                }
                if self.add_build
                    && matches!(
                        key.as_ref(),
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape)
                    )
                {
                    self.add_build = false;
                    return Task::none();
                }
                if matches!(
                    key.as_ref(),
                    iced::keyboard::Key::Named(iced::keyboard::key::Named::F11)
                ) {
                    return toggle_fullscreen();
                }
                if modifiers.control() {
                    if modifiers.shift()
                        && matches!(
                            key.as_ref(),
                            iced::keyboard::Key::Named(iced::keyboard::key::Named::PageUp)
                                | iced::keyboard::Key::Named(iced::keyboard::key::Named::PageDown)
                        )
                    {
                        self.cycle_theme(matches!(
                            key.as_ref(),
                            iced::keyboard::Key::Named(iced::keyboard::key::Named::PageDown)
                        ));
                        return Task::none();
                    }
                    let page = match key.as_ref() {
                        iced::keyboard::Key::Character("1") => Some(Page::Benchmarks),
                        iced::keyboard::Key::Character("2") => Some(Page::Builds),
                        iced::keyboard::Key::Character("3") => Some(Page::Results),
                        iced::keyboard::Key::Character("4") => Some(Page::Settings),
                        iced::keyboard::Key::Character("6") => Some(Page::Freecam),
                        iced::keyboard::Key::Character("5") => Some(Page::Gates),
                        _ => None,
                    };
                    if let Some(page) = page {
                        let was_splash = self.splash;
                        let page_changed = self.page != page;
                        self.page = page;
                        self.splash = false;
                        if page_changed {
                            self.cache_page_frame();
                        }
                        if was_splash {
                            return set_window_mode(false);
                        }
                    } else if matches!(
                        key.as_ref(),
                        iced::keyboard::Key::Character("f") | iced::keyboard::Key::Character("F")
                    ) {
                        let was_splash = self.splash;
                        let page_changed = self.page != Page::Builds;
                        self.page = Page::Builds;
                        self.splash = false;
                        if page_changed {
                            self.cache_page_frame();
                        }
                        if was_splash {
                            return Task::batch([
                                set_window_mode(false),
                                iced::widget::operation::focus(CATALOG_SEARCH_ID),
                            ]);
                        }
                        return iced::widget::operation::focus(CATALOG_SEARCH_ID);
                    }
                }
                Task::none()
            }
            Message::Key(_) => Task::none(),
            Message::A11yPoll => {
                let requests = crate::a11y::take_requests();
                let mut task = Task::none();
                for (node, action) in requests {
                    if let Some(&control) = self.a11y_controls.get(&node) {
                        task = task.chain(crate::a11y::act(control, action));
                    }
                }
                task.chain(crate::a11y::snapshot().map(Message::A11ySnapshot))
            }
            Message::A11ySnapshot(snapshot) => {
                let status = self.status.clone();
                let (update, controls) =
                    crate::a11y::tree_update(&snapshot, &status, f64::from(self.a11y_scale));
                self.a11y_controls = controls;
                crate::a11y::publish(update);
                match snapshot.scroll_by {
                    Some(y) => iced::widget::operation::scroll_by(
                        "page-scroll",
                        scrollable::AbsoluteOffset { x: 0.0, y },
                    ),
                    None => Task::none(),
                }
            }
            Message::A11yInstalled(window) => Task::batch([
                iced::window::set_mode(window, iced::window::Mode::Windowed),
                iced::window::scale_factor(window).map(Message::A11yScale),
            ]),
            Message::A11yScale(scale) => {
                self.a11y_scale = scale;
                Task::none()
            }
            Message::WindowFocus(focused) => {
                crate::a11y::window_focus(focused);
                Task::none()
            }
        }
    }

    fn cycle_theme(&mut self, forward: bool) {
        let names = self.theme_names();
        if names.is_empty() {
            return;
        }
        let current = self.active_theme()["name"].as_str().unwrap_or("");
        let index = names.iter().position(|name| name == current).unwrap_or(0);
        let next = if forward {
            (index + 1) % names.len()
        } else {
            (index + names.len() - 1) % names.len()
        };
        self.apply(crate::save_project_settings(
            json!({"theme": names[next].clone()}),
            &self.backend,
        ));
    }

    fn choose_path(&self, choice: PathChoice, title: &str) -> Task<Message> {
        let folder = match &choice {
            PathChoice::FlightTool | PathChoice::AddKit | PathChoice::ImportFolder => true,
            PathChoice::Setting(key) => {
                matches!(key.as_str(), "build_dir" | "zip_output")
                    || (key == "source" && self.data["settings"]["hasManifest"] == true)
            }
            _ => false,
        };
        let image = matches!(choice, PathChoice::Background);
        let title = title.to_owned();
        Task::perform(
            async move {
                let dialog = rfd::AsyncFileDialog::new().set_title(title);
                let file = if folder {
                    dialog.pick_folder().await
                } else if image {
                    dialog
                        .add_filter("Image", &["png", "jpg", "jpeg", "webp"])
                        .pick_file()
                        .await
                } else {
                    dialog.pick_file().await
                };
                file.map(|f| f.path().to_string_lossy().into_owned())
            },
            move |path| Message::PathPicked(choice.clone(), path),
        )
    }

    fn spawn_queue(&mut self, ids: Option<Vec<String>>) -> Task<Message> {
        let host = self.host.clone();
        let backend = self.backend.clone();
        Task::perform(
            async move { crate::run_queue(host, &backend, ids).await },
            Message::Done,
        )
    }

    fn selected_queue(&self) -> Vec<String> {
        self.queue_selected.iter().cloned().collect()
    }

    fn note(&mut self, value: Value) {
        if let Some(message) = value.get("message").and_then(Value::as_str) {
            self.status = message.to_string();
        } else if value.get("ok").and_then(Value::as_bool) == Some(false) {
            self.status = "That action failed.".into();
        }
    }

    fn view(&self) -> Element<'_, Message> {
        if self.splash {
            return self.splash_view();
        }
        responsive(move |size| self.shell(size)).into()
    }

    fn shell(&self, size: Size) -> Element<'_, Message> {
        let body = row![self.sidebar(size), self.main(size)]
            .spacing(14)
            .height(Length::Fill);
        let mut layers = column![body].height(Length::Fill);
        if self.add_build {
            layers = layers.push(self.add_build_bar());
        }
        if let Some(zip) = &self.completed_zip {
            layers = layers.push(self.run_card(zip));
        }
        let content = container(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(14)
            .style(|_| container::Style {
                background: Some(Color::TRANSPARENT.into()),
                text_color: Some(self.color("--text", Color::WHITE)),
                ..Default::default()
            });
        let dim = self.data["settings"]["background_dim"]
            .as_f64()
            .unwrap_or(0.90) as f32;
        let backdrop = container(Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(
                    Color {
                        a: if dim >= 0.90 {
                            0.06
                        } else {
                            (1.0 - dim).clamp(0.04, 0.28)
                        },
                        ..self.theme_bg()
                    }
                    .into(),
                ),
                ..Default::default()
            });
        let root: Element<_> = if let Some(handle) = self.wallpaper() {
            stack![self.wallpaper_image(handle), backdrop, content]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            stack![backdrop, content]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };
        container(root)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(self.theme_bg().into()),
                text_color: Some(self.color("--text", Color::WHITE)),
                ..Default::default()
            })
            .into()
    }

    fn brand_logo(&self) -> Option<&iced::widget::image::Handle> {
        self.theme_image("logo")
            .or_else(|| self.theme_image("mark"))
            .or_else(|| self.theme_image("default-logo"))
    }

    fn splash_view(&self) -> Element<'_, Message> {
        let theme = self.active_theme();
        let title = theme["loadingTitle"].as_str().unwrap_or("Dora Bench");
        let caption = theme["loadingCaption"]
            .as_str()
            .unwrap_or("Comparing game builds");
        let copy = column![
            text(title).size(20),
            text(caption).size(14).color(self.muted_color()),
        ]
        .spacing(9)
        .width(Length::Fill)
        .align_x(iced::Alignment::Start);
        let body = if let Some(handle) = self.theme_image("splash").or_else(|| self.brand_logo()) {
            row![
                iced_image(fit_handle(handle.clone(), 116, 120))
                    .width(116)
                    .height(120)
                    .content_fit(ContentFit::Contain),
                copy,
            ]
            .spacing(12)
            .align_y(iced::Alignment::Center)
        } else {
            row![copy].align_y(iced::Alignment::Center)
        };
        let panel = self.color("--panel", self.theme_bg());
        let accent = self.color("--accent", Color::from_rgb(0.78, 0.68, 1.0));
        let text_color = self.color("--text", Color::WHITE);
        container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(12)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(move |_| container::Style {
                background: Some(panel.into()),
                border: iced::Border {
                    color: accent,
                    width: 1.0,
                    radius: 12.0.into(),
                },
                text_color: Some(text_color),
                ..Default::default()
            })
            .into()
    }

    fn add_build_bar(&self) -> Element<'_, Message> {
        self.card(
            column![
                text("Add Build").size(16).color(self.accent_color()),
                text("Paste one or more GitHub / release URLs (newline or comma separated, optional @tag).")
                    .size(CARD_SUB_TEXT),
                text_input("https://github.com/owner/repo", &self.add_build_text)
                    .size(INPUT_TEXT)
                    .on_input(Message::AddBuildInput)
                    .on_submit(Message::AddBuildConfirm),
                row![
                    self.studio_button(text("Add URLs & Queue").size(REGULAR_BUTTON_TEXT)).on_press(Message::AddBuildConfirm),
                    self.studio_button(text("Import Local .exe").size(REGULAR_BUTTON_TEXT)).on_press(Message::ImportLocal(false)),
                    self.studio_button(text("Import Local Folder").size(REGULAR_BUTTON_TEXT)).on_press(Message::ImportLocal(true)),
                    self.studio_button(text("Cancel").size(REGULAR_BUTTON_TEXT)).on_press(Message::AddBuildCancel),
                ]
                .spacing(8),
            ]
            .spacing(8),
        )
    }

    fn run_card(&self, zip: &str) -> Element<'_, Message> {
        self.card(
            column![
                row![
                    text("Run completed").size(15).color(self.accent_color()),
                    Space::new().width(Length::Fill),
                    self.studio_button(text("Dismiss").size(BUTTON_TEXT))
                        .on_press(Message::DismissRun),
                ],
                text(zip.to_string()).size(12),
                row![
                    self.studio_button(text("Open Results Folder").size(BUTTON_TEXT))
                        .on_press(Message::OpenZipFolder(zip.to_string())),
                    self.studio_button(text("Open ZIP").size(BUTTON_TEXT))
                        .on_press(Message::OpenZip(zip.to_string())),
                    self.studio_button(text("View Results").size(BUTTON_TEXT))
                        .on_press(Message::ViewCompleted),
                ]
                .spacing(8),
            ]
            .spacing(8),
        )
    }

    fn sidebar(&self, size: Size) -> Element<'_, Message> {
        let (logo_size, brand_text) = brand_metrics(size);
        let mut brand = column![]
            .spacing(2)
            .padding(iced::Padding::default().bottom(8))
            .width(Length::Fill)
            .align_x(iced::Alignment::Center);
        if let Some(handle) = self.brand_logo() {
            // Resample to the exact drawn pixel size (even, so it centres on whole pixels)
            // and draw it 1:1 so the GPU never rescales it.
            let logo_size = ((logo_size / 2.0).round() * 2.0).max(2.0);
            let pixels = logo_size as u32;
            brand = brand.push(
                iced_image(fit_handle_with(handle.clone(), pixels, pixels, true))
                    .width(logo_size)
                    .height(logo_size)
                    .content_fit(ContentFit::Contain),
            );
        }
        brand = brand.push(text("DORA BENCH").size(brand_text));
        let mut nav = column![brand].spacing(6);
        let accent = self.color("--accent", Color::from_rgb(0.78, 0.68, 1.0));
        let button_bg = self.color("--button", Color::from_rgb(0.10, 0.10, 0.18));
        let text_color = self.color("--text", Color::WHITE);
        for page in PAGES {
            let selected = page == self.page;
            let mut label = row![].spacing(8).align_y(iced::Alignment::Center);
            if let Some(handle) = self.theme_image(&format!("icon:{}", page.key())) {
                label = label.push(
                    iced_image(handle.clone())
                        .width(18)
                        .height(18)
                        .content_fit(ContentFit::Contain),
                );
            } else if let Some(handle) = self.icons.get(page.key()) {
                label = label.push(svg(handle.clone()).width(18).height(18));
            }
            label = label.push(text(page.title()).size(14));
            nav = nav.push(
                self.studio_button(label)
                    .width(Length::Fill)
                    .on_press(Message::Show(page))
                    .style(move |_, _| button::Style {
                        background: Some(
                            if selected {
                                Color { a: 0.35, ..accent }
                            } else {
                                button_bg
                            }
                            .into(),
                        ),
                        text_color,
                        border: iced::Border {
                            color: if selected {
                                accent
                            } else {
                                Color { a: 0.0, ..accent }
                            },
                            width: if selected { 1.0 } else { 0.0 },
                            radius: 8.0.into(),
                        },
                        ..Default::default()
                    }),
            );
        }
        let kits = self.kit_names();
        let current = self.data["project"]["name"]
            .as_str()
            .unwrap_or("")
            .to_string();
        nav = nav
            .push(Space::new().height(Length::Fill))
            .push(
                container(
                    text("ACTIVE KIT")
                        .size(CARD_TITLE_TEXT)
                        .color(self.accent_color()),
                )
                .width(Length::Fill)
                .center_x(Length::Fill),
            )
            .push(
                pick_list(kits, Some(current), Message::SelectKit).named("Active kit")
                    .text_size(SELECT_TEXT)
                    .style(self.pick_style())
                    .menu_style(self.dropdown_menu_style())
                    .width(Length::Fill),
            )
            .push(
                container(
                    row![
                        self.studio_button(text("Add kit").size(KIT_BUTTON_TEXT))
                            .on_press(Message::AddKit),
                        self.studio_button(text("Remove kit").size(KIT_BUTTON_TEXT))
                            .on_press(Message::RemoveKit),
                    ]
                    .spacing(6),
                )
                .width(Length::Fill)
                .center_x(Length::Fill),
            )
            .push(self.build_progress_card())
            .push(
                container(text(&self.status).size(12))
                    .width(Length::Fill)
                    .center_x(Length::Fill),
            );
        let sidebar = self.color(
            "--bg-sidebar",
            Color {
                a: 0.82,
                ..self.theme_bg()
            },
        );
        let border = self.color(
            "--border-subtle",
            Color {
                a: 0.24,
                ..self.accent_color()
            },
        );
        let width = sidebar_width(size.width);
        container(
            self.with_theme_frame_sized(
                container(nav.padding(14).height(Length::Fill))
                    .width(width)
                    .height(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(sidebar.into()),
                        border: iced::Border {
                            color: border,
                            width: 1.0,
                            radius: 12.0.into(),
                        },
                        ..Default::default()
                    })
                    .into(),
                true,
            ),
        )
        .width(width)
        .height(Length::Fill)
        .into()
    }

    fn main(&self, size: Size) -> Element<'_, Message> {
        let header = self.page_header(size);
        let page = match self.page {
            Page::Benchmarks => self.benchmarks(size),
            Page::Freecam=>self.flight_page(),
            Page::Builds => self.builds(size),
            Page::Results => self.results(size),
            Page::Gates => self.gates(),
            Page::Settings => self.settings_page(size),
        };
        // Tall windows pin the art to the bottom-right corner; small ones end the page with it.
        let tall = size.height >= 900.0;
        let page_body: Element<_> = if matches!(self.page, Page::Benchmarks | Page::Builds)
            || (self.page == Page::Results && self.results_are_empty())
        {
            container(page)
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else if let Some(art) = (page_art_slot(self.page) == "view" && !tall)
            .then(|| self.page_illustration())
            .flatten()
        {
            // The art closes the page content instead of floating over it.
            let art = row![
                Space::new().width(Length::Fill),
                iced_image(art.clone())
                    .width(PAGE_ART_W)
                    .height(PAGE_ART_H)
                    .content_fit(ContentFit::Contain),
            ]
            .padding([0, 18]);
            scrollable(column![page, art]).id("page-scroll")
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            scrollable(page).id("page-scroll")
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };
        let body = column![header, page_body]
            .width(Length::Fill)
            .height(Length::Fill);
        if tall && page_art_slot(self.page) == "view" {
            if let Some(handle) = self.page_illustration() {
                return stack![
                    body,
                    container(
                        iced_image(handle.clone())
                            .width(PAGE_ART_W)
                            .height(PAGE_ART_H)
                            .content_fit(ContentFit::Contain),
                    )
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(iced::alignment::Horizontal::Right)
                    .align_y(iced::alignment::Vertical::Bottom)
                    .padding(18),
                ]
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
            }
        }
        body.into()
    }

    fn page_header(&self, size: Size) -> Element<'_, Message> {
        let show_art = self.show_header() && self.theme_image("header").is_some();
        let side = show_art && self.header_is_side();
        let header_h = if show_art {
            if side {
                (size.height * 0.12).clamp(86.0, 138.0)
            } else {
                self.theme_image("header")
                    .map(|handle| scenery_header_height(size, header_aspect(handle)))
                    .unwrap_or(78.0)
            }
        } else {
            78.0
        };
        let titles = column![
            text(self.page.title()).size(PAGE_TITLE_TEXT),
            text(self.page.subtitle())
                .size(PAGE_SUBTITLE_TEXT)
                .color(self.muted_color()),
        ]
        .spacing(PAGE_TITLE_GAP);
        let mut header = row![
            container(titles)
                .align_y(iced::Alignment::Center)
                .height(header_h),
            Space::new().width(Length::Fill),
        ]
        .align_y(if side {
            iced::Alignment::End
        } else {
            iced::Alignment::Center
        })
        .padding(iced::Padding {
            top: 8.0,
            right: 16.0,
            bottom: if side { 0.0 } else { 10.0 },
            left: 16.0,
        })
        .height(header_h);
        header = header.push(
            container(
                self.studio_button(text("Refresh").size(BUTTON_TEXT))
                    .on_press(Message::Refresh),
            )
            .align_y(iced::Alignment::Center)
            .height(header_h),
        );
        let framed = column![header, self.header_rule(side, header_h)].width(Length::Fill);
        if show_art && !side {
            if let Some(handle) = self.theme_image("header") {
                let art_max_w = (header_main_width(size) - HEADER_REFRESH_INSET).max(240.0);
                let panorama = self.page_spec()["headerLayout"]
                    .as_str()
                    .or_else(|| self.active_theme()["headerLayout"].as_str())
                    == Some("panorama");
                let (art_w, art_h) = if panorama {
                    panorama_size(header_aspect(handle), header_h, art_max_w)
                } else {
                    scenery_art_size(header_aspect(handle), header_h, art_max_w)
                };
                return stack![
                    container(self.header_art(handle, art_w, art_h, panorama))
                        .width(Length::Fill)
                        .height(header_h)
                        .align_x(iced::alignment::Horizontal::Right)
                        .align_y(iced::alignment::Vertical::Center)
                        .padding(iced::Padding {
                            top: 0.0,
                            right: HEADER_REFRESH_INSET,
                            bottom: 0.0,
                            left: 0.0,
                        }),
                    framed,
                ]
                .width(Length::Fill)
                .height(Length::Shrink)
                .into();
            }
        }
        if side {
            if let Some(handle) = self.theme_image("header") {
                let moonrise = self.active_theme()["id"].as_str() == Some("dora-moonrise");
                let ledge_h = header_ledge_h(header_h);
                return stack![
                    framed,
                    container(self.header_art(
                        handle,
                        side_header_width(handle, header_h),
                        header_h,
                        false,
                    ))
                    .width(Length::Fill)
                    .height(header_h + header_ledge_h(header_h))
                    .align_x(iced::alignment::Horizontal::Right)
                    .align_y(iced::alignment::Vertical::Bottom)
                    .padding(iced::Padding {
                        top: 0.0,
                        right: if moonrise { 168.0 } else { 96.0 },
                        bottom: if moonrise {
                            (ledge_h - 8.0).max(2.0)
                        } else {
                            ledge_h - 2.0
                        },
                        left: 0.0,
                    }),
                ]
                .width(Length::Fill)
                .height(Length::Shrink)
                .into();
            }
        }
        framed.into()
    }

    fn header_rule(&self, side: bool, header_h: f32) -> Element<'_, Message> {
        let accent = self.color("--accent", Color::from_rgb(0.78, 0.68, 1.0));
        if side {
            let line = container(Space::new().width(Length::Fill).height(1))
                .width(Length::Fill)
                .height(1)
                .style(move |_| container::Style {
                    background: Some(accent.into()),
                    ..Default::default()
                });
            let glass = self.color(
                "--glass-strong",
                Color {
                    a: 0.98,
                    ..self.theme_bg()
                },
            );
            let ledge_h = header_ledge_h(header_h);
            let edge = self.color("--border-subtle", Color { a: 0.28, ..accent });
            column![
                line,
                container(Space::new().width(Length::Fill).height(ledge_h))
                    .width(Length::Fill)
                    .height(ledge_h)
                    .style(move |_| container::Style {
                        background: Some(glass.into()),
                        border: iced::Border {
                            color: edge,
                            width: 0.0,
                            radius: 0.0.into(),
                        },
                        ..Default::default()
                    }),
                container(Space::new().width(Length::Fill).height(1))
                    .width(Length::Fill)
                    .height(1)
                    .style(move |_| container::Style {
                        background: Some(edge.into()),
                        ..Default::default()
                    }),
            ]
            .width(Length::Fill)
            .into()
        } else {
            let soft = self.color("--border-soft", Color { a: 0.18, ..accent });
            container(Space::new().width(Length::Fill).height(1))
                .width(Length::Fill)
                .height(1)
                .style(move |_| container::Style {
                    background: Some(soft.into()),
                    ..Default::default()
                })
                .into()
        }
    }

    fn benchmarks(&self, size: Size) -> Element<'_, Message> {
        let live = &self.data["live"];
        let kits = self.data["project"]["testKitOptions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|k| k.as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        let kit = self.data["project"]["testKit"]
            .as_str()
            .unwrap_or("Standard Kit")
            .to_string();
        let spec = hardware_spec(&self.data);
        let hardware: Element<_> = if size.width < 1000.0 {
            column![
                equal_height_row(vec![
                    self.metric_card("PROCESSOR", hardware_cpu(&spec)),
                    self.metric_card("GRAPHICS", hardware_gpu(&spec)),
                ]),
                equal_height_row(vec![
                    self.metric_card("MEMORY", hardware_memory(&spec)),
                    self.metric_card("OS", hardware_os(&spec)),
                ]),
            ]
            .spacing(8)
            .into()
        } else {
            equal_height_row(vec![
                self.metric_card("PROCESSOR", hardware_cpu(&spec)),
                self.metric_card("GRAPHICS", hardware_gpu(&spec)),
                self.metric_card("MEMORY", hardware_memory(&spec)),
                self.metric_card("OS", hardware_os(&spec)),
            ])
        };
        let setup = self.card(
            row![
                text("Runner")
                    .size(CARD_TITLE_TEXT)
                    .color(self.accent_color()),
                pick_list(kits, Some(kit.clone()), Message::SetKit).named("Runner kit")
                    .text_size(SELECT_TEXT)
                    .style(self.pick_style())
                    .menu_style(self.dropdown_menu_style()),
                if crate::kit_options::enabled(&self.data["settings"]["kit4_changes"]) {
                 text(crate::kit_options::WARNING).color(self.color("--amber",Color::WHITE))
                }else{text(kit_description(&kit))}.size(12.5).width(Length::Fill),
                self.studio_button(text("Open kit settings").size(BUTTON_TEXT))
                    .on_press(Message::KitSettings),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
        );
        let state = show(live.get("state"));
        let running = matches!(
            state.to_ascii_uppercase().as_str(),
            "RUNNING" | "LIVE" | "CAPTURING"
        );
        let status = self.card(
            column![
                text("LIVE RUN STATUS")
                    .size(CARD_TITLE_TEXT)
                    .color(self.accent_color()),
                row![
                    text(state.clone()).size(STATUS_TEXT).color(if running {
                        self.accent_color()
                    } else {
                        self.color("--text", Color::WHITE)
                    }),
                    self.status_metric("Scene", show(live.get("scene")), true),
                    self.status_metric("Elapsed", format!("{}s", show(live.get("elapsed"))), false),
                    self.status_metric("Live FPS", show(live.get("fps")), false),
                    self.status_metric("VRAM", show(live.get("vram")), false),
                    self.status_metric("Frame", show(live.get("frametime")), false),
                    self.status_metric("Draws", show(live.get("draws")), false),
                ]
                .spacing(14)
                .align_y(iced::Alignment::Center),
            ]
            .spacing(6),
        );
        let split: Element<_> = if size.width < 980.0 {
            column![self.queue_card(size), self.bench_side(size)]
                .spacing(12)
                .height(Length::Fill)
                .into()
        } else {
            row![self.queue_card(size), self.bench_side(size)]
                .spacing(12)
                .height(Length::Fill)
                .into()
        };
        column![hardware, setup, status, split]
            .spacing(12)
            .padding(16)
            .height(Length::Fill)
            .into()
    }

    fn queue_card(&self, size: Size) -> Element<'_, Message> {
        let mut queue = column![text("Run Queue")
            .size(CARD_TITLE_TEXT)
            .color(self.accent_color())]
        .spacing(8)
        .height(Length::Fill);
        let rows = self.data["queue"].as_array().cloned().unwrap_or_default();
        if rows.is_empty() {
            let mut empty = row![].spacing(16).align_y(iced::Alignment::Center);
            if let Some(handle) = self
                .theme_image("seated")
                .or_else(|| self.page_illustration())
            {
                let art = if size.height < 800.0 || size.width < 1100.0 {
                    180.0
                } else {
                    280.0
                };
                empty = empty.push(
                    iced_image(fit_handle(handle.clone(), art as u32, art as u32))
                        .width(art)
                        .height(art)
                        .content_fit(ContentFit::Contain),
                );
            }
            empty = empty.push(
                column![
                    text("Your run queue is empty").size(14),
                    text("Add a build to choose a profile and start benchmarking.")
                        .size(CARD_SUB_TEXT),
                    row![
                        self.studio_button(text("Open Builds").size(BUTTON_TEXT))
                            .on_press(Message::Show(Page::Builds)),
                        self.studio_button(text("+ Add build").size(BUTTON_TEXT))
                            .on_press(Message::OpenAddBuild),
                    ]
                    .spacing(8),
                ]
                .spacing(8)
                .align_x(iced::Alignment::Center),
            );
            let empty_fill = self.color(
                "--surface",
                Color {
                    a: 0.08,
                    ..Color::WHITE
                },
            );
            let empty_border = self.color(
                "--border",
                Color {
                    a: 0.24,
                    ..self.color("--accent", Color::from_rgb(0.75, 0.71, 1.0))
                },
            );
            queue = queue.push(
                container(empty)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill)
                    .padding(12)
                    .style(move |_| container::Style {
                        background: Some(empty_fill.into()),
                        border: iced::Border {
                            color: empty_border,
                            width: 1.0,
                            radius: 10.0.into(),
                        },
                        ..Default::default()
                    }),
            );
        } else {
            queue = queue.push(text("Select rows to reorder, pause, remove or run.").size(12));
            // The header is inset like a row button's content, so both share column edges.
            queue = queue.push(
                container(queue_columns(
                    "",
                    ["Build", "Commit/Tag", "Test Kit", "Profile", "Status"].map(String::from),
                ))
                .padding([0.0, QUEUE_ROW_INSET]),
            );
            for item in &rows {
                let id = item["id"].as_str().unwrap_or("").to_string();
                let selected = self.queue_selected.contains(&id);
                let field = |key: &str| item[key].as_str().unwrap_or("").to_string();
                let profile = match item["profile"].as_str() {
                    Some("series-x") => "Series X",
                    Some("series-s") => "Series S",
                    _ => "Both",
                };
                let mut status = field("status");
                let result = field("lastResult");
                if !result.is_empty() {
                    status = format!("{status}  {result}");
                }
                let cells = queue_columns(
                    if selected { "[x]" } else { "[ ]" },
                    [
                        field("name"),
                        short_ref(&field("revision")),
                        field("testKit"),
                        profile.to_string(),
                        status,
                    ],
                );
                queue = queue.push(
                    self.quiet_button(cells, selected)
                        .padding([8.0, QUEUE_ROW_INSET])
                        .width(Length::Fill)
                        .on_press(Message::ToggleQueue(id)),
                );
            }
        }
        let running = self.data["live"]["running"].as_bool().unwrap_or(false);
        // Tools for the selected rows only appear once something is selected.
        let selection = !rows.is_empty() && !self.selected_queue().is_empty();
        if selection {
            let tool = |label: &'static str, message: Message| {
                self.quiet_button(text(label).size(BUTTON_TEXT), false)
                    .on_press(message)
            };
            queue = queue.push(
                row![
                    tool("Run Selected", Message::QueueRunSelected),
                    tool("Up", Message::QueueUp),
                    tool("Down", Message::QueueDown),
                    tool("Pause / Resume", Message::QueuePause),
                    tool("Duplicate selected", Message::QueueDuplicate),
                    tool("Remove", Message::QueueRemove),
                ]
                .spacing(6)
                .wrap(),
            );
            queue = queue.push(
                row![
                    text("Change to").size(BUTTON_TEXT),
                    pick_list(
                        vec!["both".into(), "series-s".into(), "series-x".into()],
                        Some(self.queue_profile.clone()),
                        Message::QueueProfile
                    )
                    .named("Console profile for selected rows")
                    .text_size(SELECT_TEXT)
                    .style(self.pick_style())
                    .menu_style(self.dropdown_menu_style()),
                    pick_list(
                        vec!["standard".into(), "kit3".into()],
                        Some(self.queue_kit.clone()),
                        Message::QueueKit
                    )
                    .named("Test kit for selected rows")
                    .text_size(SELECT_TEXT)
                    .style(self.pick_style())
                    .menu_style(self.dropdown_menu_style()),
                    tool("Apply to selected", Message::QueueEdit),
                ]
                .spacing(6)
                .align_y(iced::Alignment::Center),
            );
        }
        if queue_shows_actions(rows.is_empty(), running) {
            let mut actions = row![self
                .studio_button(text("Run Queue").size(REGULAR_BUTTON_TEXT))
                .on_press(Message::QueueRunAll)]
            .spacing(6);
            if running {
                actions = actions.push(
                    self.quiet_button(text("Abort").size(REGULAR_BUTTON_TEXT), false)
                        .on_press(Message::Abort),
                );
            }
            queue = queue.push(actions);
        }
        container(self.card(queue))
            .height(Length::Fill)
            .width(Length::FillPortion(3))
            .into()
    }

    fn bench_side(&self, size: Size) -> Element<'_, Message> {
        let console = if self.logs.is_empty() {
            "Runner output will stream here.".to_string()
        } else {
            self.logs.join("\n")
        };
        let results = &self.data["results"];
        let history = results["history"].as_array().cloned().unwrap_or_default();
        let last = history.last();
        let avg = results["screen"]["results"]["Average FPS"]
            .as_f64()
            .or_else(|| last.and_then(|row| row["capture"].as_f64()));
        let p99 = last.and_then(|row| row["p99"].as_f64());
        let gates = &results["gates"];
        let dots = ["G1", "G2", "G3", "G4", "Item5"]
            .into_iter()
            .map(|key| {
                let raw = gates[key]["status"]
                    .as_str()
                    .or_else(|| gates[key].as_str())
                    .unwrap_or("-");
                format!("{key} {}", display_gate_status(key, raw))
            })
            .collect::<Vec<_>>()
            .join("   ");
        container(
            column![
                self.card_fill(
                    column![
                        if size.width < 1280.0 {
                            Element::from(
                                column![
                                    row![
                                        text("Live Console")
                                            .size(CARD_TITLE_TEXT)
                                            .color(self.accent_color()),
                                        Space::new().width(Length::Fill),
                                        self.studio_button(
                                            text("Open Logs Folder").size(BUTTON_TEXT)
                                        )
                                        .on_press(Message::OpenLogs),
                                    ]
                                    .align_y(iced::Alignment::Center),
                                    text("run:log").size(12).color(self.muted_color()),
                                ]
                                .spacing(4),
                            )
                        } else {
                            Element::from(
                                row![
                                    text("Live Console")
                                        .size(CARD_TITLE_TEXT)
                                        .color(self.accent_color()),
                                    Space::new().width(Length::Fill),
                                    text("run:log").size(12),
                                    self.studio_button(text("Open Logs Folder").size(BUTTON_TEXT))
                                        .on_press(Message::OpenLogs),
                                ]
                                .spacing(8)
                                .align_y(iced::Alignment::Center),
                            )
                        },
                        container(scrollable(text(console).size(13)).height(Length::Fill))
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .padding(10)
                            .clip(true)
                            .style({
                                let fill = self.color(
                                    "--surface",
                                    Color {
                                        a: 0.08,
                                        ..Color::WHITE
                                    },
                                );
                                let border = self.color(
                                    "--border",
                                    Color {
                                        a: 0.24,
                                        ..self.accent_color()
                                    },
                                );
                                move |_| container::Style {
                                    background: Some(fill.into()),
                                    border: iced::Border {
                                        color: border,
                                        width: 1.0,
                                        radius: 10.0.into(),
                                    },
                                    ..Default::default()
                                }
                            }),
                    ]
                    .spacing(8)
                    .height(Length::Fill),
                ),
                self.card(
                    column![
                        row![
                            text("Recent Run")
                                .size(CARD_TITLE_TEXT)
                                .color(self.accent_color()),
                            Space::new().width(Length::Fill),
                            self.studio_button(text("View Results").size(CARD_SUB_TEXT))
                                .on_press(Message::Show(Page::Results)),
                        ],
                        row![
                            column![
                                text("Avg FPS").size(12.5).color(self.muted_color()),
                                text(avg.map(|v| format!("{v:.0}")).unwrap_or_else(|| "-".into()))
                                    .size(19)
                                    .color(self.accent_color())
                            ],
                            column![
                                text("P99").size(12.5).color(self.muted_color()),
                                text(p99.map(|v| format!("{v} ms")).unwrap_or_else(|| "-".into()))
                                    .size(19)
                            ],
                        ]
                        .spacing(24),
                        text(dots).size(12),
                    ]
                    .spacing(8),
                ),
            ]
            .spacing(12)
            .height(Length::Fill),
        )
        .width(Length::FillPortion(2))
        .height(Length::Fill)
        .into()
    }

    fn builds(&self, size: Size) -> Element<'_, Message> {
        let entries = self.catalog_entries();
        let visible: Vec<_> = entries
            .iter()
            .filter(|entry| self.catalog_visible(entry))
            .collect();
        let mut rows = column![].spacing(0);
        if visible.is_empty() {
            rows = rows.push(
                container(
                    text("No builds or catalog entries match this view.").size(CARD_SUB_TEXT),
                )
                .padding(12)
                .width(Length::Fill),
            );
        }
        for entry in &visible {
            rows = rows.push(self.catalog_row(entry));
        }
        let search = text_input("Search builds and catalog", &self.catalog_search)
            .size(12)
            .id(CATALOG_SEARCH_ID)
            .named("Search builds and catalog")
            .on_input(Message::Search)
            .width(Length::Fill);
        let filter = pick_list(
            vec![
                "All".to_string(),
                "Not added".to_string(),
                "Added".to_string(),
            ],
            Some(filter_label(&self.catalog_filter).to_string()),
            |label: String| Message::Filter(filter_value(&label).into()),
        )
        .text_size(SELECT_TEXT)
        .named("Catalog filter")
        .style(self.pick_style())
        .menu_style(self.dropdown_menu_style());
        let toolbar: Element<_> = if size.width < 1280.0 {
            column![
                row![
                    row![
                        text("Build Catalog")
                            .size(CARD_TITLE_TEXT)
                            .color(self.accent_color()),
                        text(format!("{}/{}", visible.len(), entries.len()))
                            .size(CARD_SUB_TEXT)
                            .color(self.muted_color()),
                    ]
                    .spacing(6)
                    .align_y(iced::Alignment::End),
                    Space::new().width(Length::Fill),
                    search,
                    filter,
                ]
                .spacing(6)
                .align_y(iced::Alignment::Center),
                row![
                    self.studio_button(text("Refresh").size(BUTTON_TEXT))
                        .on_press(Message::Refresh),
                    self.studio_button(text("+ Add Build").size(BUTTON_TEXT))
                        .on_press(Message::OpenAddBuild),
                    self.studio_button(text("Import Local").size(BUTTON_TEXT))
                        .on_press(Message::ImportLocal(false)),
                    self.studio_button(text("Add selected").size(BUTTON_TEXT))
                        .on_press(Message::CatalogAdd),
                    self.studio_button(text("Add & queue selected").size(BUTTON_TEXT))
                        .on_press(Message::CatalogQueue),
                ]
                .spacing(6),
            ]
            .spacing(6)
            .into()
        } else {
            row![
                row![
                    text("Build Catalog")
                        .size(CARD_TITLE_TEXT)
                        .color(self.accent_color()),
                    text(format!("{}/{}", visible.len(), entries.len()))
                        .size(CARD_SUB_TEXT)
                        .color(self.muted_color()),
                ]
                .spacing(6)
                .align_y(iced::Alignment::End),
                Space::new().width(Length::Fill),
                search,
                filter,
                self.studio_button(text("Refresh").size(BUTTON_TEXT))
                    .on_press(Message::Refresh),
                self.studio_button(text("+ Add Build").size(BUTTON_TEXT))
                    .on_press(Message::OpenAddBuild),
                self.studio_button(text("Import Local").size(BUTTON_TEXT))
                    .on_press(Message::ImportLocal(false)),
                self.studio_button(text("Add selected").size(BUTTON_TEXT))
                    .on_press(Message::CatalogAdd),
                self.studio_button(text("Add & queue selected").size(BUTTON_TEXT))
                    .on_press(Message::CatalogQueue),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center)
            .into()
        };
        let catalog = self.card(
            column![
                toolbar,
                self.catalog_columns(),
                scrollable(rows).height(Length::Fill),
            ]
            .spacing(8)
            .height(Length::Fill),
        );
        let mut page = column![container(catalog).height(Length::Fill).width(Length::Fill)]
            .spacing(12)
            .padding(16)
            .height(Length::Fill);
        if self.data["settings"]["hasManifest"]
            .as_bool()
            .unwrap_or(false)
        {
            page = page.push(
                self.card(
                    column![row![
                        text("Custom kit")
                            .size(CARD_TITLE_TEXT)
                            .color(self.accent_color()),
                        Space::new().width(Length::Fill),
                        self.studio_button(text("Build project").size(BUTTON_TEXT))
                            .on_press(Message::BuildCustom),
                        self.studio_button(text("Run custom benchmarks").size(BUTTON_TEXT))
                            .on_press(Message::RunCustom),
                    ]
                    .spacing(6)
                    .align_y(iced::Alignment::Center),]
                    .spacing(8),
                ),
            );
        }
        page = page.push(self.build_history_card());
        page.into()
    }

    /// The sidebar's build progress, shown only while a build is running.
    fn build_progress_card(&self) -> Option<Element<'_, Message>> {
        let live = &self.data["live"];
        if live["state"] != "BUILDING" {
            return None;
        }
        let progress = live["progress"].as_f64().unwrap_or(0.0) as f32;
        Some(
            column![
                text(format!("Building {}", live["label"].as_str().unwrap_or(""))).size(12),
                iced::widget::progress_bar(0.0..=1.0, progress).girth(8),
                text(live["progressText"].as_str().unwrap_or("").to_string()).size(11),
            ]
            .spacing(4)
            .width(Length::Fill)
            .align_x(iced::Alignment::Center)
            .into(),
        )
    }

    fn catalog_columns(&self) -> Element<'_, Message> {
        let columns = row![
            text("").width(28),
            text("BUILD")
                .size(TABLE_HEAD_TEXT)
                .color(self.accent_color())
                .width(Length::FillPortion(2)),
            text("SOURCE / PATH")
                .size(TABLE_HEAD_TEXT)
                .color(self.accent_color())
                .width(Length::FillPortion(3)),
            text("REF")
                .size(TABLE_HEAD_TEXT)
                .color(self.accent_color())
                .width(80),
            text("GPU")
                .size(TABLE_HEAD_TEXT)
                .color(self.accent_color())
                .width(90),
            text("STATUS")
                .size(TABLE_HEAD_TEXT)
                .color(self.accent_color())
                .width(110),
            text("ACTIONS")
                .size(TABLE_HEAD_TEXT)
                .color(self.accent_color())
                .width(Length::FillPortion(2)),
        ]
        .spacing(8);
        container(columns).max_width(CATALOG_COLUMNS_MAX).into()
    }

    fn build_history_card(&self) -> Element<'_, Message> {
        let logs = self.data["buildHistory"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut history = column![text("Build history")
            .size(CARD_TITLE_TEXT)
            .color(self.accent_color())]
        .spacing(6);
        if logs.is_empty() {
            let mut empty =
                stack![
                    container(text("No builds recorded for this kit").size(CARD_SUB_TEXT))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(iced::alignment::Horizontal::Center)
                        .align_y(iced::alignment::Vertical::Center),
                ]
                .width(Length::Fill)
                .height(Length::Fill);
            if page_art_slot(Page::Builds) == "history" {
                if let Some(handle) = self.page_illustration() {
                    empty = empty.push(
                        container(
                            iced_image(handle.clone())
                                .width(PAGE_ART_W)
                                .height(PAGE_ART_H)
                                .content_fit(ContentFit::Contain),
                        )
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(iced::alignment::Horizontal::Right)
                        .align_y(iced::alignment::Vertical::Bottom)
                        .padding(8),
                    );
                }
            }
            history = history.push(container(empty).height(160).width(Length::Fill));
        } else {
            for log in logs {
                history = history.push(text(log.as_str().unwrap_or("").to_string()).size(12));
            }
        }
        self.card(history)
    }

    fn results_are_empty(&self) -> bool {
        self.data["results"]["runs"]
            .as_array()
            .map(|rows| rows.is_empty())
            .unwrap_or(true)
            && self.data["results"]["history"]
                .as_array()
                .map(|rows| rows.is_empty())
                .unwrap_or(true)
    }

    fn catalog_row(&self, entry: &CatalogEntry) -> Element<'_, Message> {
        let select: Element<_> = if !entry.added && !entry.blocked {
            let slug = entry.select_slug.clone();
            checkbox(self.catalog_selected.contains(&entry.select_slug))
                .on_toggle(move |_| Message::ToggleCatalog(slug.clone()))
                .named(format!("Select {}", entry.name))
                .into()
        } else {
            checkbox(false).named(format!("Select {}", entry.name)).into()
        };
        let mut actions = row![].spacing(4);
        let mut heap = column![];
        if let Some(card) = &entry.card {
            let build = card["slug"].as_str().unwrap_or_default().to_owned();
            let options = ["NVIDIA Auto", "1024 MB", "2048 MB"];
            let current = match card["nvidia_heap_mb"].as_u64() {
                Some(1024) => options[1],
                Some(2048) => options[2],
                _ => options[0],
            };
            heap = heap.push(
                pick_list(options, Some(current), move |choice| {
                    Message::HeapProfile(
                        build.clone(),
                        match choice {
                            "1024 MB" => Some(1024),
                            "2048 MB" => Some(2048),
                            _ => None,
                        },
                    )
                })
                .named(format!("NVIDIA heap for {}", entry.name))
                .text_size(12)
                .style(self.pick_style())
                .menu_style(self.dropdown_menu_style()),
            );
            let slug = card["slug"].as_str().unwrap_or("").to_string();
            if !entry.blocked {
                if card["needsLauncherRepair"] == true {
                    actions = actions.push(
                        self.studio_button(text("Repair launcher").size(BUTTON_TEXT))
                            .on_press(Message::Build(slug.clone())),
                    );
                }
                if entry.can_run {
                    actions = actions.push(
                        self.studio_button(text("Run").size(BUTTON_TEXT))
                            .on_press(Message::RunBuild(slug.clone())),
                    );
                    if !card["queued"].as_bool().unwrap_or(false) {
                        actions = actions.push(
                            self.studio_button(text("Queue").size(BUTTON_TEXT))
                                .on_press(Message::Enqueue(slug.clone())),
                        );
                    }
                } else {
                    actions = actions.push(
                        self.studio_button(text("Build").size(BUTTON_TEXT))
                            .on_press(Message::Build(slug.clone())),
                    );
                }
            }
            actions = actions
                .push(
                    self.studio_button(text("Folder").size(BUTTON_TEXT))
                        .on_press(Message::OpenBuild(slug.clone())),
                )
                .push(
                    self.studio_button(text("Delete").size(BUTTON_TEXT))
                        .on_press(Message::DeleteBuild(slug)),
                );
        } else if entry.added {
            actions = actions.push(
                self.studio_button(text("Delete").size(BUTTON_TEXT))
                    .on_press(Message::DeleteBuild(entry.select_slug.clone())),
            );
        } else {
            actions = actions.push(text("-").size(12));
        }
        let columns = container(
            row![
                container(select).width(28),
                column![
                    text(entry.name.clone()).size(14),
                    text(entry.slug.clone()).size(12),
                    heap,
                ]
                .width(Length::FillPortion(2)),
                text(ellipsize(&entry.source, 42))
                    .size(CARD_SUB_TEXT)
                    .width(Length::FillPortion(3)),
                text(short_ref(&entry.reference)).size(12).width(80),
                text(entry.gpu.clone()).size(12).width(90),
                text(entry.status.clone()).size(CARD_SUB_TEXT).width(110),
                actions.width(Length::FillPortion(2)).wrap(),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
        )
        .max_width(CATALOG_COLUMNS_MAX);
        container(columns)
        .padding([8, 4])
        .width(Length::Fill)
        .style(|_| container::Style {
            border: iced::Border {
                color: Color {
                    a: 0.12,
                    ..Color::from_rgb(0.75, 0.71, 1.0)
                },
                width: 1.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        })
        .into()
    }

    fn results(&self, size: Size) -> Element<'_, Message> {
        let runs = self.data["results"]["runs"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let history = self.data["results"]["history"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if runs.is_empty() && history.is_empty() {
            let empty = column![
                text("No recorded results yet")
                    .size(CARD_TITLE_TEXT)
                    .color(self.accent_color()),
                text("Complete a benchmark to compare frame rates and review run details.")
                    .size(CARD_SUB_TEXT),
                column![
                    self.studio_button(text("Open run queue").size(REGULAR_BUTTON_TEXT))
                        .on_press(Message::Show(Page::Benchmarks)),
                    self.studio_button(text("Import ZIP").size(REGULAR_BUTTON_TEXT))
                        .on_press(Message::ImportZip),
                ]
                .spacing(10)
                .align_x(iced::Alignment::Center),
            ]
            .spacing(8)
            .align_x(iced::Alignment::Center);
            let mut layers = stack![container(empty)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(iced::alignment::Horizontal::Center)
                .align_y(iced::alignment::Vertical::Center)]
            .width(Length::Fill)
            .height(Length::Fill);
            if page_art_slot(Page::Results) == "empty" {
                if let Some(handle) = self.page_illustration() {
                    layers = layers.push(
                        container(
                            iced_image(handle.clone())
                                .width(PAGE_ART_W)
                                .height(PAGE_ART_H)
                                .content_fit(ContentFit::Contain),
                        )
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(iced::alignment::Horizontal::Right)
                        .align_y(iced::alignment::Vertical::Bottom)
                        .padding(8),
                    );
                }
            }
            return container(self.card(container(layers).height(Length::Fill)))
                .padding(16)
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        }
        let mut page = column![].spacing(10);
        if let Some(run) = self.selected_run() {
            let labels: Vec<String> = runs
                .iter()
                .map(|item| item["label"].as_str().unwrap_or("").to_string())
                .collect();
            let current = run["label"].as_str().unwrap_or("").to_string();
            let zip = run["zip_path"].as_str().unwrap_or("").to_string();
            page = page.push(self.card({
                let compact = size.width < 1280.0;
                let picker = pick_list(labels, Some(current), |label| {
                    let id = self.data["results"]["runs"]
                        .as_array()
                        .and_then(|rows| {
                            rows.iter()
                                .find(|run| run["label"].as_str() == Some(label.as_str()))
                        })
                        .and_then(|run| run["id"].as_str())
                        .unwrap_or("")
                        .to_string();
                    Message::SelectRun(id)
                })
                .text_size(SELECT_TEXT)
                .named("Imported run")
                .style(self.pick_style())
                .menu_style(self.dropdown_menu_style());
                let picker = if compact {
                    picker.width(Length::Fill)
                } else {
                    picker
                };
                let retry = heap_retry_note(run)
                    .map(|note| format!(" · {HEAP_RETRY_BADGE} · {note}"))
                    .unwrap_or_default();
                let title = text(format!("Imported runs ({}){retry}", runs.len()))
                    .size(CARD_TITLE_TEXT)
                    .color(self.accent_color());
                let buttons = row![
                    self.studio_button(text("Open ZIP").size(REGULAR_BUTTON_TEXT))
                        .on_press_maybe((!zip.is_empty()).then(|| Message::OpenZip(zip.clone()))),
                    self.studio_button(text("Open Results Folder").size(REGULAR_BUTTON_TEXT))
                        .on_press_maybe((!zip.is_empty()).then_some(Message::OpenZipFolder(zip))),
                    self.studio_button(text("Import ZIP").size(REGULAR_BUTTON_TEXT))
                        .on_press(Message::ImportZip),
                    self.studio_button(text("Export CSV").size(REGULAR_BUTTON_TEXT))
                        .on_press(Message::ExportCsv),
                    self.studio_button(text("Export PNG").size(REGULAR_BUTTON_TEXT))
                        .on_press_maybe((run["hasPng"] == true).then_some(Message::ExportPng)),
                ]
                .spacing(6);
                if compact {
                    Element::from(
                        column![
                            row![title, picker]
                                .spacing(10)
                                .align_y(iced::Alignment::Center),
                            buttons,
                        ]
                        .spacing(8),
                    )
                } else {
                    Element::from(
                        row![title, picker, buttons]
                            .spacing(10)
                            .align_y(iced::Alignment::Center),
                    )
                }
            }));
            page = page.push(self.run_detail(run, size));
            page = page.push(self.comparison_chart(run, &runs));
            page = page.push(row![self
                .studio_button(text("Show capture timelines").size(REGULAR_BUTTON_TEXT))
                .on_press(Message::ShowTraces),]);
            if !self.traces.is_empty() {
                page = page.push(text(&self.traces).size(11.5));
            }
            page = page.push(self.ranking(&runs, run));
        }
        if !history.is_empty() {
            let mut table = column![text("Historical Comparison")
                .size(CARD_TITLE_TEXT)
                .color(self.accent_color())]
            .spacing(4);
            table = table.push(text("Result   Scope   Pass   Status   Gate   Capture FPS   Game FPS   P99 ms   RAM MiB").size(TABLE_HEAD_TEXT).color(self.accent_color()));
            for row in history.iter().rev() {
                table = table.push(
                    text(format!(
                        "{}   {}   {}   {}   {}   {}   {}   {}   {}",
                        row["label"].as_str().unwrap_or(""),
                        row["scope"].as_str().unwrap_or(""),
                        row["pass"].as_str().unwrap_or(""),
                        row["status"].as_str().unwrap_or(""),
                        row["gateOverall"].as_str().unwrap_or("-"),
                        show(row.get("capture")),
                        show(row.get("game")),
                        show(row.get("p99")),
                        show(row.get("ram")),
                    ))
                    .size(TABLE_BODY_TEXT),
                );
            }
            page = page.push(self.card(table));
        }
        page.padding(16).into()
    }

    fn run_detail(&self, run: &Value, size: Size) -> Element<'_, Message> {
        let screen = &run["screen"];
        if screen.as_object().map(|obj| obj.is_empty()).unwrap_or(true) {
            return self.card(
                column![
                    text(run["label"].as_str().unwrap_or("Run").to_string())
                        .size(CARD_TITLE_TEXT)
                        .color(self.accent_color()),
                    text(format!(
                        "{} · {}",
                        run["status"]
                            .as_str()
                            .unwrap_or("No pass summary available"),
                        run["importPath"].as_str().unwrap_or("Unknown path")
                    ))
                    .size(CARD_SUB_TEXT),
                ]
                .spacing(6),
            );
        }
        let res = &screen["results"];
        // Results on the left at a fixed share, settings right beside it and capped, so a
        // wide window never leaves labels and values far apart.
        let avail = (size.width - sidebar_width(size.width) - 90.0).max(400.0);
        let left_width = (avail * 0.55).clamp(340.0, 640.0);
        let right_width = (avail - left_width - 12.0).clamp(220.0, 420.0);
        // Let illustrated results use spare space without displacing the pass chart.
        let spare = avail - left_width - right_width - 80.0;
        let left_width = if self.page_illustration().is_some() && left_width >= 640.0 {
            let reserved = if spare >= 400.0 { 400.0 } else { 0.0 };
            left_width + (spare - reserved).clamp(0.0, 56.0)
        } else {
            left_width
        };
        let mut stats = Vec::new();
        for (label, key) in [
            ("Min FPS", "Min FPS"),
            ("Max FPS", "Max FPS"),
            ("1% Low FPS", "1% Low FPS"),
            ("0.1% Low FPS", "0.1% Low FPS"),
            ("Time (s)", "Time"),
            ("Number of Frames", "Number of Frames"),
        ] {
            stats.push(self.shaded_stat(label, show(res.get(key))));
        }
        // Six boxes in one row are too narrow in small windows: use two rows of three.
        let stats: Element<_> = if left_width < 600.0 {
            let mut first = stats;
            let second = first.split_off(3);
            column![equal_height_row(first), equal_height_row(second)]
                .spacing(8)
                .into()
        } else {
            equal_height_row(stats)
        };
        let mut results_col = column![
            text("Results")
                .size(CARD_TITLE_TEXT)
                .color(self.accent_color()),
            text(show(res.get("Average FPS"))).size(38),
            text("Average FPS")
                .size(CARD_SUB_TEXT)
                .color(self.muted_color()),
            stats,
            text("Per-Pass Breakdown")
                .size(CARD_TITLE_TEXT)
                .color(self.accent_color()),
        ]
        .spacing(6)
        .width(Length::Fill);
        if let Some(passes) = res["Per-Pass Breakdown"].as_array() {
            if passes.is_empty() {
                results_col =
                    results_col.push(text("No pass breakdown for this selection.").size(12));
            }
            let mut names = Vec::new();
            for name in passes
                .iter()
                .filter_map(|p| p["pass"].as_str())
                .filter(|n| !n.is_empty())
            {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            let current = self.pass_filter.as_deref().filter(|n| names.contains(n));
            if names.len() > 1 {
                let mut tabs = row![self
                    .studio_button(text("All passes").size(12))
                    .on_press_maybe(current.map(|_| Message::SelectPass(None)))]
                .spacing(5);
                for name in names {
                    tabs = tabs.push(
                        self.studio_button(text(name.to_owned()).size(12))
                            .on_press_maybe(
                                (Some(name) != current)
                                    .then(|| Message::SelectPass(Some(name.to_owned()))),
                            ),
                    );
                }
                results_col = results_col.push(tabs.wrap());
            }
            for pass in passes {
                if current.is_some_and(|n| pass["pass"] != n) {
                    continue;
                }
                // Name in the accent, then "label value" pairs with the label dimmed.
                let mut line = row![text(pass["pass"].as_str().unwrap_or("").to_string())
                    .size(CARD_SUB_TEXT)
                    .color(self.accent_color())]
                .spacing(14);
                for (name, key, unit) in [
                    ("avg", "avgFps", " FPS"),
                    ("min", "minFps", ""),
                    ("max", "maxFps", ""),
                    ("1%", "low1Fps", ""),
                    ("0.1%", "low01Fps", ""),
                    ("frames", "frames", ""),
                    ("time", "timeSec", "s"),
                ] {
                    line = line.push(
                        row![
                            text(name).size(CARD_SUB_TEXT).color(self.muted_color()),
                            text(format!("{}{unit}", show(pass.get(key)))).size(CARD_SUB_TEXT),
                        ]
                        .spacing(4),
                    );
                }
                line = line.push(
                    text(pass["status"].as_str().unwrap_or("").to_string())
                        .size(CARD_SUB_TEXT)
                        .color(self.color("--green", Color::from_rgb(0.47, 0.88, 0.76))),
                );
                results_col = results_col.push(line.wrap());
            }
        } else {
            results_col = results_col.push(text("No pass breakdown for this selection.").size(12));
        }
        let specs = column![
            text("System Specification")
                .size(CARD_TITLE_TEXT)
                .color(self.accent_color()),
            self.kv_list(&screen["systemSpecification"])
        ]
        .spacing(6)
        .width(Length::Fill);
        let mut details = row![specs].spacing(12).align_y(iced::Alignment::End);
        if left_width >= 420.0 + PAGE_ART_W + 12.0 {
            if let Some(handle) = self.page_illustration() {
                details = details.push(
                    iced_image(handle.clone())
                        .width(PAGE_ART_W)
                        .height(PAGE_ART_H)
                        .content_fit(ContentFit::Contain),
                );
            }
        }
        results_col = results_col.push(details);
        let mut settings_col = column![text("Settings & RT Lock")
            .size(CARD_TITLE_TEXT)
            .color(self.accent_color())]
        .spacing(6)
        .width(Length::Fill);
        settings_col = settings_col.push(self.kv_list(&screen["settings"]));
        if screen["frameGeneration"]
            .as_object()
            .is_some_and(|obj| !obj.is_empty())
        {
            settings_col = settings_col
                .push(text("Frame Generation").size(12))
                .push(self.kv_list(&screen["frameGeneration"]));
        }
        if screen["resolutionScaling"]
            .as_object()
            .is_some_and(|obj| !obj.is_empty())
        {
            settings_col = settings_col
                .push(text("Resolution Scaling").size(12))
                .push(self.kv_list(&screen["resolutionScaling"]));
        }
        if screen["rayTracing"]
            .as_object()
            .is_some_and(|obj| !obj.is_empty())
        {
            settings_col = settings_col
                .push(Space::new().height(6))
                .push(
                    text("Ray Tracing")
                        .size(CARD_SUB_TEXT)
                        .color(self.accent_color()),
                )
                .push(self.kv_list(&screen["rayTracing"]));
        }
        let strip = &screen["integrityGateStrip"];
        column![
            self.card(
                column![
                    text(
                        screen["runId"]
                            .as_str()
                            .or_else(|| run["label"].as_str())
                            .unwrap_or("Benchmark Result")
                            .to_string()
                    )
                    .size(CARD_TITLE_TEXT).color(self.accent_color()),
                    text(format!(
                        "{}  {}  {}",
                        run["kit"].as_str().unwrap_or(""),
                        run["profile"].as_str().unwrap_or(""),
                        run["date"].as_str().unwrap_or(""),
                    ))
                    .size(TABLE_BODY_TEXT),
                    {
                        let mut columns = row![
                            container(results_col).width(Length::Fixed(left_width)),
                            container(settings_col).width(Length::Fixed(right_width)),
                        ]
                        .spacing(40);
                        // The graph only appears when the window leaves room beside the settings.
                        let free = avail - left_width - right_width - 80.0;
                        if free >= 400.0 {
                            columns = columns.push(self.pass_chart(run, res));
                        }
                        columns
                    },
                ]
                .spacing(8),
            ),
            self.card(
                row![
                    text("GPU Memory (MB)").size(CARD_SUB_TEXT).width(Length::Fill),
                    text(show(screen["systemSpecification"].get("GPU Memory (MB)"))).size(CARD_SUB_TEXT),
                ]
                .align_y(iced::Alignment::Center),
            ),
            self.card(
                column![
                    text("Integrity Gate Strip")
                        .size(CARD_TITLE_TEXT)
                        .color(self.accent_color()),
                    text(format!(
                        "G1: {}    G2: {}    G3: {}    G4: {}    Item 5: {}    consoleValuesHeld: {}",
                        display_gate_status("G1", strip["G1"].as_str().unwrap_or("-")),
                        display_gate_status("G2", strip["G2"].as_str().unwrap_or("-")),
                        display_gate_status("G3", strip["G3"].as_str().unwrap_or("-")),
                        display_gate_status("G4", strip["G4"].as_str().unwrap_or("-")),
                        display_gate_status("Item5", strip["Item 5"].as_str().unwrap_or("-")),
                        show(strip.get("consoleValuesHeld")),
                    ))
                    .size(12),
                ]
                .spacing(6),
            ),
        ]
        .spacing(10)
        .into()
    }

    /// One graph of the whole run: FPS over time with pass bands, the average and low lines,
    /// and game memory on a second axis. Built from the capture CSVs inside the result ZIP.
    fn pass_chart(&self, run: &Value, res: &Value) -> Element<'_, Message> {
        let title = text("FPS over time")
            .size(CARD_TITLE_TEXT)
            .color(self.accent_color());
        let Some(data) = self.graph_for(run, res) else {
            return column![
                title,
                text("No capture timeline in this result ZIP.")
                    .size(CARD_SUB_TEXT)
                    .color(self.muted_color()),
            ]
            .spacing(6)
            .width(Length::Fill)
            .into();
        };
        let summary = "Frame rate over time. The averages and lows are listed with the run results.";
        let chart = RunGraph {
            data,
            fps: self.accent_color(),
            average: self.color("--green", Color::from_rgb(0.47, 0.88, 0.76)),
            low1: self.color("--amber", Color::from_rgb(1.0, 0.84, 0.55)),
            low01: self.color("--red", Color::from_rgb(1.0, 0.57, 0.66)),
            memory: Color {
                a: 0.8,
                ..self.color("--text", Color::WHITE)
            },
            vram: self.color("--pink", Color::from_rgb(0.95, 0.6, 0.85)),
            text: self.color("--text", Color::WHITE),
            muted: self.muted_color(),
        };
        column![
            title,
            Accessible::new(
                canvas::Canvas::new(chart)
                    .width(Length::Fill)
                    .height(Length::Fixed(400.0)),
                Kind::Image,
                Some(summary.into()),
                true,
            ),
        ]
        .spacing(6)
        .width(Length::Fill)
        .into()
    }

    /// The capture series of one run, cached until the ZIP changes.
    fn graph_for(&self, run: &Value, res: &Value) -> Option<Arc<GraphData>> {
        let zip = run["zip_path"].as_str().filter(|path| !path.is_empty())?;
        let stamp = std::fs::metadata(zip)
            .ok()
            .map(|meta| {
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|age| age.as_secs())
                    .unwrap_or(0);
                format!("{}:{modified}", meta.len())
            })
            .unwrap_or_default();
        let key = format!("{zip}|{stamp}");
        let mut cache = self.graph_cache.lock().ok()?;
        if let Some((cached_key, data)) = cache.as_ref() {
            if *cached_key == key {
                return data.clone();
            }
        }
        let data = load_graph_data(zip, res).map(Arc::new);
        *cache = Some((key, data.clone()));
        data
    }

    fn kv_list(&self, value: &Value) -> Element<'_, Message> {
        let mut list = column![].spacing(4);
        if let Some(obj) = value.as_object() {
            if obj.is_empty() {
                return text("-").size(12).into();
            }
            for (key, item) in obj {
                list = list.push(
                    row![
                        text(key.clone())
                            .size(CARD_SUB_TEXT)
                            .color(self.muted_color())
                            .width(Length::Fixed(190.0)),
                        text(show(Some(item)))
                            .size(CARD_SUB_TEXT)
                            .color(self.color("--text", Color::WHITE)),
                    ]
                    .spacing(12),
                );
            }
        } else {
            list = list.push(text("-").size(12));
        }
        list.into()
    }

    fn comparison_chart(&self, run: &Value, runs: &[Value]) -> Element<'_, Message> {
        let pairs = comparison_pairs(run, self.baseline_run(runs));
        if pairs.is_empty() {
            return Space::new().into();
        }
        let scale = pairs
            .iter()
            .flat_map(|pair| [pair.actual, pair.reference.unwrap_or(0.0)])
            .fold(1.0, f64::max);
        let mut names = vec!["None".to_string()];
        names.extend(
            runs.iter()
                .filter(|item| item["id"] != run["id"] && item["avgFps"].as_f64().is_some())
                .map(|item| item["label"].as_str().unwrap_or("").to_string()),
        );
        let selected = if self.baseline_id.is_empty() {
            "None".to_string()
        } else {
            runs.iter()
                .find(|item| item["id"].as_str() == Some(self.baseline_id.as_str()))
                .and_then(|item| item["label"].as_str())
                .unwrap_or("None")
                .to_string()
        };
        let mut chart = column![row![
            text("Frame rate · FPS")
                .size(CARD_TITLE_TEXT)
                .color(self.accent_color()),
            Space::new().width(Length::Fill),
            self.studio_button(text("Save graph").size(BUTTON_TEXT))
                .on_press(Message::SaveGraph),
            text("Baseline").size(12),
            pick_list(names, Some(selected), |label| {
                if label == "None" {
                    Message::Baseline("None".into())
                } else {
                    let id = self.data["results"]["runs"]
                        .as_array()
                        .and_then(|rows| {
                            rows.iter()
                                .find(|run| run["label"].as_str() == Some(label.as_str()))
                        })
                        .and_then(|run| run["id"].as_str())
                        .unwrap_or("")
                        .to_string();
                    Message::Baseline(id)
                }
            })
            .text_size(SELECT_TEXT)
            .named("Baseline run")
            .style(self.pick_style())
            .menu_style(self.dropdown_menu_style()),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center),]
        .spacing(8);
        for pair in pairs {
            let current = (pair.actual / scale) as f32;
            let mut line = column![
                text(pair.label).size(12),
                progress_bar(0.0..=1.0, current),
                text(format!("{:.1}", pair.actual)).size(12),
            ]
            .spacing(4);
            if let Some(reference) = pair.reference {
                let delta = if reference > 0.0 {
                    format!("  {:+.1}%", 100.0 * (pair.actual / reference - 1.0))
                } else {
                    String::new()
                };
                line = line
                    .push(progress_bar(0.0..=1.0, (reference / scale) as f32))
                    .push(text(format!("{reference:.1}{delta}")).size(12));
            }
            chart = chart.push(line);
        }
        self.card(chart)
    }

    fn ranking(&self, runs: &[Value], selected: &Value) -> Element<'_, Message> {
        let ranked = rank_results(runs, self.rank_key, self.rank_ascending);
        let best = ranked
            .iter()
            .find(|(rank, _)| *rank == Some(1))
            .and_then(|(_, r)| r["avgFps"].as_f64());
        let mut sort = row![text("Sort by").size(12).color(self.muted_color())]
            .spacing(5)
            .align_y(iced::Alignment::Center);
        for (key, label) in [
            ("avgFps", "Avg FPS"),
            ("low1Fps", "1% low"),
            ("low01Fps", "0.1% low"),
            ("frameTimeMs", "Frame time"),
            ("timestamp", "Date"),
        ] {
            let arrow = if key != self.rank_key {
                ""
            } else if self.rank_ascending {
                " ↑"
            } else {
                " ↓"
            };
            sort = sort.push(
                self.studio_button(text(format!("{label}{arrow}")).size(12))
                    .on_press(Message::RankBy(key)),
            );
        }
        let mut table = column![
            text("Comparison / Ranking").size(CARD_TITLE_TEXT).color(self.accent_color()),
            text("Ranked by Avg FPS. Delta is the Avg FPS difference from run #1. Click a row to load that run above.").size(12),
            sort.wrap(),
            text("Rank   Build / Commit   Preset   Avg FPS   1% low   0.1% low   Frame time   Delta vs #1   Status / Date").size(TABLE_HEAD_TEXT).color(self.accent_color()),
        ]
        .spacing(4);
        for (rank, run) in ranked {
            let id = run["id"].as_str().unwrap_or("").to_string();
            let zip = run["zip_path"].as_str().unwrap_or("").to_string();
            let avg = run["avgFps"].as_f64();
            let delta = match (avg, best) {
                (Some(_), Some(_)) if rank == Some(1) => "Baseline".into(),
                (Some(avg), Some(best)) if best > 0.0 => format!(
                    "{:+.1}%  {:+.1} FPS",
                    (avg - best) / best * 100.0,
                    avg - best
                ),
                _ => "-".into(),
            };
            let mark = if run["id"] == selected["id"] {
                ">"
            } else {
                " "
            };
            table = table.push(
                row![
                    self.studio_button(
                        text(format!(
                            "{mark} #{}  {}  {}  {}  {}  {}  {}  {}  {}  {}",
                            rank.map_or_else(|| "–".into(), |r| r.to_string()),
                            run["build"]
                                .as_str()
                                .unwrap_or(run["label"].as_str().unwrap_or("")),
                            run["profile"].as_str().unwrap_or("-"),
                            one_decimal(run.get("avgFps")),
                            one_decimal(run.get("low1Fps")),
                            one_decimal(run.get("low01Fps")),
                            format!(
                                "{}{}",
                                if run["frameTimeDerived"] == true {
                                    "~"
                                } else {
                                    ""
                                },
                                one_decimal(run.get("frameTimeMs"))
                            ),
                            delta,
                            run["status"].as_str().unwrap_or("-"),
                            run["date"].as_str().unwrap_or("no date"),
                        ))
                        .size(TABLE_BODY_TEXT)
                    )
                    .width(Length::Fill)
                    .on_press(Message::SelectRun(id)),
                    self.studio_button(text("Open ZIP").size(BUTTON_TEXT))
                        .on_press_maybe((!zip.is_empty()).then(|| Message::OpenZip(zip.clone()))),
                    self.studio_button(text("Folder").size(BUTTON_TEXT))
                        .on_press_maybe((!zip.is_empty()).then_some(Message::OpenZipFolder(zip))),
                ]
                .spacing(6)
                .align_y(iced::Alignment::Center),
            );
        }
        self.card(table)
    }

    fn gates(&self) -> Element<'_, Message> {
        let results = &self.data["results"];
        let live = &self.data["latestGateReceipt"];
        let using_live = live
            .get("gates")
            .and_then(Value::as_object)
            .is_some_and(|gates| !gates.is_empty());
        let gates = if using_live {
            &live["gates"]
        } else {
            &results["gates"]
        };
        let overall = if using_live {
            live["overall"].as_str().unwrap_or("-")
        } else {
            results["gateOverall"].as_str().unwrap_or("-")
        };
        let held = if using_live {
            live.get("consoleValuesHeld")
        } else {
            results.get("consoleValuesHeld")
        };
        let label = if using_live {
            live["label"].as_str().unwrap_or("No benchmark results yet")
        } else {
            results["latestLabel"]
                .as_str()
                .unwrap_or("No benchmark results yet")
        };
        let mut cards = row![].spacing(8);
        let mut any_manual = false;
        for (key, caption) in [
            ("G1", "Pipelines"),
            ("G2", "RT Geometry"),
            ("G3", "Present Sync"),
            ("G4", "Loops & Mesh"),
            ("Item5", "Item 5 - FG Counters"),
        ] {
            let gate = &gates[key];
            let raw = gate["status"].as_str().unwrap_or("-");
            let status = display_gate_status(key, raw);
            if status == "MANUAL" {
                any_manual = true;
            }
            cards = cards.push(
                container(
                    column![
                        text(status.clone())
                            .size(16)
                            .color(self.tone_color(&status)),
                        text(caption).size(12).color(self.muted_color()),
                        text(gate["detail"].as_str().unwrap_or(if raw == "-" {
                            "No receipt"
                        } else {
                            ""
                        }))
                        .size(12),
                    ]
                    .spacing(4),
                )
                .padding(10)
                .width(Length::Fill)
                .style({
                    let fill = self.color(
                        "--surface",
                        Color {
                            a: 0.08,
                            ..Color::WHITE
                        },
                    );
                    move |_| container::Style {
                        background: Some(fill.into()),
                        border: iced::Border {
                            color: Color {
                                a: 0.12,
                                ..Color::WHITE
                            },
                            width: 1.0,
                            radius: 8.0.into(),
                        },
                        ..Default::default()
                    }
                }),
            );
        }
        let mut page = column![self.card(
            column![
                row![
                    column![
                        text("4-Gate + Item 5")
                            .size(CARD_TITLE_TEXT)
                            .color(self.accent_color()),
                        text(label).size(12)
                    ]
                    .spacing(2),
                    Space::new().width(Length::Fill),
                    column![
                        row![
                            text("Overall:").size(12).color(self.muted_color()),
                            text(overall.to_string())
                                .size(12)
                                .color(self.tone_color(overall)),
                            text("consoleValuesHeld:")
                                .size(12)
                                .color(self.muted_color()),
                            text(
                                held.and_then(Value::as_bool)
                                    .map(|v| if v { "true" } else { "false" })
                                    .unwrap_or("-")
                                    .to_string()
                            )
                            .size(12),
                        ]
                        .spacing(6)
                        .align_y(iced::Alignment::Center),
                        row![
                            iced::widget::Column::with_children(if cfg!(windows) {
                                vec![self
                                    .studio_button(
                                        text("Fix Permissions (Admin)").size(BUTTON_TEXT),
                                    )
                                    .on_press(Message::RepairPermissions)
                                    .into()]
                            } else {
                                vec![]
                            }),
                            self.studio_button(text("Open Elevated Logs").size(BUTTON_TEXT))
                                .on_press(Message::OpenElevated),
                            self.studio_button(text("Open Zips Folder").size(BUTTON_TEXT))
                                .on_press(Message::OpenZips),
                        ]
                        .spacing(8),
                    ]
                    .spacing(8)
                    .align_x(iced::Alignment::End),
                ]
                .align_y(iced::Alignment::Center),
                cards,
            ]
            .spacing(10),
        )]
        .spacing(10);
        if any_manual {
            page = page.push(text(MANUAL_GATE_NOTE).size(12));
        }
        let mut failed = column![
            text("Failed Runs Quarantine")
                .size(CARD_TITLE_TEXT)
                .color(self.accent_color()),
            text("Quarantined failed runs with crash details.").size(CARD_SUB_TEXT),
            row![
                text("RUN ID")
                    .size(TABLE_HEAD_TEXT)
                    .color(self.accent_color())
                    .width(Length::FillPortion(2)),
                text("STATUS")
                    .size(TABLE_HEAD_TEXT)
                    .color(self.accent_color())
                    .width(Length::FillPortion(2)),
                text("FAILURE")
                    .size(TABLE_HEAD_TEXT)
                    .color(self.accent_color())
                    .width(Length::FillPortion(2)),
                text("TDR / CRASH CODES")
                    .size(TABLE_HEAD_TEXT)
                    .color(self.accent_color())
                    .width(Length::FillPortion(2)),
                text("REASON")
                    .size(TABLE_HEAD_TEXT)
                    .color(self.accent_color())
                    .width(Length::FillPortion(3)),
            ]
            .spacing(8),
        ]
        .spacing(6);
        if let Some(rows) = self.data["failedRuns"].as_array() {
            if rows.is_empty() {
                failed = failed.push(text("No quarantined failed runs found.").size(CARD_SUB_TEXT));
            }
            for row in rows {
                let path = row["path"].as_str().unwrap_or("").to_string();
                failed = failed.push(
                    row![
                        text(row["name"].as_str().unwrap_or("").to_string())
                            .size(TABLE_BODY_TEXT)
                            .width(Length::FillPortion(2)),
                        text(row["status"].as_str().unwrap_or("").to_string())
                            .size(TABLE_BODY_TEXT)
                            .width(Length::FillPortion(2)),
                        text(row["failureKind"].as_str().unwrap_or("").to_string())
                            .size(TABLE_BODY_TEXT)
                            .width(Length::FillPortion(2)),
                        text(row["codes"].as_str().unwrap_or("-").to_string())
                            .size(TABLE_BODY_TEXT)
                            .width(Length::FillPortion(2)),
                        text(row["reason"].as_str().unwrap_or("").to_string())
                            .size(TABLE_BODY_TEXT)
                            .width(Length::FillPortion(3)),
                        self.studio_button(text("Open Log Folder").size(BUTTON_TEXT))
                            .on_press(Message::OpenFailed(path)),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
                );
            }
        }
        page = page.push(self.card(failed));
        page.padding(16).into()
    }

    fn settings_page(&self, size: Size) -> Element<'_, Message> {
        let compact = size.width < 1400.0 || size.height < 820.0;
        let two_column = settings_two_column(size.width);
        let mut paths = column![
            text("Paths & Defaults")
                .size(CARD_TITLE_TEXT)
                .color(self.accent_color()),
            text("Blank paths use automatic defaults. Save project to apply changes.")
                .size(CARD_SUB_TEXT),
            row![
                self.studio_button(text("Auto-detect paths").size(BUTTON_TEXT))
                    .on_press(Message::DetectPaths),
                self.studio_button(text("Restore defaults").size(BUTTON_TEXT))
                    .on_press(Message::ResetPaths),
            ]
            .spacing(6)
            .wrap(),
        ]
        .spacing(if compact { 6 } else { 8 });
        if let Some(fields) = self.data["settings"]["fields"].as_array() {
            for field in fields {
                let key = field["key"].as_str().unwrap_or("").to_string();
                if key == "presentmon" {
                    paths = paths.push(
                        self.studio_button(
                            text(if self.advanced_paths {
                                "Hide advanced settings"
                            } else {
                                "Advanced settings"
                            })
                            .size(BUTTON_TEXT),
                        )
                        .on_press(Message::AdvancedPaths),
                    );
                }
                if !self.advanced_paths && matches!(key.as_str(), "presentmon" | "npi_exe") {
                    continue;
                }
                let automatic = self.data["settings"]["automatic"][&key]
                    .as_str()
                    .unwrap_or("");
                let label = field["label"].as_str().unwrap_or("").to_string();
                let desc = field["desc"].as_str().unwrap_or("").to_string();
                let value = self.settings.get(&key).cloned().unwrap_or_default();
                let browse = matches!(
                    key.as_str(),
                    "build_dir" | "game" | "presentmon" | "npi_exe" | "zip_output"
                ) || (key == "source" && self.data["settings"]["hasManifest"] == true);
                let input_key = key.clone();
                let input: Element<_> = match key.as_str() {
                    "kit_profile" | "wipe_shader_cache" | "disable_black_check" => {
                        let options = if key == "kit_profile" {
                            vec!["both", "series-s", "series-x"]
                        } else {
                            vec!["off", "on"]
                        };
                        pick_list(
                            options.into_iter().map(String::from).collect::<Vec<_>>(),
                            Some(value.clone()),
                            move |v| Message::SettingInput(input_key.clone(), v),
                        )
                        .named(label.clone())
                        .text_size(SELECT_TEXT)
                        .style(self.pick_style())
                        .menu_style(self.dropdown_menu_style())
                        .into()
                    }
                    _ => self
                        .path_input(automatic, &value)
                        .named(label.clone())
                        .on_input(move |value| Message::SettingInput(input_key.clone(), value))
                        .into(),
                };
                let labels = if let Some(&(status, ok)) = self.path_status.get(&key) {
                    let prefix = if value.trim().is_empty() && !automatic.is_empty() {
                        "Auto · "
                    } else {
                        ""
                    };
                    let color = if ok {
                        self.color("--green", Color::from_rgb(0.47, 0.88, 0.76))
                    } else if status == "Optional" || status == "Created on use" {
                        self.muted_color()
                    } else {
                        self.color("--amber", Color::from_rgb(1., 0.84, 0.55))
                    };
                    column![
                        text(label).size(13),
                        text(format!("{prefix}{status}")).size(12).color(color)
                    ]
                    .spacing(1)
                } else {
                    column![text(label).size(13), text(desc).size(12)].spacing(1)
                };
                let field: Element<_> = if compact {
                    let stacked = column![
                        labels,
                        if browse {
                            Element::from(
                                row![
                                    input,
                                    self.studio_button(text("Browse").size(BUTTON_TEXT))
                                        .on_press(Message::BrowseSetting(key)),
                                ]
                                .spacing(8)
                                .align_y(iced::Alignment::Center),
                            )
                        } else {
                            Element::from(input)
                        },
                    ]
                    .spacing(3);
                    stacked.into()
                } else {
                    let mut line = row![labels.width(220), input]
                        .spacing(8)
                        .align_y(iced::Alignment::Center);
                    if browse {
                        line = line.push(
                            self.studio_button(text("Browse").size(BUTTON_TEXT))
                                .on_press(Message::BrowseSetting(key)),
                        );
                    }
                    line.into()
                };
                paths = paths.push(field);
            }
        }
        let save_actions = row![
            self.studio_button(text("Save project").size(BUTTON_TEXT))
                .on_press(Message::SaveSettings),
            self.studio_button(text("Reuse saved paths").size(BUTTON_TEXT))
                .on_press(Message::ReusePaths),
        ]
        .spacing(6);
        let file_actions = row![
            self.studio_button(text("Open Kit Folder").size(BUTTON_TEXT))
                .on_press(Message::OpenKitFolder),
            self.studio_button(text("Copy current ZIPs").size(BUTTON_TEXT))
                .on_press(Message::CopyZips),
        ]
        .spacing(6);
        let path_actions = row![save_actions, file_actions].spacing(6).wrap();
        paths = paths.push(path_actions);
        let themes = self.theme_names();
        let current_theme = self.active_theme()["name"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let pinned = self.data["settings"]["defaultTheme"].as_str().unwrap_or("");
        let pin_label = if pinned == self.data["settings"]["theme"].as_str().unwrap_or("") {
            "Clear default"
        } else {
            "Set as default"
        };
        let dim = self.data["settings"]["background_dim"]
            .as_f64()
            .unwrap_or(0.90) as f32;
        let blur = self.data["settings"]["background_blur"]
            .as_f64()
            .unwrap_or(0.0) as f32;
        let mut appearance = column![
            text("Appearance").size(CARD_TITLE_TEXT).color(self.accent_color()),
            row![
                column![text("High contrast").size(13), text("Ctrl + Shift + H").size(12).color(self.muted_color())].width(Length::Fill),
                self.setting_toggle(self.data["settings"]["high_contrast"] == true, Message::HighContrast).named("High contrast")
            ].spacing(8).align_y(iced::Alignment::Center),
            column![
                text("Decorative artwork").size(13),
                pick_list([ArtworkMode::Always, ArtworkMode::Idle, ArtworkMode::Hidden], Some(ArtworkMode::current(&self.data)), Message::Artwork).named("Decorative artwork")
                    .width(Length::Fill).text_size(SELECT_TEXT).style(self.pick_style()).menu_style(self.dropdown_menu_style()),
                text("Wallpapers, headers, frames and illustrations · Ctrl + Shift + D").size(12).color(self.muted_color())
            ].spacing(4),
            row![
                text("Show launch screen").size(13).width(Length::Fill),
                self.setting_toggle(
                    self.data["settings"]["animate_launcher"]
                        .as_bool()
                        .unwrap_or(true),
                    Message::ToggleAnimate,
                ).named("Show launch screen"),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
            if compact {
                Element::from(
                    column![
                        text("Theme").size(12),
                        pick_list(themes, Some(current_theme), Message::Theme).named("Theme")
                            .text_size(SELECT_TEXT)
                            .style(self.pick_style()).menu_style(self.dropdown_menu_style())
                            .width(Length::Fill),
                        self.studio_button(text(pin_label).size(BUTTON_TEXT)).on_press(Message::PinTheme),
                    ]
                    .spacing(6),
                )
            } else {
                Element::from(
                    row![
                        text("Theme").size(12),
                        pick_list(themes, Some(current_theme), Message::Theme).named("Theme")
                            .text_size(SELECT_TEXT)
                            .style(self.pick_style()).menu_style(self.dropdown_menu_style()),
                        self.studio_button(text(pin_label).size(BUTTON_TEXT)).on_press(Message::PinTheme),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
                )
            },
            if compact {
                Element::from(
                    column![
                        text("Background Image").size(13),
                        row![
                            self.studio_button(text("Background Image").size(BUTTON_TEXT)).on_press(Message::SetBackground),
                            self.studio_button(text("Clear").size(BUTTON_TEXT)).on_press(Message::ClearBackground),
                        ]
                        .spacing(8),
                    ]
                    .spacing(6),
                )
            } else {
                Element::from(
                    row![
                        text("Background Image").size(13),
                        self.studio_button(text("Background Image").size(BUTTON_TEXT)).on_press(Message::SetBackground),
                        self.studio_button(text("Clear").size(BUTTON_TEXT)).on_press(Message::ClearBackground),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
                )
            },
            row![
                text("Dim").size(13).width(if compact { 108 } else { 120 }),
                slider(0.15..=0.90, dim, Message::Dim)
                    .named("Background dim")
                    .step(0.01_f32)
                    .width(Length::Fill),
                text(format!("{dim:.2}")).size(12),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
            row![
                text("Backdrop Blur").size(13).width(if compact { 108 } else { 120 }),
                slider(0.0..=24.0, blur, Message::Blur)
                    .named("Background blur")
                    .step(1.0_f32)
                    .width(Length::Fill),
                text(format!("{blur:.0}px")).size(12),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
            row![
                text("Themes").size(13).color(self.accent_color()).width(Length::Fill),
                self.studio_button(text("Open Themes Folder").size(BUTTON_TEXT)).on_press(Message::OpenThemes),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
            row![
                column![
                    text("Allow telemetry").size(13),
                    text("Off by default. Nothing is sent unless you turn this on. Benchmark results stay on this PC.").size(12),
                ]
                .spacing(1)
                .width(Length::Fill),
                self.setting_toggle(
                    self.data["settings"]["telemetry_enabled"]
                        .as_bool()
                        .unwrap_or(false),
                    Message::ToggleTelemetry,
                ).named("Share telemetry"),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
            row![
                text("Active Kit").size(13).color(self.accent_color()).width(Length::Fill),
                text(
                    self.data["settings"]["testKit"]
                        .as_str()
                        .unwrap_or("-")
                        .to_string()
                )
                .size(12),
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
        ]
        .spacing(if compact { 6 } else { 8 });
        if page_art_slot(Page::Settings) == "appearance" {
            if let Some(handle) = self.page_illustration() {
                appearance = appearance.push(Space::new().height(8)).push(
                    container(
                        iced_image(handle.clone())
                            .width(PAGE_ART_W)
                            .height(PAGE_ART_H)
                            .content_fit(ContentFit::Contain),
                    )
                    .width(Length::Fill)
                    .align_x(iced::alignment::Horizontal::Right),
                );
            }
        }
        let appearance = appearance.height(Length::Fill);
        let columns: Element<_> = if two_column {
            equal_height_row_portions(
                vec![self.card(paths), self.card(appearance)],
                vec![3, 2],
                12.0,
            )
        } else {
            column![self.card(paths), self.card(appearance)]
                .spacing(12)
                .into()
        };
        let mut page = column![].spacing(12).width(Length::Fill);
        let kit = self.data["settings"]["testKit"]
            .as_str()
            .unwrap_or("Standard Kit");
        let mut rules = column![self
            .studio_button(
                text(format!(
                    "{} {kit} fair settings",
                    if self.show_kit_rules { "Hide" } else { "Show" }
                ))
                .size(BUTTON_TEXT)
            )
            .on_press(Message::ToggleKitRules)]
        .spacing(8);
        if self.show_kit_rules {
            let standard=crate::normalize_kit(kit)!="kit3";
            let saved=&self.data["settings"]["kit4_changes"];
            let settings = crate::bundled_fair_settings(kit);
            let entries: Vec<_> = settings.as_object().into_iter().flatten().collect();
            let available = size.width - sidebar_width(size.width) - 90.0;
            let columns = fair_settings_columns(available).min(entries.len().max(1));
            let mut grid = row![].width(Length::Fill).spacing(24);
            let mut items = entries.iter();
            for index in 0..columns {
                let count = entries.len() / columns + usize::from(index < entries.len() % columns);
                let mut group = column![].spacing(6).width(Length::Fill);
                for (key, value) in items.by_ref().take(count) {
                    let name=key.to_string();
                    let field:Element<_>=if standard {
                        let current=self.rule_edits.get(&name).or_else(||saved.get(&name)).unwrap_or(value);
                        self.path_input("Default",current.as_str().unwrap_or("")).named(key.to_string()).width(118).on_input(move|v|Message::ChangeRule(name.clone(),v)).into()
                    } else {text(show(Some(value))).size(13).width(100).into()};
                    group = group.push(
                        row![
                            text(key.to_string())
                                .width(Length::Fill)
                                .size(CARD_SUB_TEXT)
                                .color(self.muted_color()),
                            field,
                        ]
                        .spacing(8),
                    );
                }
                grid = grid.push(group);
            }
            if standard {
                rules=rules.push(text(crate::kit_options::WARNING).size(14).color(self.color("--amber",Color::WHITE)));
                let state=if crate::kit_options::enabled(&self.rule_edits) {"Unsaved edits"} else if crate::kit_options::enabled(saved) {"Custom settings active"} else {"Standard defaults active"};
                rules=rules.push(row![self.studio_button(text("Save Kit4 settings").size(BUTTON_TEXT)).on_press(Message::SaveRules),self.studio_button(text("Restore Kit4 defaults").size(BUTTON_TEXT)).on_press(Message::RestoreRules),text(state).size(13)].spacing(8).align_y(iced::Alignment::Center).wrap());
            }
            rules=rules.push(text("Blank switches use the build default. Resolutions use WIDTHxHEIGHT.").size(13)).push(grid);
        }
        page = page.push(self.card(rules)).push(columns);
        if self.data["settings"]["hasManifest"]
            .as_bool()
            .unwrap_or(false)
        {
            let mut manifest = column![
                text("Kit manifest")
                    .size(CARD_TITLE_TEXT)
                    .color(self.accent_color()),
                self.studio_button(
                    text(if self.manifest_expanded {
                        "Hide benchkit.json"
                    } else {
                        "Open benchkit.json"
                    })
                    .size(BUTTON_TEXT)
                )
                .on_press(Message::ToggleManifest),
            ]
            .spacing(8);
            if let Some(text_value) = self.manifest.as_ref().filter(|_| self.manifest_expanded) {
                manifest = manifest
                    .push(
                        Accessible::new(
                            text_editor(text_value)
                            .font(iced::Font::MONOSPACE)
                            .height((size.height * 0.4).clamp(220.0, 480.0))
                            .size(INPUT_TEXT)
                            .on_action(Message::ManifestInput),
                            Kind::Field,
                            Some("Kit manifest editor".into()),
                            true,
                        ),
                    )
                    .push(
                        row![
                            self.studio_button(text("Save kit manifest").size(BUTTON_TEXT))
                                .on_press(Message::SaveManifest),
                            self.studio_button(
                                text("Reload from disk (discard edits)").size(BUTTON_TEXT)
                            )
                            .on_press(Message::LoadManifest),
                        ]
                        .spacing(8)
                        .wrap(),
                    );
            }
            page = page.push(self.card(manifest));
        }
        page = page.push(
            self.card(
                column![
                    text("Kit & Workspace")
                        .size(CARD_TITLE_TEXT)
                        .color(self.accent_color()),
                    self.workspace_row(
                        "Project kit",
                        self.data["settings"]["projectRoot"].as_str().unwrap_or("-"),
                    ),
                    self.workspace_row(
                        "Kit root",
                        self.data["settings"]["kitRoot"].as_str().unwrap_or("-"),
                    ),
                    self.workspace_row(
                        "State file",
                        self.data["settings"]["statePath"].as_str().unwrap_or("-"),
                    ),
                    row![
                        self.studio_button(text("Refresh").size(BUTTON_TEXT))
                            .on_press(Message::Refresh),
                        self.studio_button(text("Open Kit Folder").size(BUTTON_TEXT))
                            .on_press(Message::OpenKitFolder),
                    ]
                    .spacing(6),
                ]
                .spacing(8),
            ),
        );
        page.padding(16).into()
    }

    fn card<'a>(&self, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
        self.card_sized(content, false)
    }

    fn card_fill<'a>(&self, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
        self.card_sized(content, true)
    }

    fn card_sized<'a>(
        &self,
        content: impl Into<Element<'a, Message>>,
        fill_height: bool,
    ) -> Element<'a, Message> {
        let panel = self.panel_fill();
        let border = self.color(
            "--border-subtle",
            Color {
                a: 0.24,
                ..self.color("--accent", Color::from_rgb(0.75, 0.71, 1.0))
            },
        );
        let mut body = container(content).padding(14).width(Length::Fill);
        if fill_height {
            body = body.height(Length::Fill);
        }
        self.with_theme_frame_sized(
            body.style(move |_| container::Style {
                background: Some(panel.into()),
                border: iced::Border {
                    color: border,
                    width: 1.0,
                    radius: 12.0.into(),
                },
                ..Default::default()
            })
            .into(),
            fill_height,
        )
    }

    fn with_theme_frame<'a>(&self, inner: Element<'a, Message>) -> Element<'a, Message> {
        self.with_theme_frame_sized(inner, false)
    }

    fn with_theme_frame_sized<'a>(
        &self,
        inner: Element<'a, Message>,
        fill_height: bool,
    ) -> Element<'a, Message> {
        let Some(handle) = self.theme_image("frame").cloned() else {
            return inner;
        };
        const SLICE: u32 = 64;
        const BORDER: f32 = 18.0;
        let piece = |x: u32, y: u32| {
            iced_image(handle.clone())
                .crop(Rectangle {
                    x,
                    y,
                    width: SLICE,
                    height: SLICE,
                })
                .content_fit(ContentFit::Fill)
        };
        let overlay = column![
            row![
                piece(0, 0).width(BORDER).height(BORDER),
                piece(SLICE, 0).width(Length::Fill).height(BORDER),
                piece(SLICE * 2, 0).width(BORDER).height(BORDER),
            ],
            row![
                piece(0, SLICE).width(BORDER).height(Length::Fill),
                Space::new().width(Length::Fill).height(Length::Fill),
                piece(SLICE * 2, SLICE).width(BORDER).height(Length::Fill),
            ]
            .height(Length::Fill),
            row![
                piece(0, SLICE * 2).width(BORDER).height(BORDER),
                piece(SLICE, SLICE * 2).width(Length::Fill).height(BORDER),
                piece(SLICE * 2, SLICE * 2).width(BORDER).height(BORDER),
            ],
        ]
        .width(Length::Fill)
        .height(Length::Fill);
        let framed = stack![inner, overlay].width(Length::Fill);
        if fill_height {
            framed.height(Length::Fill).into()
        } else {
            framed.into()
        }
    }

    fn shaded_stat(&self, label: &str, value: String) -> Element<'_, Message> {
        let fill = self.color(
            "--surface",
            Color {
                a: 0.08,
                ..Color::WHITE
            },
        );
        container(
            column![
                text(label.to_string()).size(12).color(self.accent_color()),
                text(value)
                    .size(13)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            ]
            .spacing(4),
        )
        .padding(10)
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(fill.into()),
            border: iced::Border {
                color: Color {
                    a: 0.12,
                    ..Color::WHITE
                },
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        })
        .into()
    }

    fn metric_card(&self, label: &str, value: String) -> Element<'_, Message> {
        let panel = self.panel_fill();
        let border = self.color(
            "--border-subtle",
            Color {
                a: 0.18,
                ..Color::WHITE
            },
        );
        self.with_theme_frame(
            container(
                column![
                    text(label.to_string()).size(12).color(self.accent_color()),
                    text(value)
                        .size(13)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                ]
                .spacing(4),
            )
            .padding(10)
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(panel.into()),
                border: iced::Border {
                    color: border,
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..Default::default()
            })
            .into(),
        )
    }

    fn kit_names(&self) -> Vec<String> {
        self.data["projects"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| row.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn theme_names(&self) -> Vec<String> {
        self.data["themes"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| row["name"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn active_theme(&self) -> &Value {
        let id = self.data["settings"]["theme"].as_str().unwrap_or("");
        self.data["themes"]
            .as_array()
            .and_then(|rows| {
                rows.iter().find(|theme| {
                    theme["id"].as_str() == Some(id) || theme["name"].as_str() == Some(id)
                })
            })
            .unwrap_or(&Value::Null)
    }

    fn color(&self, key: &str, fallback: Color) -> Color {
        let color = self
            .page_var(key)
            .as_deref()
            .and_then(parse_color)
            .unwrap_or(fallback);
        if self.data["settings"]["high_contrast"] == true {
            contrast_color(key, color)
        } else {
            color
        }
    }

    fn accent_color(&self) -> Color {
        self.color("--accent", Color::from_rgb(0.78, 0.68, 1.0))
    }

    fn muted_color(&self) -> Color {
        self.color("--muted", Color::from_rgb(0.72, 0.72, 0.82))
    }

    fn tone_color(&self, status: &str) -> Color {
        match status.to_ascii_uppercase().as_str() {
            "PASS" | "OK" | "TRUE" => self.color("--green", Color::from_rgb(0.47, 0.88, 0.76)),
            "FAIL" | "FAILED" | "FALSE" => self.color("--red", Color::from_rgb(1.0, 0.57, 0.66)),
            "HOLD" | "MANUAL" => self.color("--amber", Color::from_rgb(1.0, 0.84, 0.55)),
            _ => self.muted_color(),
        }
    }

    fn status_metric(
        &self,
        label: &str,
        value: String,
        accent_value: bool,
    ) -> Element<'_, Message> {
        row![
            text(format!("{label}:"))
                .size(STATUS_TEXT)
                .color(self.muted_color()),
            text(value).size(STATUS_TEXT).color(if accent_value {
                self.accent_color()
            } else {
                self.color("--text", Color::WHITE)
            }),
        ]
        .spacing(6)
        .into()
    }

    fn theme_bg(&self) -> Color {
        self.color(
            "--bg",
            self.color("--bg-base", Color::from_rgb(0.05, 0.05, 0.12)),
        )
    }

    fn panel_fill(&self) -> Color {
        self.color(
            "--bg-panel",
            Color {
                a: 0.62,
                ..Color::from_rgb(0.08, 0.08, 0.16)
            },
        )
    }

    fn field_fill(&self) -> Color {
        self.color(
            "--field",
            self.color(
                "--glass-strong",
                Color {
                    a: 0.92,
                    ..self.theme_bg()
                },
            ),
        )
    }

    fn field_border(&self) -> Color {
        self.color(
            "--border",
            self.color(
                "--border-subtle",
                Color {
                    a: 0.24,
                    ..self.color("--accent", Color::from_rgb(0.75, 0.71, 1.0))
                },
            ),
        )
    }

    fn ctrl_radius(&self) -> f32 {
        self.page_var("--radius-ctrl")
            .as_deref()
            .and_then(parse_px)
            .unwrap_or(8.0)
    }

    fn pick_style(&self) -> impl Fn(&Theme, iced::widget::pick_list::Status) -> iced::widget::pick_list::Style {
        let radius = self.ctrl_radius();
        let fill = self.field_fill();
        let border = self.field_border();
        let text = self.color("--text", Color::WHITE);
        let muted = self.color("--muted", Color::from_rgb(0.72, 0.72, 0.82));
        let accent = self.accent_color();
        move |_, status| {
            let active = matches!(status, iced::widget::pick_list::Status::Active);
            iced::widget::pick_list::Style {
                text_color: text,
                placeholder_color: muted,
                handle_color: if active { muted } else { accent },
                background: fill.into(),
                border: iced::Border {
                    color: if active { border } else { accent },
                    width: 1.0,
                    radius: radius.into(),
                },
            }
        }
    }

    fn dropdown_menu_style(&self) -> impl Fn(&Theme) -> iced::overlay::menu::Style {
        let fill = Color {
            a: 1.0,
            ..self.field_fill()
        };
        let accent = self.accent_color();
        let text = self.color("--text", Color::WHITE);
        let radius = self.ctrl_radius();
        let tint = |weight: f32| {
            Color::from_rgb(
                fill.r + (accent.r - fill.r) * weight,
                fill.g + (accent.g - fill.g) * weight,
                fill.b + (accent.b - fill.b) * weight,
            )
        };
        let selected = tint(0.20);
        let outline = tint(0.55);
        move |_| iced::overlay::menu::Style {
            background: fill.into(),
            border: iced::Border {
                color: outline,
                width: 1.0,
                radius: radius.into(),
            },
            text_color: text,
            selected_text_color: accent,
            selected_background: selected.into(),
            shadow: iced::Shadow {
                color: Color {
                    a: 0.38,
                    ..Color::BLACK
                },
                offset: iced::Vector::new(0.0, 6.0),
                blur_radius: 16.0,
            },
        }
    }

    fn setting_toggle(
        &self,
        checked: bool,
        on_toggle: fn(bool) -> Message,
    ) -> crate::a11y::controls::Toggle<'_, Message> {
        let accent = self.color("--accent", Color::from_rgb(0.78, 0.68, 1.0));
        let track = self.color(
            "--button",
            Color {
                a: 0.92,
                ..self.theme_bg()
            },
        );
        let border = self.field_border();
        toggler(checked)
            .size(18)
            .on_toggle(on_toggle)
            .style(move |_, status| {
                let on = matches!(
                    status,
                    iced::widget::toggler::Status::Active { is_toggled: true }
                        | iced::widget::toggler::Status::Hovered { is_toggled: true }
                        | iced::widget::toggler::Status::Disabled { is_toggled: true }
                );
                iced::widget::toggler::Style {
                    background: if on { accent } else { track }.into(),
                    background_border_width: 1.0,
                    background_border_color: if on { accent } else { border },
                    foreground: Color::WHITE.into(),
                    foreground_border_width: 0.0,
                    foreground_border_color: Color::TRANSPARENT,
                    text_color: None,
                    border_radius: None,
                    padding_ratio: 0.12,
                }
            })
    }

    /// A secondary button: outlined, and tinted when it marks a selected item.
    fn quiet_button<'a>(
        &self,
        content: impl Into<Element<'a, Message>>,
        selected: bool,
    ) -> crate::a11y::controls::Button<'a, Message> {
        let radius = self.ctrl_radius();
        let accent = self.accent_color();
        let border = if selected { accent } else { self.field_border() };
        let text_color = self.color("--text", Color::WHITE);
        control(content)
            .padding([8, 13])
            .style(move |_, status| {
                let tint: f32 = if selected { 0.22 } else { 0.0 };
                let hover = match status {
                    button::Status::Hovered | button::Status::Pressed => 0.14,
                    _ => 0.0,
                };
                button::Style {
                    background: Some(Color { a: tint + hover, ..accent }.into()),
                    text_color,
                    border: iced::Border {
                        color: border,
                        width: 1.0,
                        radius: radius.into(),
                    },
                    ..Default::default()
                }
            })
    }

    fn studio_button<'a>(
        &self,
        content: impl Into<Element<'a, Message>>,
    ) -> crate::a11y::controls::Button<'a, Message> {
        let radius = self.ctrl_radius();
        let border = self.field_border();
        control(content)
            .padding([8, 13])
            .style(move |theme, status| {
                let mut style = button::primary(theme, status);
                style.border = iced::Border {
                    color: border,
                    width: 1.0,
                    radius: radius.into(),
                };
                style
            })
    }

    fn path_input<'a>(
        &self,
        placeholder: &str,
        value: &str,
    ) -> crate::a11y::controls::Field<'a, Message> {
        let fill = self.field_fill();
        let border = self.field_border();
        let text_color = self.color("--text", Color::WHITE);
        let muted = self.color("--muted", Color::from_rgb(0.72, 0.72, 0.82));
        let accent = self.color("--accent", Color::from_rgb(0.78, 0.68, 1.0));
        let radius = self.ctrl_radius();
        text_input(placeholder, value)
            .size(INPUT_TEXT)
            .width(Length::Fill)
            .padding([8, 10])
            .style(move |_, status| {
                let focused = matches!(status, iced::widget::text_input::Status::Focused { .. });
                iced::widget::text_input::Style {
                    background: fill.into(),
                    border: iced::Border {
                        color: if focused { accent } else { border },
                        width: if focused { 2.0 } else { 1.0 },
                        radius: radius.into(),
                    },
                    icon: muted,
                    placeholder: muted,
                    value: text_color,
                    selection: Color { a: 0.25, ..accent },
                }
            })
    }

    fn path_chip<'a>(&self, value: &'a str) -> Element<'a, Message> {
        let fill = self.field_fill();
        let border = self.field_border();
        let muted = self.color("--muted", Color::from_rgb(0.72, 0.72, 0.82));
        let radius = self.ctrl_radius();
        container(text(value.to_string()).size(12).color(muted))
            .padding([8, 10])
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(fill.into()),
                border: iced::Border {
                    color: border,
                    width: 1.0,
                    radius: radius.into(),
                },
                ..Default::default()
            })
            .into()
    }

    fn workspace_row<'a>(&self, label: &'a str, value: &'a str) -> Element<'a, Message> {
        row![text(label).size(13).width(120), self.path_chip(value),]
            .spacing(12)
            .align_y(iced::Alignment::Center)
            .into()
    }

    fn page_var(&self, key: &str) -> Option<String> {
        let theme = self.active_theme();
        theme["pages"][self.page.key()]["vars"][key]
            .as_str()
            .or_else(|| theme["vars"][key].as_str())
            .map(str::to_string)
    }

    fn page_spec(&self) -> &Value {
        &self.active_theme()["pages"][self.page.key()]
    }

    fn show_header(&self) -> bool {
        if self.page_spec()["header"].as_bool() == Some(false) {
            return false;
        }
        self.page == Page::Benchmarks
            || self.page_spec()["header"]
                .as_str()
                .filter(|name| !name.is_empty())
                .is_some()
    }

    fn header_fade_enabled(&self) -> bool {
        header_fade_enabled(
            self.active_theme()["id"].as_str().unwrap_or(""),
            self.active_theme()["headerFade"].as_bool(),
            self.page_spec()["headerFade"].as_bool(),
        )
    }

    fn header_art(
        &self,
        handle: &iced::widget::image::Handle,
        width: f32,
        height: f32,
        cover: bool,
    ) -> Element<'_, Message> {
        let width = width.max(1.0);
        let height = height.max(1.0);
        if self.header_fade_enabled() {
            iced_image(faded_header_handle(
                handle,
                width.round() as u32,
                height.round() as u32,
                cover,
            ))
            .width(width)
            .height(height)
            .content_fit(ContentFit::Fill)
            .into()
        } else if cover {
            iced_image(handle.clone())
                .width(width)
                .height(height)
                .content_fit(ContentFit::Cover)
                .into()
        } else {
            iced_image(handle.clone())
                .width(width)
                .height(height)
                .content_fit(ContentFit::Contain)
                .into()
        }
    }

    fn header_is_side(&self) -> bool {
        let theme = self.active_theme();
        self.page_spec()["headerLayout"]
            .as_str()
            .or_else(|| theme["headerLayout"].as_str())
            == Some("side")
            || theme["banner"].as_str() == Some("peek")
    }

    fn selected_run(&self) -> Option<&Value> {
        let runs = self.data["results"]["runs"].as_array()?;
        self.result_id
            .as_ref()
            .and_then(|id| {
                runs.iter()
                    .find(|run| run["id"].as_str() == Some(id.as_str()))
            })
            .or_else(|| runs.first())
    }

    fn baseline_run<'a>(&self, runs: &'a [Value]) -> Option<&'a Value> {
        if self.baseline_id.is_empty() {
            return None;
        }
        runs.iter()
            .find(|run| run["id"].as_str() == Some(self.baseline_id.as_str()))
    }

    fn catalog_entries(&self) -> Vec<CatalogEntry> {
        merge_catalog(
            self.data["catalog"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            self.data["builds"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]),
        )
    }

    fn catalog_visible(&self, entry: &CatalogEntry) -> bool {
        if self.catalog_filter == "added" && !entry.added {
            return false;
        }
        if self.catalog_filter == "not-added" && entry.added {
            return false;
        }
        let query = self.catalog_search.to_ascii_lowercase();
        if query.is_empty() {
            return true;
        }
        [
            &entry.name,
            &entry.slug,
            &entry.source,
            &entry.reference,
            &entry.gpu,
        ]
        .into_iter()
        .any(|value| value.to_ascii_lowercase().contains(&query))
    }

    fn cache_art(&mut self) {
        self.art.clear();
        self.icons.clear();
        let theme = self.active_theme().clone();
        for page in PAGES {
            if let Some(name) = theme["pages"][page.key()]["icon"].as_str() {
                if theme_asset_is_svg(&theme, name) {
                    if let Some(handle) = load_theme_svg(&theme, page) {
                        self.icons.insert(page.key().into(), handle);
                    }
                } else if let Some(handle) = load_theme_handle(&theme, name) {
                    self.art.insert(format!("icon:{}", page.key()), handle);
                }
            }
            if !self.icons.contains_key(page.key())
                && !self.art.contains_key(&format!("icon:{}", page.key()))
            {
                self.icons.insert(page.key().into(), default_nav_icon(page));
            }
        }
        for key in ["logo", "splash", "peek", "seated", "mark"] {
            if let Some(handle) = load_theme_handle(&theme, key) {
                self.art.insert(key.into(), handle);
            }
        }
        if !self.art.contains_key("splash") {
            if let Some(handle) = load_value_handle(&theme["loadingImage"]) {
                self.art.insert("splash".into(), handle);
            }
        }
        if let Some(handle) = load_art_file("dora-logo.png") {
            self.art.insert("default-logo".into(), handle);
        }
        self.cache_page_frame();
        if let Some(pages) = theme["pages"].as_object() {
            for (page, spec) in pages {
                if let Some(name) = spec["illustration"].as_str() {
                    if let Some(handle) = load_theme_handle(&theme, name) {
                        self.art.insert(format!("page:{page}"), handle);
                    }
                }
            }
        }
        if let Some(handle) = self.load_header_handle(&theme) {
            self.art.insert("header".into(), handle);
        }
        if let Some(path) = self.data["settings"]["background_image"]
            .as_str()
            .filter(|s| !s.is_empty())
        {
            if let Some(handle) = load_path_handle(Path::new(path)) {
                self.art.insert("wallpaper".into(), handle);
            }
        } else if let Some(handle) = self.load_wallpaper_handle(&theme) {
            self.art.insert("wallpaper".into(), handle);
        }
        self.fit_cached_art();
    }

    fn cache_page_frame(&mut self) {
        self.art.remove("frame");
        self.cache_page_header();
        let theme = self.active_theme().clone();
        if let Some(name) = theme_frame_name(&theme, self.page.key()) {
            if let Some(handle) = load_theme_handle(&theme, &name) {
                self.art.insert("frame".into(), handle);
            }
        }
    }

    /// The header picture depends on the page (the theme can give each page its own, or none), so
    /// it is reloaded whenever the page changes, not only when the theme does.
    fn cache_page_header(&mut self) {
        let theme = self.active_theme().clone();
        let key = format!(
            "{}|{}|{}",
            theme["id"].as_str().unwrap_or(""),
            self.page.key(),
            self.page == Page::Benchmarks
        );
        let cached = header_art()
            .lock()
            .ok()
            .and_then(|cache| cache.get(&key).cloned());
        let handle = match cached {
            Some(handle) => handle,
            None => {
                let (max_w, max_h) = art_fit_box("header");
                let handle = self
                    .load_header_handle(&theme)
                    .map(|handle| fit_handle(handle, max_w, max_h));
                if let Ok(mut cache) = header_art().lock() {
                    cache.insert(key, handle.clone());
                }
                handle
            }
        };
        match handle {
            Some(handle) => {
                self.art.insert("header".into(), handle);
            }
            None => {
                self.art.remove("header");
            }
        }
    }

    fn fit_cached_art(&mut self) {
        let keys: Vec<String> = self.art.keys().cloned().collect();
        for key in keys {
            let (max_w, max_h) = art_fit_box(&key);
            if max_w == 0 {
                continue;
            }
            if let Some(handle) = self.art.get(&key).cloned() {
                self.art.insert(key, fit_handle(handle, max_w, max_h));
            }
        }
    }

    fn load_wallpaper_handle(&self, theme: &Value) -> Option<iced::widget::image::Handle> {
        if let Some(name) = theme["pages"][self.page.key()]["wallpaper"].as_str() {
            if let Some(handle) = load_theme_handle(theme, name) {
                return Some(handle);
            }
        }
        load_value_handle(&theme["backgroundImageData"])
    }

    fn load_header_handle(&self, theme: &Value) -> Option<iced::widget::image::Handle> {
        let page = &theme["pages"][self.page.key()];
        if page["header"].as_bool() == Some(false) {
            return None;
        }
        if self.page != Page::Benchmarks
            && page["header"]
                .as_str()
                .filter(|name| !name.is_empty())
                .is_none()
        {
            return None;
        }
        if let Some(name) = page["header"].as_str() {
            if let Some(handle) = load_theme_handle(theme, name) {
                let side = page["headerLayout"]
                    .as_str()
                    .or_else(|| theme["headerLayout"].as_str())
                    == Some("side");
                // Side headers are a character peeking in; the rest are wide scenery strips.
                return Some(if side { handle } else { widen_banner(handle) });
            }
        }
        if let Some(handle) = load_value_handle(&theme["headerImage"]) {
            return Some(handle);
        }
        load_banner_handle(theme)
    }

    fn theme_image(&self, key: &str) -> Option<&iced::widget::image::Handle> {
        if (matches!(
            key,
            "wallpaper" | "seated" | "header" | "frame" | "panel" | "sidebar"
        ) || key.starts_with("page:"))
            && !ArtworkMode::current(&self.data).visible(self.data["live"]["running"] == true)
        {
            return None;
        }
        self.art.get(key)
    }

    fn page_illustration(&self) -> Option<&iced::widget::image::Handle> {
        self.theme_image(&format!("page:{}", self.page.key()))
    }

    fn wallpaper(&self) -> Option<&iced::widget::image::Handle> {
        self.theme_image("wallpaper")
    }

    fn wallpaper_image<'a>(
        &self,
        handle: &'a iced::widget::image::Handle,
    ) -> iced::widget::Image<iced::widget::image::Handle> {
        let dim = self.data["settings"]["background_dim"]
            .as_f64()
            .unwrap_or(0.90) as f32;
        let opacity = if self.moonrise_orbit_wallpaper() {
            dim.clamp(0.15, 1.0)
        } else {
            (dim * 0.62).clamp(0.15, 1.0)
        };
        let mut image = iced_image(handle.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(ContentFit::Cover)
            .opacity(opacity);
        if self.moonrise_orbit_wallpaper() {
            image = image.crop(MOONRISE_ORBIT_CROP);
        }
        image
    }

    fn moonrise_orbit_wallpaper(&self) -> bool {
        let custom = self.data["settings"]["background_image"]
            .as_str()
            .filter(|path| !path.is_empty())
            .is_some();
        let theme = self.active_theme();
        moonrise_orbit_crop(
            custom,
            theme["banner"].as_str(),
            theme["wallpaper"].as_str(),
        )
    }

    fn comparison_png(&self) -> Result<String, String> {
        let runs = self.data["results"]["runs"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let run = self.selected_run().ok_or("Select a run first.")?;
        let baseline = self.baseline_run(&runs);
        let pairs = comparison_pairs(run, baseline);
        if pairs.is_empty() {
            return Err("This run has no FPS metrics to save.".into());
        }
        let height = 120 + pairs.len() as u32 * 62;
        let mut img = image::RgbImage::from_pixel(960, height, image::Rgb([18, 25, 38]));
        let scale = pairs
            .iter()
            .flat_map(|pair| [pair.actual, pair.reference.unwrap_or(0.0)])
            .fold(1.0, f64::max);
        for (index, pair) in pairs.iter().enumerate() {
            let y = 105 + index as u32 * 62;
            fill_bar(
                &mut img,
                165,
                y,
                (pair.actual / scale * 650.0) as u32,
                12,
                [142, 219, 250],
            );
            if let Some(reference) = pair.reference {
                fill_bar(
                    &mut img,
                    165,
                    y + 20,
                    (reference / scale * 650.0) as u32,
                    12,
                    [222, 171, 255],
                );
            }
        }
        let mut bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .map_err(|e| e.to_string())?;
        Ok(format!(
            "data:image/png;base64,{}",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes)
        ))
    }
}

#[derive(Clone)]
struct CatalogEntry {
    select_slug: String,
    slug: String,
    name: String,
    source: String,
    reference: String,
    gpu: String,
    status: String,
    added: bool,
    blocked: bool,
    can_run: bool,
    card: Option<Value>,
}

struct Pair {
    label: &'static str,
    actual: f64,
    reference: Option<f64>,
}

/// A tag or commit sized for a table column: a full hash is cut to its usual short form.
fn short_ref(reference: &str) -> String {
    if reference.len() == 40 && reference.bytes().all(|b| b.is_ascii_hexdigit()) {
        reference[..10].to_string()
    } else {
        ellipsize(reference, 12)
    }
}

/// One line of the Run Queue table. The header and every row use this, so columns line up.
fn queue_columns<'a>(mark: &'a str, cells: [String; 5]) -> container::Container<'a, Message> {
    let mut line = row![text(mark).size(BUTTON_TEXT).width(22)].spacing(8);
    for (cell, portion) in cells.into_iter().zip([3, 3, 3, 2, 3]) {
        line = line.push(
            text(cell)
                .size(BUTTON_TEXT)
                .width(Length::FillPortion(portion)),
        );
    }
    container(line).max_width(QUEUE_COLUMNS_MAX)
}

fn merge_catalog(catalog: &[Value], builds: &[Value]) -> Vec<CatalogEntry> {
    let mut used = HashSet::new();
    let mut rows = Vec::new();
    for row in catalog {
        let slug = row["slug"].as_str().unwrap_or("").to_string();
        let card = builds
            .iter()
            .find(|card| {
                card["slug"]
                    .as_str()
                    .unwrap_or("")
                    .eq_ignore_ascii_case(&slug)
            })
            .cloned();
        if card.is_some() {
            used.insert(slug.to_ascii_lowercase());
        }
        rows.push(catalog_entry(Some(row), card.as_ref()));
    }
    for card in builds {
        let slug = card["slug"].as_str().unwrap_or("").to_ascii_lowercase();
        if !slug.is_empty() && used.contains(&slug) {
            continue;
        }
        rows.push(catalog_entry(None, Some(card)));
    }
    rows
}

fn catalog_entry(row: Option<&Value>, card: Option<&Value>) -> CatalogEntry {
    let slug = card
        .and_then(|card| card["slug"].as_str())
        .or_else(|| row.and_then(|row| row["slug"].as_str()))
        .unwrap_or("")
        .to_string();
    let select_slug = row
        .and_then(|row| row["slug"].as_str())
        .unwrap_or(&slug)
        .to_string();
    let name = card
        .and_then(|card| card["name"].as_str())
        .or_else(|| row.and_then(|row| row["name"].as_str()))
        .unwrap_or(&slug)
        .to_string();
    let blocked = card
        .and_then(|card| card["blocked"].as_bool())
        .unwrap_or(false)
        || row
            .and_then(|row| row["blocked"].as_bool())
            .unwrap_or(false);
    let added = row.and_then(|row| row["added"].as_bool()).unwrap_or(false) || card.is_some();
    let can_run = card.is_some_and(build_has_exe) && !blocked;
    let status = if blocked {
        "Blocked · unsafe".into()
    } else if let Some(card) = card {
        build_status(card)
    } else if added {
        "Added".into()
    } else {
        "Available".into()
    };
    let source = row
        .and_then(|row| row["source"].as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| card.and_then(|card| card["path"].as_str()))
        .unwrap_or("-")
        .to_string();
    CatalogEntry {
        select_slug,
        slug,
        name,
        source,
        reference: row
            .and_then(|row| row["ref"].as_str())
            .or_else(|| card.and_then(|card| card["revision"].as_str()))
            .unwrap_or("latest")
            .to_string(),
        gpu: row
            .and_then(|row| row["gpu"].as_str())
            .unwrap_or("?")
            .to_string(),
        status,
        added,
        blocked,
        can_run,
        card: card.cloned(),
    }
}

fn build_has_exe(card: &Value) -> bool {
    let path = card["path"].as_str().unwrap_or("");
    card["status"].as_str() != Some("NOT_BUILT")
        && card["installed"].as_bool() != Some(false)
        && !path.is_empty()
        && path != "not built yet"
        && path != "not installed"
}

fn build_status(card: &Value) -> String {
    if card["blocked"].as_bool().unwrap_or(false) {
        return "Blocked · unsafe".into();
    }
    if !build_has_exe(card) {
        return if card["queued"].as_bool().unwrap_or(false) {
            "Queued"
        } else {
            "Not Built"
        }
        .into();
    }
    if card["local"].as_bool().unwrap_or(false) {
        return "Local".into();
    }
    if card["installed"].as_bool().unwrap_or(false) {
        return "Installed".into();
    }
    if card["queued"].as_bool().unwrap_or(false) {
        "Queued"
    } else {
        "Not Built"
    }
    .into()
}

fn hardware_spec(data: &Value) -> Value {
    if data["project"]["hardware"]["OS Name"].as_str().is_some() {
        return data["project"]["hardware"].clone();
    }
    data["results"]["screen"]["systemSpecification"].clone()
}

fn hardware_cpu(spec: &Value) -> String {
    spec["CPU Model"]
        .as_str()
        .unwrap_or("Unavailable")
        .to_string()
}

fn hardware_gpu(spec: &Value) -> String {
    let name = spec["GPU Model"].as_str().unwrap_or("");
    if name.is_empty() {
        return "Unavailable".into();
    }
    match spec["GPU Memory (MB)"].as_f64() {
        Some(mb) if mb > 0.0 => format!("{name} · {} GB", (mb / 1024.0).round() as i64),
        _ => name.to_string(),
    }
}

fn hardware_memory(spec: &Value) -> String {
    match spec["System Memory (MB)"]
        .as_f64()
        .or_else(|| spec["System Memory (MB)"].as_u64().map(|v| v as f64))
    {
        Some(mb) if mb > 0.0 => format!("{} GB", (mb / 1024.0).round() as i64),
        _ => "Unavailable".into(),
    }
}

fn hardware_os(spec: &Value) -> String {
    spec["OS Name"]
        .as_str()
        .or_else(|| spec["OS Version"].as_str())
        .unwrap_or("Windows")
        .to_string()
}

fn kit_description(label: &str) -> &'static str {
    let text = label.to_ascii_lowercase();
    if text.contains("alternate") || text.contains("fairbench") {
        "Kit3 · City pass, parity receipts and results ZIP export."
    } else if text.contains("standard") || text.contains("activity") {
        "Kit4 · Free camera and full routes with PresentMon capture."
    } else {
        "Active benchmark kit for this project."
    }
}

fn display_gate_status(key: &str, status: &str) -> String {
    let key = key.replace(' ', "").to_ascii_uppercase();
    let status = status.to_ascii_uppercase();
    if status == "HOLD" && matches!(key.as_str(), "G2" | "G4" | "ITEM5") {
        "MANUAL".into()
    } else if status.is_empty() {
        "-".into()
    } else {
        status
    }
}

fn comparison_pairs(run: &Value, baseline: Option<&Value>) -> Vec<Pair> {
    [
        ("avgFps", "Average FPS"),
        ("low1Fps", "1% low"),
        ("low01Fps", "0.1% low"),
    ]
    .into_iter()
    .filter_map(|(key, label)| {
        let actual = run[key].as_f64()?;
        if actual < 0.0 {
            return None;
        }
        Some(Pair {
            label,
            actual,
            reference: baseline.and_then(|item| item[key].as_f64()),
        })
    })
    .collect()
}

fn rank_results<'a>(
    runs: &'a [Value],
    key: &str,
    ascending: bool,
) -> Vec<(Option<usize>, &'a Value)> {
    let mut ordered: Vec<_> = runs.iter().rev().collect();
    let metric = |r: &Value, k: &str| r[k].as_f64().unwrap_or_default();
    ordered.sort_by(|a, b| {
        b["avgFps"]
            .as_f64()
            .partial_cmp(&a["avgFps"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| metric(b, "low1Fps").total_cmp(&metric(a, "low1Fps")))
            .then_with(|| metric(b, "timestamp").total_cmp(&metric(a, "timestamp")))
    });
    let mut rows: Vec<_> = ordered
        .into_iter()
        .enumerate()
        .map(|(i, r)| (r["avgFps"].is_number().then_some(i + 1), r))
        .collect();
    rows.sort_by(|(_, a), (_, b)| match (a[key].as_f64(), b[key].as_f64()) {
        (Some(x), Some(y)) => {
            if ascending {
                x.total_cmp(&y)
            } else {
                y.total_cmp(&x)
            }
        }
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        _ => std::cmp::Ordering::Equal,
    });
    rows
}

fn one_decimal(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_f64)
        .map(|n| format!("{n:.1}"))
        .unwrap_or_else(|| "-".into())
}

fn show(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => "-".into(),
    }
}

fn ellipsize(value: &str, max: usize) -> String {
    let mut chars = value.chars();
    let taken: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

fn page_art_slot(page: Page) -> &'static str {
    match page {
        Page::Benchmarks => "queue",
        Page::Builds => "history",
        Page::Results => "empty",
        Page::Settings => "appearance",
        Page::Gates | Page::Freecam => "view",
    }
}

fn moonrise_orbit_crop(
    custom_background: bool,
    banner: Option<&str>,
    wallpaper: Option<&str>,
) -> bool {
    !custom_background
        && wallpaper.filter(|value| !value.is_empty()).is_none()
        && banner == Some("peek")
}

fn filter_label(value: &str) -> &'static str {
    match value {
        "not-added" => "Not added",
        "added" => "Added",
        _ => "All",
    }
}

fn filter_value(label: &str) -> &'static str {
    match label {
        "Not added" => "not-added",
        "Added" => "added",
        _ => "all",
    }
}

// Keep theme hues, but bound luminance on opaque surfaces so even a custom
// wallpaper cannot wash out reading text. Mix in linear light.
fn contrast_color(key: &str, color: Color) -> Color {
    let (target, lighten) = match key {
        "--bg" | "--bg-base" | "--bg-panel" | "--bg-sidebar" | "--surface" | "--panel"
        | "--field" | "--glass-strong" | "--button" => (0.025_f32, false),
        "--border" | "--border-soft" | "--border-subtle" => (0.22, true),
        "--text" => return Color::WHITE,
        "--muted" => (0.55, true),
        "--accent" | "--amber" | "--green" | "--red" | "--pink" => (0.42, true),
        _ => return color,
    };
    let lum = color.relative_luminance();
    if (lighten && lum >= target) || (!lighten && lum <= target) {
        return Color { a: 1.0, ..color };
    }
    let [r, g, b, _] = color.into_linear();
    let adjust = |v: f32| {
        if lighten {
            v + (1.0 - v) * (target - lum) / (1.0 - lum)
        } else {
            v * target / lum
        }
    };
    Color::from_linear_rgba(adjust(r), adjust(g), adjust(b), 1.0)
}

fn parse_color(value: &str) -> Option<Color> {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    let lower = value.to_ascii_lowercase();
    let body = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let parts: Vec<_> = body.split(',').map(str::trim).collect();
    if parts.len() < 3 {
        return None;
    }
    let channel = |part: &str| {
        part.parse::<f32>()
            .ok()
            .map(|n| (n / 255.0).clamp(0.0, 1.0))
    };
    let alpha = if parts.len() > 3 {
        parts[3].parse::<f32>().ok().map(|n| {
            if n > 1.0 {
                (n / 255.0).clamp(0.0, 1.0)
            } else {
                n.clamp(0.0, 1.0)
            }
        })?
    } else {
        1.0
    };
    Some(Color {
        r: channel(parts[0])?,
        g: channel(parts[1])?,
        b: channel(parts[2])?,
        a: alpha,
    })
}

fn parse_hex_color(hex: &str) -> Option<Color> {
    let (r, g, b, a) = match hex.len() {
        3 => {
            let n = u32::from_str_radix(hex, 16).ok()?;
            (
                ((n >> 8) & 0xf) * 17,
                ((n >> 4) & 0xf) * 17,
                (n & 0xf) * 17,
                255,
            )
        }
        6 => {
            let n = u32::from_str_radix(hex, 16).ok()?;
            ((n >> 16) & 0xff, (n >> 8) & 0xff, n & 0xff, 255)
        }
        8 => {
            let n = u32::from_str_radix(hex, 16).ok()?;
            (
                (n >> 24) & 0xff,
                (n >> 16) & 0xff,
                (n >> 8) & 0xff,
                n & 0xff,
            )
        }
        _ => return None,
    };
    Some(Color::from_rgba8(
        r as u8,
        g as u8,
        b as u8,
        a as f32 / 255.0,
    ))
}

fn theme_banner(theme: &Value) -> Option<(&'static str, Option<Rectangle<u32>>)> {
    match &theme["banner"] {
        Value::String(banner) if banner == "peek" => {
            Some(("studio-art/Dora-Moonrise/peek.png", None))
        }
        Value::String(banner) if matches!(banner.as_str(), "crimson" | "emerald") => {
            let path = if banner == "crimson" {
                "studio-art/crimson-header.png"
            } else {
                "studio-art/emerald-header.png"
            };
            // Both paintings put their focal points along the same 210px horizon.
            Some((
                path,
                Some(Rectangle {
                    x: 0,
                    y: 257,
                    width: 2172,
                    height: 210,
                }),
            ))
        }
        Value::String(banner) if banner == "dora-dark" => Some((
            "studio-art/sheet.png",
            Some(Rectangle {
                x: 85,
                y: 236,
                width: 633,
                height: 344,
            }),
        )),
        Value::Array(pair) if pair.len() == 2 => {
            let top = pair[0].as_u64()? as u32;
            let bottom = pair[1].as_u64()? as u32;
            Some((
                "studio-art/banners.png",
                Some(Rectangle {
                    x: 0,
                    y: top,
                    width: 1536,
                    height: bottom.saturating_sub(top),
                }),
            ))
        }
        _ => None,
    }
}

fn load_banner_handle(theme: &Value) -> Option<iced::widget::image::Handle> {
    let (path, crop) = theme_banner(theme)?;
    let handle = if let Some(region) = crop {
        crop_art_file(path, region)?
    } else {
        load_value_handle(&json!(path))?
    };
    Some(widen_banner(handle))
}

/// Header art is a wide strip. Squarer pictures (the moon scene) would render as a
/// small block at the edge, so keep their middle band at the same wide shape as the others.
fn widen_banner(handle: iced::widget::image::Handle) -> iced::widget::image::Handle {
    const WIDE: f32 = 6.5;
    let Some(image) = decode_handle(&handle) else {
        return handle;
    };
    let (width, height) = (image.width(), image.height());
    if height == 0 || width as f32 / height as f32 >= WIDE - 1.0 {
        return handle;
    }
    let band = ((width as f32 / WIDE) as u32).clamp(1, height);
    let top = (height - band) / 2;
    let cropped = image.crop_imm(0, top, width, band);
    let mut bytes = Vec::new();
    if cropped
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .is_err()
    {
        return handle;
    }
    iced::widget::image::Handle::from_bytes(bytes)
}

fn crop_art_file(path: &str, region: Rectangle<u32>) -> Option<iced::widget::image::Handle> {
    let file = art_file(path)?;
    let image = image::open(file).ok()?;
    let cropped = image.crop_imm(region.x, region.y, region.width, region.height);
    let mut bytes = Vec::new();
    cropped
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .ok()?;
    Some(iced::widget::image::Handle::from_bytes(bytes))
}

fn load_art_file(name: &str) -> Option<iced::widget::image::Handle> {
    let handle = art_file(name).and_then(|path| load_path_handle(&path))?;
    Some(if name == "dora-logo.png" {
        mask_logo_handle(handle)
    } else {
        handle
    })
}

fn art_file(name: &str) -> Option<PathBuf> {
    let relative = name.trim_start_matches("studio-art/");
    for root in art_roots() {
        for path in [root.join(relative), root.join(name)] {
            if path.is_file() {
                return Some(path);
            }
        }
        if name.contains("Dora-Moonrise") || relative.contains("Dora-Moonrise") {
            let path = root.join("Dora-Moonrise").join(relative);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn load_theme_handle(theme: &Value, key: &str) -> Option<iced::widget::image::Handle> {
    if key == "logo" {
        if let Some(name) = theme["logo"].as_str() {
            return load_theme_handle(theme, name)
                .or_else(|| load_value_handle(&Value::String(name.to_string())))
                .map(mask_logo_handle);
        }
    }
    if key == "splash" {
        if let Some(name) = theme["splash"].as_str() {
            return load_theme_handle(theme, name);
        }
    }
    if let Some(handle) = load_value_handle(&theme["assets"][key]) {
        return Some(handle);
    }
    if key == "peek" {
        return load_value_handle(&theme["headerImage"]);
    }
    None
}

fn load_value_handle(value: &Value) -> Option<iced::widget::image::Handle> {
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(encoded) = text.split("base64,").nth(1) {
        let bytes =
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded).ok()?;
        return Some(iced::widget::image::Handle::from_bytes(bytes));
    }
    let relative = text.trim_start_matches("studio-art/");
    for root in art_roots() {
        let path = if text.starts_with("studio-art/") {
            root.join(relative)
        } else {
            root.join(text)
        };
        if let Some(handle) = load_path_handle(&path) {
            return Some(handle);
        }
        if text.contains("Dora-Moonrise") {
            if let Some(handle) = load_path_handle(&root.join("Dora-Moonrise").join(relative)) {
                return Some(handle);
            }
        }
    }
    load_path_handle(Path::new(text))
}

fn theme_asset_is_svg(theme: &Value, name: &str) -> bool {
    theme["assets"][name]
        .as_str()
        .map(|text| {
            let lower = text.to_ascii_lowercase();
            lower.contains("image/svg") || lower.ends_with(".svg")
        })
        .unwrap_or(false)
}

fn default_nav_icon(page: Page) -> iced::widget::svg::Handle {
    let path = match page {
        Page::Benchmarks => "M4 13h6V4H4v9Zm0 7h6v-5H4v5Zm10 0h6V11h-6v9Zm0-16v5h6V4h-6Z",
        Page::Freecam => "M2 5h13v14H2zM17 10l5-4v12l-5-4z",
        Page::Builds => {
            "M3 6a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6Zm2 3v9h14V9H5Z"
        }
        Page::Results => "M5 19V9h3v10H5Zm5.5 0V4h3v15h-3ZM16 19v-7h3v7h-3Z",
        Page::Gates => {
            "M12 2 4 5v6c0 5 3.5 9.4 8 11 4.5-1.6 8-6 8-11V5l-8-3Zm-1 14-3.5-3.5 1.4-1.4L11 13.2l4.6-4.6L17 10l-6 6Z"
        }
        Page::Settings => {
            "M19.4 13a7.7 7.7 0 0 0 0-2l2-1.5-2-3.5-2.4 1a7.2 7.2 0 0 0-1.8-1L15 3h-4l-.2 2.8a7.2 7.2 0 0 0-1.8 1l-2.4-1-2 3.5 2 1.5a7.7 7.7 0 0 0 0 2l-2 1.5 2 3.5 2.4-1a7.2 7.2 0 0 0 1.8 1L11 21h4l.2-2.8a7.2 7.2 0 0 0 1.8-1l2.4 1 2-3.5-2-1.5ZM13 15.5a3.5 3.5 0 1 1 0-7 3.5 3.5 0 0 1 0 7Z"
        }
    };
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'><path fill='#F0EEFF' d='{path}'/></svg>"
    );
    iced::widget::svg::Handle::from_memory(svg.into_bytes())
}

fn load_theme_svg(theme: &Value, page: Page) -> Option<iced::widget::svg::Handle> {
    let key = theme["pages"][page.key()]["icon"].as_str()?;
    let text = theme["assets"][key].as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(encoded) = text.split("base64,").nth(1) {
        let bytes =
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded).ok()?;
        return Some(iced::widget::svg::Handle::from_memory(bytes));
    }
    let relative = text.trim_start_matches("studio-art/");
    for root in art_roots() {
        for path in [root.join(relative), root.join(text)] {
            if path.is_file() {
                return Some(iced::widget::svg::Handle::from_path(path));
            }
        }
        if text.contains("Dora-Moonrise") {
            let path = root.join("Dora-Moonrise").join(relative);
            if path.is_file() {
                return Some(iced::widget::svg::Handle::from_path(path));
            }
        }
    }
    None
}

fn fair_settings_columns(available: f32) -> usize {
    // Leave room for the longest switch name, resolution value and column gap.
    (((available + 24.0) / 320.0).floor() as usize).max(1)
}

fn settings_two_column(width: f32) -> bool {
    width >= 980.0
}

fn queue_shows_actions(queue_empty: bool, running: bool) -> bool {
    !queue_empty || running
}

fn theme_frame_name(theme: &Value, page: &str) -> Option<String> {
    theme["pages"][page]["frame"]
        .as_str()
        .or_else(|| theme["frame"].as_str())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

fn header_ledge_h(header_h: f32) -> f32 {
    (header_h * 0.14).clamp(12.0, 18.0)
}

fn brand_metrics(size: Size) -> (f32, f32) {
    let scale = (size.height / WINDOW_MIN_SIZE.height).max(1.0);
    let logo = (104.0 * scale).min(168.0);
    let text = (15.0 * scale).clamp(15.0, 26.0);
    (logo, text)
}

fn header_aspect(handle: &iced::widget::image::Handle) -> f32 {
    let (width, height) = handle_pixels(handle).unwrap_or((2172, 724));
    width as f32 / height.max(1) as f32
}

fn scenery_header_height(size: Size, aspect: f32) -> f32 {
    let aspect = aspect.max(0.2);
    let wanted = (size.height * 0.10).clamp(96.0, 138.0);
    wanted.min(header_main_width(size) / aspect).max(86.0)
}

fn panorama_size(aspect: f32, height: f32, available: f32) -> (f32, f32) {
    // Keep the title clear. Cover crops the quieter left edge in narrow windows.
    let width = (available - 248.0).max(1.0).min(height * aspect);
    (width, height.min(width / 4.5))
}

fn scenery_art_size(aspect: f32, header_h: f32, max_w: f32) -> (f32, f32) {
    let aspect = aspect.max(0.2);
    let art_h = header_h.min(max_w / aspect).max(1.0);
    ((art_h * aspect).min(max_w).max(1.0), art_h)
}

fn sidebar_width(window_width: f32) -> f32 {
    if window_width < 900.0 {
        180.0
    } else {
        230.0
    }
}

fn header_main_width(size: Size) -> f32 {
    (size.width - sidebar_width(size.width) - 42.0).max(320.0)
}

fn header_fade_enabled(theme_id: &str, theme_flag: Option<bool>, page_flag: Option<bool>) -> bool {
    if let Some(flag) = page_flag.or(theme_flag) {
        return flag;
    }
    theme_id != "dora-moonrise"
}

fn side_header_width(handle: &iced::widget::image::Handle, height: f32) -> f32 {
    let (width, image_h) = handle_pixels(handle).unwrap_or((760, 280));
    (width as f32 * (height / image_h.max(1) as f32)).max(1.0)
}

fn handle_pixels(handle: &iced::widget::image::Handle) -> Option<(u32, u32)> {
    match handle {
        iced::widget::image::Handle::Rgba { width, height, .. } => Some((*width, *height)),
        _ => decode_handle(handle).map(|image| (image.width(), image.height())),
    }
}

fn decode_handle(handle: &iced::widget::image::Handle) -> Option<image::DynamicImage> {
    match handle {
        iced::widget::image::Handle::Path(_, path) => image::open(path).ok(),
        iced::widget::image::Handle::Bytes(_, bytes) => image::load_from_memory(bytes).ok(),
        iced::widget::image::Handle::Rgba {
            width,
            height,
            pixels,
            ..
        } => image::RgbaImage::from_raw(*width, *height, pixels.to_vec())
            .map(image::DynamicImage::ImageRgba8),
    }
}

fn mask_logo_handle(handle: iced::widget::image::Handle) -> iced::widget::image::Handle {
    let cache_key = format!("{:?}", handle.id());
    if let Ok(cache) = masked_logo_handles().lock() {
        if let Some(masked) = cache.get(&cache_key) {
            return masked.clone();
        }
    }
    let Some(image) = decode_handle(&handle) else {
        return handle;
    };
    let rgba = remove_edge_black_matte(image).to_rgba8();
    let masked =
        iced::widget::image::Handle::from_rgba(rgba.width(), rgba.height(), rgba.into_raw());
    if let Ok(mut cache) = masked_logo_handles().lock() {
        cache.insert(cache_key, masked.clone());
    }
    masked
}

fn masked_logo_handles() -> &'static Mutex<HashMap<String, iced::widget::image::Handle>> {
    static MASKED: OnceLock<Mutex<HashMap<String, iced::widget::image::Handle>>> = OnceLock::new();
    MASKED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remove_edge_black_matte(image: image::DynamicImage) -> image::DynamicImage {
    let mut rgba = image.to_rgba8();
    let width = rgba.width() as usize;
    let height = rgba.height() as usize;
    let Some(length) = width.checked_mul(height) else {
        return image::DynamicImage::ImageRgba8(rgba);
    };
    if width == 0 || height == 0 {
        return image::DynamicImage::ImageRgba8(rgba);
    }

    let mut matte = vec![false; length];
    let mut pending = Vec::new();
    for x in 0..width {
        enqueue_matte_pixel(x, &rgba, &mut matte, &mut pending);
        enqueue_matte_pixel((height - 1) * width + x, &rgba, &mut matte, &mut pending);
    }
    for y in 0..height {
        enqueue_matte_pixel(y * width, &rgba, &mut matte, &mut pending);
        enqueue_matte_pixel(y * width + width - 1, &rgba, &mut matte, &mut pending);
    }

    while let Some(index) = pending.pop() {
        let x = index % width;
        let y = index / width;
        if x > 0 {
            enqueue_matte_pixel(index - 1, &rgba, &mut matte, &mut pending);
        }
        if x + 1 < width {
            enqueue_matte_pixel(index + 1, &rgba, &mut matte, &mut pending);
        }
        if y > 0 {
            enqueue_matte_pixel(index - width, &rgba, &mut matte, &mut pending);
        }
        if y + 1 < height {
            enqueue_matte_pixel(index + width, &rgba, &mut matte, &mut pending);
        }
    }

    for (index, pixel) in rgba.pixels_mut().enumerate() {
        if matte[index] {
            pixel.0[3] = 0;
        }
    }
    image::DynamicImage::ImageRgba8(rgba)
}

fn enqueue_matte_pixel(
    index: usize,
    image: &image::RgbaImage,
    matte: &mut [bool],
    pending: &mut Vec<usize>,
) {
    if matte[index] {
        return;
    }
    let width = image.width() as usize;
    let pixel = image.get_pixel((index % width) as u32, (index / width) as u32);
    if pixel.0[3] != 0 && pixel.0[0].max(pixel.0[1]).max(pixel.0[2]) <= 40 {
        matte[index] = true;
        pending.push(index);
    }
}

fn faded_header_handle(
    handle: &iced::widget::image::Handle,
    box_w: u32,
    box_h: u32,
    cover: bool,
) -> iced::widget::image::Handle {
    let box_w = box_w.max(1);
    let box_h = box_h.max(1);
    let cache_key = format!("fade-banner2:{:?}:{box_w}x{box_h}:{cover}", handle.id());
    if let Some(cached) = fitted_art()
        .lock()
        .ok()
        .and_then(|cache| cache.get(&cache_key).cloned())
    {
        return cached;
    }
    let Some(image) = decode_handle(handle) else {
        return handle.clone();
    };
    let mut rgba = if cover {
        raster_cover(&image, box_w, box_h)
    } else {
        image
            .resize_exact(box_w, box_h, image::imageops::FilterType::Lanczos3)
            .to_rgba8()
    };
    fade_header_edges(&mut rgba);
    let faded =
        iced::widget::image::Handle::from_rgba(rgba.width(), rgba.height(), rgba.into_raw());
    if let Ok(mut cache) = fitted_art().lock() {
        cache.insert(cache_key, faded.clone());
    }
    faded
}

fn raster_cover(image: &image::DynamicImage, box_w: u32, box_h: u32) -> image::RgbaImage {
    let width = image.width().max(1);
    let height = image.height().max(1);
    let scale = (box_w as f32 / width as f32).max(box_h as f32 / height as f32);
    let crop_w = ((box_w as f32 / scale).round() as u32).clamp(1, width);
    let crop_h = ((box_h as f32 / scale).round() as u32).clamp(1, height);
    let x = (((width - crop_w) as f32) * 0.78).round() as u32;
    let y = (height - crop_h) / 2;
    image
        .crop_imm(x, y, crop_w, crop_h)
        .resize_exact(box_w, box_h, image::imageops::FilterType::Lanczos3)
        .to_rgba8()
}

fn fade_header_edges(image: &mut image::RgbaImage) {
    let width = image.width();
    let height = image.height();
    if width == 0 || height == 0 {
        return;
    }
    let left = (width as f32 * 0.38).max(1.0);
    let right = (width as f32 * 0.16).max(1.0);
    for y in 0..height {
        for x in 0..width {
            let fade = fade_step(x as f32 / left).min(fade_step((width - 1 - x) as f32 / right));
            let pixel = image.get_pixel_mut(x, y);
            pixel[3] = ((pixel[3] as f32) * fade).round() as u8;
        }
    }
}

fn fade_step(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    value * value * (3.0 - 2.0 * value)
}

fn parse_px(value: &str) -> Option<f32> {
    let trimmed = value.trim();
    trimmed
        .strip_suffix("px")
        .unwrap_or(trimmed)
        .parse()
        .ok()
        .filter(|radius| *radius >= 0.0)
}

fn equal_height_row(children: Vec<Element<'_, Message>>) -> Element<'_, Message> {
    let portions = vec![1; children.len()];
    equal_height_row_portions(children, portions, 8.0)
}

fn equal_height_row_portions(
    children: Vec<Element<'_, Message>>,
    portions: Vec<u16>,
    spacing: f32,
) -> Element<'_, Message> {
    Element::new(EqualHeightRow {
        children,
        portions,
        spacing,
    })
}

struct EqualHeightRow<'a> {
    children: Vec<Element<'a, Message>>,
    portions: Vec<u16>,
    spacing: f32,
}

impl EqualHeightRow<'_> {
    fn child_widths(&self, max_width: f32) -> Vec<f32> {
        let count = self.children.len();
        if count == 0 {
            return Vec::new();
        }
        let spacing_total = self.spacing * count.saturating_sub(1) as f32;
        let avail = (max_width - spacing_total).max(0.0);
        let total = self
            .portions
            .iter()
            .copied()
            .map(u32::from)
            .sum::<u32>()
            .max(1) as f32;
        (0..count)
            .map(|index| {
                let portion = self.portions.get(index).copied().unwrap_or(1) as f32;
                avail * portion / total
            })
            .collect()
    }
}

impl iced::advanced::Widget<Message, Theme, iced::Renderer> for EqualHeightRow<'_> {
    fn children(&self) -> Vec<iced::advanced::widget::Tree> {
        self.children
            .iter()
            .map(iced::advanced::widget::Tree::new)
            .collect()
    }

    fn diff(&self, tree: &mut iced::advanced::widget::Tree) {
        tree.diff_children(&self.children);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        renderer: &iced::Renderer,
        limits: &iced::advanced::layout::Limits,
    ) -> iced::advanced::layout::Node {
        let limits = limits.width(Length::Fill).height(Length::Shrink);
        let max = limits.max();
        let widths = self.child_widths(max.width);
        let mut row_h: f32 = 0.0;
        for (index, child) in self.children.iter_mut().enumerate() {
            let child_limits = iced::advanced::layout::Limits::with_compression(
                Size::ZERO,
                Size::new(widths[index], max.height),
                Size::new(false, true),
            );
            let node =
                child
                    .as_widget_mut()
                    .layout(&mut tree.children[index], renderer, &child_limits);
            row_h = row_h.max(node.size().height);
        }
        let mut nodes = Vec::with_capacity(self.children.len());
        let mut x = 0.0;
        for (index, child) in self.children.iter_mut().enumerate() {
            let child_limits = iced::advanced::layout::Limits::new(
                Size::new(widths[index], row_h),
                Size::new(widths[index], row_h),
            );
            let node = child
                .as_widget_mut()
                .layout(&mut tree.children[index], renderer, &child_limits)
                .move_to(iced::Point::new(x, 0.0));
            nodes.push(node);
            x += widths[index] + self.spacing;
        }
        let width = if nodes.is_empty() {
            0.0
        } else {
            (x - self.spacing).max(0.0)
        };
        iced::advanced::layout::Node::with_children(Size::new(width.max(max.width), row_h), nodes)
    }

    fn operate(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            self.children
                .iter_mut()
                .zip(&mut tree.children)
                .zip(layout.children())
                .for_each(|((child, state), layout)| {
                    child
                        .as_widget_mut()
                        .operate(state, layout, renderer, operation);
                });
        });
    }

    fn update(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        event: &iced::Event,
        layout: iced::advanced::Layout<'_>,
        cursor: iced::advanced::mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn iced::advanced::Clipboard,
        shell: &mut iced::advanced::Shell<'_, Message>,
        viewport: &iced::Rectangle,
    ) {
        for ((child, tree), layout) in self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
        {
            child.as_widget_mut().update(
                tree, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
    }

    fn mouse_interaction(
        &self,
        tree: &iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'_>,
        cursor: iced::advanced::mouse::Cursor,
        viewport: &iced::Rectangle,
        renderer: &iced::Renderer,
    ) -> iced::advanced::mouse::Interaction {
        self.children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .map(|((child, tree), layout)| {
                child
                    .as_widget()
                    .mouse_interaction(tree, layout, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or_default()
    }

    fn draw(
        &self,
        tree: &iced::advanced::widget::Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &iced::advanced::renderer::Style,
        layout: iced::advanced::Layout<'_>,
        cursor: iced::advanced::mouse::Cursor,
        viewport: &iced::Rectangle,
    ) {
        for ((child, tree), layout) in self
            .children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
        {
            child
                .as_widget()
                .draw(tree, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &iced::Rectangle,
        translation: iced::Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, Theme, iced::Renderer>> {
        iced::advanced::overlay::from_children(
            &mut self.children,
            tree,
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

fn window_size(splash: bool) -> Size {
    if splash {
        SPLASH_WINDOW_SIZE
    } else {
        WINDOW_SIZE
    }
}

fn window_min_size(splash: bool) -> Size {
    if splash {
        SPLASH_WINDOW_SIZE
    } else {
        WINDOW_MIN_SIZE
    }
}

fn art_context_changed(previous: (Value, Value), current: (Value, Value)) -> bool {
    previous != current
}

/// F11: switches the window between fullscreen and its normal size.
fn toggle_fullscreen() -> Task<Message> {
    iced::window::latest()
        .and_then(|id| iced::window::mode(id).map(move |mode| (id, mode)))
        .then(|(id, mode)| {
            iced::window::set_mode(
                id,
                if mode == iced::window::Mode::Fullscreen {
                    iced::window::Mode::Windowed
                } else {
                    iced::window::Mode::Fullscreen
                },
            )
        })
}

fn set_window_mode(splash: bool) -> Task<Message> {
    let size = window_size(splash);
    let min_size = window_min_size(splash);
    iced::window::latest().then(move |id| match id {
        Some(id) => iced::window::set_resizable(id, true)
            .chain(iced::window::set_max_size(id, None))
            .chain(iced::window::set_min_size(id, Some(min_size)))
            .chain(iced::window::resize(id, size))
            .chain(iced::window::set_resizable(id, !splash)),
        None => Task::none(),
    })
}

/// Capture series of one pass: FPS and game memory against seconds since the pass started.
struct GraphPass {
    name: String,
    fps: Vec<[f64; 2]>,
    memory: Vec<[f64; 2]>,
    vram: Vec<[f64; 2]>,
}

struct GraphData {
    passes: Vec<GraphPass>,
    average: Option<f32>,
    low1: Option<f32>,
    low01: Option<f32>,
}

fn graph_number(value: Option<&Value>) -> Option<f32> {
    let value = value?;
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
        .map(|number| number as f32)
        .filter(|number| number.is_finite() && *number >= 0.0)
}

/// `[t, value]` pairs of the trace with this label, from `read_result_traces` output.
fn trace_series(traces: &Value, label: &str) -> Vec<[f64; 2]> {
    traces["traces"]
        .as_array()
        .and_then(|list| {
            list.iter()
                .find(|trace| trace["label"].as_str() == Some(label))
        })
        .and_then(|trace| trace["points"].as_array())
        .map(|points| {
            points
                .iter()
                .filter_map(|point| Some([point.get(0)?.as_f64()?, point.get(1)?.as_f64()?]))
                .collect()
        })
        .unwrap_or_default()
}

/// Keeps the part of a line (time, value) inside `from..=to`, cutting the end segments exactly at
/// the edges so a zoomed line stops at the plot border instead of spilling over it.
fn trim_line(points: &[[f64; 2]], from: f64, to: f64) -> Vec<[f64; 2]> {
    let mut out: Vec<[f64; 2]> = Vec::new();
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b[0] < from || a[0] > to {
            continue;
        }
        let at = |x: f64| {
            if (b[0] - a[0]).abs() < f64::EPSILON {
                [x, b[1]]
            } else {
                [x, a[1] + (b[1] - a[1]) * (x - a[0]) / (b[0] - a[0])]
            }
        };
        let start = if a[0] < from { at(from) } else { a };
        let end = if b[0] > to { at(to) } else { b };
        if out.last() != Some(&start) {
            out.push(start);
        }
        out.push(end);
    }
    out
}

/// Averages the points between `from` and `to` into bins `width` seconds wide, so the line
/// shows the trend. Narrow bins (zoomed in) keep more of the original detail.
fn bin_window(points: &[[f64; 2]], width: f64, from: f64, to: f64) -> Vec<[f64; 2]> {
    bin_window_by(points, width, from, to, false)
}

/// `bin_window`, keeping each bin's lowest value instead of its mean (the dips the mean hides).
fn bin_window_by(
    points: &[[f64; 2]],
    width: f64,
    from: f64,
    to: f64,
    lowest: bool,
) -> Vec<[f64; 2]> {
    let width = width.max(1e-6);
    let mut bins: Vec<(f64, f64, f64)> = Vec::new();
    for point in points {
        if point[0] < from - width || point[0] > to + width {
            continue;
        }
        let index = (point[0] / width).floor();
        match bins.last_mut() {
            Some(last) if last.0 == index => {
                last.1 = if lowest {
                    last.1.min(point[1])
                } else {
                    last.1 + point[1]
                };
                last.2 += 1.0;
            }
            _ => bins.push((index, point[1], 1.0)),
        }
    }
    bins.into_iter()
        .map(|(index, value, count)| {
            [
                (index + 0.5) * width,
                if lowest { value } else { value / count },
            ]
        })
        .collect()
}

fn load_graph_data(zip: &str, res: &Value) -> Option<GraphData> {
    let mut names: Vec<String> = res["Per-Pass Breakdown"]
        .as_array()
        .map(|passes| {
            passes
                .iter()
                .filter_map(|pass| pass["pass"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if names.is_empty() {
        names.push("run".into());
    }
    let mut passes = Vec::new();
    for name in names {
        let Ok(traces) = crate::read_result_traces_limited(zip.to_string(), name.clone(), 20_000)
        else {
            continue;
        };
        let fps = trace_series(&traces, "FPS");
        if fps.len() < 2 {
            continue;
        }
        let mut memory = trace_series(&traces, "Game memory (MiB)");
        if memory.is_empty() {
            memory = trace_series(&traces, "Memory (MiB)");
        }
        let vram = trace_series(&traces, "VRAM (MiB)");
        passes.push(GraphPass {
            name,
            fps,
            memory,
            vram,
        });
    }
    // VRAM comes from the whole-run samples file (seconds since the run began): cut it into
    // per-pass pieces on the shared timeline.
    let (offsets, _) = graph_layout(&passes);
    for (index, pass) in passes.iter_mut().enumerate() {
        let length = pass.fps.last().map(|point| point[0]).unwrap_or(0.0);
        pass.vram = pass
            .vram
            .iter()
            .filter_map(|point| {
                let local = point[0] - offsets[index];
                (0.0..=length).contains(&local).then_some([local, point[1]])
            })
            .collect();
    }
    if passes.is_empty() {
        return None;
    }
    Some(GraphData {
        passes,
        average: graph_number(res.get("Average FPS")),
        low1: graph_number(res.get("1% Low FPS")),
        low01: graph_number(res.get("0.1% Low FPS")),
    })
}

/// Start time of each pass on the shared timeline (passes run one after another), and the total.
fn graph_layout(passes: &[GraphPass]) -> (Vec<f64>, f64) {
    let mut offsets = Vec::with_capacity(passes.len());
    let mut total = 0.0;
    for pass in passes {
        offsets.push(total);
        let end = pass.fps.last().map(|point| point[0]).unwrap_or(0.0);
        total += end.max(0.0);
    }
    (offsets, total)
}

/// A tidy axis step: the 1, 2, 5 or 10 times a power of ten nearest to `range / target`.
fn nice_step(range: f64, target: f64) -> f64 {
    let raw = (range / target.max(1.0)).max(f64::MIN_POSITIVE);
    let power = 10f64.powf(raw.log10().floor());
    let fraction = raw / power;
    let nice = if fraction <= 1.5 {
        1.0
    } else if fraction <= 3.0 {
        2.0
    } else if fraction <= 7.0 {
        5.0
    } else {
        10.0
    };
    nice * power
}

struct RunGraph {
    data: Arc<GraphData>,
    fps: Color,
    average: Color,
    low1: Color,
    low01: Color,
    memory: Color,
    vram: Color,
    text: Color,
    muted: Color,
}

/// Zoom window and drag state of the graph, kept by the canvas between events.
#[derive(Default)]
struct GraphView {
    /// Visible time range in seconds on the shared timeline; `None` shows everything.
    window: Option<(f64, f64)>,
    /// Pointer x, window start and end when a pan began.
    drag: Option<(f32, f64, f64)>,
}

const GRAPH_LEFT: f32 = 50.0;
const GRAPH_RIGHT: f32 = 92.0;

impl canvas::Program<Message> for RunGraph {
    type State = GraphView;

    fn update(
        &self,
        state: &mut GraphView,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        use iced::mouse::{Button, Event as Mouse, ScrollDelta};
        let canvas::Event::Mouse(mouse) = event else {
            return None;
        };
        let plot_w = (bounds.width - GRAPH_LEFT - GRAPH_RIGHT).max(1.0);
        let (_, total) = graph_layout(&self.data.passes);
        let total = total.max(1.0);
        let (start, end) = state.window.unwrap_or((0.0, total));
        let span = end - start;
        let inside = cursor
            .position_in(bounds)
            .filter(|point| point.x >= GRAPH_LEFT && point.x <= GRAPH_LEFT + plot_w);
        let clamp_window = |from: f64, span: f64| {
            let from = from.clamp(0.0, (total - span).max(0.0));
            if span >= total - 1e-6 {
                None
            } else {
                Some((from, from + span))
            }
        };
        match mouse {
            Mouse::WheelScrolled { delta } => {
                let point = inside?;
                let (ScrollDelta::Lines { y, .. } | ScrollDelta::Pixels { y, .. }) = delta;
                let factor = 0.8_f64.powf(f64::from(*y).clamp(-6.0, 6.0));
                let fraction = f64::from((point.x - GRAPH_LEFT) / plot_w);
                let anchor = start + fraction * span;
                let new_span = (span * factor).clamp(total.min(0.5), total);
                state.window = clamp_window(anchor - fraction * new_span, new_span);
                Some(canvas::Action::request_redraw().and_capture())
            }
            Mouse::ButtonPressed(Button::Left) => {
                let point = inside?;
                state.window?;
                state.drag = Some((point.x, start, end));
                Some(canvas::Action::request_redraw().and_capture())
            }
            Mouse::ButtonPressed(Button::Right) => {
                inside?;
                state.window = None;
                state.drag = None;
                Some(canvas::Action::request_redraw().and_capture())
            }
            Mouse::ButtonReleased(Button::Left) => {
                state.drag.take()?;
                Some(canvas::Action::request_redraw())
            }
            Mouse::CursorMoved { .. } => {
                if let (Some((origin, from, to)), Some(point)) = (state.drag, cursor.position()) {
                    let shift = f64::from((point.x - bounds.x - origin) / plot_w) * (to - from);
                    state.window = clamp_window(from - shift, to - from);
                }
                Some(canvas::Action::request_redraw())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &GraphView,
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let (left, right, top, bottom) = (GRAPH_LEFT, GRAPH_RIGHT, 36.0_f32, 30.0_f32);
        let plot_w = (bounds.width - left - right).max(1.0);
        // FPS panel on top, a slim memory panel underneath, both on the same time axis.
        let gap = 34.0_f32;
        let usable = (bounds.height - top - bottom - gap).max(40.0);
        let fps_h = usable * 0.66;
        let mem_top = top + fps_h + gap;
        let mem_h = usable - fps_h;
        let label = |frame: &mut canvas::Frame,
                     content: String,
                     x: f32,
                     y: f32,
                     color: Color,
                     size: f32| {
            frame.fill_text(canvas::Text {
                content,
                position: Point::new(x, y),
                color,
                size: Pixels(size),
                ..canvas::Text::default()
            });
        };
        let text_width = |content: &str, size: f32| content.chars().count() as f32 * size * 0.56;

        let (offsets, total) = graph_layout(&self.data.passes);
        let total = total.max(1.0);
        let (view_start, view_end) = state.window.unwrap_or((0.0, total));
        let view_span = (view_end - view_start).max(1e-6);
        // About one point per six pixels: narrower bins (more detail) the further you zoom in.
        let bin_width = (view_span / f64::from(plot_w / 6.0))
            .max(1e-3)
            .max(if state.window.is_none() { 1.0 } else { 0.0 });
        let binned: Vec<Vec<[f64; 2]>> = self
            .data
            .passes
            .iter()
            .enumerate()
            .map(|(index, pass)| {
                bin_window(
                    &pass.fps,
                    bin_width,
                    view_start - offsets[index],
                    view_end - offsets[index],
                )
            })
            .collect();
        let dips: Vec<Vec<[f64; 2]>> = self
            .data
            .passes
            .iter()
            .enumerate()
            .map(|(index, pass)| {
                bin_window_by(
                    &pass.fps,
                    bin_width,
                    view_start - offsets[index],
                    view_end - offsets[index],
                    true,
                )
            })
            .collect();
        let visible = |index: usize, local: f64| {
            let at = offsets[index] + local;
            at >= view_start - bin_width && at <= view_end + bin_width
        };
        let all_fps = || {
            binned.iter().enumerate().flat_map(move |(index, series)| {
                series
                    .iter()
                    .filter(move |point| visible(index, point[0]))
                    .map(|point| point[1])
            })
        };
        let highest = all_fps().fold(0.0_f64, f64::max).max(1.0);
        let lowest = all_fps()
            .chain(dips.iter().enumerate().flat_map(|(index, series)| {
                series
                    .iter()
                    .filter(move |point| visible(index, point[0]))
                    .map(|point| point[1])
            }))
            .fold(f64::MAX, f64::min)
            .min(highest);
        let (lowest, highest) = if state.window.is_none() {
            let lows = [self.data.low01, self.data.low1]
                .into_iter()
                .flatten()
                .map(f64::from)
                .fold(lowest, f64::min);
            (lows, highest)
        } else {
            (lowest, highest)
        };
        let fps_step = nice_step((highest - lowest).max(10.0), 5.0);
        let fps_top = (highest / fps_step).ceil() * fps_step;
        let fps_bottom = (((lowest - fps_step * 0.5) / fps_step).floor() * fps_step).max(0.0);
        let fps_span = (fps_top - fps_bottom).max(fps_step);
        let y_fps = |fps: f64| top + fps_h * (1.0 - ((fps - fps_bottom) / fps_span) as f32);
        // One slim panel per memory series that has data: system RAM and video memory.
        let wanted: [(&str, Color, Vec<&Vec<[f64; 2]>>); 2] = [
            (
                "RAM",
                self.memory,
                self.data.passes.iter().map(|pass| &pass.memory).collect(),
            ),
            (
                "VRAM",
                self.vram,
                self.data.passes.iter().map(|pass| &pass.vram).collect(),
            ),
        ];
        struct MemoryPanel {
            name: &'static str,
            color: Color,
            series: Vec<Vec<[f64; 2]>>,
            top: f32,
            height: f32,
            low: f64,
            span: f64,
            high: f64,
            step: f64,
        }
        let mut panels: Vec<MemoryPanel> = Vec::new();
        for (name, color, per_pass) in wanted {
            let series: Vec<Vec<[f64; 2]>> = per_pass
                .iter()
                .enumerate()
                .map(|(index, points)| {
                    let kept: Vec<[f64; 2]> = points
                        .iter()
                        .copied()
                        .filter(|point| visible(index, point[0]))
                        .collect();
                    let stride = (kept.len() / (plot_w as usize * 2).max(1)).max(1);
                    kept.into_iter().step_by(stride).collect()
                })
                .collect();
            if series.iter().all(|points| points.len() < 2) {
                continue;
            }
            panels.push(MemoryPanel {
                name,
                color,
                series,
                top: 0.0,
                height: 0.0,
                low: 0.0,
                span: 1.0,
                high: 0.0,
                step: 1.0,
            });
        }
        let panel_gap = 10.0_f32;
        if !panels.is_empty() {
            let each = (mem_h - panel_gap * (panels.len() as f32 - 1.0)) / panels.len() as f32;
            for (position, panel) in panels.iter_mut().enumerate() {
                panel.top = mem_top + position as f32 * (each + panel_gap);
                panel.height = each;
                let values = || {
                    panel
                        .series
                        .iter()
                        .flat_map(|points| points.iter().map(|point| point[1]))
                };
                let high = values().fold(0.0_f64, f64::max);
                let low = values().fold(f64::MAX, f64::min).min(high);
                let step = nice_step((high - low).max(100.0), 2.0);
                let ceiling = (high / step).ceil().max(1.0) * step;
                panel.low = ((low / step).floor() * step).max(0.0);
                panel.high = ceiling;
                panel.step = step;
                panel.span = (ceiling - panel.low).max(step);
            }
        }
        let x_of = |t: f64| left + plot_w * ((t - view_start) / view_span) as f32;
        let grid = Color {
            a: 0.10,
            ..self.text
        };
        let axis = Color {
            a: 0.30,
            ..self.text
        };

        // Each panel sits on its own shaded plate so FPS and the memory graphs read as separate.
        let plate = Color {
            a: 0.045,
            ..self.text
        };
        frame.fill_rectangle(Point::new(left, top), Size::new(plot_w, fps_h), plate);
        label(
            &mut frame,
            "FPS".into(),
            left + plot_w + 8.0,
            top + fps_h - 14.0,
            self.fps,
            11.5,
        );
        for panel in &panels {
            frame.fill_rectangle(
                Point::new(left, panel.top),
                Size::new(plot_w, panel.height),
                plate,
            );
        }

        // FPS grid and labels.
        let mut value = fps_bottom;
        while value <= fps_top + fps_step * 0.01 {
            let y = y_fps(value);
            frame.stroke(
                &canvas::Path::line(Point::new(left, y), Point::new(left + plot_w, y)),
                Stroke::default().with_color(grid).with_width(1.0),
            );
            let content = format!("{value:.0}");
            label(
                &mut frame,
                content.clone(),
                left - 8.0 - text_width(&content, 11.5),
                y - 6.5,
                self.muted,
                11.5,
            );
            value += fps_step;
        }

        // Pass dividers and names.
        for (index, pass) in self.data.passes.iter().enumerate() {
            let x = x_of(offsets[index]);
            let pass_end = offsets.get(index + 1).copied().unwrap_or(total);
            if pass_end < view_start || offsets[index] > view_end {
                continue;
            }
            if index > 0 && x >= left {
                frame.stroke(
                    &canvas::Path::line(Point::new(x, top), Point::new(x, mem_top + mem_h)),
                    Stroke::default().with_color(axis).with_width(1.0),
                );
            }
            label(
                &mut frame,
                pass.name.clone(),
                x.max(left) + 8.0,
                top + 4.0,
                self.muted,
                12.0,
            );
        }

        // Faint line through each bin's lowest frame rate, so the dips the average smooths over
        // (the 1% and 0.1% lows) are still visible.
        for (index, series) in dips.iter().enumerate() {
            let shifted: Vec<[f64; 2]> = series
                .iter()
                .map(|point| [offsets[index] + point[0], point[1]])
                .collect();
            let trimmed = trim_line(&shifted, view_start, view_end);
            if trimmed.len() < 2 {
                continue;
            }
            let line = canvas::Path::new(|builder| {
                for (position, point) in trimmed.iter().enumerate() {
                    let at = Point::new(x_of(point[0]), y_fps(point[1]));
                    if position == 0 {
                        builder.move_to(at);
                    } else {
                        builder.line_to(at);
                    }
                }
            });
            frame.stroke(
                &line,
                Stroke::default()
                    .with_color(Color { a: 0.4, ..self.fps })
                    .with_width(1.2),
            );
        }

        // The FPS line: one solid, clearly dominant colour.
        for (index, series) in binned.iter().enumerate() {
            let shifted: Vec<[f64; 2]> = series
                .iter()
                .map(|point| [offsets[index] + point[0], point[1]])
                .collect();
            let trimmed = trim_line(&shifted, view_start, view_end);
            if trimmed.len() < 2 {
                continue;
            }
            let line = canvas::Path::new(|builder| {
                for (position, point) in trimmed.iter().enumerate() {
                    let at = Point::new(x_of(point[0]), y_fps(point[1]));
                    if position == 0 {
                        builder.move_to(at);
                    } else {
                        builder.line_to(at);
                    }
                }
            });
            frame.stroke(
                &line,
                Stroke::default().with_color(self.fps).with_width(2.4),
            );
        }

        // Average and lows: dashed lines, named in the right margin so they never cover the data.
        let dashed = |color: Color| {
            let mut stroke = Stroke::default().with_color(color).with_width(1.4);
            stroke.line_dash = canvas::LineDash {
                segments: &[7.0, 5.0],
                offset: 0,
            };
            stroke
        };
        let mut references: Vec<(f32, String, Color)> = [
            ("avg", self.data.average, self.average),
            ("1% low", self.data.low1, self.low1),
            ("0.1% low", self.data.low01, self.low01),
        ]
        .into_iter()
        .filter_map(|(name, value, color)| {
            value
                .filter(|value| (*value as f64) >= fps_bottom && (*value as f64) <= fps_top)
                .map(|value| (y_fps(value as f64), format!("{name} {value:.1}"), color))
        })
        .collect();
        for (y, _, color) in &references {
            frame.stroke(
                &canvas::Path::line(Point::new(left, *y), Point::new(left + plot_w, *y)),
                dashed(*color),
            );
        }
        references.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut previous = f32::MIN;
        for (y, content, color) in &references {
            let y = y.max(previous + 15.0);
            label(
                &mut frame,
                content.clone(),
                left + plot_w + 8.0,
                y - 7.0,
                *color,
                11.5,
            );
            previous = y;
        }

        // Memory panels.
        for panel in &panels {
            let y_of =
                |mb: f64| panel.top + panel.height * (1.0 - ((mb - panel.low) / panel.span) as f32);
            frame.stroke(
                &canvas::Path::line(
                    Point::new(left, panel.top + panel.height),
                    Point::new(left + plot_w, panel.top + panel.height),
                ),
                Stroke::default().with_color(grid).with_width(1.0),
            );
            for value in [panel.low, panel.high] {
                let content = format!("{value:.0}");
                label(
                    &mut frame,
                    content.clone(),
                    left - 8.0 - text_width(&content, 11.0),
                    y_of(value) - 6.5,
                    self.muted,
                    11.0,
                );
            }
            label(
                &mut frame,
                format!("{} (MiB)", panel.name),
                left + plot_w + 8.0,
                panel.top + panel.height / 2.0 - 7.0,
                panel.color,
                11.5,
            );
            for (index, series) in panel.series.iter().enumerate() {
                let shifted: Vec<[f64; 2]> = series
                    .iter()
                    .map(|point| [offsets[index] + point[0], point[1]])
                    .collect();
                let trimmed = trim_line(&shifted, view_start, view_end);
                if trimmed.len() < 2 {
                    continue;
                }
                let path = canvas::Path::new(|builder| {
                    for (position, point) in trimmed.iter().enumerate() {
                        let at = Point::new(x_of(point[0]), y_of(point[1]));
                        if position == 0 {
                            builder.move_to(at);
                        } else {
                            builder.line_to(at);
                        }
                    }
                });
                frame.stroke(
                    &path,
                    Stroke::default().with_color(panel.color).with_width(1.6),
                );
            }
        }

        // Time axis along the bottom.
        let time_step = nice_step(view_span, 8.0);
        let mut tick = (view_start / time_step).ceil() * time_step;
        while tick <= view_end + time_step * 0.01 {
            let x = x_of(tick);
            let content = if time_step < 1.0 {
                format!("{tick:.1}s")
            } else {
                format!("{tick:.0}s")
            };
            label(
                &mut frame,
                content.clone(),
                x - text_width(&content, 11.5) / 2.0,
                mem_top + mem_h + 8.0,
                self.muted,
                11.5,
            );
            tick += time_step;
        }

        // Legend.
        let fps_name = if bin_width >= 0.995 {
            format!("FPS ({bin_width:.0} s average)")
        } else {
            format!("FPS ({:.0} ms average)", bin_width * 1000.0)
        };
        let mut x = left;
        for (name, color) in [
            (fps_name.as_str(), self.fps),
            ("Average", self.average),
            ("1% low", self.low1),
            ("0.1% low", self.low01),
        ] {
            frame.fill_rectangle(Point::new(x, 14.0), Size::new(16.0, 4.0), color);
            label(&mut frame, name.to_string(), x + 22.0, 8.0, self.text, 12.0);
            x += 22.0 + text_width(name, 12.0) + 24.0;
        }

        let hint = if state.window.is_some() {
            "drag to pan  |  scroll to zoom  |  right-click to reset"
        } else {
            "scroll to zoom"
        };
        label(
            &mut frame,
            hint.to_string(),
            left + plot_w - text_width(hint, 11.5),
            top - 20.0,
            self.muted,
            11.5,
        );

        // Crosshair and read-out under the pointer.
        if let Some(position) = cursor.position_in(bounds) {
            if position.x >= left
                && position.x <= left + plot_w
                && position.y >= top
                && position.y <= mem_top + mem_h
            {
                let time = view_start + ((position.x - left) / plot_w) as f64 * view_span;
                let index = offsets
                    .iter()
                    .rposition(|start| *start <= time)
                    .unwrap_or(0);
                let pass = &self.data.passes[index];
                let local = time - offsets[index];
                let nearest = |series: &[[f64; 2]]| {
                    series
                        .iter()
                        .min_by(|a, b| (a[0] - local).abs().total_cmp(&(b[0] - local).abs()))
                        .map(|point| point[1])
                };
                frame.stroke(
                    &canvas::Path::line(
                        Point::new(position.x, top),
                        Point::new(position.x, mem_top + mem_h),
                    ),
                    Stroke::default()
                        .with_color(Color {
                            a: 0.45,
                            ..self.text
                        })
                        .with_width(1.0),
                );
                let mut lines = vec![format!("{}  {:.0}s", pass.name, local)];
                if let Some(fps) = nearest(&binned[index]) {
                    lines.push(format!("{fps:.1} FPS"));
                }
                for panel in &panels {
                    if let Some(memory) = nearest(&panel.series[index]) {
                        lines.push(format!("{} {memory:.0} MiB", panel.name));
                    }
                }
                let width = lines
                    .iter()
                    .map(|line| text_width(line, 12.0))
                    .fold(0.0_f32, f32::max)
                    + 16.0;
                let height = lines.len() as f32 * 17.0 + 10.0;
                let box_x = if position.x + 14.0 + width > left + plot_w {
                    position.x - 14.0 - width
                } else {
                    position.x + 14.0
                };
                let box_y = (position.y - height / 2.0).clamp(top, mem_top + mem_h - height);
                frame.fill_rectangle(
                    Point::new(box_x, box_y),
                    Size::new(width, height),
                    Color {
                        a: 0.94,
                        ..Color::from_rgb(0.05, 0.05, 0.12)
                    },
                );
                for (row_index, line) in lines.iter().enumerate() {
                    label(
                        &mut frame,
                        line.clone(),
                        box_x + 8.0,
                        box_y + 6.0 + row_index as f32 * 17.0,
                        self.text,
                        12.0,
                    );
                }
            }
        }
        vec![frame.into_geometry()]
    }
}

fn art_fit_box(key: &str) -> (u32, u32) {
    match key {
        "wallpaper" | "frame" => (0, 0),
        "logo" | "mark" | "default-logo" => (256, 256),
        "header" => (2172, 400),
        "peek" | "splash" => (760, 280),
        "seated" => (560, 560),
        key if key.starts_with("icon:") => (36, 36),
        key if key.starts_with("page:") => (PAGE_ART_W as u32, PAGE_ART_H as u32),
        _ => (720, 720),
    }
}

fn fit_handle(
    handle: iced::widget::image::Handle,
    max_w: u32,
    max_h: u32,
) -> iced::widget::image::Handle {
    fit_handle_with(handle, max_w, max_h, false)
}

/// Like `fit_handle`, optionally sharpening the final downscale (small icons and logos).
fn fit_handle_with(
    handle: iced::widget::image::Handle,
    max_w: u32,
    max_h: u32,
    sharpen: bool,
) -> iced::widget::image::Handle {
    let cache_key = format!("{:?}:{max_w}x{max_h}:{sharpen}", handle.id());
    if let Some(cached) = fitted_art()
        .lock()
        .ok()
        .and_then(|cache| cache.get(&cache_key).cloned())
    {
        return cached;
    }
    let decoded = match &handle {
        iced::widget::image::Handle::Path(_, path) => image::open(path).ok(),
        iced::widget::image::Handle::Bytes(_, bytes) => image::load_from_memory(bytes).ok(),
        iced::widget::image::Handle::Rgba {
            width,
            height,
            pixels,
            ..
        } => image::RgbaImage::from_raw(*width, *height, pixels.to_vec())
            .map(image::DynamicImage::ImageRgba8),
    };
    let Some(image) = decoded else {
        return handle;
    };
    let fitted = fit_image(image, max_w, max_h);
    let mut rgba = fitted.to_rgba8();
    if sharpen && (rgba.width() <= 160 || rgba.height() <= 160) {
        rgba = image::imageops::unsharpen(&rgba, 1.0, 1);
    }
    let handle =
        iced::widget::image::Handle::from_rgba(rgba.width(), rgba.height(), rgba.into_raw());
    if let Ok(mut cache) = fitted_art().lock() {
        cache.insert(cache_key, handle.clone());
    }
    handle
}

#[allow(clippy::type_complexity)]
fn header_art() -> &'static Mutex<HashMap<String, Option<iced::widget::image::Handle>>> {
    static HEADERS: OnceLock<Mutex<HashMap<String, Option<iced::widget::image::Handle>>>> =
        OnceLock::new();
    HEADERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn fitted_art() -> &'static Mutex<HashMap<String, iced::widget::image::Handle>> {
    static FITTED: OnceLock<Mutex<HashMap<String, iced::widget::image::Handle>>> = OnceLock::new();
    FITTED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn fit_image(image: image::DynamicImage, max_w: u32, max_h: u32) -> image::DynamicImage {
    let (width, height) = (image.width().max(1), image.height().max(1));
    if width <= max_w && height <= max_h {
        return image;
    }
    let scale = (max_w as f32 / width as f32).min(max_h as f32 / height as f32);
    let target_w = ((width as f32) * scale).round().max(1.0) as u32;
    let target_h = ((height as f32) * scale).round().max(1.0) as u32;
    // Resize with premultiplied alpha so transparent pixels do not darken the edges.
    let mut premultiplied = image.to_rgba8();
    for px in premultiplied.pixels_mut() {
        let a = px[3] as u32;
        for c in 0..3 {
            px[c] = ((px[c] as u32 * a + 127) / 255) as u8;
        }
    }
    let mut current = image::DynamicImage::ImageRgba8(premultiplied);
    while current.width() > target_w.saturating_mul(2)
        || current.height() > target_h.saturating_mul(2)
    {
        let next_w = (current.width() / 2).max(target_w);
        let next_h = (current.height() / 2).max(target_h);
        current = current.resize_exact(next_w, next_h, image::imageops::FilterType::Triangle);
    }
    let resized = current
        .resize_exact(target_w, target_h, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let mut out = resized;
    for px in out.pixels_mut() {
        let a = px[3] as u32;
        if a > 0 && a < 255 {
            for c in 0..3 {
                px[c] = ((px[c] as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    image::DynamicImage::ImageRgba8(out)
}

fn load_path_handle(path: &Path) -> Option<iced::widget::image::Handle> {
    if path.is_file() {
        Some(iced::widget::image::Handle::from_path(path))
    } else {
        None
    }
}

fn art_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.join("assets/themes"));
            roots.push(dir.join("assets"));
        }
    }
    roots.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../assets/themes"));
    roots.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../assets"));
    roots
}

fn fill_bar(img: &mut image::RgbImage, x: u32, y: u32, width: u32, height: u32, color: [u8; 3]) {
    for yy in y..y.saturating_add(height).min(img.height()) {
        for xx in x..x.saturating_add(width).min(img.width()) {
            img.put_pixel(xx, yy, image::Rgb(color));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorting_keeps_fps_rank_and_missing_values_last() {
        let runs = [
            json!({"avgFps":60,"frameTimeMs":23}),
            json!({"avgFps":60,"low1Fps":55,"frameTimeMs":24}),
            json!({}),
        ];
        let rows = rank_results(&runs, "frameTimeMs", true);
        assert_eq!(
            rows.iter().map(|r| r.0).collect::<Vec<_>>(),
            [Some(2), Some(1), None]
        );
        assert_eq!(rank_results(&runs, "frameTimeMs", false)[2].0, None);
    }

    #[test]
    fn window_keeps_the_old_studio_minimum_size() {
        assert_eq!(WINDOW_SIZE, Size::new(1440.0, 900.0));
        assert_eq!(WINDOW_MIN_SIZE, Size::new(1080.0, 700.0));
        assert_eq!(sidebar_width(1080.0), 230.0);
        assert_eq!(sidebar_width(800.0), 180.0);
        assert_eq!(brand_metrics(WINDOW_MIN_SIZE), (104.0, 15.0));
        let (logo, text) = brand_metrics(Size::new(1440.0, 1400.0));
        assert_eq!(logo, 168.0);
        assert!(text > 15.0);
        assert!(logo <= sidebar_width(1440.0) - 28.0);
    }

    #[test]
    fn illustrated_navigation_packs_include_freecam() {
        let packs = crate::studio_themes();
        let themed: Vec<_> = packs.iter().filter(|pack| pack["pages"]["builds"]["icon"].is_string()).collect();
        assert!(themed.len() >= 2);
        for pack in themed {
            let key = pack["pages"]["freecam"]["icon"].as_str().unwrap();
            assert!(load_theme_svg(pack, Page::Freecam).is_some() && theme_asset_is_svg(pack,key)
                || load_theme_handle(pack,key).is_some(), "{}", pack["id"]);
        }
    }

    #[test]
    fn launcher_uses_a_compact_splash_before_the_studio_window() {
        assert_eq!(SPLASH_WINDOW_SIZE, Size::new(380.0, 168.0));
        assert_eq!(window_size(true), SPLASH_WINDOW_SIZE);
        assert_eq!(window_min_size(true), SPLASH_WINDOW_SIZE);
        assert_eq!(window_size(false), WINDOW_SIZE);
        assert_eq!(window_min_size(false), WINDOW_MIN_SIZE);
    }

    #[test]
    fn artwork_preferences_follow_live_state_and_restore_after_runs() {
        for (mode, visible) in [
            (ArtworkMode::Always, [true, true, true]),
            (ArtworkMode::Idle, [true, false, true]),
            (ArtworkMode::Hidden, [false, false, false]),
        ] {
            let data = json!({"settings":{"artwork_mode":mode.key()}});
            assert_eq!(
                [false, true, false].map(|running| ArtworkMode::current(&data).visible(running)),
                visible
            );
        }
        assert_eq!(ArtworkMode::current(&json!({})), ArtworkMode::Always);
    }

    #[test]
    fn contrast_mode_handles_all_pack_and_page_colors() {
        for theme in crate::studio_themes() {
            for page in PAGES {
                let resolve = |key: &str, fallback| {
                    let color = theme["pages"][page.key()]["vars"][key]
                        .as_str()
                        .or_else(|| theme["vars"][key].as_str())
                        .and_then(parse_color)
                        .unwrap_or(fallback);
                    contrast_color(key, color)
                };
                for surface in ["--bg", "--bg-panel", "--bg-sidebar", "--field", "--button"] {
                    let bg = resolve(surface, Color::WHITE);
                    assert_eq!(bg.a, 1.0);
                    for key in [
                        "--text", "--muted", "--accent", "--green", "--red", "--amber", "--pink",
                        "--border",
                    ] {
                        let fg = resolve(key, Color::BLACK);
                        assert!(
                            fg.relative_contrast(bg) >= if key == "--border" { 3.0 } else { 4.5 },
                            "{} {key} on {surface}",
                            theme["id"]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn non_art_state_changes_do_not_invalidate_theme_art() {
        let theme = json!({"id":"moonrise", "headerImage":"moonrise.png"});
        let background = json!("wallpaper.png");
        assert!(!art_context_changed(
            (theme.clone(), background.clone()),
            (theme.clone(), background.clone()),
        ));
        assert!(art_context_changed(
            (theme.clone(), background.clone()),
            (json!({"id":"frostbyte"}), background.clone()),
        ));
        assert!(art_context_changed(
            (theme.clone(), background.clone()),
            (theme, json!("other-wallpaper.png")),
        ));
    }

    #[test]
    fn logo_matte_removes_edge_black_but_preserves_enclosed_black_details() {
        let mut source = image::RgbaImage::from_pixel(7, 7, image::Rgba([0, 0, 0, 255]));
        for y in 1..6 {
            for x in 1..6 {
                source.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
            }
        }
        source.put_pixel(3, 3, image::Rgba([0, 0, 0, 255]));

        let result = remove_edge_black_matte(image::DynamicImage::ImageRgba8(source)).to_rgba8();
        assert_eq!(result.get_pixel(0, 0).0[3], 0);
        assert_eq!(result.get_pixel(3, 3).0[3], 255);
        assert_eq!(result.get_pixel(2, 2).0[3], 255);
    }

    #[test]
    fn bundled_dora_logo_background_is_transparent() {
        let handle = load_art_file("dora-logo.png").expect("bundled Dora logo");
        let logo = decode_handle(&handle)
            .expect("decode masked Dora logo")
            .to_rgba8();
        assert_eq!(logo.get_pixel(0, 0).0[3], 0);
        assert!(logo.pixels().any(|pixel| pixel.0[3] > 0));
    }

    #[test]
    fn panoramic_headers_fit_beside_the_title_and_refresh_button() {
        for banner in ["crimson", "emerald"] {
            let handle = load_banner_handle(&json!({"banner":banner})).unwrap();
            assert_eq!(handle_pixels(&handle), Some((2172, 210)));
            let aspect = header_aspect(&handle);
            for size in [
                Size::new(1080., 700.),
                Size::new(1920., 1080.),
                Size::new(2560., 1440.),
            ] {
                let available = header_main_width(size) - HEADER_REFRESH_INSET;
                let height = scenery_header_height(size, aspect);
                let (w, h) = panorama_size(aspect, height, available);
                assert!(w + 248.0 <= available + 0.1 && h <= height);
                assert!(w >= 430.0 && h >= 85.0);
            }
        }
    }

    #[test]
    fn scenery_header_keeps_the_full_image() {
        let height = scenery_header_height(Size::new(2556.0, 1380.0), 3.0);
        let (art_w, art_h) =
            scenery_art_size(3.0, height, header_main_width(Size::new(2556.0, 1380.0)));
        assert!((art_w / art_h - 3.0).abs() < 0.01);
        assert!(art_h <= 138.0);
        assert!(art_h >= 96.0);
        let banner_h = scenery_header_height(Size::new(1080.0, 700.0), 11.0);
        let (banner_w, banner_art_h) =
            scenery_art_size(11.0, banner_h, header_main_width(Size::new(1080.0, 700.0)));
        assert!((banner_w / banner_art_h - 11.0).abs() < 0.05);
        assert!(banner_w <= header_main_width(Size::new(1080.0, 700.0)) + 0.5);
        assert!(HEADER_REFRESH_INSET >= 96.0);
    }

    #[test]
    fn fair_settings_expand_with_panel_width() {
        assert_eq!(fair_settings_columns(285.0), 1);
        assert_eq!(fair_settings_columns(720.0), 2);
        assert_eq!(fair_settings_columns(1600.0), 5);
        assert_eq!(fair_settings_columns(2000.0), 6);
    }

    #[test]
    fn settings_keeps_two_columns_at_the_minimum_window() {
        assert!(settings_two_column(WINDOW_MIN_SIZE.width));
        assert!(settings_two_column(WINDOW_SIZE.width));
        assert!(!settings_two_column(900.0));
    }

    #[test]
    fn page_titles_cover_the_six_screens() {
        let titles: Vec<_> = PAGES.iter().map(|page| page.title()).collect();
        assert_eq!(
            titles,
            [
                "Benchmarks",
                "Builds",
                "Freecam",
                "Results",
                "Gates & Logs",
                "Settings"
            ]
        );
    }

    #[test]
    fn graph_places_passes_end_to_end_and_reads_trace_series() {
        let pass = |name: &str, end: f64| GraphPass {
            name: name.into(),
            fps: vec![[0.0, 60.0], [end, 55.0]],
            memory: Vec::new(),
            vram: Vec::new(),
        };
        let (offsets, total) = graph_layout(&[pass("prologue", 90.0), pass("openworld", 80.0)]);
        assert_eq!(offsets, vec![0.0, 90.0]);
        assert_eq!(total, 170.0);

        let traces = json!({"traces": [
            {"label": "FPS", "points": [[0.0, 60.0], [1.0, 58.5]]},
            {"label": "Game memory (MiB)", "points": [[0.0, 5000.0]]},
        ]});
        assert_eq!(trace_series(&traces, "FPS"), vec![[0.0, 60.0], [1.0, 58.5]]);
        assert!(trace_series(&traces, "Missing").is_empty());
        assert_eq!(graph_number(Some(&json!("54.05"))), Some(54.05));
        assert_eq!(graph_number(Some(&json!(-1.0))), None);
        assert_eq!(
            trim_line(&[[0.0, 0.0], [10.0, 10.0]], 2.0, 4.0),
            vec![[2.0, 2.0], [4.0, 4.0]]
        );
        assert_eq!(
            bin_window(&[[0.0, 60.0], [0.5, 50.0], [1.2, 40.0]], 1.0, 0.0, 10.0),
            vec![[0.5, 55.0], [1.5, 40.0]]
        );
        assert_eq!(nice_step(60.0, 5.0), 10.0);
        assert_eq!(nice_step(180.0, 8.0), 20.0);
    }

    #[test]
    fn page_art_stays_in_the_old_slots() {
        assert_eq!(page_art_slot(Page::Benchmarks), "queue");
        assert_eq!(page_art_slot(Page::Builds), "history");
        assert_eq!(page_art_slot(Page::Results), "empty");
        assert_eq!(page_art_slot(Page::Settings), "appearance");
        assert_eq!(page_art_slot(Page::Gates), "view");
    }

    #[test]
    fn themes_with_artwork_get_their_own_app_icon() {
        let packs = crate::studio_themes();
        let icon = |id: &str| {
            let pack = packs.iter().find(|pack| pack["id"] == id).unwrap();
            theme_app_icon(pack).unwrap()
        };
        assert_eq!(icon("crimson").dimensions(), (256, 256));
        assert_ne!(icon("crimson"), icon("nebula"));
    }

    #[test]
    fn run_endings_use_upstream_wording() {
        let none = json!({});
        assert_eq!(completion_notice(&json!({"ok": true}), &none), "Run completed: results updated");
        assert_eq!(
            completion_notice(&json!({"ok": true}), &json!({"overall": "hold"})),
            "Run completed with warnings - results ZIP saved"
        );
        assert_eq!(
            completion_notice(&json!({"ok": false, "cancelled": "STOP"}), &none),
            "Run cancelled: failed run logged"
        );
        assert_eq!(completion_notice(&json!({"ok": false, "reason": "No ZIP"}), &none), "No ZIP");
        assert_eq!(heap_retry_note(&json!({"heap_retry_used": false})), None);
        assert_eq!(
            heap_retry_note(&json!({"heap_retry_used": true, "status": "Failed"})),
            Some("Retried with 2048 MB heap (failed)")
        );
    }

    #[test]
    fn moonrise_freecam_page_has_an_illustration() {
        let packs = crate::studio_themes();
        let pack = packs
            .iter()
            .find(|pack| pack["pages"]["freecam"]["illustration"] == "freecam")
            .unwrap();
        assert!(load_theme_handle(pack, "freecam").is_some());
    }

    #[test]
    fn moonrise_wallpaper_crops_the_embedded_header_art() {
        assert!(moonrise_orbit_crop(false, Some("peek"), None));
        assert!(!moonrise_orbit_crop(true, Some("peek"), None));
        assert!(!moonrise_orbit_crop(false, Some("peek"), Some("page.png")));
        assert_eq!(MOONRISE_ORBIT_CROP.y, 345);
        assert_eq!(MOONRISE_ORBIT_CROP.height, 1255);
    }

    #[test]
    fn theme_hex_reads_moonrise_accent() {
        let color = parse_color("#C7AEFF").unwrap();
        assert!((color.r - 0.780).abs() < 0.01);
    }

    #[test]
    fn theme_colors_read_hex_alpha_and_rgba() {
        let glass = parse_color("#141e28dc").unwrap();
        assert!((glass.a - 0.863).abs() < 0.01);
        let panel = parse_color("rgba(10, 14, 24, 0.58)").unwrap();
        assert!((panel.a - 0.58).abs() < 0.01);
        assert!(parse_color("linear-gradient(135deg, var(--accent), var(--accent-2))").is_none());
    }

    #[test]
    fn bundled_banners_crop_from_the_shared_sheet() {
        let nebula = json!({"banner": [436, 571]});
        let (path, crop) = theme_banner(&nebula).unwrap();
        assert_eq!(path, "studio-art/banners.png");
        assert_eq!(crop.unwrap().height, 135);
        let dark = json!({"banner": "dora-dark"});
        assert_eq!(theme_banner(&dark).unwrap().0, "studio-art/sheet.png");
        let moonrise = json!({"banner": "peek"});
        assert_eq!(
            theme_banner(&moonrise).unwrap().0,
            "studio-art/Dora-Moonrise/peek.png"
        );
    }

    #[test]
    fn other_themes_do_not_inherit_moonrise_wallpaper_or_banner() {
        let nova = json!({"id": "nova-blue", "vars": {"--bg-base": "#040B18"}});
        assert!(theme_banner(&nova).is_none());
        assert!(nova["backgroundImageData"].as_str().is_none());
        let nebula = json!({
            "id": "nebula",
            "backgroundImageData": "studio-art/nebula.png",
            "banner": [436, 571]
        });
        assert_eq!(
            nebula["backgroundImageData"].as_str(),
            Some("studio-art/nebula.png")
        );
        assert_eq!(theme_banner(&nebula).unwrap().0, "studio-art/banners.png");
    }

    #[test]
    fn page_vars_override_the_pack_palette() {
        let theme = json!({
            "vars": {"--accent": "#C7AEFF"},
            "pages": {"results": {"vars": {"--accent": "#8EDBFA"}}}
        });
        assert_eq!(theme["vars"]["--accent"].as_str(), Some("#C7AEFF"));
        assert_eq!(
            theme["pages"]["results"]["vars"]["--accent"].as_str(),
            Some("#8EDBFA")
        );
        let accent = parse_color(
            theme["pages"]["results"]["vars"]["--accent"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert!((accent.b - 0.980).abs() < 0.01);
    }

    #[test]
    fn large_art_downsamples_in_steps_to_the_display_box() {
        let source = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            1254,
            1254,
            image::Rgba([180, 140, 255, 255]),
        ));
        let fitted = fit_image(source, 560, 560);
        assert_eq!((fitted.width(), fitted.height()), (560, 560));
        assert_eq!(art_fit_box("wallpaper"), (0, 0));
        assert_eq!(art_fit_box("page:settings"), (180, 135));
    }

    #[test]
    fn hardware_memory_rounds_to_gigabytes() {
        let spec = json!({"System Memory (MB)": 64168, "GPU Model": "GeForce GTX 1070", "GPU Memory (MB)": 8192});
        assert_eq!(hardware_memory(&spec), "63 GB");
        assert_eq!(hardware_gpu(&spec), "GeForce GTX 1070 · 8 GB");
    }

    #[test]
    fn hold_on_static_gates_displays_as_manual() {
        assert_eq!(display_gate_status("G2", "HOLD"), "MANUAL");
        assert_eq!(display_gate_status("G1", "HOLD"), "HOLD");
    }

    #[test]
    fn catalog_merge_keeps_installed_build_status() {
        let catalog = vec![
            json!({"slug":"vodka","name":"vodka","source":"https://example","ref":"latest","gpu":"NVIDIA","added":false}),
        ];
        let builds = vec![
            json!({"slug":"vodka","name":"vodka","revision":"latest","path":"/tmp/vodka.exe","status":"INSTALLED","installed":true,"queued":false,"blocked":false}),
        ];
        let rows = merge_catalog(&catalog, &builds);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, "Installed");
        assert!(rows[0].can_run);
    }

    #[test]
    fn catalog_filter_labels_match_the_old_menu() {
        assert_eq!(filter_label("all"), "All");
        assert_eq!(filter_value("Not added"), "not-added");
        assert_eq!(filter_value("Added"), "added");
    }

    #[test]
    fn comparison_pairs_keep_baseline_reference() {
        let run = json!({"avgFps":112.0,"low1Fps":86.0,"low01Fps":70.0});
        let baseline = json!({"avgFps":83.0,"low1Fps":62.0,"low01Fps":51.0});
        let pairs = comparison_pairs(&run, Some(&baseline));
        assert_eq!(pairs.len(), 3);
        assert_eq!(pairs[0].reference, Some(83.0));
    }

    #[test]
    fn empty_queue_hides_run_actions_unless_a_run_is_live() {
        assert!(!queue_shows_actions(true, false));
        assert!(queue_shows_actions(false, false));
        assert!(queue_shows_actions(true, true));
    }

    #[test]
    fn workspace_paths_use_the_theme_field_fill() {
        let moonrise = json!({
            "vars": {
                "--glass-strong": "rgba(24, 24, 48, 0.98)",
                "--field": "#111c26"
            }
        });
        let field = parse_color(moonrise["vars"]["--field"].as_str().unwrap()).unwrap();
        let glass = parse_color(moonrise["vars"]["--glass-strong"].as_str().unwrap()).unwrap();
        assert!((field.b - 0.149).abs() < 0.01);
        assert!(glass.a > 0.9);
    }

    #[test]
    fn control_radius_reads_theme_pixels() {
        assert_eq!(parse_px("4px"), Some(4.0));
        assert_eq!(parse_px("8"), Some(8.0));
        assert_eq!(parse_px("nope"), None);
        assert_eq!(BUTTON_TEXT, 12.0);
        assert_eq!(REGULAR_BUTTON_TEXT, 13.0);
        assert_eq!(KIT_BUTTON_TEXT, 12.0);
        assert_eq!(SELECT_TEXT, 13.0);
        assert_eq!(STATUS_TEXT, 13.5);
        assert_eq!(PAGE_TITLE_TEXT, 27.0);
        assert_eq!(PAGE_TITLE_GAP, 8.0);
        assert_eq!(header_ledge_h(86.0), 12.04);
        assert_eq!(header_ledge_h(138.0), 18.0);
    }

    #[test]
    fn crimson_splash_uses_the_crest() {
        let theme = crate::studio_themes()
            .into_iter()
            .find(|t| t["id"] == "crimson")
            .unwrap();
        assert_eq!(theme["splash"], "crest");
        assert_eq!(theme["splash"], theme["logo"]);
        let splash = load_theme_handle(&theme, "splash").unwrap();
        let (width, height) = handle_pixels(&splash).unwrap();
        assert_eq!(width, height);
    }

    #[test]
    fn crimson_cards_keep_the_pack_panel_alpha_and_frame() {
        let panel = parse_color("#241F1Bbb").unwrap();
        assert!((panel.a - 0.733).abs() < 0.01);
        let crimson = json!({
            "id": "crimson",
            "frame": "frame",
            "pages": {"settings": {"icon": "settings"}}
        });
        assert_eq!(
            theme_frame_name(&crimson, "settings").as_deref(),
            Some("frame")
        );
        let moonrise = json!({"id": "dora-moonrise"});
        assert!(theme_frame_name(&moonrise, "settings").is_none());
        assert_eq!(art_fit_box("frame"), (0, 0));
    }

    #[test]
    fn header_fade_skips_dora_unless_the_pack_asks() {
        assert!(!header_fade_enabled("dora-moonrise", None, None));
        assert!(header_fade_enabled("crimson", None, None));
        assert!(!header_fade_enabled("crimson", Some(false), None));
        assert!(header_fade_enabled("dora-moonrise", Some(true), None));
        assert!(!header_fade_enabled("crimson", Some(true), Some(false)));
    }

    #[test]
    fn header_edges_fade_toward_transparent() {
        let mut image = image::RgbaImage::from_pixel(100, 40, image::Rgba([200, 40, 40, 255]));
        fade_header_edges(&mut image);
        assert!(image.get_pixel(0, 20)[3] < 20);
        assert!(image.get_pixel(50, 20)[3] > 200);
        assert_eq!(image.get_pixel(50, 0)[3], image.get_pixel(50, 20)[3]);
        assert_eq!(image.get_pixel(50, 39)[3], image.get_pixel(50, 20)[3]);
        assert!(image.get_pixel(99, 20)[3] < image.get_pixel(50, 20)[3]);
    }
}
