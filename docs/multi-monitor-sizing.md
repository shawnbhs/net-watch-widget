# Multi-monitor sizing

How the widget keeps the same **physical** size on monitors of different pixel
density, and what to check when it does not.

Code: `rust/crates/nw-ppi` (real density), `rust/crates/nw-app/src/app.rs`
(`recompute_ppi_zoom`, `eff_zoom`), `rust/crates/nw-pets-engine/src/engine.rs`
(`display_scale`, `display_taste`, `window_scale_of`).

## Why the OS scale factor is not enough

The OS scale (150 %, 200 %) is a user preference, not a measurement. Two panels
of 167 and 102 real PPI can both be set to 150 %, so a widget sized from the
scale factor alone looks very different on each. The panel's own EDID is the
only trustworthy number.

## Widget zoom (`nw-ppi`)

- **Source of the PPI.** Windows: the raw EDID blob from
  `HKLM\SYSTEM\CurrentControlSet\Enum\<PnP>\Device Parameters\EDID`, joined to
  `EnumDisplayDevicesW` / `EnumDisplaySettingsW` rows. Linux and macOS have
  their own probes in `nw-ppi/src/linux.rs` and `mac.rs`. `0.0` means unknown,
  never an error. The probe runs off-thread; `Ppi::ppi_for` is a cache read and
  never blocks.
- **Sanity range.** An EDID PPI outside `MIN_PPI = 30` .. `MAX_PPI = 800` is
  treated as a lie (projector, VM) and ignored.
- **Matching a window to a monitor.** Exact origin, then origin within
  `ORIGIN_TOLERANCE_PX = 2`, then a unique size match, else unknown. Two
  same-size panels stay ambiguous on purpose.
- **Formula** (`target_scale`): `ppi / TARGET_PPI / dpi_scale * bias`, with
  `TARGET_PPI = 84`, clamped to `SCALE_MIN = 0.5` .. `SCALE_MAX = 2.0`. Unknown
  PPI falls back to `96 * dpi_scale`. Any NaN, infinity or non-positive input
  gives `1.0`.
- **Taste bias.** `WIDGET_SCALE_PRIMARY` (default `0.85`) and
  `WIDGET_SCALE_SECONDARY` (default `1.0`) multiply the result. They are read
  from the process environment by `nw-app`. Bad or missing values fall back to
  the default.
- **Hotplug.** The shell recomputes the zoom every frame from the cache, so
  dragging across monitors or a late probe rescales it.

## Pet size (`nw-pets-engine`)

The pet overlay stretches across the whole desktop, so one window scale `S`
(`window_scale_of`: the told value, else the largest display `sf`, else 1)
applies everywhere. Per display, `display_scale` gives
`M = ppi / (96 * S)`, or `sf / S` when PPI is unknown, else `1`, clamped to
`DISPLAY_SCALE_MIN = 0.25` .. `DISPLAY_SCALE_MAX = 4.0`. `display_taste` is a
per-display multiplier clamped to `DISPLAY_TASTE_MIN = 0.5` .. its max.
`display_at` picks the display under a point; the column (x) wins over the
nearest rectangle.

## Rules that stay true

- Read every scale factor live. Never hardcode a measured number.
- Device pixels are the one globally consistent space; DIP rectangles are
  per-display. Convert once, at one place (`DeviceRect::from_dip`).
- A new per-display field must be added to the `Display` struct in
  `nw-pets-engine`, or it is dropped silently.

## Checking a change

```sh
cd rust
cargo test -p nw-ppi -p nw-pets-engine
```

Then run the widget on two monitors of different density and drag it across:
its physical size should stay about the same, and the pets should not clip or
jump at the seam.
