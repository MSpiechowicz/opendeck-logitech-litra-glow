//! Logitech Litra Glow for OpenDeck: on / off / toggle, brightness and colour temperature keys
//! and dials for Logitech Litra lights.
//!
//! Built on the OpenAction API crate. Frames are SVGs pushed with setImage. The lights
//! are driven straight over hidraw by one worker thread (see litra.rs).

mod keys;
mod litra;
mod render;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, mpsc};
use std::time::Duration;

use openaction::{Action, Instance, OpenActionResult, async_trait, get_instance, run};
use serde_json::Value;
use tokio::sync::{Notify, oneshot};

use keys::{Act, Key};
use litra::{Job, Snapshot};

const TICK: Duration = Duration::from_millis(33);
const REPEAT_DELAY: Duration = Duration::from_millis(400);
const REPEAT_EVERY: Duration = Duration::from_millis(140);

/// Every action, by the end of its UUID.
pub const ACTIONS: [&str; 11] = ["toggle", "on", "off", "briup", "bridn", "warmer", "cooler", "setbri", "settemp", "dialbri", "dialtemp"];

struct State {
	snap: Snapshot,
	keys: HashMap<String, Key>,
}

/// The lights and every key. Locked only briefly, never across an await.
static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State { snap: Snapshot::default(), keys: HashMap::new() }));
/// Tells apart two keys that were put on the same slot one after the other.
static KEY_IDS: AtomicU64 = AtomicU64::new(1);
static KEY_ID: LazyLock<Mutex<HashMap<String, u64>>> = LazyLock::new(Default::default);
/// The light worker, and its "something changed" signal.
static LIGHTS: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
static CHANGED: Notify = Notify::const_new();

fn state() -> MutexGuard<'static, State> {
	STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> f64 {
	std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as f64).unwrap_or(0.0)
}

fn send_job(job: Job) {
	if let Some(tx) = LIGHTS.get() {
		let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(job);
	}
}

/// Sends commands to the lights; true when every light confirmed.
async fn apply(ops: Vec<(String, litra::Cmd)>) -> bool {
	let (tx, rx) = oneshot::channel();
	send_job(Job::Apply(ops, tx));
	rx.await.unwrap_or(false)
}

/// Reads every light again (and looks for new ones).
async fn refresh() {
	let (tx, rx) = oneshot::channel();
	send_job(Job::Refresh(tx));
	let _ = rx.await;
}

async fn set_image(context: String, image: String) {
	if let Some(instance) = get_instance(context).await
		&& let Err(e) = instance.set_image(Some(image), Some(0)).await
	{
		log::error!("setImage: {e}");
	}
}

/// Draws one key (if it is still there).
async fn render_one(context: &str, force: bool) {
	let image = {
		let mut st = state();
		let State { snap, keys } = &mut *st;
		keys.get_mut(context).and_then(|k| k.render(snap, force, now_ms()))
	};
	if let Some(image) = image {
		set_image(context.into(), image).await;
	}
}

async fn render_all(force: bool) {
	let images: Vec<(String, String)> = {
		let mut st = state();
		let State { snap, keys } = &mut *st;
		let now = now_ms();
		keys.iter_mut().filter_map(|(ctx, k)| k.render(snap, force, now).map(|img| (ctx.clone(), img))).collect()
	};
	for (ctx, image) in images {
		set_image(ctx, image).await;
	}
}

/// One press of a key or a dial (`ticks`: 1 for a key, 0 for a dial press, the turn
/// for a dial): local state first, then the lights.
async fn press(context: String, ticks: i64, repeat: bool) {
	let act = {
		let mut st = state();
		let State { snap, keys } = &mut *st;
		let Some(k) = keys.get_mut(&context) else { return };
		k.start_press(repeat, now_ms());
		k.act(snap, ticks)
	};
	render_all(false).await;
	let ok = match act {
		Act::Done(ok) => ok,
		Act::Send(ops) => apply(ops).await,
	};
	if !ok && let Some(k) = state().keys.get_mut(&context) {
		k.fail(now_ms());
	}
	render_all(false).await;
}

struct Handler;

