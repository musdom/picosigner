//! The single full-screen framebuffer, shared by the UI and the camera.
//!
//! One 240x320 RGB565 buffer (153,600 bytes) serves as both the UI framebuffer
//! and two 76,800-byte 8-bit luminance camera slots (ping-pong double buffering
//! during YUV422 Y-only capture); see `docs/architecture.md`.

use core::{cell::UnsafeCell, convert::Infallible};

use crate::{display::WaveshareLcd, DISPLAY_HEIGHT, DISPLAY_WIDTH};
use embedded_graphics::{
    geometry::{OriginDimensions, Size},
    pixelcolor::Rgb565,
    prelude::{DrawTarget, IntoStorage, Pixel},
    primitives::Rectangle,
};
use embedded_hal::{digital::OutputPin, spi::SpiBus};
use hal::{
    dma::{single_buffer, ReadTarget, SingleChannel, WriteTarget},
    spi::SpiDevice,
};
use rp235x_hal as hal;

pub const CAMERA_PIXELS: usize = DISPLAY_WIDTH * DISPLAY_HEIGHT;
/// One full 240x320 8-bit luminance frame occupies exactly half of the
/// 153,600-byte static framebuffer, enabling double-buffered camera DMA with
/// zero additional BSS.
pub const LUMA_SLOT_BYTES: usize = CAMERA_PIXELS;
/// Number of rows per ping-pong RGB565 strip when streaming a grayscale camera
/// preview to the LCD over 16-bit SPI DMA.
pub const PREVIEW_STRIP_ROWS: usize = 4;
const PREVIEW_STRIP_PIXELS: usize = DISPLAY_WIDTH * PREVIEW_STRIP_ROWS;

/// Precomputed grayscale-to-RGB565 lookup table stored in Flash (`.rodata`).
const LUMA_RGB565_LUT: [u16; 256] = {
    let mut table = [0u16; 256];
    let mut i = 0usize;
    while i < 256 {
        let rb = (i as u16) >> 3;
        let g = (i as u16) >> 2;
        table[i] = (rb << 11) | (g << 5) | rb;
        i += 1;
    }
    table
};

#[repr(align(4))]
struct CameraFrame(UnsafeCell<[u8; CAMERA_PIXELS * 2]>);

unsafe impl Sync for CameraFrame {}

static CAMERA_FRAME: CameraFrame = CameraFrame(UnsafeCell::new([0; CAMERA_PIXELS * 2]));

/// Byte-wise DMA read source over the full framebuffer (8-bit SPI legacy path).
#[derive(Clone, Copy)]
pub struct LcdSource;

unsafe impl ReadTarget for LcdSource {
    type ReceivedWord = u8;

    fn rx_treq() -> Option<u8> {
        None
    }

    fn rx_address_count(&self) -> (u32, u32) {
        (CAMERA_FRAME.0.get() as u32, (CAMERA_PIXELS * 2) as u32)
    }

    fn rx_increment(&self) -> bool {
        true
    }
}

/// Halfword DMA read source over a contiguous band of rows in `CAMERA_FRAME`.
///
/// `PortraitFrame` stores big-endian RGB565 pairs `[H, L]`, so callers enable
/// DMA `bswap(true)` when feeding 16-bit SPI0 (`Spi0Tx16`).
#[derive(Clone, Copy)]
pub struct LcdRowsHalfWordSource {
    start_row: usize,
    row_count: usize,
}

impl LcdRowsHalfWordSource {
    pub fn new(start_row: usize, row_count: usize) -> Self {
        debug_assert!(start_row + row_count <= DISPLAY_HEIGHT);
        Self {
            start_row,
            row_count,
        }
    }
}

unsafe impl ReadTarget for LcdRowsHalfWordSource {
    type ReceivedWord = u16;

    fn rx_treq() -> Option<u8> {
        None
    }

    fn rx_address_count(&self) -> (u32, u32) {
        let base = CAMERA_FRAME.0.get().cast::<u16>();
        let addr = unsafe { base.add(self.start_row * DISPLAY_WIDTH) } as u32;
        (addr, (self.row_count * DISPLAY_WIDTH) as u32)
    }

