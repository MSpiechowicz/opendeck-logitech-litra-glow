//! Logitech Litra lights over hidraw: finding them, reading and setting power,
//! brightness and colour temperature.
//!
//! The lights speak a tiny HID++-style protocol: 20-byte reports `11 ff <feature> <op> ...`,
//! and every report is answered with one that echoes `<feature> <op>`. A light sends
//! that answer to every program that has it open, so when another program changes a
//! light we see an answer we did not ask for, and read the light again.
//!
//! One worker thread owns every open light; the plugin talks to it through `Job`s and
//! gets a fresh `Snapshot` back whenever something changed.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const VENDOR: u32 = 0x046d;
/// The vendor usage page (0xff43) as it appears in the report descriptor: the
/// interface that takes the light commands.
const USAGE_PAGE: [u8; 3] = [0x06, 0x43, 0xff];

pub const KMIN: u16 = 2700;
pub const KMAX: u16 = 6500;

const OP_POWER_GET: u8 = 0x01;
const OP_POWER_SET: u8 = 0x1c;
const OP_LUMEN_GET: u8 = 0x31;
const OP_LUMEN_SET: u8 = 0x4c;
const OP_KELVIN_GET: u8 = 0x81;
const OP_KELVIN_SET: u8 = 0x9c;

const ANSWER_WAIT: Duration = Duration::from_millis(400);
const RESCAN_EVERY: Duration = Duration::from_secs(2);
const IDLE_WAIT: Duration = Duration::from_millis(40);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
	Glow,
	Beam,
	BeamLx,
}

impl Model {
	fn from_product(pid: u32) -> Option<Model> {
		match pid {
			0xc900 => Some(Model::Glow),
			0xc901 | 0xb901 => Some(Model::Beam),
			0xc903 => Some(Model::BeamLx),
			_ => None,
		}
	}

	pub fn name(self) -> &'static str {
		match self {
			Model::Glow => "Litra Glow",
			Model::Beam => "Litra Beam",
			Model::BeamLx => "Litra Beam LX",
		}
	}

	fn feature(self) -> u8 {
		if self == Model::BeamLx { 0x06 } else { 0x04 }
	}

	/// (minimum, maximum) brightness in lumen
	pub fn lumen(self) -> (u16, u16) {
		if self == Model::Glow { (20, 250) } else { (30, 400) }
	}
}

/// Brightness percentage -> lumen for this model (the same mapping as Logitech's own tools).
pub fn percent_to_lumen(model: Model, percent: f64) -> u16 {
	let (lo, hi) = model.lumen();
	let p = percent.clamp(0.0, 100.0);
	((p / 100.0 * (hi - lo) as f64 + lo as f64).ceil() as u16).clamp(lo, hi)
}

pub fn lumen_to_percent(model: Model, lumen: u16) -> i64 {
	let (lo, hi) = model.lumen();
	(((lumen.clamp(lo, hi) - lo) as f64 / (hi - lo) as f64) * 100.0).round() as i64
}

/// The lights take multiples of 100 K between 2700 and 6500.
pub fn snap_kelvin(k: f64) -> u16 {
	((k / 100.0).round() * 100.0).clamp(KMIN as f64, KMAX as f64) as u16
}

#[derive(Clone, Debug, PartialEq)]
pub struct Light {
	pub serial: String,
	pub model: Model,
	pub on: bool,
	pub lumen: u16,
	pub kelvin: u16,
}

impl Light {
	pub fn percent(&self) -> i64 {
		lumen_to_percent(self.model, self.lumen)
	}
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
	/// false until the first scan finished
	pub scanned: bool,
	pub lights: Vec<Light>,
	/// A light was found but could not be opened (usually permissions).
	pub problem: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
	Power(bool),
	Lumen(u16),
	Kelvin(u16),
}