impl Handler {
	async fn will_appear(&self, instance: &Instance, settings: &Value) -> OpenActionResult<()> {
		let ctx = instance.instance_id.clone();
		let id = KEY_IDS.fetch_add(1, Ordering::Relaxed);
		{
			let mut st = state();
			if let Some(mut old) = st.keys.insert(ctx.clone(), Key::new(&instance.action_uuid, settings)) {
				old.stop_repeat();
			}
		}
		KEY_ID.lock().unwrap_or_else(|e| e.into_inner()).insert(ctx.clone(), id);
		instance.set_title(Some(""), Some(0)).await?;
		render_one(&ctx, true).await;
		// OpenDeck may put the action's default image up just after this (a freshly dragged
		// key), so send the live image again a little later, twice.
		tokio::spawn(async move {
			let mut waited = Duration::ZERO;
			for at in [Duration::from_millis(400), Duration::from_millis(1200)] {
				tokio::time::sleep(at.saturating_sub(waited)).await;
				waited = at;
				if KEY_ID.lock().unwrap_or_else(|e| e.into_inner()).get(&ctx) == Some(&id) {
					render_one(&ctx, true).await;
				}
			}
		});
		Ok(())
	}

	async fn will_disappear(&self, instance: &Instance) -> OpenActionResult<()> {
		if let Some(mut k) = state().keys.remove(&instance.instance_id) {
			k.stop_repeat();
		}
		KEY_ID.lock().unwrap_or_else(|e| e.into_inner()).remove(&instance.instance_id);
		Ok(())
	}

	async fn key_down(&self, instance: &Instance) -> OpenActionResult<()> {
		let ctx = instance.instance_id.clone();
		let repeats = state().keys.get(&ctx).map(Key::repeats);
		let Some(repeats) = repeats else { return Ok(()) };
		tokio::spawn(press(ctx.clone(), 1, false));
		if repeats {
			// hold to keep changing
			let task = tokio::spawn({
				let ctx = ctx.clone();
				async move {
					tokio::time::sleep(REPEAT_DELAY).await;
					loop {
						press(ctx.clone(), 1, true).await;
						tokio::time::sleep(REPEAT_EVERY).await;
					}
				}
			});
			match state().keys.get_mut(&ctx) {
				Some(k) => {
					k.stop_repeat();
					k.repeat = Some(task.abort_handle());
				}
				None => task.abort(),
			}
		}
		Ok(())
	}

	async fn key_up(&self, instance: &Instance) -> OpenActionResult<()> {
		if let Some(k) = state().keys.get_mut(&instance.instance_id) {
			k.stop_repeat();
		}
		Ok(())
	}

	async fn dial_rotate(&self, instance: &Instance, ticks: i16) -> OpenActionResult<()> {
		if ticks != 0 {
			press(instance.instance_id.clone(), ticks as i64, false).await;
		}
		Ok(())
	}

	async fn dial_down(&self, instance: &Instance) -> OpenActionResult<()> {
		press(instance.instance_id.clone(), 0, false).await;
		Ok(())
	}

	async fn did_receive_settings(&self, instance: &Instance, settings: &Value) -> OpenActionResult<()> {
		let found = state().keys.get_mut(&instance.instance_id).map(|k| k.set_settings(settings)).is_some();
		if found {
			render_one(&instance.instance_id, true).await;
		}
		Ok(())
	}

	async fn send_to_plugin(&self, instance: &Instance, payload: &Value) -> OpenActionResult<()> {
		let ctx = instance.instance_id.clone();
		if !state().keys.contains_key(&ctx) {
			return Ok(());
		}
		match payload["type"].as_str() {
			Some("status") => {
				let status = {
					let st = state();
					st.keys.get(&ctx).map(|k| k.status(&st.snap))
				};
				if let Some(status) = status {
					instance.send_to_property_inspector(status).await?;
				}
			}
			Some("rescan") => {
				refresh().await;
				render_all(false).await;
			}
			Some("settings") if payload["settings"].is_object() => {
				let settings = {
					let mut st = state();
					let Some(k) = st.keys.get_mut(&ctx) else { return Ok(()) };
					k.set_settings(&payload["settings"]);
					k.settings.clone()
				};
				instance.set_settings(&settings).await?;
				render_one(&ctx, true).await;
			}
			Some("lightsAll") if payload["lights"].is_array() => {
				// the same lights on every key of this plugin
				let changed: Vec<(String, serde_json::Map<String, Value>)> = {
					let mut st = state();
					st.keys
						.iter_mut()
						.map(|(c, k)| {
							k.settings.insert("lights".into(), payload["lights"].clone());
							(c.clone(), k.settings.clone())
						})
						.collect()
				};
				for (c, settings) in changed {
					if let Some(other) = get_instance(c.clone()).await {
						other.set_settings(&settings).await?;
					}
					render_one(&c, true).await;
				}
			}
			_ => {}
		}
		Ok(())
	}
}