    fn rx_increment(&self) -> bool {
        true
    }
}

/// Halfword DMA read source over a native little-endian `u16` pixel slice.
struct SliceHalfWordSource {
    ptr: *const u16,
    len: u32,
}

unsafe impl ReadTarget for SliceHalfWordSource {
    type ReceivedWord = u16;

    fn rx_treq() -> Option<u8> {
        None
    }

    fn rx_address_count(&self) -> (u32, u32) {
        (self.ptr as u32, self.len)
    }

    fn rx_increment(&self) -> bool {
        true
    }
}

/// 16-bit TX DMA sink for SPI0 (`SSPDR`), paced by `SPI0_TX` DREQ.
///
/// Callers must switch SPI0's PL022 `SSPCR0.DSS` to 15 (16-bit frames) before
/// starting a transfer to this target and restore `DSS = 7` (8-bit) after
/// waiting for `BSY == 0` and draining the RX FIFO.
struct Spi0Tx16;

unsafe impl WriteTarget for Spi0Tx16 {
    type TransmittedWord = u16;

    fn tx_treq() -> Option<u8> {
        Some(<hal::pac::SPI0 as SpiDevice>::tx_dreq())
    }

    fn tx_address_count(&mut self) -> (u32, u32) {
        let spi = unsafe { &*hal::pac::SPI0::ptr() };
        (spi.sspdr().as_ptr() as u32, u32::MAX)
    }

    fn tx_increment(&self) -> bool {
        false
    }
}

/// 16-bit RGB565 camera DMA target over the full `CAMERA_FRAME`.
#[derive(Clone, Copy)]
pub struct CameraDmaTarget;

unsafe impl WriteTarget for CameraDmaTarget {
    type TransmittedWord = u16;

    fn tx_treq() -> Option<u8> {
        None
    }

    fn tx_address_count(&mut self) -> (u32, u32) {
        (
            CAMERA_FRAME.0.get().cast::<u16>() as u32,
            CAMERA_PIXELS as u32,
        )
    }

    fn tx_increment(&self) -> bool {
        true
    }
}

/// 32-bit packed 8-bit luminance camera DMA target into one of the two
/// 76,800-byte half-slots of `CAMERA_FRAME` (`slot` is `0` or `1`).
#[derive(Clone, Copy)]
pub struct CameraLumaDmaTarget {
    slot: usize,
}

impl CameraLumaDmaTarget {
    pub const fn new(slot: usize) -> Self {
        Self { slot: slot & 1 }
    }
}

unsafe impl WriteTarget for CameraLumaDmaTarget {
    type TransmittedWord = u32;

    fn tx_treq() -> Option<u8> {
        None
    }

    fn tx_address_count(&mut self) -> (u32, u32) {
        let base = CAMERA_FRAME.0.get().cast::<u8>();
        let addr = unsafe { base.add(self.slot * LUMA_SLOT_BYTES) } as u32;
        (addr, (LUMA_SLOT_BYTES / 4) as u32)
    }

    fn tx_increment(&self) -> bool {
        true
    }
}

/// Returns the shared camera/display framebuffer.
///
/// # Safety
/// The caller must ensure camera DMA is idle and no other framebuffer borrow
/// exists for the returned slice's lifetime.
pub unsafe fn frame_mut() -> &'static mut [u8] {
    unsafe { &mut *CAMERA_FRAME.0.get() }
}

/// Returns one of the two 76,800-byte 8-bit luminance slots (`0` or `1`).
///
/// # Safety
/// The caller must ensure camera DMA is not currently writing to `slot`.
pub unsafe fn luma_slot(slot: usize) -> &'static [u8] {
    let slot = slot & 1;
    let base = CAMERA_FRAME.0.get().cast::<u8>();
    unsafe { core::slice::from_raw_parts(base.add(slot * LUMA_SLOT_BYTES), LUMA_SLOT_BYTES) }
}