pub enum Job {
	/// Set these lights; answers true when every light confirmed.
	Apply(Vec<(String, Cmd)>, tokio::sync::oneshot::Sender<bool>),
	/// Read every light again and look for new ones.
	Refresh(tokio::sync::oneshot::Sender<()>),
}

fn report(feature: u8, op: u8, value: Option<u16>) -> [u8; 20] {
	let mut r = [0u8; 20];
	r[..4].copy_from_slice(&[0x11, 0xff, feature, op]);
	if let Some(v) = value {
		r[4..6].copy_from_slice(&v.to_be_bytes());
	}
	r
}

// ---- transports ----

trait Port: Send {
	fn send(&mut self, data: &[u8; 20]) -> io::Result<()>;
	/// One waiting report, or None when there is nothing to read right now.
	fn recv(&mut self, buf: &mut [u8; 64]) -> io::Result<Option<usize>>;
}

struct Hidraw(File);

impl Port for Hidraw {
	fn send(&mut self, data: &[u8; 20]) -> io::Result<()> {
		self.0.write_all(data)
	}
	fn recv(&mut self, buf: &mut [u8; 64]) -> io::Result<Option<usize>> {
		match self.0.read(buf) {
			Ok(n) => Ok(Some(n)),
			Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
			Err(e) => Err(e),
		}
	}
}

fn open_hidraw(path: &Path) -> io::Result<Hidraw> {
	use std::os::unix::fs::OpenOptionsExt;
	const O_NONBLOCK: i32 = 0o4000; // the same on every Linux architecture we build for
	Ok(Hidraw(std::fs::OpenOptions::new().read(true).write(true).custom_flags(O_NONBLOCK).open(path)?))
}

/// Pretend lights for tests and previews (LITRA_FAKE=<count>). Every command is
/// appended to the file named by LITRA_FAKE_LOG, as "<serial> <what> <value>".
#[derive(Clone)]
struct FakeLight {
	on: bool,
	lumen: u16,
	kelvin: u16,
}

static FAKE: std::sync::LazyLock<Mutex<HashMap<String, FakeLight>>> = std::sync::LazyLock::new(Default::default);

struct FakePort {
	serial: String,
	answers: VecDeque<[u8; 20]>,
}

impl Port for FakePort {
	fn send(&mut self, d: &[u8; 20]) -> io::Result<()> {
		let mut all = FAKE.lock().unwrap_or_else(|e| e.into_inner());
		let l = all.get_mut(&self.serial).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
		let v = u16::from_be_bytes([d[4], d[5]]);
		let mut a = report(d[2], d[3], None);
		let logged = match d[3] {
			OP_POWER_GET => {
				a[4] = l.on as u8;
				None
			}
			OP_LUMEN_GET => {
				a[4..6].copy_from_slice(&l.lumen.to_be_bytes());
				None
			}
			OP_KELVIN_GET => {
				a[4..6].copy_from_slice(&l.kelvin.to_be_bytes());
				None
			}
			OP_POWER_SET => {
				l.on = d[4] == 1;
				Some(format!("power {}", d[4]))
			}
			OP_LUMEN_SET => {
				l.lumen = v;
				Some(format!("lumen {v}"))
			}
			OP_KELVIN_SET => {
				l.kelvin = v;
				Some(format!("kelvin {v}"))
			}
			_ => None,
		};
		if let (Some(what), Ok(log)) = (logged, std::env::var("LITRA_FAKE_LOG")) {
			let _ = std::fs::OpenOptions::new().create(true).append(true).open(log).and_then(|mut f| writeln!(f, "{} {what}", self.serial));
		}
		self.answers.push_back(a);
		Ok(())
	}
	fn recv(&mut self, buf: &mut [u8; 64]) -> io::Result<Option<usize>> {
		Ok(self.answers.pop_front().map(|a| {
			buf[..20].copy_from_slice(&a);
			20
		}))
	}
}

// ---- finding lights ----

