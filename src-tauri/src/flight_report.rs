//! `report.html` of a results ZIP: the flight on one page that opens in any browser, without a network and without scripts.
use serde_json::Value;

use crate::quality::Zone;

const WIDTH: f64 = 900.0;
const HEIGHT: f64 = 130.0;
/// Each point of a graph is the slowest frame of its part, so no spike gets lost.
const POINTS: usize = 450;

fn escape(text: &str) -> String { text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;") }

fn number(value: &Value, digits: usize) -> String { value.as_f64().map_or("-".to_string(), |value| format!("{value:.digits$}")) }

/// "beach-boulevard" as "Beach boulevard".
fn title(name: &str) -> String {
    let words = name.replace(['-', '_', '/'], " ");
    let mut letters = words.trim().chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

fn graph(zone: &Zone, top: f64) -> String {
    let last = zone.frames.last().map_or(1.0, |(at, _)| at.max(0.001));
    let points: Vec<String> = zone.frames.chunks(zone.frames.len().div_ceil(POINTS).max(1)).map(|part| {
        let (at, ms) = part.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or_default();
        format!("{:.1},{:.1}", at / last * WIDTH, HEIGHT - (ms / top).min(1.0) * HEIGHT)
    }).collect();
    let line = |ms: f64, label: &str| if ms < top { format!("<line x1=\"0\" x2=\"{WIDTH}\" y1=\"{y:.1}\" y2=\"{y:.1}\"/><text x=\"4\" y=\"{t:.1}\">{label}</text>", y = HEIGHT - ms / top * HEIGHT, t = HEIGHT - ms / top * HEIGHT - 4.0) } else { String::new() };
    format!("<svg viewBox=\"0 0 {WIDTH} {HEIGHT}\" role=\"img\" aria-label=\"Frame times\">{}{}<polyline points=\"{}\"/></svg>",
        line(1000.0 / 30.0, "33.3 ms (30 FPS)"), line(1000.0 / 60.0, "16.7 ms (60 FPS)"), points.join(" "))
}

/// The page, or none for a flight without measured frames. `quality` is what `quality::of` gives.
pub(crate) fn page(flight: &Value, quality: &Value, zones: &[Zone]) -> Option<String> {
    if zones.is_empty() { return None; }
    let text = |key: &str| escape(flight[key].as_str().unwrap_or("-"));
    let measured = &flight["measured"];
    let fidelity = crate::fidelity::of(flight);
    let outcome = crate::outcome::of_flight(flight);
    let tile = |label: &str, value: String| format!("<div><dt>{label}</dt><dd>{value}</dd></div>");
    let gb = |key: &str| quality[key].as_f64().map_or("-".to_string(), |mb| format!("{:.1} GB", mb / 1024.0));
    let mut tiles = vec![
        tile("Average FPS", number(&measured["fps"], 1)), tile("1% low FPS", number(&measured["low_1pct_fps"], 1)), tile("0.1% low FPS", number(&quality["low_01pct_fps"], 1)),
        tile("P95", format!("{} ms", number(&measured["p95_ms"], 1))), tile("P99", format!("{} ms", number(&measured["p99_ms"], 1))), tile("P99.9", format!("{} ms", number(&quality["p999_ms"], 1))),
        tile("Time in stutters", format!("{}%", number(&quality["stutter_pct"], 2))), tile("Frames over 50 / 100 / 250 ms", format!("{} / {} / {}", quality["over50"], quality["over100"], quality["over250"])),
        tile("Most RAM", gb("ram_peak_mb")), tile("Most video memory", format!("{} of {}", gb("vram_peak_mb"), gb("vram_total_mb"))),
    ];
    tiles.push(tile("Fidelity", if fidelity.is_null() { "not counted".into() } else { format!("{} of {}", fidelity["score"], fidelity["start"]) }));

    let mut checks = Vec::new();
    let row = |name: &str, status: &str, detail: &str| format!("<tr><td>{}</td><td class=\"{}\">{}</td><td>{}</td></tr>", escape(name), escape(&status.to_lowercase()), escape(status), escape(detail));
    let part = |value: &Value, key: &str| value[key].as_str().unwrap_or("").to_string();
    let check = &flight["check"];
    if check["parity"].is_object() { checks.push(row("Console settings", &part(&check["parity"], "status"), &part(&check["parity"], "detail"))); }
    for (name, gate) in check["gates"].as_object().into_iter().flatten() { checks.push(row(if name == "Item5" { "Frame generation off" } else { name }, &part(gate, "status"), &part(gate, "detail"))); }
    let engine = &quality["engine"];
    if engine.is_object() { checks.push(format!("<tr><td>Frames</td><td></td><td>{} shown, {} made by the engine</td></tr>", engine["shown"], engine["made"])); }
    let points: String = fidelity["points"].as_array().into_iter().flatten().map(|point| format!("<li><b>{}</b> {}<br><small>{}</small></li>", point["points"], escape(&part(point, "what")), escape(&part(point, "evidence")))).collect();

    // One scale for all zones, so that they can be compared by eye.
    let top = zones.iter().flat_map(|zone| zone.frames.iter().map(|(_, ms)| *ms)).fold(40.0, f64::max).min(100.0);
    let passes = measured["passes"].as_array().cloned().unwrap_or_default();
    let blocks: String = zones.iter().map(|zone| {
        let pass = passes.iter().find(|pass| pass["index"] == zone.index).unwrap_or(&Value::Null);
        let busy = flight["background"]["zones"].as_array().into_iter().flatten().any(|one| one["index"] == zone.index && one["busy_seconds"] != 0);
        format!("<h3>{}. {}</h3><p>{} FPS, 1% low {}, P99 {} ms{}</p>{}", zone.index, escape(&title(pass["name"].as_str().unwrap_or("Zone"))), number(&pass["fps"], 1), number(&pass["low_1pct_fps"], 1), number(&pass["p99_ms"], 1),
            if busy { ". <span class=\"fail\">Other programs loaded the PC</span>" } else { "" }, graph(zone, top))
    }).collect();
    let reason = outcome["reason"].as_str().filter(|reason| !reason.is_empty()).map(|reason| format!("<p>{}</p>", escape(reason))).unwrap_or_default();
    Some(format!("<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>{build}, {console}</title><style>{STYLE}</style></head><body><main>\
<h1>{build}</h1><p>{console}, track {track}, frame rate cap {cap}, {started}</p><p><b>{label}</b></p>{reason}<dl>{tiles}</dl>\
<h2>Zones</h2><p>Frame time in ms, lower is better. The graphs end at {top:.0} ms.</p>{blocks}\
<h2>Checks</h2><table>{checks}</table>{taken}\
<footer>Made by Meridian {version} from the raw frames in this ZIP. <code>meridian-cli verify --zip &lt;file&gt;</code> checks them again.</footer></main></body></html>\n",
        build = text("build"), console = text("console_label"), track = text("track"), cap = flight["fps_cap"], started = text("started_utc"), label = escape(outcome["label"].as_str().unwrap_or("Unknown")),
        tiles = tiles.concat(), checks = checks.concat(), taken = if points.is_empty() { String::new() } else { format!("<h2>Fidelity points taken off</h2><ul>{points}</ul>") }, version = env!("CARGO_PKG_VERSION")))
}

const STYLE: &str = "body{margin:0;background:#f6f5f2;color:#23262b;font:16px/1.5 'Segoe UI',system-ui,sans-serif}main{max-width:60rem;margin:auto;padding:2rem 1.25rem}h1{margin:0}h2{margin:2rem 0 .5rem}h3{margin:1.25rem 0 0}p{margin:.25rem 0}\
dl{display:grid;grid-template-columns:repeat(auto-fit,minmax(11rem,1fr));gap:.75rem;margin:1.25rem 0}dl div{background:#fff;border:1px solid #dcd9d2;border-radius:6px;padding:.6rem .8rem}dt{color:#5d626b;font-size:.85rem}dd{margin:0;font-size:1.25rem;font-weight:600}\
svg{display:block;width:100%;background:#fff;border:1px solid #dcd9d2;border-radius:6px;margin-top:.4rem}polyline{fill:none;stroke:#2f5d8a;stroke-width:1.2}line{stroke:#c9c5bc;stroke-dasharray:4 4}text{fill:#5d626b;font-size:11px}\
table{border-collapse:collapse;width:100%}td{border-top:1px solid #dcd9d2;padding:.4rem .6rem .4rem 0;vertical-align:top;overflow-wrap:anywhere}.pass{color:#2c6e49}.fail,.reject{color:#a3352b}footer{margin-top:2.5rem;color:#5d626b;font-size:.85rem}\
@media(prefers-color-scheme:dark){body{background:#1d1f23;color:#e6e4df}dl div,svg{background:#26292e;border-color:#3a3e45}td{border-color:#3a3e45}dt,text,footer{color:#a2a7b0;fill:#a2a7b0}polyline{stroke:#8db4dc}line{stroke:#4a4f57}.pass{color:#7fc49c}.fail,.reject{color:#e58f86}}";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_page_stands_alone_and_shows_text_as_text() {
        let zone = Zone { index: 1, frames: (0..2000).map(|at| (at as f64 / 100.0, if at == 777 { 90.0 } else { 10.0 })).collect(), engine: Some(2000) };
        let flight = json!({"build": "<script>x</script>", "console_label": "Series S", "track": "city", "fps_cap": 240, "started_utc": "2026-12-26T01:02:03Z", "status": "complete", "complete": true, "comparable": true,
            "measured": {"fps": 99.6, "frames": 2000, "passes": [{"index": 1, "name": "coast-road", "fps": 99.6}]}, "check": {"overall": "PASS", "gates": {"G1": {"status": "PASS", "detail": "a < b"}}, "parity": {"status": "PASS", "detail": ""}, "findings": []}});
        let page = page(&flight, &json!({"p999_ms": 10.0, "over50": 1, "over100": 0, "over250": 0}), &[zone]).unwrap();
        assert!(!page.contains("<script") && page.contains("&lt;script&gt;") && page.contains("a &lt; b") && page.contains("1. Coast road") && page.contains("100 of 100"), "{page}");
        assert!(!page.contains("http"), "nothing is loaded from elsewhere");
        // The one slow frame is still in the graph: 90 of 90 ms is its top.
        assert!(page.contains(",0.0 "), "{page}");
        assert!(super::page(&flight, &Value::Null, &[]).is_none());
    }
}