/// Returns the DMA framebuffer as RGB565 halfwords.
///
/// # Safety
/// The caller must ensure camera DMA is idle while dereferencing this pointer.
pub unsafe fn camera_pixels() -> *const u16 {
    CAMERA_FRAME.0.get().cast::<u16>()
}

/// Switches SPI0's PL022 data size while idle (`BSY == 0`).
#[inline]
unsafe fn spi0_set_dss(dss: u8) {
    let spi = unsafe { &*hal::pac::SPI0::ptr() };
    while spi.sspsr().read().bsy().bit_is_set() {
        core::hint::spin_loop();
    }
    spi.sspcr1().modify(|_, w| w.sse().clear_bit());
    spi.sspcr0().modify(|_, w| unsafe { w.dss().bits(dss) });
    spi.sspcr1().modify(|_, w| w.sse().set_bit());
}

/// Waits for SPI0 shift register completion and drains stale full-duplex RX
/// words left behind by TX-only DMA transfers.
#[inline]
unsafe fn spi0_finish_dma_and_restore_8bit() {
    let spi = unsafe { &*hal::pac::SPI0::ptr() };
    while spi.sspsr().read().bsy().bit_is_set() {
        core::hint::spin_loop();
    }
    while spi.sspsr().read().rne().bit_is_set() {
        let _ = spi.sspdr().read().data().bits();
    }
    spi.sspicr().write(|w| w.roric().clear_bit_by_one());
    spi.sspcr1().modify(|_, w| w.sse().clear_bit());
    spi.sspcr0().modify(|_, w| unsafe { w.dss().bits(7) });
    spi.sspcr1().modify(|_, w| w.sse().set_bit());
}

/// Sends a contiguous horizontal band of `CAMERA_FRAME` (`start_row..start_row+row_count`)
/// to the panel over 16-bit SPI0 DMA with hardware byte-swap, invoking
/// `while_waiting` while the transfer runs.
pub fn send_rows_dma16<CH, SPI, DC, CS, RST, F>(
    display: &mut WaveshareLcd<SPI, DC, CS, RST>,
    lcd_dma: &mut Option<CH>,
    start_row: u16,
    row_count: u16,
    mut while_waiting: F,
) where
    CH: SingleChannel,
    SPI: SpiBus<u8>,
    DC: OutputPin,
    CS: OutputPin,
    RST: OutputPin,
    F: FnMut(),
{
    if row_count == 0 {
        return;
    }
    let start = usize::from(start_row);
    let count = usize::from(row_count).min(DISPLAY_HEIGHT.saturating_sub(start));
    if count == 0 {
        return;
    }

    display.begin_window_write(0, start_row, DISPLAY_WIDTH as u16, count as u16);
    let ch = lcd_dma.take().expect("LCD DMA channel in use");
    unsafe { spi0_set_dss(15) };
    let mut cfg =
        single_buffer::Config::new(ch, LcdRowsHalfWordSource::new(start, count), Spi0Tx16);
    cfg.bswap(true);
    let transfer = cfg.start();
    while !transfer.is_done() {
        while_waiting();
        core::hint::spin_loop();
    }
    let (ch, _, _) = transfer.wait();
    unsafe { spi0_finish_dma_and_restore_8bit() };
    display.end_window_write();
    *lcd_dma = Some(ch);
}

/// Sends the full 240x320 `CAMERA_FRAME` to the panel over 16-bit SPI0 DMA.
pub fn send_frame_dma16<CH, SPI, DC, CS, RST, F>(
    display: &mut WaveshareLcd<SPI, DC, CS, RST>,
    lcd_dma: &mut Option<CH>,
    while_waiting: F,
) where
    CH: SingleChannel,
    SPI: SpiBus<u8>,
    DC: OutputPin,
    CS: OutputPin,
    RST: OutputPin,
    F: FnMut(),
{
    send_rows_dma16(display, lcd_dma, 0, DISPLAY_HEIGHT as u16, while_waiting);
}

