//! The route scout, for writing tracks by playing (`record.py --scout`).
//!
//! F9 marks where the player is (marks.jsonl, a beep confirms). M starts recording the
//! camera, M again stops: path-<n>.csv holds where the camera was and where it looked every
//! 0.1 s, raw material that path_tool.py cleans into a track's [path]. N makes the
//! character drive the car they sit in on their own at about 160 km/h, to the map's
//! waypoint when one is set, else anywhere along the roads; N again gives the wheel back.
//! status.json says where the player is, about twice a second. Lines appended to
//! commands.txt are run as they arrive:
//!
//! ```text
//! tp X Y Z [HEADING_DEG]     the game's own teleport, on foot
//! hover X Y Z [HEADING_DEG]  teleport, then hold the player there in the air
//! look HEADING_DEG           turn the gameplay camera toward a heading
//! free                       let go: gravity, collision, movement back
//! time HOUR                  set the clock
//! weather sunny|overcast|fog
//! drive [KMH]                drive on their own (N), at KMH (default 160)
//! ```
//!
//! Files live in BENCHMARK_SCOUT_DIR. What the scout does also goes to scout.log there and
//! to the port's log; a beep confirms each key.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

use crate::natives::{self as n, Entity, Vec3, scout as s};
use crate::script::wait;

/// Avoid cars, swerve around them and ignore red lights (the game's driving-style flags).
const FAST_DRIVING_STYLE: u32 = 786468;
const INPUT_LOOK_LR: u32 = 0xA987235F;
const VK_F9: i32 = 0x78;

fn usable(p: Vec3) -> bool {
    p.x.is_finite()
        && p.y.is_finite()
        && p.z.is_finite()
        && (p.x != 0.0 || p.y != 0.0 || p.z != 0.0)
}

fn distance(a: Vec3, b: Vec3) -> f32 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2)).sqrt()
}

fn remainder(x: f32, y: f32) -> f32 {
    x - (x / y).round() * y
}

fn key_down(key: i32) -> bool {
    // SAFETY: a plain query of the key state.
    unsafe { GetAsyncKeyState(key) as u16 & 0x8000 != 0 }
}

fn beep() {
    // SAFETY: plays the default sound.
    unsafe { MessageBeep(0) };
}

fn now() -> std::time::Instant {
    std::time::Instant::now()
}

struct Scout {
    dir: PathBuf,
    ped: Entity,
    hovering: bool,
    look_target: f32,
    look_until: Option<std::time::Instant>,
    command_offset: u64,
    marks: u32,
    keys: [bool; 3],
    driving: bool,
    to_waypoint: bool,
    destination: Vec3,
    recording: Option<(File, String, std::time::Instant)>,
    next_sample: std::time::Instant,
    next_status: std::time::Instant,
}

