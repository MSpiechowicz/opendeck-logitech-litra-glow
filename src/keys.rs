//! Per-key state and what a press does. A key acts on the lights ticked in its settings
//! (all lights when none are ticked). Nothing here waits: a press updates the local
//! state at once and returns the commands for the lights.

use serde_json::{Map, Value, json};

use crate::litra::{Cmd, Light, Snapshot, percent_to_lumen, snap_kelvin};
use crate::render::{self, Anim, Model, PRESS_MS, kelvin_level};

pub const PREFIX: &str = "io.github.mspiechowicz.logitech-litra-glow.";

/// The settings a key starts with.
pub fn defaults(action: &str) -> Map<String, Value> {
	let v = match action {
		"briup" | "bridn" => json!({ "lights": [], "step": 10 }),
		"warmer" | "cooler" => json!({ "lights": [], "step": 500 }),
		"dialbri" => json!({ "lights": [], "step": 2 }),
		"dialtemp" => json!({ "lights": [], "step": 100 }),
		"setbri" => json!({ "lights": [], "value": 60 }),
		"settemp" => json!({ "lights": [], "value": 4000 }),
		_ => json!({ "lights": [] }),
	};
	let Value::Object(m) = v else { unreachable!() };
	m
}

/// `{ ...defaults, ...settings }`
pub fn with_defaults(action: &str, settings: &Value) -> Map<String, Value> {
	let mut m = defaults(action);
	if let Some(s) = settings.as_object() {
		m.extend(s.iter().map(|(k, v)| (k.clone(), v.clone())));
	}
	m
}

fn number(v: Option<&Value>) -> Option<f64> {
	match v? {
		Value::Number(n) => n.as_f64(),
		Value::String(s) => s.trim().parse().ok(),
		_ => None,
	}
}

/// What a press asks the lights to do, after the local state was updated.
#[derive(Debug, PartialEq)]
pub enum Act {
	/// Nothing to send; true = fine, false = failed (no light)
	Done(bool),
	Send(Vec<(String, Cmd)>),
}

pub struct Key {
	/// Short action name: toggle, on, off, briup, bridn, warmer, cooler, setbri, settemp, dialbri, dialtemp
	pub action: String,
	pub settings: Map<String, Value>,
	pub press_at: f64, // ms; 0 = no press animation running
	pub failed: bool,
	pub repeat: Option<tokio::task::AbortHandle>,
	last_svg: String,
	level: Option<f64>, // the ring as shown (eased towards the real value)
}

impl Key {
	pub fn new(action_uuid: &str, settings: &Value) -> Self {
		let action = action_uuid.strip_prefix(PREFIX).unwrap_or(action_uuid).to_string();
		Self { settings: with_defaults(&action, settings), action, press_at: 0.0, failed: false, repeat: None, last_svg: String::new(), level: None }
	}

	pub fn set_settings(&mut self, settings: &Value) {
		self.settings = with_defaults(&self.action, settings);
	}

	pub fn repeats(&self) -> bool {
		matches!(self.action.as_str(), "briup" | "bridn" | "warmer" | "cooler")
	}

	pub fn stop_repeat(&mut self) {
		if let Some(h) = self.repeat.take() {
			h.abort();
		}
	}

	/// The serials ticked in the settings (empty = every light).
	fn chosen(&self) -> Vec<&str> {
		self.settings.get("lights").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default()
	}