static HANDLER: Handler = Handler;

/// One Action type per manifest UUID, all handled the same way.
macro_rules! actions {
	($($ty:ident = $uuid:literal),* $(,)?) => {
		$(
			struct $ty;
			#[async_trait]
			impl Action for $ty {
				const UUID: &'static str = $uuid;
				type Settings = Value;
				async fn will_appear(&self, i: &Instance, s: &Value) -> OpenActionResult<()> { HANDLER.will_appear(i, s).await }
				async fn will_disappear(&self, i: &Instance, _: &Value) -> OpenActionResult<()> { HANDLER.will_disappear(i).await }
				async fn key_down(&self, i: &Instance, _: &Value) -> OpenActionResult<()> { HANDLER.key_down(i).await }
				async fn key_up(&self, i: &Instance, _: &Value) -> OpenActionResult<()> { HANDLER.key_up(i).await }
				async fn dial_rotate(&self, i: &Instance, _: &Value, ticks: i16, _: bool) -> OpenActionResult<()> { HANDLER.dial_rotate(i, ticks).await }
				async fn dial_down(&self, i: &Instance, _: &Value) -> OpenActionResult<()> { HANDLER.dial_down(i).await }
				async fn did_receive_settings(&self, i: &Instance, s: &Value) -> OpenActionResult<()> { HANDLER.did_receive_settings(i, s).await }
				async fn send_to_plugin(&self, i: &Instance, _: &Value, p: &Value) -> OpenActionResult<()> { HANDLER.send_to_plugin(i, p).await }
			}
		)*
		async fn register_actions() { $(openaction::register_action($ty).await;)* }
	};
}

actions! {
	Toggle = "io.github.mspiechowicz.logitech-litra-glow.toggle",
	On = "io.github.mspiechowicz.logitech-litra-glow.on",
	Off = "io.github.mspiechowicz.logitech-litra-glow.off",
	BrightnessUp = "io.github.mspiechowicz.logitech-litra-glow.briup",
	BrightnessDown = "io.github.mspiechowicz.logitech-litra-glow.bridn",
	Warmer = "io.github.mspiechowicz.logitech-litra-glow.warmer",
	Cooler = "io.github.mspiechowicz.logitech-litra-glow.cooler",
	SetBrightness = "io.github.mspiechowicz.logitech-litra-glow.setbri",
	SetTemperature = "io.github.mspiechowicz.logitech-litra-glow.settemp",
	BrightnessDial = "io.github.mspiechowicz.logitech-litra-glow.dialbri",
	TemperatureDial = "io.github.mspiechowicz.logitech-litra-glow.dialtemp",
}

/// Frames for keys that animate (a press, a hold, the ring easing in).
async fn tick_loop() {
	let mut timer = tokio::time::interval(TICK);
	timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
	let mut last_tick = now_ms();
	loop {
		timer.tick().await;
		let now = now_ms();
		let dt = (now - last_tick) / 1000.0;
		last_tick = now;
		let images: Vec<(String, String)> = {
			let mut st = state();
			let State { snap, keys } = &mut *st;
			keys.iter_mut()
				.filter(|(_, k)| k.animating(snap))
				.filter_map(|(ctx, k)| {
					k.step(snap, dt);
					k.render(snap, false, now).map(|img| (ctx.clone(), img))
				})
				.collect()
		};
		for (ctx, image) in images {
			set_image(ctx, image).await;
		}
	}
}

/// Redraws the keys whenever the light worker reports a change.
async fn watch_lights() {
	loop {
		CHANGED.notified().await;
		render_all(false).await;
	}
}