impl Scout {
    fn log(&self, line: &str) {
        eprintln!("virage: scout: {line}");
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("scout.log"))
        {
            let _ = writeln!(file, "{line}");
        }
    }

    fn heading_deg(&self) -> f32 {
        remainder(n::entity::heading(self.ped).to_degrees(), 360.0)
    }

    fn set_heading(&self, degrees: f32) {
        let mut radians = degrees.to_radians();
        if radians < 0.0 {
            radians += std::f32::consts::TAU;
        }
        s::set_heading(self.ped, radians);
    }

    fn describe(&self, kind: &str) -> String {
        let p = n::entity::coords(self.ped, true);
        let agl = s::height_above_ground(self.ped);
        let camera = n::cam::final_rendered_rot(2);
        format!(
            "{{\"kind\":\"{kind}\",\"x\":{:.3},\"y\":{:.3},\"z\":{:.3},\"heading_deg\":{:.1},\"agl_m\":{agl:.2},\"ground_z\":{:.3},\"camera_yaw_deg\":{:.1},\"hour\":{},\"in_vehicle\":{},\"hovering\":{}}}",
            p.x,
            p.y,
            p.z,
            self.heading_deg(),
            p.z - agl,
            camera.z.to_degrees(),
            n::clock::hours(),
            s::is_in_any_vehicle(self.ped),
            self.hovering
        )
    }

    fn mark(&mut self) {
        self.marks += 1;
        let line = self
            .describe("mark")
            .replacen('{', &format!("{{\"n\":{},", self.marks), 1);
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("marks.jsonl"))
        {
            let _ = writeln!(file, "{line}");
        }
        beep();
        self.log(&format!("marked {line}"));
    }

    fn toggle_recording(&mut self) {
        if let Some((_, name, _)) = self.recording.take() {
            beep();
            self.log(&format!(
                "recording stopped: {}",
                self.dir.join(name).display()
            ));
            return;
        }
        let name = (1..1000)
            .map(|number| format!("path-{number}.csv"))
            .find(|name| !self.dir.join(name).exists())
            .unwrap_or_else(|| "path-999.csv".into());
        match File::create(self.dir.join(&name)) {
            Ok(mut file) => {
                let _ = file.write_all(b"seconds,x,y,z,pitch_deg,yaw_deg\n");
                self.next_sample = now();
                self.recording = Some((file, name.clone(), now()));
                beep();
                self.log(&format!("recording to {name}: M to stop"));
            }
            Err(_) => self.log(&format!("cannot record: {name} cannot be written")),
        }
    }

    fn sample_camera(&mut self) {
        let Some((file, _, started)) = self.recording.as_mut() else {
            return;
        };
        if now() < self.next_sample {
            return;
        }
        self.next_sample = now() + std::time::Duration::from_millis(100);
        let p = n::cam::final_rendered_coord();
        let r = n::cam::final_rendered_rot(2);
        if !usable(p) || !r.x.is_finite() || !r.z.is_finite() {
            return;
        }
        let _ = writeln!(
            file,
            "{:.3},{:.4},{:.4},{:.4},{:.3},{:.3}",
            started.elapsed().as_secs_f64(),
            p.x,
            p.y,
            p.z,
            r.x.to_degrees(),
            r.z.to_degrees()
        );
        let _ = file.flush();
    }

    fn toggle_drive(&mut self, kmh: f32) {
        if self.driving {
            s::clear_tasks(self.ped);
            self.driving = false;
            self.log("drive stopped: the wheel is yours again");
            return;
        }
        let vehicle = s::vehicle_ped_is_using(self.ped);
        if !s::is_in_any_vehicle(self.ped) || !vehicle.exists() {
            self.log("get in a car first, then press N");
            return;
        }
        self.release();
        let speed = kmh.clamp(20.0, 300.0) / 3.6;
        self.to_waypoint = s::is_waypoint_active();
        let mut place = "along the roads".to_string();
        if self.to_waypoint {
            self.destination = s::waypoint_coords();
            let p = n::entity::coords(self.ped, true);
            let km = ((self.destination.x - p.x).powi(2) + (self.destination.y - p.y).powi(2))
                .sqrt()
                / 1000.0;
            place = format!("to the waypoint ({km:.1} km)");
            s::drive_to_coord(
                self.ped,
                vehicle,
                self.destination,
                speed,
                FAST_DRIVING_STYLE,
            );
        } else {
            s::drive_wander(self.ped, vehicle, speed, FAST_DRIVING_STYLE);
        }
        s::set_cruise_speed(self.ped, speed);
        self.driving = true;
        beep();
        self.log(&format!(
            "drive {place} at {} km/h: M records, N stops",
            kmh as i32
        ));
    }

    fn status(&self) {
        let temporary = self.dir.join("status.tmp");
        if std::fs::write(&temporary, format!("{}\n", self.describe("status"))).is_ok() {
            let _ = std::fs::rename(&temporary, self.dir.join("status.json"));
        }
    }

    fn release(&mut self) {
        if !self.hovering {
            return;
        }
        self.hovering = false;
        s::set_collision(self.ped, true, true);
        s::set_ped_gravity(self.ped, true);
        s::set_entity_gravity(self.ped, true);
        n::entity::freeze_position(self.ped, false);
    }

    fn teleport(&mut self, target: Vec3, heading: f32) -> bool {
        self.release();
        self.set_heading(heading);
        n::player::start_teleport(n::player::index(), target, heading.to_radians());
        let started = now();
        while started.elapsed().as_secs() < 25 {
            wait(0);
            let p = n::entity::coords(self.ped, true);
            if n::cam::is_screen_faded_in() && usable(p) && distance(p, target) < 3.0 {
                return true;
            }
        }
        false
    }

    fn hover(&mut self, target: Vec3, heading: f32) {
        if !self.teleport(target, heading) {
            self.log("hover: teleport not confirmed");
        }
        self.hovering = true;
        n::entity::freeze_position(self.ped, true);
        s::set_velocity(self.ped, Vec3::ZERO);
        s::set_ped_gravity(self.ped, false);
        s::set_entity_gravity(self.ped, false);
        s::set_collision(self.ped, false, false);
        self.set_heading(heading);
        self.look(heading);
    }

    fn look(&mut self, heading: f32) {
        self.look_target = heading;
        self.look_until = Some(now() + std::time::Duration::from_secs(30));
    }

    fn steer_camera(&mut self) {
        let Some(until) = self.look_until else { return };
        if now() > until {
            self.look_until = None;
            return;
        }
        let yaw = n::cam::final_rendered_rot(2).z.to_degrees();
        let error = remainder(self.look_target - yaw, 360.0);
        if !error.is_finite() || error.abs() < 3.0 {
            self.look_until = None;
            return;
        }
        s::set_control_value(0, INPUT_LOOK_LR, (-error / 45.0).clamp(-1.0, 1.0));
    }

    fn run(&mut self, line: &str) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let number = |i: usize| words.get(i).and_then(|w| w.parse::<f32>().ok());
        match words.first().copied() {
            Some(verb @ ("tp" | "hover")) => {
                let (Some(x), Some(y), Some(z)) = (number(1), number(2), number(3)) else {
                    self.log(&format!("bad command: {line}"));
                    return;
                };
                let heading = number(4).unwrap_or_else(|| self.heading_deg());
                if verb == "tp" {
                    self.teleport(Vec3::new(x, y, z), heading);
                } else {
                    self.hover(Vec3::new(x, y, z), heading);
                }
            }
            Some("look") => {
                if let Some(heading) = number(1) {
                    self.look(heading);
                }
            }
            Some("drive") => {
                if self.driving {
                    self.toggle_drive(0.0);
                }
                self.toggle_drive(number(1).unwrap_or(160.0));
            }
            Some("free") => self.release(),
            Some("time") => {
                if let Some(hour) = number(1) {
                    n::clock::set_time((hour as i32).clamp(0, 23), 0, 0);
                }
            }
            Some("weather") => {
                let hash = match words.get(1).copied() {
                    Some("sunny") => 0x614A1F91,
                    Some("overcast") => 0xBB898D2D,
                    Some("fog") => 0xD61BDE01,
                    _ => 0,
                };
                if hash != 0 {
                    n::misc::set_weather_type(hash);
                }
            }
            None => return,
            Some(_) => {
                self.log(&format!("unknown command: {line}"));
                return;
            }
        }
        self.log(&format!("done: {line}"));
        self.status();
    }

    fn read_commands(&mut self) {
        let Ok(mut file) = File::open(self.dir.join("commands.txt")) else {
            return;
        };
        let size = file.seek(SeekFrom::End(0)).unwrap_or(0);
        if size < self.command_offset {
            self.command_offset = 0;
        }
        let mut text = String::new();
        if file.seek(SeekFrom::Start(self.command_offset)).is_err()
            || file.read_to_string(&mut text).is_err()
        {
            return;
        }
        let Some(end) = text.rfind('\n') else { return };
        self.command_offset += end as u64 + 1;
        for line in text[..end].lines() {
            self.run(line.trim_end_matches('\r'));
        }
    }

    fn tick(&mut self) {
        let pressed = [
            key_down(VK_F9),
            key_down(b'M' as i32),
            key_down(b'N' as i32),
        ];
        let edges: Vec<bool> = pressed
            .iter()
            .zip(self.keys)
            .map(|(now, before)| *now && !before)
            .collect();
        self.keys = pressed;
        if edges[0] {
            self.mark();
        }
        if edges[1] {
            self.toggle_recording();
        }
        if edges[2] {
            self.toggle_drive(160.0);
        }
        if self.driving && self.to_waypoint {
            let p = n::entity::coords(self.ped, true);
            if ((self.destination.x - p.x).powi(2) + (self.destination.y - p.y).powi(2)).sqrt()
                < 40.0
            {
                self.to_waypoint = false;
                beep();
                self.log("arrived at the waypoint: M stops recording, N gives the wheel back");
            }
        }
        self.sample_camera();
        if self.hovering {
            n::entity::freeze_position(self.ped, true);
            s::set_velocity(self.ped, Vec3::ZERO);
        }
        self.steer_camera();
        if now() >= self.next_status {
            self.read_commands();
            self.status();
            self.next_status = now() + std::time::Duration::from_millis(500);
        }
    }
}

pub fn run() {
    let dir = std::env::var_os("BENCHMARK_SCOUT_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("scout"));
    let _ = std::fs::create_dir_all(&dir);
    // Waits for the player in the world.
    loop {
        let ped = n::player::ped_id();
        if ped.exists() && n::player::is_playing(n::player::index()) && n::cam::is_screen_faded_in()
        {
            break;
        }
        wait(250);
    }
    // Commands written before the game was ready are ignored.
    let command_offset = std::fs::metadata(dir.join("commands.txt"))
        .map(|m| m.len())
        .unwrap_or(0);
    let mut scout = Scout {
        dir,
        ped: n::player::ped_id(),
        hovering: false,
        look_target: 0.0,
        look_until: None,
        command_offset,
        marks: 0,
        keys: [false; 3],
        driving: false,
        to_waypoint: false,
        destination: Vec3::ZERO,
        recording: None,
        next_sample: now(),
        next_status: now(),
    };
    scout.log(&format!(
        "ready: F9 marks the player's position, M records the camera, N drives; files in {}",
        scout.dir.display()
    ));
    beep();
    loop {
        let current = n::player::ped_id();
        if current.exists() {
            scout.ped = current;
        }
        scout.tick();
        wait(0);
    }
}
