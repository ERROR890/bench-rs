//! Kit4 overrides are only ever installed in Dora's local, non-submittable runner.
use super::*;

pub const WARNING: &str = "Custom Kit4 settings invalidate this run for actiVIty. No submission code will be used.";

pub fn changes(values: &Value) -> Result<Value, String> {
    let defaults = bundled_fair_settings("standard");
    let mut changed = json!({});
    if values.is_null() { return Ok(changed); }
    for (key, value) in values.as_object().ok_or("Invalid Kit4 settings")? {
        let default = defaults.get(key).ok_or_else(||format!("Unknown Kit4 setting {key}"))?;
        let v = value.as_str().ok_or("Expected a text value")?.trim();
        if default == v {continue;}
        let valid = match key.as_str() {
            "series-s" | "series-x" => v.split_once('x').is_some_and(|(w,h)| [w,h].iter().all(|x| x.parse::<u16>().is_ok_and(|n| (1..=16384).contains(&n)))),
            "FRAME_RATE" => v.parse::<u16>().is_ok_and(|n| n > 0),
            "UPSCALER" if v.is_empty() => false,
            "UPSCALER_SCALE" => v.is_empty() || v.parse::<f32>().is_ok_and(|n| n.is_finite() && n > 0.0),
            _ => v.len()<=64 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        };
        if !valid {return Err(format!("Invalid {key}. Use a numeric frame rate, WIDTHxHEIGHT resolution or a single switch value."));}
        changed[key]=json!(v);
    }
    Ok(changed)
}

pub fn enabled(values:&Value)->bool {values.as_object().is_some_and(|o| !o.is_empty())}

pub fn install(root:&Path, values:&Value)->Result<(),String> {
    let changes=changes(values)?;
    let mut rules:Value=serde_json::from_str(include_str!("../../assets/kit4/fair/switches.json")).unwrap();
    for entry in rules["switches"].as_array_mut().unwrap() {
        if let Some(value)=changes.get(entry["name"].as_str().unwrap()){entry["value"]=value.clone();}
    }
    for key in ["series-s","series-x"] {
        if let Some(value)=changes.get(key){rules["resolution"][key]=value.clone();}
    }
    rules["_about"]=json!(WARNING);
    let path=root.join("Start-Bench.ps1");
    let mut launcher=fs::read_to_string(&path).map_err(|e|e.to_string())?;
    // Keep rc8's full preflight, validating the chosen profile in the local copy.
    for (key,original) in [("FRAME_RATE","60"),("UPSCALER","off")] {
        let expected=changes[key].as_str().unwrap_or(original);
        let needle=format!("$map['{key}'] -ne '{original}'");
        if !launcher.contains(&needle){return Err(format!("Unsupported Kit4 launcher validation for {key}"));}
        launcher=launcher.replace(&needle,&format!("$map['{key}'] -ne '{expected}'"))
            .replace(&format!("expected '{original}'"),&format!("expected '{expected}'"))
            .replace(&format!("{key}={original}"),&format!("{key}={expected}"));
    }
    let standard="standard = 'fair test: console settings at 60 fps, shortcuts off'";
    if !launcher.contains(standard) || !launcher.contains("$Code = $Code.Trim().ToUpper()") {
        return Err("Cannot label local Kit4 results. Update Kit4 first.".into());
    }
    launcher=launcher.replace(standard,"standard = 'CUSTOM - INVALID FOR actiVIty'; activityEligible = $false; customSettings = $fairOverrides")
        .replace("$Code = $Code.Trim().ToUpper()", &format!("$Code = ''\n$fairOverrides = '{}' | ConvertFrom-Json\nWrite-Host '{}'",changes,WARNING))
        .replace("    ConvertTo-Json | Set-Content \"$resultsDir\\run-info.json\"", "    ConvertTo-Json -Depth 5 | Set-Content \"$resultsDir\\run-info.json\"");
    fs::write(root.join("fair/switches.json"),serde_json::to_vec_pretty(&rules).unwrap()).map_err(|e|e.to_string())?;
    fs::write(path,launcher).map_err(|e|e.to_string())
}
