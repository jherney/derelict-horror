# DERELICT

A first-person 3D alien horror game in Rust + Bevy. You wake up on a derelict
ship: the lights are dying, something is stalking the corridors, and the only
way out is the escape pod.

Everything is generated in code. There are no binary assets in this repo — the
corridor geometry is built from primitives, the rusted-wall textures are
synthesized noise, and every sound (drone, heartbeat, skitters, screech) is
written out as raw PCM WAV at startup.

## Objective

Find the magenta keycard to unlock the red security door, collect all 3 power
cells (they glow cyan; one is behind the door), then reach the escape pod. The
pod beacon turns green once the ship has enough power. If the alien catches
you, it's over. Your best escape time is saved to
`$XDG_DATA_HOME/derelict/best_time` (default `~/.local/share/derelict/`).

Your flashlight battery drains (about 2 minutes), so grab the yellow
batteries. Noise matters: sprinting is loud, sneaking is silent, and the alien
investigates what it hears. Throw a can (green-grey) to lure it away, and hide
in a locker when it's close.

The alien wanders the ship, but if it gets line of sight on you within ~14 m
it will hunt. It keeps chasing for 10 seconds after losing sight of you, so
breaking line of sight buys you time, not safety. It gives up for good if you
get more than ~18 m away. Sprint if you have to.
Listen: your heartbeat gets faster as it closes in, and you'll hear it skitter
when it's close.

## Controls

| Input | Action |
|---|---|
| Mouse | Look (click the window to capture the cursor) |
| W / A / S / D | Move |
| Shift | Sprint (5-second stamina reserve; after exhaustion you can't sprint until about 20% has recovered) |
| Ctrl | Sneak (slower, silent) |
| F | Toggle flashlight |
| Q | Throw a can to make noise |
| E | Hide in / leave a locker |
| Enter | Start from the title menu; restart after caught / escaped |
| Esc | Pause and free the cursor; press Esc or click to resume |
| O | Open settings from the title or pause screen; Up/Down pick a row, Left/Right adjust mouse sensitivity, master volume or brightness; O or Esc go back (saved next to the best time) |

## Run it

```bash
cargo run
```

First build compiles the whole Bevy engine from source — expect a few
minutes. On Linux you may need the usual Bevy system deps first
(Debian/Ubuntu: `libasound2-dev libudev-dev libwayland-dev libxkbcommon-dev`;
Fedora: `alsa-lib-devel systemd-devel wayland-devel libxkbcommon-devel`; see <https://bevyengine.org/learn/quick-start/getting-started/setup/>).

## Performance

The flashlight casts a real-time shadow map, which is the expensive part on
integrated graphics. Three presets trade image quality for frame time:

| Preset | Window | MSAA | Flashlight shadows |
|---|---:|---|---|
| `low` (default) | 960×540 | off | off |
| `medium` | 1280×720 | off | 1024² |
| `high` | 1280×720 | 4x | 2048² |

Pick one at launch:

```bash
DERELICT_QUALITY=medium cargo run --release
```

`potato` is an alias for `low` and `ultra` for `high`. An unrecognized value
logs a warning and falls back to `low`.

Environment variables:

- `DERELICT_QUALITY=low|medium|high` selects a preset; low is the default.
- `DERELICT_MAP=<n>` pins the ship layout (1-3). Without it the layout is random
  at launch and changes on every restart.
- `DERELICT_STATS=1` logs FPS and frame time once a second.
- `DERELICT_RUN_SECS=<n>` exits after n seconds, so a benchmark run can be
  scripted.

## How it's built

- **World** — a hand-authored ASCII map (`src/map.rs`) is compiled once into a
  flat wall grid. Only the wall faces that border open floor are emitted, and
  they are merged into a single mesh: one draw call per pass instead of one per
  wall tile, in the main pass and in the flashlight's shadow pass. The grid
  also answers wall queries, exact line-of-sight (grid traversal, so a sight
  line cannot tunnel between two sampled points), and a precomputed
  next-step table used by the alien's chase.
- **Textures** — a xorshift-based noise function writes RGBA data straight
  into a Bevy `Image` with nearest sampling, so the walls read as grimy
  panels without any image files (`src/assets.rs`).
- **Audio** — samples are synthesized (sweeps, filtered noise, pulse
  envelopes), wrapped in a PCM WAV container, and decoded by Bevy's `wav`
  feature. The looping drone is tuned to a whole number of cycles so it
  loops seamlessly (`src/audio.rs`).
- **Alien AI** — two modes: wander (random neighbouring-cell targets) and
  hunt (shortest-path pursuit for 10 s after it loses you). Chase steering is
  a table lookup, so it costs no per-frame allocation or search.
- **HUD** — Bevy UI text; the cell counter is only rebuilt when the count
  changes, and the stamina bar only updates when its 10% display level changes.
- **Sprint stamina** — sprinting drains a five-second reserve; it recovers while
  walking or standing still. After exhaustion, sprint stays locked until stamina
  has recovered to 20% of the reserve.

## Tests

`cargo test` covers every map layout (every open cell reachable, keycard
reachable before the locked door, lockers beside walls, every chase step
strictly closer to its target, sight lines blocked by walls), the merged wall
mesh (only visible faces, outward winding), the WAV container and the synth
levels, and the win condition.

## Web build

The game compiles for `wasm32-unknown-unknown` (WebGL2). Best times and
settings are not saved in the browser, and the `DERELICT_*` environment
variables have no effect there.

```sh
rustup target add wasm32-unknown-unknown
cargo install trunk          # or: cargo install wasm-bindgen-cli
trunk serve                  # dev server using index.html
trunk build --release        # static site in dist/
```

Without trunk:

```sh
cargo build --profile wasm-release --target wasm32-unknown-unknown
wasm-bindgen --target web --out-dir web target/wasm32-unknown-unknown/wasm-release/derelict-horror.wasm
```

then serve `index.html` (which expects `web/derelict-horror.js`) over HTTP.
Click the canvas to capture the mouse.

## Roadmap

- [x] Multiple maps (three hand-authored ship layouts, a new one each restart)
- [x] Alien limb animation and a proper model silhouette
- [x] Hiding mechanics (lockers; vents still to do)
- [x] Stamina for sprinting
- [x] Footstep sounds (yours and its), positional audio tuning
- [x] WASM browser build
- [x] Settings menu (sensitivity, volume, brightness)
- [x] Jump-scare variants: false alarms, dead ends, vents opening (`src/scares.rs`; vents are scare dressing, not a hiding spot)
