# Internals

Implementation notes for people modifying picosigner. See the top-level
[README.md](../README.md) for build and flash instructions.

## Workspace layout

The repository root is a virtual Cargo workspace. The `picosigner` firmware,
`rp2350-2inch-bsc`, `picosigner-ui`, `picosigner-qr`, `picosigner-wallet`, the
local `embedded-ttf` and `quircs` forks, and the desktop emulator are sibling
crates. Their default features target the embedded build; host-test-only
helpers use the `host` feature. Fork provenance and local changes are recorded
in each fork's `UPSTREAM.md`.

The old `lcd_dma` example is intentionally removed: its framebuffer transfer
path still corrupts the display. The LCD, camera, QR, and USB diagnostics live
in `rp2350-2inch-bsc/examples/` and use the shared libraries; they are retained
only as hardware diagnostics and are not compatibility interfaces for the old
driver modules. They reach `picosigner` for its panic handler, heap, and (for
`qr`) fonts and overlay through a dev-dependency, which keeps them beside the
drivers they exercise without making the library depend on the firmware.

`just flash` loads the firmware and `just diagnostic <name>` loads one of the
hardware diagnostics (`camera`, `lcd_rgb`, `qr`, `usb`). The Cargo runner uses
`picotool load -f` to reset compatible running firmware, then load and start the
ELF. The first installation and recovery from diagnostics or a stalled
application still require holding BOOTSEL while connecting USB.

Normal and debug firmware keep USB in reset unless the persisted device
setting enables it. Settings belongs to the initial PicoSigner home page
(`Screen::LoadWallet`), not the individual wallet page (`Screen::Home`). It is
available without creating or loading a wallet and returns to the initial page.
The USB row shows a green check when enabled and a red X when disabled.
Home > Settings opens an Enable USB / Disable USB confirmation; a long press saves the choice and restarts the device. The USB
bus, reset class and debug serial class are constructed only when enabled.
The reset interface (`usb_reset.rs` in the binary) implements the Pico SDK
class/subclass/protocol `ff/00/01`. It uses VID/PID `2e8a:0009` and the ROM chip
serial number so picotool can discover it and track it across reboot. USB is
polled in the main, camera wait, scan, and signed-export loops, and during debug
writes. Blocking derivation or a stalled application can delay reset requests.

`DeviceSettings` and `SettingsStore` live in `rp2350-2inch-bsc/src/settings.rs`.
The firmware stores a versioned, checksummed record with a final commit marker
in the 4 KiB sector immediately preceding the unchanged 64 KiB wallet region
(offset `0x00fef000`). The linker excludes all 68 KiB from application Flash.
Writes use the same Flash coordinator as wallets. The sector is erased, the
body written and verified, and the commit marker written and verified last.
There is one copy: an interrupted write after erase defaults to USB off, rather
than recovering an older enabled setting. An erase that never starts can leave
the previous setting intact. Empty, invalid, unsupported or unreadable settings
also default off. Successful saves alone update app state and trigger restart.
The emulator stores the same record in a `.settings` sidecar beside its wallet
state using atomic replacement. Settings are independent of wallet operations.

Flash
the top-level artifact at
`target/thumbv8m.main-none-eabihf/release/picosigner`; files under `release/deps`
are intermediate Cargo artifacts and can be only 7 KiB.

The `picosigner` binary initializes the clocks and LCD through the shared
`init_display!` bring-up macro in `picosigner/src/display.rs`, then draws a
visible boot screen without allocating a framebuffer. The panic handler and LCD
hardware diagnostics use the same macro, so display pin mapping, SPI mode, and
panel init sequence stay profile-aware and cannot silently drift apart.

### RP2350 overclock experiment

The firmware runs at the rated 150 MHz. The `overclock` branch tested 300 MHz
by changing the system PLL, using the original 12 MHz crystal and the default
1.10 V core voltage.

- The test board reported a Puya flash JEDEC ID of `85 20 18`. At 300 MHz,
  fast single-SPI reads (`0x0b`) passed a three-second uncached read test
  with QMI `CLKDIV=8` (37.5 MHz SCK) and `RXDELAY=3`.
- The blank screen persisted with the LCD SPI clock held at 75 MHz. Two
  traces recorded precise bus faults at different instructions while drawing
  the startup wordmark, before the first LCD transfer or display DMA. One
  fault accessed the unmapped address `0x24071eec`.
- A 750 ms test at each clock rate ran entirely from SRAM, bypassing external
  flash. At 300 MHz it reported 12,124 memory, 5 pointer, and 16,544
  floating-point mismatches. At 150, 240, and 288 MHz it reported zero
  mismatches. The short runs leave full-firmware stability at 240 and 288 MHz
  unverified.