struct StderrLog;
impl log::Log for StderrLog {
	fn enabled(&self, m: &log::Metadata) -> bool {
		m.level() <= log::Level::Warn
	}
	fn log(&self, r: &log::Record) {
		if self.enabled(r.metadata()) {
			eprintln!("[logitech-litra-glow] {}: {}", r.level(), r.args());
		}
	}
	fn flush(&self) {}
}

/// Developer commands for tools/ and tests; OpenDeck never passes these.
///   --lights        prints the lights the plugin finds, as JSON
///   --icons <dir>   writes the plugin and action icons (SVG) into the plugin folder
///   --render-key    reads JSON lines (a render::Model), prints one SVG per line
fn dev_command(args: &[String]) -> bool {
	use std::io::{BufRead, Write};
	match args.get(1).map(String::as_str) {
		Some("--lights") => {
			let s = litra::read_once();
			let lights: Vec<Value> = s
				.lights
				.iter()
				.map(|l| serde_json::json!({ "serial": l.serial, "name": l.model.name(), "on": l.on, "lumen": l.lumen, "percent": l.percent(), "kelvin": l.kelvin }))
				.collect();
			println!("{}", serde_json::json!({ "lights": lights, "problem": s.problem }));
			true
		}
		Some("--icons") => {
			let dir = std::path::Path::new(args.get(2).map(String::as_str).unwrap_or("."));
			std::fs::create_dir_all(dir.join("icons")).expect("icons folder");
			std::fs::write(dir.join("icon.svg"), render::plugin_icon()).expect("icon.svg");
			for a in ACTIONS {
				std::fs::write(dir.join(format!("icons/{a}.svg")), render::list_icon(a)).expect("list icon");
				std::fs::write(dir.join(format!("icons/key-{a}.svg")), render::render_key(&render::sample(a), render::Anim::IDLE)).expect("key icon");
			}
			true
		}
		Some("--render-key") => {
			let out = &mut std::io::stdout().lock();
			for line in std::io::stdin().lock().lines().map_while(Result::ok) {
				let v: Value = serde_json::from_str(&line).unwrap_or_default();
				let action = v["action"].as_str().unwrap_or("toggle");
				let mut m = render::sample(action);
				if let Some(b) = v["on"].as_bool() {
					m.on = b;
				}
				if let Some(b) = v["mixed"].as_bool() {
					m.mixed = b;
				}
				if let Some(a) = v["lights"].as_array() {
					m.lights = a.iter().map(|x| x.as_bool().unwrap_or(false)).collect();
				}
				if let Some(p) = v["percent"].as_i64() {
					m.percent = p;
					m.level = p as f64 / 100.0;
				}
				if let Some(k) = v["kelvin"].as_i64() {
					m.kelvin = k;
					if matches!(action, "warmer" | "cooler" | "dialtemp") {
						m.level = render::kelvin_level(k as f64);
					}
				}
				if let Some(t) = v["target"].as_i64() {
					m.target = t;
				}
				m.active = v["active"].as_bool().unwrap_or(false);
				m.missing = v["missing"].as_str().map(String::from);
				let anim = render::Anim { k: v["k"].as_f64().unwrap_or(1.0), failed: v["failed"].as_bool().unwrap_or(false) };
				let _ = writeln!(out, "{}", render::render_key(&m, anim));
			}
			true
		}
		_ => false,
	}
}

fn main() {
	let args: Vec<String> = std::env::args().collect();
	if dev_command(&args) {
		return;
	}
	tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime").block_on(plugin(args));
}

async fn plugin(args: Vec<String>) {
	let _ = log::set_logger(&StderrLog).map(|()| log::set_max_level(log::LevelFilter::Warn));
	let tx = litra::start(|snap| {
		state().snap = snap;
		CHANGED.notify_one();
	});
	let _ = LIGHTS.set(Mutex::new(tx));
	register_actions().await;
	tokio::spawn(watch_lights());
	tokio::spawn(tick_loop());
	// OpenDeck owns our lifetime: run() returns when it closes the connection.
	if let Err(e) = run(args).await {
		log::error!("{e}");
		std::process::exit(1);
	}
}
