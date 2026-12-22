use super::*;
use iced::widget::{column, row};

#[derive(Default)]
pub(super) struct Flights {
    pub data: Value,
    pub slug: Option<String>,
    pub console: String,
    pub cap: String,
    pub skip: bool,
    pub generation:u64,
}

impl Studio {
    pub(super) fn load_flights(&mut self)->Task<Message>{
        self.flights.generation+=1;
        let generation=self.flights.generation;
        Task::perform(crate::freecam_run::freecam_state(),move |v| Message::FlightsLoaded(generation,v))
    }

    pub(super) fn flight_page(&self)->Element<'_,Message>{
        let f=&self.flights;
        let tool=&f.data["tool"];
        let choices:Vec<_>=self.data["builds"].as_array().into_iter().flatten().filter_map(|card|card["slug"].as_str().map(String::from)).collect();
        let installed=tool["ok"]==true;
        let status=if installed {format!("VIrage {}  ·  {}  ·  {}",show(tool.get("version")),if tool["verified"]==true {"Verified"} else {"Unverified"},if tool["bundled"]==true {"Comes with Dora".into()} else {show(tool.get("path"))})} else {tool["message"].as_str().filter(|s|!s.is_empty()).unwrap_or("Choose the folder containing virage.exe.").into()};
        let running=self.data["live"]["running"]==true;
        let start=installed && !running && f.slug.as_ref().is_some_and(|s|choices.contains(s)) && f.cap.parse::<u32>().is_ok_and(|n|(1..=1000).contains(&n));
        let setup=column![
            text("Six-zone camera flight").color(self.accent_color()).size(CARD_TITLE_TEXT),
            text("A warm-up fills the shader cache before measurement. Flight results stay separate from kit runs.").size(13),
            row![self.studio_button("Choose VIrage folder").on_press(Message::ChooseTool),text(status).size(13).width(Length::Fill)].align_y(iced::Alignment::Center).spacing(12),
            row![
                column![text("Build").size(13),pick_list(choices,f.slug.clone(),Message::FlightBuild).named("Build").placeholder("Choose build").width(Length::Fill).style(self.pick_style()).menu_style(self.dropdown_menu_style())].spacing(4).width(Length::Fill),
                column![text("Console").size(13),pick_list(vec!["both".to_string(), "series-s".into(), "series-x".into()],Some(f.console.clone()),Message::FlightConsole).named("Console").width(150).style(self.pick_style()).menu_style(self.dropdown_menu_style())].spacing(4),
                column![text("FPS cap (1–1000)").size(13),self.path_input("240",&f.cap).named("FPS cap, 1 to 1000").width(140).on_input(Message::FlightCap)].spacing(4)
            ].spacing(14),
            row![self.setting_toggle(f.skip,Message::SkipWarmup).named("Skip warm-up"),text("Skip warm-up").size(13),Space::new().width(Length::Fill),self.studio_button("Start flight").on_press_maybe(start.then_some(Message::StartFlight)),self.studio_button("Abort").on_press_maybe(running.then_some(Message::Abort))].spacing(10).align_y(iced::Alignment::Center)
        ].spacing(12);
        let mut page=column![self.card(setup)].spacing(12);
        if running {let live=&self.data["live"];page=page.push(self.card(text(format!("{}   ·   {}   ·   {} FPS",show(live.get("label")),show(live.get("scene")),show(live.get("fps"))))));}
        let history=f.data["history"].as_array().map(Vec::as_slice).unwrap_or_default();
        let mut comparison=column![text("Flight comparison").size(CARD_TITLE_TEXT).color(self.accent_color()),text("Latest comparable measurement per build, console and FPS cap").size(13)].spacing(6);
        let mut rows=std::collections::BTreeMap::new();
        for h in history.iter().filter(|h|h["comparable"]==true){
            if let Some(fps)=h["measured"]["fps"].as_f64(){rows.entry((show(h.get("console_label")),show(h.get("fps_cap")),show(h.get("slug")))).or_insert(fps);}
        }
        if rows.is_empty(){ comparison=comparison.push(text("No comparable flights yet.").size(13)); }
        for ((console,cap,slug),fps) in rows {comparison=comparison.push(text(format!("{console}   ·   cap {cap}   ·   {slug}   ·   {fps:.1} FPS")).size(14));}
        page=page.push(self.card(comparison));
        for h in history.iter().take(30) {
            let measured=h["measured"].is_object();
            let report=if measured {&h["measured"]}else{&h["warmup"]};
            let state=if h["cancelled"]==true {"Cancelled"} else if report["contaminated"]==true {"Not comparable"} else if h["complete"]==true {"Complete"} else {"Incomplete"};
            let mut body=column![
                row![text(format!("{} · {} · cap {} · {state}",show(h.get("build")),show(h.get("console_label")),show(h.get("fps_cap")))).width(Length::Fill).color(self.accent_color()),self.studio_button("Open folder").on_press(Message::FlightFolder(show(h.get("dir"))))].spacing(8),
                text(format!("{}  ·  {}   ·   Average {} FPS   ·   1% low {} FPS   ·   P95 {} ms   ·   P99 {} ms",show(h.get("started_utc")),if measured {"Measured"}else{"Warm-up only"},show(report.get("fps")),show(report.get("low_1pct_fps")),show(report.get("p95_ms")),show(report.get("p99_ms")))).size(13)
            ].spacing(7);
            for note in [&h["crash"]["title"],&h["crash"]["advice"],&report["reason"],&h["note"]].into_iter().filter_map(Value::as_str).filter(|s|!s.is_empty()){body=body.push(text(note).size(13));}
            for p in report["passes"].as_array().into_iter().flatten(){body=body.push(text(format!("{}   ·   {} FPS   ·   {}",show(p.get("name")),show(p.get("fps")),show(p.get("status")))).size(13));}
            let check=&h["check"];
            for (key,g) in check["gates"].as_object().into_iter().flatten().map(|(k,g)|(k.as_str(),g)).chain([("Console parity",&check["parity"])]).filter(|(_,g)|g.is_object()){
                body=body.push(text(format!("{}   {}   {}",key,display_gate_status(key,g["status"].as_str().unwrap_or("-")),g["detail"].as_str().unwrap_or(""))).size(13));
            }
            for note in check["findings"].as_array().into_iter().flatten(){body=body.push(text(format!("Log check   {}   {}",show(note.get("what")),show(note.get("evidence")))).size(13));}
            page=page.push(self.card(body));
        }
        page.padding(16).into()
    }
}