/// Streams `row_count` rows of an 8-bit luminance camera slot to the LCD at
/// full 75 MHz 16-bit SPI DMA wire speed using two 4-row ping-pong strip
/// buffers on the stack (zero static BSS, zero mutation of `CAMERA_FRAME`).
pub fn stream_luma_preview_dma16<CH, SPI, DC, CS, RST, F>(
    display: &mut WaveshareLcd<SPI, DC, CS, RST>,
    lcd_dma: &mut Option<CH>,
    luma: &[u8],
    row_count: usize,
    mut while_waiting: F,
) where
    CH: SingleChannel,
    SPI: SpiBus<u8>,
    DC: OutputPin,
    CS: OutputPin,
    RST: OutputPin,
    F: FnMut(),
{
    let rows = row_count.min(DISPLAY_HEIGHT);
    if rows == 0 {
        return;
    }

    let mut strips = [[0u16; PREVIEW_STRIP_PIXELS]; 2];
    let fill_strip = |dst: &mut [u16], start_row: usize, strip_rows: usize| {
        let pixels = strip_rows * DISPLAY_WIDTH;
        let src = &luma[start_row * DISPLAY_WIDTH..start_row * DISPLAY_WIDTH + pixels];
        for (out, &y) in dst[..pixels].iter_mut().zip(src.iter()) {
            *out = LUMA_RGB565_LUT[usize::from(y)];
        }
    };

    display.begin_window_write(0, 0, DISPLAY_WIDTH as u16, rows as u16);
    let mut ch = lcd_dma.take().expect("LCD DMA channel in use");
    unsafe { spi0_set_dss(15) };

    let first_rows = PREVIEW_STRIP_ROWS.min(rows);
    fill_strip(&mut strips[0], 0, first_rows);
    let mut active = 0usize;
    let mut next_row = first_rows;

    let mut transfer = single_buffer::Config::new(
        ch,
        SliceHalfWordSource {
            ptr: strips[active].as_ptr(),
            len: (first_rows * DISPLAY_WIDTH) as u32,
        },
        Spi0Tx16,
    )
    .start();

    while next_row < rows {
        let back = 1 - active;
        let chunk_rows = PREVIEW_STRIP_ROWS.min(rows - next_row);
        fill_strip(&mut strips[back], next_row, chunk_rows);
        while !transfer.is_done() {
            while_waiting();
            core::hint::spin_loop();
        }
        let (done_ch, _, _) = transfer.wait();
        active = back;
        transfer = single_buffer::Config::new(
            done_ch,
            SliceHalfWordSource {
                ptr: strips[active].as_ptr(),
                len: (chunk_rows * DISPLAY_WIDTH) as u32,
            },
            Spi0Tx16,
        )
        .start();
        next_row += chunk_rows;
    }

    while !transfer.is_done() {
        while_waiting();
        core::hint::spin_loop();
    }
    let (done_ch, _, _) = transfer.wait();
    ch = done_ch;

    unsafe { spi0_finish_dma_and_restore_8bit() };
    display.end_window_write();
    *lcd_dma = Some(ch);
}

