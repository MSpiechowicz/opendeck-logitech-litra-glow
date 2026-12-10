//! Litra Glow key renderer: pure functions -> 144x144 SVG frames.
//!
//! Every key is a round badge with a glyph, inside the bordered tile all the plugins
//! share. Brightness and temperature keys show the level as a ring around the badge
//! and the value below; the toggle shows the light's real colour and one dot per
//! light. Press = squish + a spark lapping the border; a failed press flashes red.

use std::f64::consts::PI;
use std::fmt::Write;

pub const PRESS_MS: f64 = 700.0;

pub const KMIN: f64 = 2700.0;
pub const KMAX: f64 = 6500.0;

/// What a key shows.
#[derive(Clone, Debug, Default)]
pub struct Model {
	/// toggle, on, off, briup, bridn, warmer, cooler, setbri, settemp, dialbri, dialtemp
	pub action: String,
	/// Shown instead of the key: "No light", "No access"...
	pub missing: Option<String>,
	/// Any of the key's lights is on / some but not all are.
	pub on: bool,
	pub mixed: bool,
	/// One entry per light of the key: is it on.
	pub lights: Vec<bool>,
	pub percent: i64,
	pub kelvin: i64,
	/// The ring, 0..1 (tweened by the caller).
	pub level: f64,
	/// Set keys: the value they set, and whether the lights are at it now.
	pub target: i64,
	pub active: bool,
}

/// Press animation: `k` 0..1 progress (1 = idle), `failed` flashes the key red.
#[derive(Clone, Copy, Debug)]
pub struct Anim {
	pub k: f64,
	pub failed: bool,
}

impl Anim {
	pub const IDLE: Anim = Anim { k: 1.0, failed: false };
}

const BG: &str = "#0d1117";
const TEXT: &str = "#e8eaed";
const DIM: &str = "#9aa0a6";
const OFF: &str = "#6b7280";
const AMBER: &str = "#ffb547";
const WARM: &str = "#ff8a2a";
const COOL: &str = "#6fa8ff";
const FAIL: &str = "#ff5252";

/// Rounds half up (towards +inf), like JavaScript's Math.round.
fn js_round(x: f64) -> f64 {
	let f = x.floor();
	if x - f >= 0.5 { f + 1.0 } else { f }
}

/// Formats a number the way JavaScript prints it (shortest form, no "-0").
fn num(n: f64) -> String {
	if n == 0.0 { "0".into() } else { format!("{n}") }
}

fn r1(n: f64) -> f64 {
	js_round(n * 10.0) / 10.0
}

fn f1(n: f64) -> String {
	num(r1(n))
}

fn r3(n: f64) -> String {
	num(js_round(n * 1000.0) / 1000.0)
}