	/// The lights this key acts on, connected now.
	pub fn lights<'a>(&self, snap: &'a Snapshot) -> Vec<&'a Light> {
		let chosen = self.chosen();
		snap.lights.iter().filter(|l| chosen.is_empty() || chosen.contains(&l.serial.as_str())).collect()
	}

	fn lights_mut<'a>(&self, snap: &'a mut Snapshot) -> Vec<&'a mut Light> {
		let chosen: Vec<String> = self.chosen().into_iter().map(String::from).collect();
		snap.lights.iter_mut().filter(|l| chosen.is_empty() || chosen.contains(&l.serial)).collect()
	}

	/// The light whose values the key shows: the first one that is on, else the first.
	fn shown<'a>(&self, snap: &'a Snapshot) -> Option<&'a Light> {
		let ls = self.lights(snap);
		ls.iter().find(|l| l.on).or(ls.first()).copied()
	}

	fn missing(&self, snap: &Snapshot) -> Option<String> {
		if !snap.scanned {
			return Some("Searching…".into());
		}
		if !self.lights(snap).is_empty() {
			return None;
		}
		Some(if snap.problem.is_some() {
			"No access"
		} else if self.chosen().is_empty() {
			"No light"
		} else {
			"Light not found"
		}
		.into())
	}

	fn step_size(&self) -> f64 {
		let (d, lo, hi) = match self.action.as_str() {
			"warmer" | "cooler" => (500.0, 100.0, 1000.0),
			"dialtemp" => (100.0, 100.0, 500.0),
			"dialbri" => (2.0, 1.0, 20.0),
			_ => (10.0, 1.0, 50.0),
		};
		let s = number(self.settings.get("step")).unwrap_or(d).clamp(lo, hi);
		// the lights take temperatures in hundreds
		if lo >= 100.0 { (s / 100.0).round() * 100.0 } else { s.round() }
	}

	fn target(&self) -> i64 {
		if self.action == "settemp" {
			snap_kelvin(number(self.settings.get("value")).unwrap_or(4000.0)) as i64
		} else {
			number(self.settings.get("value")).unwrap_or(60.0).clamp(0.0, 100.0).round() as i64
		}
	}

	/// The real ring value (what the level eases towards).
	fn real_level(&self, snap: &Snapshot) -> f64 {
		match self.action.as_str() {
			"setbri" => self.target() as f64 / 100.0,
			"settemp" => kelvin_level(self.target() as f64),
			"warmer" | "cooler" | "dialtemp" => self.shown(snap).map_or(0.0, |l| kelvin_level(l.kelvin as f64)),
			_ => self.shown(snap).map_or(0.0, |l| l.percent() as f64 / 100.0),
		}
	}

	fn model(&self, snap: &Snapshot) -> Model {
		let mut m = Model { action: self.action.clone(), missing: self.missing(snap), ..Default::default() };
		let ls = self.lights(snap);
		m.lights = ls.iter().map(|l| l.on).collect();
		m.on = ls.iter().any(|l| l.on);
		m.mixed = m.on && ls.iter().any(|l| !l.on);
		if let Some(l) = self.shown(snap) {
			m.percent = l.percent();
			m.kelvin = l.kelvin as i64;
		}
		m.level = self.level.unwrap_or_else(|| self.real_level(snap));
		m.target = self.target();
		m.active = !ls.is_empty()
			&& ls.iter().all(|l| {
				l.on && if self.action == "settemp" { l.kelvin as i64 == m.target } else { l.percent() == m.target }
			});
		m
	}

	/// Whether the key still needs frames: a press, a hold or the ring easing in.
	pub fn animating(&self, snap: &Snapshot) -> bool {
		self.press_at > 0.0 || self.repeat.is_some() || self.level.is_some_and(|l| (l - self.real_level(snap)).abs() > 0.002)
	}

	/// Eases the shown ring towards the real value.
	pub fn step(&mut self, snap: &Snapshot, dt: f64) {
		let t = self.real_level(snap);
		let mut l = self.level.map_or(t, |l| l + (t - l) * (dt * 16.0).min(1.0));
		if (l - t).abs() < 0.002 {
			l = t;
		}
		self.level = Some(l);
	}

	fn anim(&mut self, now: f64) -> Anim {
		if self.press_at == 0.0 {
			return Anim::IDLE;
		}
		let k = (now - self.press_at) / PRESS_MS;
		if k >= 1.0 {
			self.press_at = 0.0;
			self.failed = false;
			return Anim::IDLE;
		}
		Anim { k, failed: self.failed }
	}

	/// The key's image as a data URL, if it changed (or `force`).
	pub fn render(&mut self, snap: &Snapshot, force: bool, now: f64) -> Option<String> {
		let m = self.model(snap);
		let a = self.anim(now);
		let svg = render::render_key(&m, a);
		if !force && svg == self.last_svg {
			return None;
		}
		let url = format!("data:image/svg+xml;base64,{}", base64(svg.as_bytes()));
		self.last_svg = svg;
		Some(url)
	}

	/// Starts the press animation (not again for each repeat of a hold).
	pub fn start_press(&mut self, repeat: bool, now: f64) {
		if !repeat || self.press_at == 0.0 {
			self.press_at = now;
			self.failed = false;
		}
	}

	/// The press could not be done: flash red and stop repeating.
	pub fn fail(&mut self, now: f64) {
		self.failed = true;
		self.press_at = now;
		self.stop_repeat();
	}

	/// What a press does (`ticks` = dial ticks, ±1 for keys). The local state changes at
	/// once, so the keys move straight away; the light worker then confirms it.
	pub fn act(&self, snap: &mut Snapshot, ticks: i64) -> Act {
		let mut ls = self.lights_mut(snap);
		if ls.is_empty() {
			return Act::Done(false);
		}
		let any_on = ls.iter().any(|l| l.on);
		let shown = ls.iter().find(|l| l.on).or(ls.first()).map(|l| (l.percent(), l.kelvin)).unwrap_or_default();
		let mut ops = vec![];
		let power = |ls: &mut Vec<&mut Light>, on: bool, ops: &mut Vec<(String, Cmd)>| {
			for l in ls.iter_mut() {
				l.on = on;
				ops.push((l.serial.clone(), Cmd::Power(on)));
			}
		};
		match self.action.as_str() {
			"toggle" => power(&mut ls, !any_on, &mut ops),
			// pressing a dial (ticks = 0) toggles too
			"dialbri" | "dialtemp" if ticks == 0 => power(&mut ls, !any_on, &mut ops),
			"on" => power(&mut ls, true, &mut ops),
			"off" => power(&mut ls, false, &mut ops),
			"briup" | "bridn" | "dialbri" => {
				let sign = if self.action == "bridn" { -1.0 } else { 1.0 };
				let next = (shown.0 as f64 + sign * ticks as f64 * self.step_size()).clamp(0.0, 100.0);
				let wake = sign * ticks as f64 > 0.0 && !any_on; // brightening a dark light turns it on
				if next as i64 == shown.0 && !wake {
					return Act::Done(true); // already at the end
				}
				for l in ls.iter_mut() {
					let lm = percent_to_lumen(l.model, next);
					l.lumen = lm;
					ops.push((l.serial.clone(), Cmd::Lumen(lm)));
				}
				if wake {
					power(&mut ls, true, &mut ops);
				}
			}
			"warmer" | "cooler" | "dialtemp" => {
				let sign = if self.action == "warmer" { -1.0 } else { 1.0 };
				let next = snap_kelvin(shown.1 as f64 + sign * ticks as f64 * self.step_size());
				if next == shown.1 {
					return Act::Done(true);
				}
				for l in ls.iter_mut() {
					l.kelvin = next;
					ops.push((l.serial.clone(), Cmd::Kelvin(next)));
				}
			}
			"setbri" => {
				for l in ls.iter_mut() {
					let lm = percent_to_lumen(l.model, self.target() as f64);
					l.lumen = lm;
					ops.push((l.serial.clone(), Cmd::Lumen(lm)));
				}
				power(&mut ls, true, &mut ops);
			}
			"settemp" => {
				for l in ls.iter_mut() {
					l.kelvin = self.target() as u16;
					ops.push((l.serial.clone(), Cmd::Kelvin(l.kelvin)));
				}
				power(&mut ls, true, &mut ops);
			}
			_ => return Act::Done(false),
		}
		Act::Send(ops)
	}

	/// The settings panel's view: every light and this key's settings.
	pub fn status(&self, snap: &Snapshot) -> Value {
		json!({
			"type": "status", "ok": snap.scanned, "problem": snap.problem, "action": self.action, "settings": self.settings,
			"lights": snap.lights.iter().map(|l| json!({
				"serial": l.serial, "name": l.model.name(), "on": l.on, "percent": l.percent(), "kelvin": l.kelvin,
			})).collect::<Vec<_>>(),
		})
	}
}