/// Streams a rendered UI band (`start_row..start_row+row_count`) directly to
/// the LCD via 4-row ping-pong strips without touching `CAMERA_FRAME` — safe
/// while Camera DMA is actively writing into `CAMERA_FRAME`.
pub fn stream_band_dma16<CH, SPI, DC, CS, RST, D, F>(
    display: &mut WaveshareLcd<SPI, DC, CS, RST>,
    lcd_dma: &mut Option<CH>,
    start_row: u16,
    row_count: u16,
    mut draw_band: D,
    mut while_waiting: F,
) where
    CH: SingleChannel,
    SPI: SpiBus<u8>,
    DC: OutputPin,
    CS: OutputPin,
    RST: OutputPin,
    D: FnMut(&mut StripFrame<'_>),
    F: FnMut(),
{
    let start = usize::from(start_row);
    let rows = usize::from(row_count).min(DISPLAY_HEIGHT.saturating_sub(start));
    if rows == 0 {
        return;
    }

    let mut strips = [[0u16; PREVIEW_STRIP_PIXELS]; 2];
    display.begin_window_write(0, start_row, DISPLAY_WIDTH as u16, rows as u16);
    let ch = lcd_dma.take().expect("LCD DMA channel in use");
    unsafe { spi0_set_dss(15) };

    let first_rows = PREVIEW_STRIP_ROWS.min(rows);
    {
        let mut target = StripFrame::new(
            &mut strips[0][..first_rows * DISPLAY_WIDTH],
            start,
            first_rows,
        );
        draw_band(&mut target);
    }
    let mut active = 0usize;
    let mut offset = first_rows;

    let mut transfer = single_buffer::Config::new(
        ch,
        SliceHalfWordSource {
            ptr: strips[active].as_ptr(),
            len: (first_rows * DISPLAY_WIDTH) as u32,
        },
        Spi0Tx16,
    )
    .start();

    while offset < rows {
        let back = 1 - active;
        let chunk_rows = PREVIEW_STRIP_ROWS.min(rows - offset);
        {
            let mut target = StripFrame::new(
                &mut strips[back][..chunk_rows * DISPLAY_WIDTH],
                start + offset,
                chunk_rows,
            );
            draw_band(&mut target);
        }
        while !transfer.is_done() {
            while_waiting();
            core::hint::spin_loop();
        }
        let (done_ch, _, _) = transfer.wait();
        active = back;
        transfer = single_buffer::Config::new(
            done_ch,
            SliceHalfWordSource {
                ptr: strips[active].as_ptr(),
                len: (chunk_rows * DISPLAY_WIDTH) as u32,
            },
            Spi0Tx16,
        )
        .start();
        offset += chunk_rows;
    }

    while !transfer.is_done() {
        while_waiting();
        core::hint::spin_loop();
    }
    let (done_ch, _, _) = transfer.wait();

    unsafe { spi0_finish_dma_and_restore_8bit() };
    display.end_window_write();
    *lcd_dma = Some(done_ch);
}

/// Draw target over a horizontal band of native little-endian `u16` RGB565
/// pixels, clipping anything outside `[y_offset, y_offset + height)`.
pub struct StripFrame<'a> {
    pixels: &'a mut [u16],
    y_offset: i32,
    y_end: i32,
}

impl<'a> StripFrame<'a> {
    pub fn new(pixels: &'a mut [u16], y_offset: usize, height: usize) -> Self {
        Self {
            pixels,
            y_offset: y_offset as i32,
            y_end: (y_offset + height) as i32,
        }
    }
}

impl OriginDimensions for StripFrame<'_> {
    fn size(&self) -> Size {
        Size::new(DISPLAY_WIDTH as u32, DISPLAY_HEIGHT as u32)
    }
}

impl DrawTarget for StripFrame<'_> {
    type Color = Rgb565;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(point, color) in pixels {
            if point.x >= 0
                && point.x < DISPLAY_WIDTH as i32
                && point.y >= self.y_offset
                && point.y < self.y_end
            {
                let idx = (point.y - self.y_offset) as usize * DISPLAY_WIDTH + point.x as usize;
                self.pixels[idx] = color.into_storage();
            }
        }
        Ok(())
    }

    fn fill_solid(&mut self, area: &Rectangle, color: Self::Color) -> Result<(), Self::Error> {
        let x0 = area.top_left.x.max(0);
        let y0 = area.top_left.y.max(self.y_offset);
        let x1 = (area.top_left.x + area.size.width as i32).min(DISPLAY_WIDTH as i32);
        let y1 = (area.top_left.y + area.size.height as i32).min(self.y_end);
        if x0 >= x1 || y0 >= y1 {
            return Ok(());
        }
        let raw = color.into_storage();
        let x0 = x0 as usize;
        let x1 = x1 as usize;
        for y in y0..y1 {
            let row_start = (y - self.y_offset) as usize * DISPLAY_WIDTH;
            self.pixels[row_start + x0..row_start + x1].fill(raw);
        }
        Ok(())
    }

    fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
        self.pixels.fill(color.into_storage());
        Ok(())
    }
}

