# opendeck-logitech-litra-glow

**Logitech Litra Glow** is a plugin for [OpenDeck](https://github.com/nekename/OpenDeck) that puts your Logitech Litra Glow lights on Stream Deck keys and dials: on, off, toggle, brightness and colour temperature. It runs on Linux as a small native binary built on the [OpenAction API Rust crate](https://github.com/OpenActionAPI/rust). It talks to the lights directly over USB (hidraw), so there is nothing else to install. Litra Beam and Beam LX work too.

![keys: toggle (on), toggle (one of two lights on), brightness up, brightness down, warmer, cooler, set brightness, set temperature, brightness dial, toggle (off), no light](docs/keys.png)

⬇️ **Download ready-to-install zip:** [`LogitechLitraGlow.zip`](https://github.com/MSpiechowicz/opendeck-logitech-litra-glow/releases/latest/download/LogitechLitraGlow.zip) (always the latest version; release notes and older versions are on the [Releases page](https://github.com/MSpiechowicz/opendeck-logitech-litra-glow/releases/latest)). See [Installation](#installation) below.

## Keys

| Key | What it does |
|---|---|
| **Toggle** | Turns the lights off if any of them is on, otherwise turns them all on. |
| **Light On / Light Off** | Turns the lights on or off. |
| **Brightness Up / Brightness Down** | Changes the brightness by the key's step (10 % by default). Hold the key to keep going. Brightening a light that is off turns it on. |
| **Temperature Down (warmer) / Temperature Up (cooler)** | Changes the colour temperature by the key's step (500 K by default), between 2700 K and 6500 K. Hold the key to keep going. |
| **Set Brightness / Set Temperature** | Sets one brightness (60 % by default) or temperature (4000 K by default) and turns the lights on. |
| **Brightness Dial / Temperature Dial** | For Stream Deck+ dials: turn to change the value (2 % or 100 K per click by default), press to turn the lights on or off. |

The keys show the live state. The toggle takes the colour of the light and has one dot per light. The brightness and temperature keys show the level as a ring around their badge and the value below it. The set keys show a dot in the corner while the lights are at their value. The keys update straight away when anything else changes the lights, including another app or another key.

### Which lights a key controls

The settings panel of every key lists the connected lights with their serial number and current state. Tick the ones the key should control. With none ticked, the key controls every light. **Use these lights on all keys** copies the choice to every key of the plugin. When a key controls several lights, they move together: a brightness or temperature key sets all of them to the same value, taken from the first light that is on.

## How it works

The plugin finds the lights in `/sys/class/hidraw` (Logitech vendor id `046d`, Litra product ids), opens their `/dev/hidraw*` devices and sends the light's own 20-byte commands. A light answers every command to every program that has it open. That lets the plugin notice changes made by other programs and read the light again. It also looks for plugged-in and unplugged lights every two seconds.

## Requirements

- Linux, x86_64 or aarch64, glibc ≥ 2.35, OpenDeck ≥ 6.0.
- Read/write access to the lights' `/dev/hidraw*` devices for your user. Most desktops grant it to the logged-in user for USB devices like these. If the keys say **No access**, add this udev rule as `/etc/udev/rules.d/70-litra.rules`:

  ```
  SUBSYSTEM=="hidraw", ATTRS{idVendor}=="046d", ATTRS{idProduct}=="c900|c901|b901|c903", TAG+="uaccess"
  ```

  then run `sudo udevadm control --reload && sudo udevadm trigger`, and unplug and replug the lights.

## Installation

### Option A: from the zip

1. **Download the zip:** [`LogitechLitraGlow.zip`](https://github.com/MSpiechowicz/opendeck-logitech-litra-glow/releases/latest/download/LogitechLitraGlow.zip).
2. **Install it in OpenDeck:** go to **Plugins → Install from file** and pick the downloaded zip. Don't unpack it first.
3. **Put it on keys:** find the **Logitech Litra Glow** category in the action list and drag the keys you want onto your deck. You don't need to restart anything.

### Option B: from source (git clone)

Needs a Rust toolchain ([rustup](https://rustup.rs)).

```bash
git clone https://github.com/MSpiechowicz/opendeck-logitech-litra-glow.git
cd opendeck-logitech-litra-glow
./build-zip.sh   # builds the binary and copies it into the plugin folder
ln -s "$PWD/io.github.mspiechowicz.logitech-litra-glow.sdPlugin" ~/.config/opendeck/plugins/
pkill -x opendeck || true
setsid opendeck >/dev/null 2>&1 &
```

### Troubleshooting

- **The keys say "No light":** no Litra light is connected. Check with `target/release/logitech-litra-glow --lights`.
- **The keys say "No access":** see the udev rule under [Requirements](#requirements).
- **The keys say "Light not found":** the key is set to a light that isn't connected now. Pick another one in the key's settings.
- **The keys stay on their default images:** the plugin binary did not start. Look at `~/.local/share/opendeck/logs/plugins/io.github.mspiechowicz.logitech-litra-glow.sdPlugin.log`. A source checkout needs `./build-zip.sh` first, which puts the binary into the plugin folder.

## Releases (automatic)

Every push to `main` that changes the plugin folder, the Rust sources (`src/`, `Cargo.*`) or `build-zip.sh` builds a release. [`.github/workflows/release.yml`](.github/workflows/release.yml) runs the tests and builds the binary for x86_64 and aarch64 Linux. It picks the next version from the [Conventional Commits](https://www.conventionalcommits.org/) messages since the last tag (`fix:` bumps the patch number, `feat:` the minor one) and writes it into `manifest.json`. Then it builds the zip and publishes it as a GitHub Release.

```bash
cargo test --release            # unit tests + a protocol test (fake OpenDeck, fake lights)
./build-zip.sh                  # builds the binary, then dist/LogitechLitraGlow.zip (version from manifest.json)
target/release/logitech-litra-glow --lights   # the lights the plugin finds and their state
tools/make-icons.sh             # writes every icon SVG from the renderer and renders them to PNG
python3 tools/next-version.py   # prints the version the next release would get
```

`LITRA_FAKE=2` makes the plugin use two pretend lights instead of real ones, and `LITRA_FAKE_LOG=<file>` logs every command they get. The protocol test uses both.

## License

GPL-3.0, see [LICENSE](LICENSE).
