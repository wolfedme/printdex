# Vendored crates

## iced_tiny_skia 0.14.1

iced's software renderer (used when there is no capable GPU), copied from
crates.io 0.14.1 and wired in with `[patch.crates-io]` in the root
`Cargo.toml`. MIT licensed (see `iced_tiny_skia/LICENSE`).

**Only change:** `src/window/compositor.rs` passes the grouped damage regions
through `coalesce`, which draws many regions (more than 8), or regions that
cover at least half of their bounding box, as one rectangle.

**Why:** iced only merges damage regions that waste under 20,000 px². While
the model grid scrolls, every card moves, which leaves about 100 small,
overlapping regions per frame. `Renderer::draw` repaints every layer once per
region and clears a full-window clip mask for each, so a scroll frame cost
~90 ms (about 11 fps) on a 1,204-model library. With the patch it costs
~3 ms.

**Removing it:** when an iced release fixes damage grouping, delete this
folder and the `[patch.crates-io]` entry, then re-run the scroll measurement
described in the PR that added it.

## iced_wgpu 0.14.0

iced's GPU renderer, copied from crates.io 0.14.0 and wired in the same way.
MIT licensed (see `iced_wgpu/LICENSE`).

**Only change:** `src/window/compositor.rs` picks the window's surface format
with `preferred_format`, which takes a format with 8 bits per channel before
any other. Its tests run with `cargo test -p iced_wgpu`.

**Why:** iced takes the first format the driver lists. On KDE Plasma (Wayland)
that can be `Rgb10a2Unorm`, which has 2 bits of alpha. In a translucent window
every opacity is then rounded to 0, 1/3, 2/3 or 1, so the smooth edges of text
and icons on the glass turn ragged, and the glass itself gets the wrong tint.

**Removing it:** when an iced release avoids 2-bit alpha for transparent
windows, delete this folder and its `[patch.crates-io]` entry.

## Both crates

They are excluded from the workspace, so Printdex's lints and `cargo fmt`
don't apply to them. The upstream code keeps its own `unsafe` blocks; the
Printdex patches add none.