The SRAM-only failure establishes that 300 MHz at the default voltage is
unreliable on this board even with external flash out of the test.

## Desktop emulator

The `picosigner-emulator` crate runs the real wallet state machine, renderer,
button geometry, and hold gestures in an SDL window on x86-64. It is a native
host build, not an RP2350 or camera emulator.

Install SDL2 development files on Debian or Ubuntu and launch it from the
workspace root:

```console
sudo apt install libsdl2-dev
just emulate
```

The first launch opens the wallet loader. Create a 12- or 24-word BIP39 wallet,
choose BIP49 nested SegWit, BIP84 native SegWit, or BIP86 Taproot, and
optionally enter a BIP39 passphrase. Hardware entropy is always mixed into a
domain-separated SHA-256 transcript; camera frames and D6 rolls can add
entropy but can never replace the platform source. Imported 12/24-word seeds
use the on-screen keyboard or a SeedQR fixture. Newly created wallets show the
same mandatory backup screen as the device. Hold the left mouse button for
about 600 ms to confirm security-sensitive actions.
On `SCAN PSBT`, the emulator reads `emulator/input.psbt` as either
raw PSBT bytes or Base64 text. After review and hold-to-sign it writes raw PSBT
bytes atomically to `emulator/signed.psbt` and shows the real
animated BBQr export view.

Wallets remain session-only until `SAVE WALLET` is selected. Up to eight
wallets can be persisted in `emulator/wallet-state.bin`, including
descriptor caches; deleting a saved wallet requires a hold confirmation. Pass `--seedqr PATH`
to select the raw Standard or Compact SeedQR payload used by the emulator's
scanner action.
This file contains plaintext wallet entropy for development only. **Never fund
or use an emulated wallet with real money.** The default input, output, state,
and temporary files are ignored by Git.

Paths and window scale can be overridden:

```console
just emulate --input /tmp/input.psbt --output /tmp/signed.psbt \
  --state /tmp/picosigner-state --seedqr /tmp/seedqr.bin --scale 3
```

The simulator's screenshot support works unchanged. For example, this renders
the first view to a PNG without opening a visible window:

```console
SDL_VIDEODRIVER=dummy EG_SIMULATOR_DUMP=/tmp/picosigner.png just emulate
```

Each device wallet record also caches its public descriptor and account xpub
data. This avoids repeating BIP39 and hardened BIP32 derivation when loading a
wallet. Existing schema-1 and schema-2 records remain readable as wallet slot
zero and are atomically upgraded to the multi-wallet schema. A SHA-256 tag
binds each cache to its seed, network, normalized passphrase, and descriptor;
missing, malformed, or stale cache data is ignored and regenerated.

BIP39 passphrases are normalized and held in zeroizing session memory. They
are intentionally not added to the current plaintext Flash schema. A saved
passphrase wallet therefore asks for the passphrase again and verifies it
against the descriptor-cache tag before opening; the passphrase is never
written to the emulator state file or device Flash. Records contain only a
non-secret `passphrase_required` routing bit, allowing cached wallets to load
without first running an unnecessary empty-passphrase BIP39 derivation.

## Hardware diagnostics

`usb` is a USB CDC serial echo example based on `rp2350/src/bin/usb.rs`.
It uppercases received ASCII. `lcd_rgb` brings up the panel through the shared
profile-aware `init_display!` path and uses `embedded-graphics` to fill the
display red, green, and blue at one-second intervals.

`camera` configures the onboard OV5640 for 240 x 320 RGB565 output, captures
frames from its parallel DVP bus using PIO0 and DMA channel 0, and writes them
to the portrait LCD using blocking SPI0. The camera buffer is a lease from the
shared board resource arena; DMA owns it until `wait()`, then the CPU streams
one 480-byte byte-swapping row to the LCD before DMA is rearmed. This keeps the
camera diagnostic at one 153,600-byte full-screen buffer.

`qr` runs the shared camera extraction and QR decoder against live frames.
Launch it with `just diagnostic qr`. The bottom-right magnifying-glass control
labelled **1x** / **2x** switches the centered sensor crop. After decoding, the diagnostic displays the
payload; either the back chevron or **Confirm** resumes capture.

## Camera exposure

The OV5640 driver has two automatic exposure profiles. `General` uses the
Waveshare brightness thresholds and uniform metering. `Screen` lowers the
target band from 40–48 to 28–36 and weights each of the middle four metering
zones eight times as strongly as each outer zone. Its wider outer stability
band (24–40) helps avoid repeated adjustments near the target.