pub struct PortraitFrame<'a>(pub &'a mut [u8]);

impl OriginDimensions for PortraitFrame<'_> {
    fn size(&self) -> Size {
        Size::new(DISPLAY_WIDTH as u32, DISPLAY_HEIGHT as u32)
    }
}

impl DrawTarget for PortraitFrame<'_> {
    type Color = Rgb565;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(point, color) in pixels {
            if point.x >= 0
                && point.y >= 0
                && point.x < DISPLAY_WIDTH as i32
                && point.y < DISPLAY_HEIGHT as i32
            {
                let offset = (point.y as usize * DISPLAY_WIDTH + point.x as usize) * 2;
                let bytes = color.into_storage().to_be_bytes();
                self.0[offset] = bytes[0];
                self.0[offset + 1] = bytes[1];
            }
        }
        Ok(())
    }

    fn fill_solid(&mut self, area: &Rectangle, color: Self::Color) -> Result<(), Self::Error> {
        let x0 = area.top_left.x.max(0);
        let y0 = area.top_left.y.max(0);
        let x1 = (area.top_left.x + area.size.width as i32).min(DISPLAY_WIDTH as i32);
        let y1 = (area.top_left.y + area.size.height as i32).min(DISPLAY_HEIGHT as i32);
        if x0 >= x1 || y0 >= y1 {
            return Ok(());
        }
        let bytes = color.into_storage().to_be_bytes();
        let x0 = x0 as usize;
        let x1 = x1 as usize;
        if bytes[0] == bytes[1] {
            for y in y0 as usize..y1 as usize {
                let row = y * DISPLAY_WIDTH * 2;
                self.0[row + x0 * 2..row + x1 * 2].fill(bytes[0]);
            }
        } else {
            let pair = u16::from_ne_bytes(bytes);
            for y in y0 as usize..y1 as usize {
                let start = (y * DISPLAY_WIDTH + x0) * 2;
                let end = (y * DISPLAY_WIDTH + x1) * 2;
                let slice = &mut self.0[start..end];
                let (prefix, words, suffix) = unsafe { slice.align_to_mut::<u16>() };
                if prefix.is_empty() && suffix.is_empty() {
                    words.fill(pair);
                } else {
                    for chunk in slice.chunks_exact_mut(2) {
                        chunk[0] = bytes[0];
                        chunk[1] = bytes[1];
                    }
                }
            }
        }
        Ok(())
    }

    fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
        let bytes = color.into_storage().to_be_bytes();
        if bytes[0] == bytes[1] {
            self.0.fill(bytes[0]);
        } else {
            let quad = u32::from_ne_bytes([bytes[0], bytes[1], bytes[0], bytes[1]]);
            let (prefix, words, suffix) = unsafe { self.0.align_to_mut::<u32>() };
            if prefix.is_empty() && suffix.is_empty() {
                words.fill(quad);
            } else {
                for chunk in self.0.chunks_exact_mut(2) {
                    chunk[0] = bytes[0];
                    chunk[1] = bytes[1];
                }
            }
        }
        Ok(())
    }
}

pub fn prepare_camera_preview(frame: &mut [u8]) {
    // Camera rows arrive in the opposite X direction from the touch-aligned
    // portrait LCD when OV5640 hardware mirror is disabled. Mirror each row
    // while converting native little-endian DMA halfwords into the panel's
    // high-byte-first RGB565 stream.
    for row in frame.chunks_exact_mut(DISPLAY_WIDTH * 2) {
        for x in 0..DISPLAY_WIDTH / 2 {
            let left = x * 2;
            let right = (DISPLAY_WIDTH - 1 - x) * 2;
            let left_pixel = [row[left], row[left + 1]];
            let right_pixel = [row[right], row[right + 1]];
            row[left] = right_pixel[1];
            row[left + 1] = right_pixel[0];
            row[right] = left_pixel[1];
            row[right + 1] = left_pixel[0];
        }
    }
}
