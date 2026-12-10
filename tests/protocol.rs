//! Plays OpenDeck: a local WebSocket server starts the real plugin binary with the
//! usual CLI flags and checks what it sends back. LITRA_FAKE=2 gives the plugin two
//! pretend lights (off, 50 %, 4000 K) that log every command they get, so the test
//! never touches real hardware.

use std::path::Path;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};

type Ws = WebSocketStream<tokio::net::TcpStream>;

const PREFIX: &str = "io.github.mspiechowicz.logitech-litra-glow";

async fn recv(ws: &mut Ws) -> Value {
	loop {
		let msg = tokio::time::timeout(Duration::from_secs(3), ws.next()).await.expect("plugin went quiet").unwrap().unwrap();
		if let Message::Text(t) = msg {
			return serde_json::from_str(&t).unwrap();
		}
	}
}

/// Waits for the next message with this event (and context), skipping the rest.
async fn expect(ws: &mut Ws, event: &str, ctx: &str) -> Value {
	loop {
		let m = recv(ws).await;
		if m["event"] == event && m["context"] == ctx {
			return m;
		}
	}
}

async fn send(ws: &mut Ws, v: Value) {
	ws.send(Message::Text(v.to_string().into())).await.unwrap();
}

fn ev(event: &str, action: &str, ctx: &str, settings: Value) -> Value {
	let controller = if action.starts_with("dial") { "Encoder" } else { "Keypad" };
	json!({ "event": event, "action": format!("{PREFIX}.{action}"), "context": ctx, "device": "dev",
		"payload": { "settings": settings, "controller": controller, "state": 0, "isInMultiAction": false } })
}

fn svg(img: &Value) -> String {
	let b64 = img["payload"]["image"].as_str().unwrap().strip_prefix("data:image/svg+xml;base64,").unwrap();
	let val = |c: u8| match c {
		b'A'..=b'Z' => c - b'A',
		b'a'..=b'z' => c - b'a' + 26,
		b'0'..=b'9' => c - b'0' + 52,
		b'+' => 62,
		_ => 63,
	} as u32;
	let mut out = Vec::new();
	for chunk in b64.as_bytes().chunks(4) {
		let pad = chunk.iter().filter(|&&c| c == b'=').count();
		let n = chunk.iter().filter(|&&c| c != b'=').fold(0u32, |n, &c| n << 6 | val(c)) << (6 * pad);
		out.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8][..3 - pad]);
	}
	String::from_utf8(out).unwrap()
}

/// Waits until the key shows an image containing `text`.
async fn expect_image(ws: &mut Ws, ctx: &str, text: &str) {
	for _ in 0..60 {
		if svg(&expect(ws, "setImage", ctx).await).contains(text) {
			return;
		}
	}
	panic!("{ctx} never showed {text}");
}

async fn wait_for_log(log: &Path, line: &str) {
	for _ in 0..60 {
		if std::fs::read_to_string(log).unwrap_or_default().lines().any(|l| l == line) {
			return;
		}
		tokio::time::sleep(Duration::from_millis(50)).await;
	}
	panic!("the lights never got: {line}\n{}", std::fs::read_to_string(log).unwrap_or_default());
}