#[derive(Clone, Debug, PartialEq)]
struct Found {
	/// /dev/hidrawN, or "fake:<serial>"
	path: PathBuf,
	serial: String,
	model: Model,
}

fn fake_count() -> Option<usize> {
	std::env::var("LITRA_FAKE").ok().and_then(|v| v.parse().ok())
}

fn scan() -> Vec<Found> {
	if let Some(n) = fake_count() {
		let mut all = FAKE.lock().unwrap_or_else(|e| e.into_inner());
		return (1..=n)
			.map(|i| {
				let serial = format!("FAKE000{i}");
				all.entry(serial.clone()).or_insert(FakeLight { on: false, lumen: 135, kelvin: 4000 });
				Found { path: PathBuf::from(format!("fake:{serial}")), serial, model: Model::Glow }
			})
			.collect();
	}
	let Ok(dir) = std::fs::read_dir("/sys/class/hidraw") else { return vec![] };
	let mut found: Vec<Found> = dir
		.filter_map(Result::ok)
		.filter_map(|e| {
			let dev = e.path().join("device");
			let (vendor, product, serial) = parse_uevent(&std::fs::read_to_string(dev.join("uevent")).ok()?)?;
			let model = Model::from_product(product).filter(|_| vendor == VENDOR)?;
			let desc = std::fs::read(dev.join("report_descriptor")).ok()?;
			desc.windows(3).any(|w| w == USAGE_PAGE).then(|| Found { path: Path::new("/dev").join(e.file_name()), serial, model })
		})
		.collect();
	found.sort_by(|a, b| a.serial.cmp(&b.serial));
	found
}

/// (vendor, product, serial) from a hidraw device's uevent:
/// `HID_ID=0003:0000046D:0000C900` and `HID_UNIQ=2630FEK1GG18`.
fn parse_uevent(text: &str) -> Option<(u32, u32, String)> {
	let mut ids = None;
	let mut serial = String::new();
	for line in text.lines() {
		if let Some(v) = line.strip_prefix("HID_ID=") {
			let p: Vec<&str> = v.split(':').collect();
			if p.len() == 3 {
				ids = Some((u32::from_str_radix(p[1], 16).ok()?, u32::from_str_radix(p[2], 16).ok()?));
			}
		} else if let Some(v) = line.strip_prefix("HID_UNIQ=") {
			serial = v.trim().to_string();
		}
	}
	let (vendor, product) = ids?;
	Some((vendor, product, serial))
}

// ---- one open light ----

struct Dev {
	found: Found,
	port: Box<dyn Port>,
	light: Light,
}

impl Dev {
	fn open(found: Found) -> io::Result<Dev> {
		let port: Box<dyn Port> = match found.path.to_str().and_then(|p| p.strip_prefix("fake:")) {
			Some(serial) => Box::new(FakePort { serial: serial.into(), answers: VecDeque::new() }),
			None => Box::new(open_hidraw(&found.path)?),
		};
		let light = Light { serial: found.serial.clone(), model: found.model, on: false, lumen: found.model.lumen().0, kelvin: KMIN };
		let mut d = Dev { found, port, light };
		d.read_state()?;
		Ok(d)
	}

	/// Sends one report and waits for its answer. Reports the light sent for other
	/// programs' commands on the way are noted in `external`.
	fn request(&mut self, op: u8, value: Option<u16>, external: &mut bool) -> io::Result<[u8; 64]> {
		let feature = self.found.model.feature();
		self.port.send(&report(feature, op, value))?;
		let until = Instant::now() + ANSWER_WAIT;
		let mut buf = [0u8; 64];
		while Instant::now() < until {
			match self.port.recv(&mut buf)? {
				Some(n) if n >= 6 && buf[0] == 0x11 && buf[2] == feature => {
					if buf[3] == op {
						return Ok(buf);
					}
					*external |= is_set_op(buf[3]);
				}
				Some(_) => {}
				None => std::thread::sleep(Duration::from_millis(2)),
			}
		}
		Err(io::Error::new(io::ErrorKind::TimedOut, "the light did not answer"))
	}