pub fn base64(data: &[u8]) -> String {
	const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
	let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
	for c in data.chunks(3) {
		let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
		out.push(T[(n >> 18) as usize & 63] as char);
		out.push(T[(n >> 12) as usize & 63] as char);
		out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
		out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::litra::Model as Hw;

	fn light(serial: &str, on: bool, lumen: u16, kelvin: u16) -> Light {
		Light { serial: serial.into(), model: Hw::Glow, on, lumen, kelvin }
	}

	fn snap() -> Snapshot {
		Snapshot { scanned: true, lights: vec![light("A", true, 135, 4000), light("B", false, 20, 6500)], problem: None }
	}

	fn key(action: &str, settings: Value) -> Key {
		Key::new(&format!("{PREFIX}{action}"), &settings)
	}

	#[test]
	fn toggle_turns_everything_off_when_any_is_on() {
		let mut s = snap();
		let act = key("toggle", json!({})).act(&mut s, 0);
		assert_eq!(act, Act::Send(vec![("A".into(), Cmd::Power(false)), ("B".into(), Cmd::Power(false))]));
		assert!(s.lights.iter().all(|l| !l.on));
		let act = key("toggle", json!({})).act(&mut s, 0);
		assert_eq!(act, Act::Send(vec![("A".into(), Cmd::Power(true)), ("B".into(), Cmd::Power(true))]));
	}

	#[test]
	fn keys_act_on_their_own_lights() {
		let mut s = snap();
		let act = key("off", json!({ "lights": ["B"] })).act(&mut s, 1);
		assert_eq!(act, Act::Send(vec![("B".into(), Cmd::Power(false))]));
		assert!(s.lights[0].on);
		let mut empty = Snapshot { scanned: true, ..Default::default() };
		assert_eq!(key("on", json!({})).act(&mut empty, 1), Act::Done(false));
	}

	#[test]
	fn brightness_steps_from_the_light_that_is_on_and_syncs_the_rest() {
		let mut s = snap();
		let act = key("briup", json!({ "step": 10 })).act(&mut s, 1);
		// A is at 50 %: both lights go to 60 % = 158 lm
		assert_eq!(act, Act::Send(vec![("A".into(), Cmd::Lumen(158)), ("B".into(), Cmd::Lumen(158))]));
		let mut top = Snapshot { scanned: true, lights: vec![light("A", true, 250, 4000)], problem: None };
		assert_eq!(key("briup", json!({})).act(&mut top, 1), Act::Done(true));
	}

	#[test]
	fn brightening_a_dark_light_turns_it_on() {
		let mut s = Snapshot { scanned: true, lights: vec![light("A", false, 135, 4000)], problem: None };
		let act = key("briup", json!({})).act(&mut s, 1);
		assert_eq!(act, Act::Send(vec![("A".into(), Cmd::Lumen(158)), ("A".into(), Cmd::Power(true))]));
	}

	#[test]
	fn temperature_moves_in_hundreds_and_stops_at_the_ends() {
		let mut s = snap();
		assert_eq!(key("warmer", json!({ "step": 450 })).act(&mut s, 1), Act::Send(vec![("A".into(), Cmd::Kelvin(3500)), ("B".into(), Cmd::Kelvin(3500))]));
		let mut s = Snapshot { scanned: true, lights: vec![light("A", true, 135, 2700)], problem: None };
		assert_eq!(key("warmer", json!({})).act(&mut s, 1), Act::Done(true));
		assert_eq!(key("dialtemp", json!({})).act(&mut s, 3), Act::Send(vec![("A".into(), Cmd::Kelvin(3000))]));
	}

	#[test]
	fn set_keys_turn_the_light_on() {
		let mut s = Snapshot { scanned: true, lights: vec![light("A", false, 20, 6500)], problem: None };
		let act = key("settemp", json!({ "value": "3240" })).act(&mut s, 1);
		assert_eq!(act, Act::Send(vec![("A".into(), Cmd::Kelvin(3200)), ("A".into(), Cmd::Power(true))]));
		let k = key("settemp", json!({ "value": 3200 }));
		assert!(k.model(&s).active);
	}

	#[test]
	fn missing_lights_are_named() {
		let s = snap();
		assert_eq!(key("on", json!({ "lights": ["Z"] })).model(&s).missing.as_deref(), Some("Light not found"));
		let none = Snapshot { scanned: true, ..Default::default() };
		assert_eq!(key("on", json!({})).model(&none).missing.as_deref(), Some("No light"));
		let denied = Snapshot { scanned: true, problem: Some("x".into()), ..Default::default() };
		assert_eq!(key("on", json!({})).model(&denied).missing.as_deref(), Some("No access"));
	}

	#[test]
	fn the_toggle_shows_mixed() {
		let m = key("toggle", json!({})).model(&snap());
		assert!(m.on && m.mixed);
		assert_eq!(m.lights, vec![true, false]);
	}
}