#[tokio::test]
async fn talks_openaction() {
	let tmp = std::env::temp_dir().join(format!("logitech-litra-glow-test-{}", std::process::id()));
	std::fs::create_dir_all(&tmp).unwrap();
	let log = tmp.join("lights.log");

	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let port = listener.local_addr().unwrap().port().to_string();
	let info = json!({ "application": { "platform": "linux", "version": "test" }, "plugin": { "uuid": "x", "version": "0" }, "devices": [] });
	let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_logitech-litra-glow"))
		.args(["-port", &port, "-pluginUUID", PREFIX, "-registerEvent", "registerPlugin", "-info"])
		.arg(info.to_string())
		.env("LITRA_FAKE", "2")
		.env("LITRA_FAKE_LOG", &log)
		.kill_on_drop(true)
		.spawn()
		.unwrap();
	let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();
	let mut ws = accept_async(stream).await.unwrap();
	assert_eq!(recv(&mut ws).await["event"], "registerPlugin");

	// Keys appear: an empty title, then the lights' live state.
	send(&mut ws, ev("willAppear", "toggle", "tg", json!({}))).await;
	assert_eq!(expect(&mut ws, "setTitle", "tg").await["payload"]["title"], "");
	expect_image(&mut ws, "tg", ">Off<").await;
	send(&mut ws, ev("willAppear", "briup", "up", json!({ "step": 10 }))).await;
	expect_image(&mut ws, "up", ">50%<").await;

	// Toggle turns both lights on.
	send(&mut ws, ev("keyDown", "toggle", "tg", Value::Null)).await;
	send(&mut ws, ev("keyUp", "toggle", "tg", Value::Null)).await;
	wait_for_log(&log, "FAKE0001 power 1").await;
	wait_for_log(&log, "FAKE0002 power 1").await;
	expect_image(&mut ws, "tg", ">On<").await;

	// Brightness up by the key's step: 60 % = 158 lm on both lights.
	send(&mut ws, ev("keyDown", "briup", "up", Value::Null)).await;
	send(&mut ws, ev("keyUp", "briup", "up", Value::Null)).await;
	wait_for_log(&log, "FAKE0001 lumen 158").await;
	wait_for_log(&log, "FAKE0002 lumen 158").await;
	expect_image(&mut ws, "up", ">60%<").await;

	// Holding repeats: 70 %, 80 % ... until the key is let go.
	send(&mut ws, ev("keyDown", "briup", "up", Value::Null)).await;
	wait_for_log(&log, "FAKE0001 lumen 204").await; // 80 %
	send(&mut ws, ev("keyUp", "briup", "up", Value::Null)).await;

	// A key for one light only: the other one stays on, and the toggle says "Mixed".
	send(&mut ws, ev("willAppear", "off", "off2", json!({ "lights": ["FAKE0002"] }))).await;
	send(&mut ws, ev("keyDown", "off", "off2", Value::Null)).await;
	wait_for_log(&log, "FAKE0002 power 0").await;
	expect_image(&mut ws, "tg", ">Mixed<").await;
	assert!(!std::fs::read_to_string(&log).unwrap().contains("FAKE0001 power 0"), "turned off the wrong light");

	// Set Temperature snaps to hundreds and turns the light on.
	send(&mut ws, ev("willAppear", "settemp", "st", json!({ "value": 3240, "lights": ["FAKE0002"] }))).await;
	expect_image(&mut ws, "st", ">3200 K<").await;
	send(&mut ws, ev("keyDown", "settemp", "st", Value::Null)).await;
	wait_for_log(&log, "FAKE0002 kelvin 3200").await;
	wait_for_log(&log, "FAKE0002 power 1").await;

	// Dials: turning changes the temperature by the step per click, pressing toggles.
	send(&mut ws, ev("willAppear", "dialtemp", "dial", json!({ "step": 100, "lights": ["FAKE0001"] }))).await;
	expect_image(&mut ws, "dial", ">4000 K<").await;
	send(&mut ws, json!({ "event": "dialRotate", "action": format!("{PREFIX}.dialtemp"), "context": "dial", "device": "dev",
		"payload": { "settings": {}, "controller": "Encoder", "coordinates": { "row": 0, "column": 0 }, "ticks": 3, "pressed": false } })).await;
	wait_for_log(&log, "FAKE0001 kelvin 4300").await;
	expect_image(&mut ws, "dial", ">4300 K<").await;
	send(&mut ws, json!({ "event": "dialDown", "action": format!("{PREFIX}.dialtemp"), "context": "dial", "device": "dev",
		"payload": { "settings": {}, "controller": "Encoder", "coordinates": { "row": 0, "column": 0 } } })).await;
	wait_for_log(&log, "FAKE0001 power 0").await;

	// A light that is not connected: the key says so and a press flashes red.
	send(&mut ws, ev("willAppear", "on", "gone", json!({ "lights": ["NOPE"] }))).await;
	expect_image(&mut ws, "gone", ">Light not found<").await;
	send(&mut ws, ev("keyDown", "on", "gone", Value::Null)).await;
	expect_image(&mut ws, "gone", "#ff5252").await;

	// Settings panel: status lists both lights with their state.
	send(&mut ws, json!({ "event": "sendToPlugin", "action": format!("{PREFIX}.toggle"), "context": "tg", "payload": { "type": "status" } })).await;
	let status = expect(&mut ws, "sendToPropertyInspector", "tg").await["payload"].clone();
	let lights = status["lights"].as_array().unwrap();
	assert_eq!(lights.len(), 2);
	assert_eq!(lights[0]["serial"], "FAKE0001");
	assert_eq!(lights[1]["kelvin"], 3200);

	// The same lights on every key: every key gets them saved.
	send(&mut ws, json!({ "event": "sendToPlugin", "action": format!("{PREFIX}.toggle"), "context": "tg",
		"payload": { "type": "lightsAll", "lights": ["FAKE0001"] } })).await;
	let mut saved = std::collections::BTreeSet::new();
	while saved.len() < 6 {
		let m = recv(&mut ws).await;
		if m["event"] == "setSettings" {
			assert_eq!(m["payload"]["lights"], json!(["FAKE0001"]));
			saved.insert(m["context"].as_str().unwrap().to_string());
		}
	}
	assert_eq!(saved.into_iter().collect::<Vec<_>>(), ["dial", "gone", "off2", "st", "tg", "up"]);

	// Closing the connection ends the plugin.
	drop(ws);
	let status = tokio::time::timeout(Duration::from_secs(3), child.wait()).await.expect("plugin did not exit").unwrap();
	assert!(status.success());
	let _ = std::fs::remove_dir_all(&tmp);
}
