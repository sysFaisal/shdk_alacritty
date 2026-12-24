# shdk_alacritty

just my personal fork of [alacritty](https://github.com/alacritty/alacritty) where i slapped together a few things i wanted for my own setup.

basically:
- ported the gpu cursor trail from kitty because it looks neat
- added kitty graphics protocol support so stuff like yazi image previews actually work
- borrowed ideas from ghostty's decoupled cell architecture so it doesn't mess up text rendering or bloat memory

---

## a quick heads up (read this first)

this thing is pretty much pure vibe coding and a weekend side project.
- only tested on linux (specifically arch linux on my own daily setup). haven't tested this on any other distro, let alone macos or windows
- there will be bugs in certain edge cases, random glitches, or unhandled sequences
- i made this primarily for myself, so expect rare to zero updates because honestly i'm too lazy to actively maintain or baby this repo
- if it breaks or panics on your machine, you're pretty much on your own (or feel free to fork it and patch it yourself)
- don't expect upstream alacritty PRs here; it is what it is

---

## what's inside

### 1. kitty cursor trail
ported the 4-corner directional easing math from kitty directly into an opengl shader. supports decay speed, jump thresholds, custom `color`, `opacity`, `disable_in_alt_screen`, and monitor refresh-rate frame pacing.

### 2. kitty graphics protocol
handles direct placements (`U=0`), unicode placeholders (`U=1`), relative placements (`P`/`Q`/`H`/`V`), animations (`a=f`/`a=a`/`a=c`, `d=f|F`), zlib compression (`o=z`), `f=8`/`f=16` active-theme indexed colors, feature queries (`a=q` with `e=`), off-thread decoding, scissor clipping, premultiplied alpha, and configurable `[graphics]` `memory_limit` & `filter` (`"linear"` / `"nearest"`).

*(note: like kitty, animations play frames sent by client apps — the terminal does not decode `.gif`/`.webp` files directly.)*

### 3. desktop notifications (`OSC 9` / `OSC 99`)
supports `OSC 9` (ignoring `OSC 9;4;...` progress bars) and kitty `OSC 99` (including chunked `d=0|1` and base64 `e=1`), dispatched on linux via `notify-send`.

### 4. ghostty-style cell layout
instead of packing heavy image structures into every cell, images live in a separate texture store. this prevents memory bloat in huge scrollbacks and stops text from randomly vanishing or breaking subpixel font blending.

---

## config snippet

if you want to turn on the cursor trail in your `alacritty.toml`:

```toml
[cursor]
style = { shape = "Block", blinking = "Off" }

[cursor.trail]
enabled = true

[cursor.trail.decay]
fast = 100
slow = 400

[cursor.trail.start_threshold]
horizontal = 2
vertical = 2

[graphics]
memory_limit = 64
filter = "linear" # or "nearest" for crisp pixel art / QR codes
```

for more details and technical notes, check out:
- [kitty features & config guide](docs/kitty-features-guide.md)
- [graphics architecture notes](docs/graphics-architecture.md)

---

## building it

standard rust/cargo stuff:

```bash
cargo build --release
./target/release/alacritty
```

---

## license

This project is licensed under the **GNU General Public License v3.0 (GPL-3.0)**.

### Upstream Attributions & Licensing Breakdown
- **[Alacritty Core](https://github.com/alacritty/alacritty):** Original codebase copyright (c) 2017-2024 Alacritty contributors, originally distributed under the Apache License 2.0 and MIT License (see `LICENSE-APACHE` and `LICENSE-MIT`).
- **[kitty](https://github.com/kovidgoyal/kitty) Components:** GPU cursor trail easing formulas, decay math, and Kitty graphics protocol parser copyright (C) Kovid Goyal and kitty contributors, licensed under the GNU General Public License v3.0 (GPL-3.0).
- **[Ghostty](https://github.com/ghostty-org/ghostty) Architecture:** Decoupled cell layout and out-of-band texture cache model inspired by Ghostty, copyright (c) Mitchell Hashimoto and Ghostty contributors (MIT).

Under Section 5 of the GNU General Public License v3.0, combining GPL-3.0 ported code with Apache-2.0/MIT code requires the unified combined work to be distributed under **GPL-3.0**. Full legal text, copyright notices, and component breakdown are detailed in [**`LICENSE.md`**](LICENSE.md).
