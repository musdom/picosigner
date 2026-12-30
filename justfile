host := "x86_64-unknown-linux-gnu"
embedded := "thumbv8m.main-none-eabihf"

# Library crates that build for the host. The `picosigner` binaries are
# embedded-only, so host runs go through the library and the emulator.
host_libs := "-p picosigner -p picosigner-ui -p picosigner-qr -p picosigner-wallet -p rp2350-bsc -p quircs-nostd -p embedded-ttf"

flash mode="":
    cargo run --release --bin picosigner {{ if mode == "debug" { "--features debug" } else { "" } }}

emulate profile="default" *args:
    @set -- {{ args }}; \
    if [ "${1:-}" = "--" ]; then shift; fi; \
    case "{{ profile }}" in \
      default) cargo run --target {{ host }} -p picosigner-emulator -- "$@" ;; \
      2inch|3inch) cargo run --target {{ host }} -p picosigner-emulator --features {{ profile }} -- "$@" ;; \
      *) echo "unknown profile: {{ profile }} (use default, 2inch, or 3inch)" >&2; exit 2 ;; \
    esac

# Everything CI runs. Use this before pushing.
default: test

# With no argument, run full CI parity on the default embedded profile and
# host-only coverage for 3inch (embedded 3inch is intentionally rejected until
# framebuffer/SRAM redesign).
test profile="":
    @case "{{ profile }}" in \
      "") just test-profile default; just test-host 3inch ;; \
      default|2inch) just test-profile {{ profile }} ;; \
      3inch) just test-host 3inch ;; \
      *) echo "unknown profile: {{ profile }} (use default, 2inch, or 3inch)" >&2; exit 2 ;; \
    esac

test-profile profile:
    just fmt-check
    just lint
    just test-host {{ profile }}
    just check-embedded {{ profile }}

# Host unit tests, plus the emulator's integration and golden-image tests.
# `--lib` keeps this to library code: the firmware binary and the hardware
# diagnostics in rp2350-bsc/examples only build for the board, and
# `check-embedded` covers those.
test-host profile="default":
    @case "{{ profile }}" in \
      default) cargo test --target {{ host }} --no-default-features --features "host" {{ host_libs }} --lib ;; \
      2inch|3inch) cargo test --target {{ host }} --no-default-features --features "host,{{ profile }}" {{ host_libs }} --lib ;; \
      *) echo "unknown profile: {{ profile }} (use default, 2inch, or 3inch)" >&2; exit 2 ;; \
    esac
    cargo test --target {{ host }} -p picosigner-emulator

# Re-render every golden baseline. Review the diff before committing.
bless:
    UPDATE_GOLDEN=1 cargo test --target {{ host }} -p picosigner-emulator --test golden

# Render the UI to PNGs for offline review.
screenshots out="screenshots":
    cargo run --target {{ host }} -p picosigner-emulator --example screenshots -- "{{ out }}"

# The firmware and every hardware diagnostic must still build for the board.
check-embedded profile="default":
    @case "{{ profile }}" in \
      default) cargo check --target {{ embedded }} --no-default-features --features "embedded" --bins; \
               cargo check --target {{ embedded }} --no-default-features --features "embedded" -p rp2350-bsc --examples ;; \
      2inch|3inch) cargo check --target {{ embedded }} --no-default-features --features "embedded,{{ profile }}" --bins; \
                   cargo check --target {{ embedded }} --no-default-features --features "embedded,{{ profile }}" -p rp2350-bsc --examples ;; \
      *) echo "unknown profile: {{ profile }} (use default, 2inch, or 3inch)" >&2; exit 2 ;; \
    esac

# Run a hardware diagnostic on a board in BOOTSEL mode.
# Examples: camera, lcd_rgb, qr, usb.
diagnostic name:
    cargo run --release -p rp2350-bsc --example {{ name }}

fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all -- --check

# Clippy gate.
lint:
    cargo clippy --no-deps --target {{ host }} -p picosigner-emulator -- -D warnings
    cargo clippy --no-deps --target {{ host }} --no-default-features --features host -p picosigner-ui -- -D warnings
    -cargo clippy --no-deps --target {{ host }} --no-default-features --features host -p picosigner -p picosigner-wallet -p picosigner-qr -p rp2350-bsc -p embedded-ttf

# Static RAM and flash use of the release firmware.
size:
    cargo build --release --bin picosigner
    @size target/{{ embedded }}/release/picosigner

# Convert a single-frame Piskel C export into packed Rust u32 icon rows.
icon-array source constant="":
    @python3 picosigner/assets/piskel-to-rust.py "{{ source }}" "{{ constant }}"