	fn read_state(&mut self) -> io::Result<()> {
		let mut ext = false;
		let on = self.request(OP_POWER_GET, None, &mut ext)?[4] == 1;
		let l = self.request(OP_LUMEN_GET, None, &mut ext)?;
		let k = self.request(OP_KELVIN_GET, None, &mut ext)?;
		self.light.on = on;
		self.light.lumen = u16::from_be_bytes([l[4], l[5]]);
		self.light.kelvin = u16::from_be_bytes([k[4], k[5]]);
		Ok(())
	}

	fn apply(&mut self, cmd: Cmd) -> io::Result<()> {
		let mut ext = false;
		let (lo, hi) = self.found.model.lumen();
		match cmd {
			Cmd::Power(on) => {
				self.request(OP_POWER_SET, Some(u16::from_be_bytes([on as u8, 0])), &mut ext)?;
				self.light.on = on;
			}
			Cmd::Lumen(v) => {
				let v = v.clamp(lo, hi);
				self.request(OP_LUMEN_SET, Some(v), &mut ext)?;
				self.light.lumen = v;
			}
			Cmd::Kelvin(v) => {
				let v = snap_kelvin(v as f64);
				self.request(OP_KELVIN_SET, Some(v), &mut ext)?;
				self.light.kelvin = v;
			}
		}
		Ok(())
	}

	/// Reads what is waiting; true when another program changed the light.
	fn drain(&mut self) -> io::Result<bool> {
		let mut buf = [0u8; 64];
		let mut changed = false;
		while let Some(n) = self.port.recv(&mut buf)? {
			if n >= 4 && buf[0] == 0x11 && buf[2] == self.found.model.feature() {
				changed |= is_set_op(buf[3]);
			}
		}
		Ok(changed)
	}
}

fn is_set_op(op: u8) -> bool {
	matches!(op, OP_POWER_SET | OP_LUMEN_SET | OP_KELVIN_SET)
}

// ---- the worker ----

struct Worker {
	devs: Vec<Dev>,
	problem: Option<String>,
	scanned: bool,
}

impl Worker {
	fn snapshot(&self) -> Snapshot {
		Snapshot { scanned: self.scanned, lights: self.devs.iter().map(|d| d.light.clone()).collect(), problem: self.problem.clone() }
	}

	/// Opens new lights, forgets unplugged ones.
	fn rescan(&mut self) {
		let found = scan();
		self.devs.retain(|d| found.contains(&d.found));
		self.problem = None;
		for f in found {
			if self.devs.iter().any(|d| d.found == f) {
				continue;
			}
			match Dev::open(f.clone()) {
				Ok(d) => self.devs.push(d),
				Err(e) => {
					log::warn!("{}: {e}", f.path.display());
					self.problem = Some(if e.kind() == io::ErrorKind::PermissionDenied {
						format!("No permission to open {}", f.path.display())
					} else {
						format!("{}: {e}", f.path.display())
					});
				}
			}
		}
		self.devs.sort_by(|a, b| a.light.serial.cmp(&b.light.serial));
		self.scanned = true;
	}

	fn refresh_all(&mut self) {
		self.devs.retain_mut(|d| d.read_state().is_ok());
		self.rescan();
	}

	fn apply(&mut self, ops: &[(String, Cmd)]) -> bool {
		let mut ok = true;
		for (serial, cmd) in ops {
			let Some(d) = self.devs.iter_mut().find(|d| &d.light.serial == serial) else {
				ok = false;
				continue;
			};
			if let Err(e) = d.apply(*cmd) {
				log::warn!("{serial}: {e}");
				ok = false;
			}
		}
		if !ok {
			self.refresh_all();
		}
		ok
	}