Both profiles enable automatic exposure and gain and disable multi-frame
night exposure. They preserve anti-banding settings, gain limits, white balance,
frame timing, and image processing. Exposure duration remains automatic so it
can adapt to different screen brightnesses; `Screen` does not impose a fixed
shutter time or a sub-frame exposure cap. Register definitions are in the
[OV5640 datasheet](https://files.waveshare.com/upload/d/da/OV5640_DataSheet.pdf),
sections 4.5.2 and 4.6.1.4.

PSBT scanning selects `Screen` on entry. SeedQR and camera entropy select
`General` on entry. The QR diagnostic also uses `Screen`. These are initial
tuning values, pending comparison on real displays; see
[testing.md](testing.md#camera-exposure-comparison).

## QR encoders

The device generates three fixed-size QR symbols: a Compact SeedQR, a v5
signed-PSBT export frame, and a v8/L descriptor. The descriptor uses low
error correction to fit every supported wallet type while keeping four-pixel
modules and the full quiet zone on the 240-pixel display. They are hand-rolled
rather than pulled from a crate because each is a single known size, which
avoids a general encoder's tables and allocation.

The finder, alignment, timing, and module-indexing routines they share live in
`qr/src/matrix.rs`, parameterised by symbol side. They were once
copied per encoder, so a fix to one silently missed the others. The encoders are
cross-checked against the `qrcode` crate in this crate's tests.

## QR decoder

`quircs` is an MIT-licensed fork of `quircs` 0.10.3 converted to
`no_std + alloc`. It uses `core` and `alloc`, and is tested against an
upstream QR image fixture. Perspective calculations use `f32` with single
reciprocal division and fast rounding so they execute on the RP2350's
single-precision FPU without software `libm` calls. Release builds use
`opt-level = 3`. The decoder shares the firmware's 128 KiB linked-list heap
with the application, reuses a persistent flood-fill stack, and runs
`jiggle_perspective` lazily only when initial decoding fails.

During QR scanning, the OV5640 outputs mirrored YUV422 (`0x501f = 0x00`,
`0x4300 = 0x30`, `0x3821 = 0x06`) and PIO0 captures only the 8-bit `Y` luma
bytes into two 76,800-byte half-slots inside the existing 153,600-byte static
framebuffer (zero extra BSS). While camera DMA fills the back slot, Core 0
streams the ready slot's top 256 rows to the LCD over 16-bit SPI0 DMA using
4-row stack ping-pong strip buffers and decodes the ready slot directly via
`Luma8View`.

`Luma8View` samples either the native centered `160 x 160` crop or the unpadded
`120 x 160` wide view directly from the 8-bit `Y` frame in a single row-strided
pass into `quircs`'s 51,200-byte pixel workspace (avoiding both a separate
grayscale allocation and white-padding bias in Otsu thresholding).
`CameraScanViews::scan_single` scans one view per frame (alternating when idle
and staying locked onto the active view across brief transition misses during
multipart scans). `QuircDecoder` caches the successful orientation to avoid
repeated `code.flip()` retries, and `UrPsbtCollector` skips repeated parsing
on consecutive identical animation frames. Outside scan screens, the OV5640 is
held in software standby with XCLK disabled.

The camera adapter accepts up to 2048 decoded payload bytes per QR symbol.
This covers Sparrow's normal-density BBQr bodies (up to 2000 characters,
plus alignment padding and the header). The old 1024-byte limit could reject
full-sized fragments even when QR decoding succeeded. This limit is separate
from the 32 KiB assembled PSBT limit and from optical resolution: dense symbols
still need enough camera pixels to decode reliably.

## LCD configuration

Select the LCD orientation when bringing up the display:

```rust
display.init(&mut timer, Orientation::Landscape); // 320 x 240
// Other options:
// Orientation::Portrait           // 240 x 320
// Orientation::LandscapeInverted  // 320 x 240, rotated 180 degrees
// Orientation::PortraitInverted   // 240 x 320, rotated 180 degrees
```

## LCD pin assignment

| Signal | GPIO |
| --- | ---: |
| Backlight | 15 |
| D/C | 16 |
| Chip select | 17 |
| SPI0 clock | 18 |
| SPI0 MOSI | 19 |
| Reset | 20 |

These assignments come from
`RP2350-Touch-LCD-2/C/01-LCD/lib/Config/DEV_Config.h`.

## Touch controller

The built-in CST816D touchscreen controller uses I2C0: GPIO12 is SDA,
GPIO13 is SCL, and GPIO29 is the active-low interrupt output (`Touch_INT`).
The firmware latches falling edges on GPIO29 in hardware so short taps during
DMA or QR decoding are not missed, drives hold-bar ticks from `TIMER0` wall
clock time with partial-row 16-bit SPI DMA updates, and debounces transient
lift polls. The driver lives in `rp2350-2inch-bsc/src/touch.rs`.