fn esc(s: &str) -> String {
	s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn hex(h: &str) -> [f64; 3] {
	let p = |i: usize| u8::from_str_radix(h.get(i..i + 2).unwrap_or("00"), 16).unwrap_or(0) as f64;
	[p(1), p(3), p(5)]
}

fn to_hex(c: [f64; 3]) -> String {
	format!("#{:02x}{:02x}{:02x}", js_round(c[0]) as u8, js_round(c[1]) as u8, js_round(c[2]) as u8)
}

fn darker(c: &str) -> String {
	let h = hex(c);
	to_hex([h[0] * 0.78, h[1] * 0.78, h[2] * 0.78])
}

fn mix(a: &str, b: &str, t: f64) -> String {
	let (x, y) = (hex(a), hex(b));
	to_hex([0, 1, 2].map(|i| x[i] + (y[i] - x[i]) * t))
}

/// Perceived brightness 0..1: light badges get a dark glyph.
fn luma(c: &str) -> f64 {
	let [r, g, b] = hex(c);
	(0.299 * r + 0.587 * g + 0.114 * b) / 255.0
}

/// The colour a light of this temperature gives, tuned to read on a dark key.
pub fn kelvin_color(k: f64) -> String {
	const STOPS: [(f64, &str); 5] = [(2700.0, "#ff8a2a"), (3500.0, "#ffad55"), (4500.0, "#ffd391"), (5500.0, "#f1ead8"), (6500.0, "#9cc4ff")];
	for w in STOPS.windows(2) {
		let ((k0, c0), (k1, c1)) = (w[0], w[1]);
		if k <= k1 {
			return mix(c0, c1, ((k - k0) / (k1 - k0)).clamp(0.0, 1.0));
		}
	}
	STOPS[4].1.into()
}

pub fn kelvin_level(k: f64) -> f64 {
	((k - KMIN) / (KMAX - KMIN)).clamp(0.0, 1.0)
}

const TILE: &str = r#"x="9" y="9" width="126" height="126" rx="14""#;

fn open() -> String {
	format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 144 144"><rect width="144" height="144" rx="10" fill="{BG}"/>"#)
}

fn tile(c: &str) -> String {
	format!(r#"<rect {TILE} fill="{c}" fill-opacity="0.07" stroke="{c}" stroke-opacity="0.45" stroke-width="2"/>"#)
}

fn fit_label(text: &str, max_w: f64, max_size: f64) -> (String, f64) {
	let chars: Vec<char> = text.chars().collect();
	let mut n = chars.len();
	let mut size = max_size.min((max_w / (n as f64 * 0.6)).floor());
	while size < 9.0 && n > 1 {
		n -= 1;
		size = max_size.min((max_w / ((n + 1) as f64 * 0.6)).floor());
	}
	let txt: String = chars[..n].iter().collect();
	let txt = if n == chars.len() { txt } else { txt.trim_end().to_string() + "…" };
	(txt, size.max(9.0))
}

fn label(text: &str, y: i32, color: &str, max: f64) -> String {
	if text.is_empty() {
		return String::new();
	}
	let (txt, size) = fit_label(text, 112.0, max);
	format!(
		r#"<text x="72" y="{y}" text-anchor="middle" font-family="sans-serif" font-weight="700" font-size="{}" fill="{color}">{}</text>"#,
		num(size),
		esc(&txt)
	)
}

// ---- border spark, squish, fail flash (the same as the other plugins) ----
const RR: (f64, f64, f64, f64, f64) = (9.0, 9.0, 126.0, 126.0, 14.0);

fn perim() -> f64 {
	let (_, _, w, h, r) = RR;
	2.0 * (w + h - 4.0 * r) + 2.0 * PI * r
}

fn rr_path() -> String {
	let (x, y, w, h, r) = RR;
	let n = num;
	format!(
		"M{},{} L{},{} A{},{} 0 0 1 {},{} L{},{} A{},{} 0 0 1 {},{} L{},{} A{},{} 0 0 1 {},{} L{},{} A{},{} 0 0 1 {},{} Z",
		n(x + w / 2.0), n(y), n(x + w - r), n(y), n(r), n(r), n(x + w), n(y + r), n(x + w), n(y + h - r), n(r), n(r),
		n(x + w - r), n(y + h), n(x + r), n(y + h), n(r), n(r), n(x), n(y + h - r), n(x), n(y + r), n(r), n(r), n(x + r), n(y)
	)
}

fn runner(c: &str, k: f64) -> String {
	let p = perim();
	let head = (k * 2.0 * p) % p;
	let seg = 46.0;
	let fade = (k * 6.0).min((1.0 - k) * 5.0).min(1.0);
	let dash = format!(r#"stroke-dasharray="{} {}" stroke-dashoffset="{}""#, num(seg), f1(p - seg), f1(seg - head));
	format!(
		r##"<path d="{0}" fill="none" stroke="{c}" stroke-opacity="{1}" stroke-width="10" stroke-linecap="round" {dash}/><path d="{0}" fill="none" stroke="#ffffff" stroke-opacity="{2}" stroke-width="3.5" stroke-linecap="round" {dash}/>"##,
		rr_path(),
		f1(0.3 * fade),
		f1(fade)
	)
}

fn squish(k: f64) -> f64 {
	let t = (k * PRESS_MS) / 1000.0;
	if t < 0.07 {
		return 1.0 - (t / 0.07) * 0.08;
	}
	if t < 0.32 {
		return 0.92 + 0.08 * (1.0 - (((t - 0.07) / 0.25) * PI).cos()) / 2.0;
	}
	1.0
}

fn scaled(s: f64, inner: &str) -> String {
	if s >= 0.999 {
		inner.into()
	} else {
		format!(r#"<g transform="translate(72 72) scale({}) translate(-72 -72)">{inner}</g>"#, r3(s))
	}
}

fn fail_flash(a: Anim) -> String {
	if !a.failed || a.k >= 1.0 {
		return String::new();
	}
	let o = (1.0 - a.k * 1.6).max(0.0);
	format!(r#"<rect {TILE} fill="{FAIL}" fill-opacity="{}" stroke="{FAIL}" stroke-opacity="{}" stroke-width="4"/>"#, f1(o * 0.18), f1(o))
}

// ---- glyphs, drawn on a 24 grid ----

fn sun(c: &str) -> String {
	let mut s = format!(r#"<circle cx="12" cy="12" r="4.4" fill="{c}"/>"#);
	for i in 0..8 {
		let a = i as f64 * PI / 4.0;
		let _ = write!(
			s,
			r#"<line x1="{}" y1="{}" x2="{}" y2="{}" stroke="{c}" stroke-width="2.2" stroke-linecap="round"/>"#,
			f1(12.0 + a.cos() * 7.2),
			f1(12.0 + a.sin() * 7.2),
			f1(12.0 + a.cos() * 9.8),
			f1(12.0 + a.sin() * 9.8)
		);
	}
	s
}

fn glyph_svg(name: &str, c: &str, lit: bool) -> String {
	match name {
		"sun" => sun(c),
		"power" => format!(
			r#"<path d="M12 3.2v8" stroke="{c}" stroke-width="2.6" stroke-linecap="round" fill="none"/><path d="M6.6 6.6a7.8 7.8 0 1 0 10.8 0" stroke="{c}" stroke-width="2.6" stroke-linecap="round" fill="none"/>"#
		),
		"lamp" => {
			let mut s = format!(
				r#"<rect x="5" y="3.5" width="14" height="12" rx="3.2" stroke="{c}" stroke-width="2.2" fill="{c}" fill-opacity="{}"/><path d="M12 15.5v3.5M8.2 20.6h7.6" stroke="{c}" stroke-width="2.2" stroke-linecap="round" fill="none"/>"#,
				if lit { "0.35" } else { "0" }
			);
			if lit {
				let _ = write!(s, r#"<path d="M2.2 6.5 0.6 5.6M2.2 12.4l-1.6.9M21.8 6.5l1.6-.9M21.8 12.4l1.6.9" stroke="{c}" stroke-width="1.8" stroke-linecap="round"/>"#);
			}
			s
		}
		"thermo" => format!(
			r#"<path d="M9.4 13.6V5a2.6 2.6 0 0 1 5.2 0v8.6a4.8 4.8 0 1 1-5.2 0z" stroke="{c}" stroke-width="2.6" fill="none" stroke-linejoin="round"/><circle cx="12" cy="17.8" r="2.4" fill="{c}"/><path d="M12 17.8V8.5" stroke="{c}" stroke-width="2.6" stroke-linecap="round"/>"#
		),
		"plus" => format!(r#"<path d="M12 5.5v13M5.5 12h13" stroke="{c}" stroke-width="3.6" stroke-linecap="round"/>"#),
		"minus" => format!(r#"<path d="M5.5 12h13" stroke="{c}" stroke-width="3.6" stroke-linecap="round"/>"#),
		"up" => format!(r#"<path d="M6 15.5 12 9.5l6 6" stroke="{c}" stroke-width="3.6" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#),
		"down" => format!(r#"<path d="M6 8.5 12 14.5l6-6" stroke="{c}" stroke-width="3.6" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#),
		_ => String::new(),
	}
}

/// Places one 24-grid glyph centred on (cx, cy) at `size` px.
fn glyph(name: &str, cx: f64, cy: f64, size: f64, c: &str, lit: bool) -> String {
	let k = size / 24.0;
	format!(r#"<g transform="translate({} {}) scale({})">{}</g>"#, f1(cx - size / 2.0), f1(cy - size / 2.0), r3(k), glyph_svg(name, c, lit))
}

/// Horizontal ink of each glyph on its 24 grid, so pairs can sit tight together.
fn ink(name: &str) -> (f64, f64) {
	match name {
		"sun" => (1.8, 22.2),
		"thermo" => (6.8, 17.2),
		"plus" | "minus" => (4.5, 19.5),
		"up" | "down" => (5.0, 19.0),
		_ => (0.0, 24.0),
	}
}

/// A glyph and its modifier (+, −, ▲, ▼) as one group centred on (cx, cy).
fn combo(main: &str, modifier: &str, cx: f64, cy: f64, size: f64, c: &str) -> String {
	let (sm, sn, gap) = (size * 0.86 / 24.0, size * 0.56 / 24.0, size * 0.11);
	let ((a0, a1), (b0, b1)) = (ink(main), ink(modifier));
	let w = (a1 - a0) * sm + gap + (b1 - b0) * sn;
	let left = cx - w / 2.0;
	format!(
		r#"<g transform="translate({} {}) scale({})">{}</g><g transform="translate({} {}) scale({})">{}</g>"#,
		f1(left - a0 * sm),
		f1(cy - 12.0 * sm),
		r3(sm),
		glyph_svg(main, c, false),
		f1(left + (a1 - a0) * sm + gap - b0 * sn),
		f1(cy - 12.0 * sn),
		r3(sn),
		glyph_svg(modifier, c, false)
	)
}

fn disc(cx: f64, cy: f64, r: f64, color: &str, id: &str) -> String {
	format!(
		r#"<defs><linearGradient id="{id}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{color}"/><stop offset="1" stop-color="{}"/></linearGradient></defs><circle cx="{cx}" cy="{cy}" r="{r}" fill="url(#{id})"/>"#,
		darker(color)
	)
}

/// The warm -> cool gradient used by the temperature rings.
fn kelvin_gradient(id: &str, x1: f64, x2: f64) -> String {
	format!(
		r##"<defs><linearGradient id="{id}" gradientUnits="userSpaceOnUse" x1="{x1}" y1="0" x2="{x2}" y2="0"><stop offset="0" stop-color="{WARM}"/><stop offset="0.5" stop-color="#ffe2b0"/><stop offset="1" stop-color="{COOL}"/></linearGradient></defs>"##
	)
}

fn ring(cx: f64, cy: f64, r: f64, v: f64, stroke: &str) -> String {
	let c = 2.0 * PI * r;
	let frac = v.clamp(0.0, 1.0);
	let mut s = format!(r##"<circle cx="{cx}" cy="{cy}" r="{r}" fill="none" stroke="#ffffff" stroke-opacity="0.12" stroke-width="5"/>"##);
	if frac > 0.005 {
		let _ = write!(
			s,
			r#"<circle cx="{cx}" cy="{cy}" r="{r}" fill="none" stroke="{stroke}" stroke-width="5" stroke-linecap="round" stroke-dasharray="{} {}" transform="rotate(-90 {cx} {cy})"/>"#,
			f1(c * frac),
			f1(c)
		);
	}
	s
}

fn dots(lights: &[bool], color: &str, y: f64) -> String {
	if lights.len() < 2 {
		return String::new();
	}
	let n = lights.len().min(9);
	let x0 = 72.0 - (n - 1) as f64 * 5.0;
	let mut s = String::new();
	for (i, on) in lights.iter().take(n).enumerate() {
		let _ = write!(
			s,
			r#"<circle cx="{}" cy="{y}" r="2.6" fill="{}" fill-opacity="{}"/>"#,
			num(x0 + i as f64 * 10.0),
			if *on { color } else { "#ffffff" },
			if *on { "1" } else { "0.22" }
		);
	}
	s
}

fn unavailable(text: &str, a: Anim) -> String {
	format!(
		r##"{}<rect {TILE} fill="#ffffff" fill-opacity="0.03" stroke="{DIM}" stroke-opacity="0.5" stroke-width="2" stroke-dasharray="7 6"/>{}{}{}</svg>"##,
		open(),
		glyph("lamp", 72.0, 56.0, 46.0, DIM, false),
		label(text, 112, DIM, 13.0),
		fail_flash(a)
	)
}

/// What each action looks like: (accent, glyph, modifier, ring stroke, value text).
struct Look {
	acc: String,
	glyph: &'static str,
	modifier: Option<&'static str>,
	/// None = no ring; Some(true) = the warm -> cool gradient
	ring: Option<bool>,
	text: String,
	dim_text: bool,
}

fn look(m: &Model) -> Look {
	let light = kelvin_color(m.kelvin as f64);
	let pct = format!("{}%", m.percent);
	let k = format!("{} K", m.kelvin);
	let lvl = |acc: &str, glyph, modifier, gradient: bool, text: String| Look {
		acc: if m.on { acc.into() } else { OFF.into() },
		glyph,
		modifier,
		ring: Some(gradient),
		text,
		dim_text: !m.on,
	};
	match m.action.as_str() {
		"toggle" => Look {
			acc: if m.on { light } else { OFF.into() },
			glyph: "lamp",
			modifier: None,
			ring: None,
			text: (if m.mixed { "Mixed" } else if m.on { "On" } else { "Off" }).into(),
			dim_text: !m.on,
		},
		"on" => Look { acc: light, glyph: "power", modifier: None, ring: None, text: "Turn on".into(), dim_text: false },
		"off" => Look { acc: OFF.into(), glyph: "power", modifier: None, ring: None, text: "Turn off".into(), dim_text: false },
		"briup" => lvl(AMBER, "sun", Some("plus"), false, pct),
		"bridn" => lvl(AMBER, "sun", Some("minus"), false, pct),
		"dialbri" => lvl(AMBER, "sun", None, false, pct),
		"warmer" => lvl(WARM, "thermo", Some("down"), true, k),
		"cooler" => lvl(COOL, "thermo", Some("up"), true, k),
		"dialtemp" => lvl(&light, "thermo", None, true, k),
		"setbri" => Look { acc: AMBER.into(), glyph: "sun", modifier: None, ring: Some(false), text: format!("{}%", m.target), dim_text: false },
		_ => Look {
			acc: kelvin_color(m.target as f64),
			glyph: "thermo",
			modifier: None,
			ring: Some(true),
			text: format!("{} K", m.target),
			dim_text: false,
		},
	}
}

pub fn render_key(m: &Model, a: Anim) -> String {
	if let Some(text) = &m.missing {
		return unavailable(text, a);
	}
	let lk = look(m);
	let acc = lk.acc.as_str();
	let (cx, cy) = (72.0, 58.0);
	let id = format!("d{}", m.action);
	let mut body = String::new();
	match lk.ring {
		Some(gradient) => {
			let stroke = if gradient && acc != OFF {
				body += &kelvin_gradient(&format!("k{}", m.action), cx - 41.0, cx + 41.0);
				format!("url(#k{})", m.action)
			} else {
				acc.to_string()
			};
			body += &ring(cx, cy, 41.0, m.level, &stroke);
		}
		None if m.action == "toggle" && m.on => {
			let _ = write!(body, r#"<circle cx="{cx}" cy="{cy}" r="44" fill="{acc}" fill-opacity="0.18"/>"#);
		}
		None => {}
	}
	body += &disc(cx, cy, 33.0, acc, &id);
	let gc = if luma(acc) > 0.62 { BG } else { "#ffffff" };
	body += &match lk.modifier {
		Some(md) => combo(lk.glyph, md, cx, cy, 39.0, gc),
		None => glyph(lk.glyph, cx, cy, 38.0, gc, m.action == "toggle" && m.on),
	};
	let mut extra = label(&lk.text, 117, if lk.dim_text { DIM } else { TEXT }, 15.0);
	if m.action == "toggle" {
		extra += &dots(&m.lights, acc, 128.0);
	}
	if (m.action == "setbri" || m.action == "settemp") && m.active {
		let _ = write!(extra, r#"<circle cx="118" cy="26" r="5" fill="{acc}"/>"#);
	}
	let s = if a.k < 1.0 { squish(a.k) } else { 1.0 };
	format!(
		"{}{}{}{}{}{}</svg>",
		open(),
		tile(acc),
		scaled(s, &body),
		extra,
		if a.k < 1.0 { runner(acc, a.k) } else { String::new() },
		fail_flash(a)
	)
}

/// Small icon for the action list: the badge alone, filling the square.
pub fn list_icon(action: &str) -> String {
	let m = sample(action);
	let lk = look(&m);
	let gc = if luma(&lk.acc) > 0.62 { BG } else { "#ffffff" };
	let g = match lk.modifier {
		Some(md) => combo(lk.glyph, md, 72.0, 72.0, 76.0, gc),
		None => glyph(lk.glyph, 72.0, 72.0, 74.0, gc, action == "toggle"),
	};
	format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 144 144">{}{g}</svg>"#, disc(72.0, 72.0, 64.0, &lk.acc, "d"))
}

/// The plugin icon: a lit toggle key.
pub fn plugin_icon() -> String {
	render_key(&sample("toggle"), Anim::IDLE)
}

/// A key as it looks with two lights on at 70 % and 4000 K (default images, docs).
pub fn sample(action: &str) -> Model {
	let (percent, kelvin) = (70, 4000);
	let mut m = Model { action: action.into(), on: true, lights: vec![true, true], percent, kelvin, ..Default::default() };
	m.level = match action {
		"warmer" | "cooler" | "dialtemp" => kelvin_level(kelvin as f64),
		_ => percent as f64 / 100.0,
	};
	match action {
		"setbri" => (m.target, m.level) = (60, 0.6),
		"settemp" => (m.target, m.level) = (3200, kelvin_level(3200.0)),
		_ => {}
	}
	m
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn colours() {
		assert_eq!(darker("#20c9b5"), "#199d8d");
		assert_eq!(mix("#000000", "#ffffff", 0.5), "#808080");
		assert_eq!(kelvin_color(2700.0), "#ff8a2a");
		assert_eq!(kelvin_color(6500.0), "#9cc4ff");
		assert_eq!(kelvin_color(9999.0), "#9cc4ff");
	}

	#[test]
	fn keys_show_their_values() {
		let svg = render_key(&sample("briup"), Anim::IDLE);
		assert!(svg.contains(">70%<"));
		let svg = render_key(&sample("warmer"), Anim::IDLE);
		assert!(svg.contains(">4000 K<") && svg.contains("url(#kwarmer)"));
		let mut off = sample("toggle");
		off.on = false;
		assert!(render_key(&off, Anim::IDLE).contains(">Off<"));
		let missing = Model { missing: Some("No light".into()), ..sample("toggle") };
		assert!(render_key(&missing, Anim::IDLE).contains(">No light<"));
	}

	#[test]
	fn pairs_stay_inside_the_badge() {
		// the glyph pair must fit the 66 px badge with room to spare
		for (main, md) in [("sun", "plus"), ("sun", "minus"), ("thermo", "up"), ("thermo", "down")] {
			let ((a0, a1), (b0, b1)) = (ink(main), ink(md));
			let size = 39.0;
			let w = (a1 - a0) * size * 0.86 / 24.0 + size * 0.11 + (b1 - b0) * size * 0.56 / 24.0;
			assert!(w < 56.0, "{main}+{md} is {w} px wide");
		}
	}
}