	/// Looks for changes other programs made; true when something changed.
	fn watch(&mut self) -> bool {
		let mut changed = false;
		let mut gone = false;
		for d in &mut self.devs {
			match d.drain() {
				Ok(true) => {
					if d.read_state().is_err() {
						gone = true;
					}
					changed = true;
				}
				Ok(false) => {}
				Err(_) => gone = true,
			}
		}
		if gone {
			self.refresh_all();
			changed = true;
		}
		changed
	}
}

/// Starts the worker. `on_change` runs (on the worker thread) after every change.
pub fn start(on_change: impl Fn(Snapshot) + Send + 'static) -> mpsc::Sender<Job> {
	let (tx, rx) = mpsc::channel::<Job>();
	std::thread::Builder::new()
		.name("litra".into())
		.spawn(move || {
			let mut w = Worker { devs: vec![], problem: None, scanned: false };
			w.rescan();
			let mut last = w.snapshot();
			on_change(last.clone());
			let mut scanned_at = Instant::now();
			loop {
				match rx.recv_timeout(IDLE_WAIT) {
					Ok(Job::Apply(ops, done)) => {
						let ok = w.apply(&ops);
						// always publish after a job: the plugin may have guessed a state
						// that did not happen, and must get the real one back
						last = w.snapshot();
						on_change(last.clone());
						let _ = done.send(ok);
					}
					Ok(Job::Refresh(done)) => {
						w.refresh_all();
						scanned_at = Instant::now();
						last = w.snapshot();
						on_change(last.clone());
						let _ = done.send(());
					}
					Err(mpsc::RecvTimeoutError::Timeout) => {}
					Err(mpsc::RecvTimeoutError::Disconnected) => return,
				}
				w.watch();
				if scanned_at.elapsed() >= RESCAN_EVERY {
					w.rescan();
					scanned_at = Instant::now();
				}
				let now = w.snapshot();
				if now != last {
					last = now.clone();
					on_change(now);
				}
			}
		})
		.expect("litra thread");
	tx
}

/// The current lights, read once (for `--lights`).
pub fn read_once() -> Snapshot {
	let mut w = Worker { devs: vec![], problem: None, scanned: false };
	w.rescan();
	w.snapshot()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reads_uevent() {
		let u = "DRIVER=hid-generic\nHID_ID=0003:0000046D:0000C900\nHID_NAME=Logi Litra Glow\nHID_UNIQ=2630FEK1GG18\n";
		assert_eq!(parse_uevent(u), Some((0x046d, 0xc900, "2630FEK1GG18".into())));
		assert_eq!(parse_uevent("HID_NAME=x"), None);
	}

	#[test]
	fn brightness_mapping_matches_logitech() {
		assert_eq!(percent_to_lumen(Model::Glow, 0.0), 20);
		assert_eq!(percent_to_lumen(Model::Glow, 100.0), 250);
		assert_eq!(percent_to_lumen(Model::Glow, 50.0), 135);
		assert_eq!(lumen_to_percent(Model::Glow, 135), 50);
		assert_eq!(lumen_to_percent(Model::Glow, 20), 0);
		assert_eq!(percent_to_lumen(Model::Beam, 100.0), 400);
	}

	#[test]
	fn kelvin_snaps_to_hundreds() {
		assert_eq!(snap_kelvin(4049.0), 4000);
		assert_eq!(snap_kelvin(4051.0), 4100);
		assert_eq!(snap_kelvin(1000.0), 2700);
		assert_eq!(snap_kelvin(9000.0), 6500);
	}

	#[test]
	fn reports() {
		assert_eq!(&report(0x04, OP_KELVIN_SET, Some(6500))[..6], &[0x11, 0xff, 0x04, 0x9c, 0x19, 0x64]);
		assert_eq!(&report(0x06, OP_POWER_GET, None)[..5], &[0x11, 0xff, 0x06, 0x01, 0x00]);
	}
}
