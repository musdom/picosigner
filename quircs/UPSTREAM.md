# quircs no_std fork

This directory is derived from `quircs` 0.10.3 by Friedel Ziegelmayer and
contributors:

- Upstream: <https://github.com/dignifiedquire/quircs>
- Crate: <https://crates.io/crates/quircs/0.10.3>
- License: MIT (see `LICENSE`)

Local changes replace `std` usage with `core` and `alloc`, configure
dependencies without their default `std` features, use single-precision `f32`
geometry with fast reciprocal/rounding in `perspective_map` and `fitness_cell`,
reuse an internal `u16` flood-fill stack, shrink `Datastream` to Version-40
codeword bounds (`3,706` bytes), and fix a `timing_scan` Bresenham step bug on
vertical-dominant lines.

The local `identify_with_luma` and `identify_rows_lazy` entry points sample
luminance in a single pass into the pixel workspace without a separate grayscale
allocation, and allow callers to run `jiggle_perspective` lazily via
`jiggle_grid` only when initial decoding fails. The existing slice-based
`identify` API delegates to the same path.
