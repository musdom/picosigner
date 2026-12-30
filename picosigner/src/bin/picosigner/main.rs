//! This is the main entry point for the PicoSigner application.
//! It initializes the hardware, sets up the display, touch input, camera, and USB interfaces,
//! and enters the main event loop to handle user interactions and QR code scanning.
//!
//! It must be run on a RP2350-based board with the appropriate hardware configuration (e.g., Waveshare LCD, OV5640 camera, touch controller).
//!
//! ## Run
//!
//! ```sh
//! cargo run --release --target thumbv8m.main-none-eabihf
//! ```
//!
//! ## Run with debug
//!
//! ```sh
//! cargo check --target thumbv8m.main-none-eabihf --features debug
//! cargo run --release --target thumbv8m.main-none-eabihf --features debug
//! ```
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;
use embedded_graphics::{prelude::Drawable, text::Text};
use embedded_hal::{delay::DelayNs, digital::InputPin, pwm::SetDutyCycle};
use fugit::RateExtU32;
use hal::{
    dma::{single_buffer, DMAExt},
    gpio::{FunctionPio0, Interrupt},
    pio::{Buffers, PIOBuilder, PIOExt, ShiftDirection},
    Clock,
};
// Panic handler comes from the `picosigner` library, which renders the
// panic location and message on the LCD.
use picosigner as _;
use picosigner::{
    app::AppState,
    dispatch::{dispatch, finish_derivation, Effect},
    heap, palette,
    ui::{
        action_at_for_app, draw_hold_bar_progress as shared_draw_hold_bar_progress,
        hold_bar_bounds, in_button, point_in_u16_button, render_app as draw_shared_app,
        reset_hold_bar as shared_reset_hold_bar, Fonts, HoldAction, REVIEW_SIGN_BUTTON,
        SCAN_CANCEL_BUTTON, SCAN_ZOOM_BUTTON,
    },
};
use picosigner_qr::{
    downsample_luma8, BbqrCollector, CameraScanViews, Luma8View, QuircDecoder, UrPsbtCollector,
    CAMERA_QR_PAYLOAD_CAPACITY, MAX_PSBT_BYTES,
};
use picosigner_ui::{Gesture, GestureConfig, Navigator, Screen, TouchTracker, UiEvent};
use picosigner_wallet::Network;
#[cfg(not(feature = "3inch"))]
use rp2350_bsc::Cst816d;
#[cfg(feature = "3inch")]
use rp2350_bsc::Ft6336u;
use rp2350_bsc::{
    framebuffer::{
        frame_mut, luma_slot, send_frame_dma16, send_rows_dma16, stream_band_dma16,
        stream_luma_preview_dma16, CameraLumaDmaTarget, PortraitFrame,
    },
    CameraExposure, CameraFormat, CoordinatedSeedStore, Orientation, Ov5640,
    Rp2350FlashCoordinator, Rp2350NorFlash, Rp2350Trng, SensorZoom, TouchEvent, TouchPoint,
    TransactionalSeedStore, WaveshareLcd, CAMERA_GRAY_HEIGHT, CAMERA_GRAY_WIDTH,
    CAMERA_SCAN_HEIGHT, CAMERA_SCAN_WIDTH, DISPLAY_HEIGHT, DISPLAY_WIDTH,
};
use rp235x_hal as hal;
use usb_device::{class_prelude::UsbBusAllocator, prelude::*};

#[cfg(feature = "3inch")]
struct SharedI2c<'a, I2C> {
    bus: &'a core::cell::RefCell<I2C>,
}

#[cfg(feature = "3inch")]
impl<'a, I2C> SharedI2c<'a, I2C> {
    fn new(bus: &'a core::cell::RefCell<I2C>) -> Self {
        Self { bus }
    }
}

#[cfg(feature = "3inch")]
impl<I2C: embedded_hal::i2c::I2c> embedded_hal::i2c::ErrorType for SharedI2c<'_, I2C> {
    type Error = I2C::Error;
}

#[cfg(feature = "3inch")]
impl<I2C: embedded_hal::i2c::I2c> embedded_hal::i2c::I2c for SharedI2c<'_, I2C> {
    fn transaction(
        &mut self,
        address: u8,
        operations: &mut [embedded_hal::i2c::Operation<'_>],
    ) -> Result<(), I2C::Error> {
        self.bus.borrow_mut().transaction(address, operations)
    }
}

pub trait TouchPoller {
    fn poll_point(&mut self) -> Option<TouchPoint>;
}

#[cfg(not(feature = "3inch"))]
impl<I2C: embedded_hal::i2c::I2c> TouchPoller for Cst816d<I2C> {
    fn poll_point(&mut self) -> Option<TouchPoint> {
        self.point().ok().flatten()
    }
}

#[cfg(feature = "3inch")]
impl<I2C: embedded_hal::i2c::I2c> TouchPoller for Ft6336u<I2C> {
    fn poll_point(&mut self) -> Option<TouchPoint> {
        self.point().ok().flatten()
    }
}
#[cfg(feature = "debug")]
use usbd_serial::SerialPort;

mod export;
mod qr_views;
#[cfg(feature = "debug")]
mod serial_debug;
mod usb_reset;
use export::run_signed_export;
use picosigner::ui::text_point;
use qr_views::{draw_scan_overlay, draw_scan_overlay_strip};

#[link_section = ".start_block"]
#[used]
pub static IMAGE_DEF: hal::block::ImageDef = hal::block::ImageDef::secure_exe();

const XTAL_FREQ_HZ: u32 = 12_000_000;
const BACKLIGHT_DUTY: [u16; 3] = [80, 20, 5];
const HOLD_TICK_US: u32 = 20_000;
const SCAN_TOUCH_POLL_US: u32 = 10_000;
const SCAN_PREVIEW_ROWS: usize = 256;

// Select General to compare the original exposure against the screen profile.
const PSBT_EXPOSURE: CameraExposure = CameraExposure::Screen;

/// Concrete display type for the Waveshare panel on SPI0.
type Lcd = WaveshareLcd<
    hal::spi::Spi<
        hal::spi::Enabled,
        hal::pac::SPI0,
        (
            hal::gpio::Pin<hal::gpio::bank0::Gpio19, hal::gpio::FunctionSpi, hal::gpio::PullDown>,
            hal::gpio::Pin<hal::gpio::bank0::Gpio18, hal::gpio::FunctionSpi, hal::gpio::PullDown>,
        ),
        8,
    >,
    hal::gpio::Pin<hal::gpio::bank0::Gpio16, hal::gpio::FunctionSioOutput, hal::gpio::PullDown>,
    hal::gpio::Pin<hal::gpio::bank0::Gpio17, hal::gpio::FunctionSioOutput, hal::gpio::PullDown>,
    hal::gpio::Pin<hal::gpio::bank0::Gpio20, hal::gpio::FunctionSioOutput, hal::gpio::PullDown>,
>;

/// Resets PIO0 SM0's shift counter, FIFOs, and PC back to the VSYNC sync entry
/// point (`program_origin`), then starts DMA + SM to capture one 76,800-byte
/// 8-bit luminance frame into `slot` (`0` or `1`).
fn start_luma_capture<CH, SM, RX>(
    mut sm: hal::pio::StateMachine<SM, hal::pio::Stopped>,
    program_origin: u8,
    dma_ch: CH,
    rx: RX,
    slot: usize,
) -> (
    hal::pio::StateMachine<SM, hal::pio::Running>,
    single_buffer::Transfer<CH, RX, CameraLumaDmaTarget>,
)
where
    CH: hal::dma::SingleChannel,
    SM: hal::pio::ValidStateMachine,
    RX: hal::dma::ReadTarget<ReceivedWord = u32>,
{
    sm.clear_fifos();
    // Clear ISR and reset input shift counter to 0 so no partial pixel from an
    // earlier capture shifts the new frame's byte alignment.
    sm.exec_instruction(pio::Instruction {
        operands: pio::InstructionOperands::MOV {
            destination: pio::MovDestination::ISR,
            op: pio::MovOperation::None,
            source: pio::MovSource::NULL,
        },
        delay: 0,
        side_set: None,
    });
    sm.exec_instruction(pio::Instruction {
        operands: pio::InstructionOperands::JMP {
            condition: pio::JmpCondition::Always,
            address: program_origin,
        },
        delay: 0,
        side_set: None,
    });
    let transfer = single_buffer::Config::new(dma_ch, rx, CameraLumaDmaTarget::new(slot)).start();
    let running = sm.start();
    (running, transfer)
}

/// Checks and clears the hardware-latched falling edge on GPIO29 (`Touch_INT`).
#[inline]
fn touch_irq_pending<P: hal::gpio::PinId>(
    irq_pin: &mut hal::gpio::Pin<P, hal::gpio::FunctionSioInput, hal::gpio::PullUp>,
) -> bool {
    if irq_pin.interrupt_status(Interrupt::EdgeLow) {
        irq_pin.clear_interrupt(Interrupt::EdgeLow);
        return true;
    }
    irq_pin.is_low().unwrap_or(false)
}

#[hal::entry]
fn main() -> ! {
    unsafe {
        heap::init();
    }
    let fonts = Fonts::load();

    let mut pac = hal::pac::Peripherals::take().unwrap();
    // Drop any USB state inherited from the ROM before loading preferences.
    // Only the opt-in initialization below releases this peripheral from reset.
    pac.RESETS.reset().modify(|_, w| w.usbctrl().set_bit());
    let mut watchdog = hal::Watchdog::new(pac.WATCHDOG);
    let clocks = hal::clocks::init_clocks_and_plls(
        XTAL_FREQ_HZ,
        pac.XOSC,
        pac.CLOCKS,
        pac.PLL_SYS,
        pac.PLL_USB,
        &mut pac.RESETS,
        &mut watchdog,
    )
    .unwrap();
    let mut timer = hal::Timer::new_timer0(pac.TIMER0, &mut pac.RESETS, &clocks);
    let sio = hal::Sio::new(pac.SIO);
    let pins = hal::gpio::Pins::new(
        pac.IO_BANK0,
        pac.PADS_BANK0,
        sio.gpio_bank0,
        &mut pac.RESETS,
    );

    let mut pwm_slices = hal::pwm::Slices::new(pac.PWM, &mut pac.RESETS);
    let backlight_pwm = &mut pwm_slices.pwm7;
    backlight_pwm.set_div_int(1);
    backlight_pwm.set_top(BACKLIGHT_DUTY[0]);
    backlight_pwm.enable();
    let backlight = &mut backlight_pwm.channel_b;
    backlight.output_to(pins.gpio15);

    // Exact 25 MHz OV5640 XCLK on GPIO11, kept disabled outside scan screens
    // to save boot time, idle power, and DVP bus EMI.
    let xclk_pwm = &mut pwm_slices.pwm5;
    xclk_pwm.set_div_int(1);
    xclk_pwm.set_top(5);
    let xclk_pin = pins.gpio11;
    xclk_pwm.channel_b.output_to(xclk_pin);
    xclk_pwm.channel_b.set_duty_cycle(3).unwrap();
    xclk_pwm.disable();

    // Same bring-up the panic handler uses, so the two cannot drift apart.
    let mut display = picosigner::init_display!(
        pac,
        pins,
        delay: &mut timer,
        freq: clocks.peripheral_clock.freq(),
        orientation: Orientation::PortraitTouchAligned,
    );

    let dma = pac.DMA.split(&mut pac.RESETS);
    let mut camera_dma = Some(dma.ch0);
    // Channel 1 drives the LCD over 16-bit SPI0 DMA.
    let mut lcd_dma = Some(dma.ch1);

    let display_frame = unsafe { frame_mut() };
    display_frame.fill(0);
    {
        let mut target = PortraitFrame(display_frame);
        picosigner::ui::draw_wordmark(&mut target, &fonts, text_point(24, 136));
        Text::new(
            "Loading wallet",
            text_point(24, 160),
            fonts.regular(palette::TEXT_MUTED),
        )
        .draw(&mut target)
        .unwrap();
    }
    send_frame_dma16(&mut display, &mut lcd_dma, || {});

    // Turn backlight on after initializing display to hide artifacts
    backlight.set_duty_cycle(BACKLIGHT_DUTY[0]).unwrap();

    let mut entropy = Rp2350Trng::new(pac.TRNG, &mut pac.RESETS);
    let flash = TransactionalSeedStore::new(Rp2350NorFlash::new());
    let mut store = CoordinatedSeedStore::new(flash, Rp2350FlashCoordinator::new());
    let mut app = AppState::new(Network::Signet);

    if app.boot(&mut entropy, &mut store).is_err() {
        let display_frame = unsafe { frame_mut() };
        display_frame.fill(0);
        {
            let mut target = PortraitFrame(display_frame);
            Text::new(
                "Secure hardware unavailable",
                text_point(24, 96),
                fonts.regular(palette::TEXT),
            )
            .draw(&mut target)
            .unwrap();
            Text::new(
                "Wallet generation stopped",
                text_point(24, 120),
                fonts.regular(palette::TEXT_MUTED),
            )
            .draw(&mut target)
            .unwrap();
        }
        send_frame_dma16(&mut display, &mut lcd_dma, || {});
        loop {
            timer.delay_ms(1_000);
        }
    }

    // Never initialize the USB peripheral or enable its pull-up unless opted in.
    let usb_bus = app.usb_enabled().then(|| {
        UsbBusAllocator::new(hal::usb::UsbBus::new(
            pac.USB,
            pac.USB_DPRAM,
            clocks.usb_clock,
            true,
            &mut pac.RESETS,
        ))
    });
    #[cfg(feature = "debug")]
    let mut serial = usb_bus.as_ref().map(SerialPort::new);
    let usb_serial = app.usb_enabled().then(usb_reset::serial_number);
    let mut usb_dev = usb_reset::UsbControl::new(usb_bus.as_ref().map(|bus| {
        let reset = usb_reset::ResetInterface::new(bus);
        // Pico SDK RP2350 identity, recognized by picotool without VID overrides.
        let device = UsbDeviceBuilder::new(bus, UsbVidPid(0x2e8a, 0x0009))
            .strings(&[StringDescriptors::default()
                .manufacturer("PicoSigner")
                .product("PicoSigner")
                .serial_number(usb_serial.as_deref().unwrap())])
            .unwrap()
            .max_packet_size_0(64)
            .unwrap();
        #[cfg(feature = "debug")]
        let device = device.composite_with_iads();
        (device.build(), reset)
    }));

    #[cfg(not(feature = "3inch"))]
    let touch_sda: hal::gpio::Pin<_, hal::gpio::FunctionI2C, hal::gpio::PullUp> =
        pins.gpio12.reconfigure();
    #[cfg(feature = "3inch")]
    let touch_sda: hal::gpio::Pin<_, hal::gpio::FunctionI2C, hal::gpio::PullUp> =
        pins.gpio34.reconfigure();
    #[cfg(not(feature = "3inch"))]
    let touch_scl: hal::gpio::Pin<_, hal::gpio::FunctionI2C, hal::gpio::PullUp> =
        pins.gpio13.reconfigure();
    #[cfg(feature = "3inch")]
    let touch_scl: hal::gpio::Pin<_, hal::gpio::FunctionI2C, hal::gpio::PullUp> =
        pins.gpio35.reconfigure();
    #[cfg(not(feature = "3inch"))]
    let mut touch = {
        let touch_i2c = hal::I2C::i2c0(
            pac.I2C0,
            touch_sda,
            touch_scl,
            400.kHz(),
            &mut pac.RESETS,
            &clocks.system_clock,
        );
        let mut touch = Cst816d::new(touch_i2c);
        let _ = touch.init();
        touch
    };
    #[cfg(feature = "3inch")]
    let shared_i2c = core::cell::RefCell::new(hal::I2C::i2c1(
        pac.I2C1,
        touch_sda,
        touch_scl,
        400.kHz(),
        &mut pac.RESETS,
        &clocks.system_clock,
    ));
    #[cfg(feature = "3inch")]
    let mut touch = {
        let mut touch = Ft6336u::new(SharedI2c::new(&shared_i2c));
        let _ = touch.init();
        touch
    };

    // Hardware-latched falling edge on GPIO29 (CST816D INT) so short taps
    // during DMA or QR decoding are never missed.
    #[cfg(not(feature = "3inch"))]
    let mut touch_irq = pins.gpio29.into_pull_up_input();
    #[cfg(feature = "3inch")]
    let mut touch_irq = pins.gpio25.into_pull_up_input();
    touch_irq.set_interrupt_enabled(Interrupt::EdgeLow, true);
    touch_irq.clear_interrupt(Interrupt::EdgeLow);

    #[cfg(not(feature = "3inch"))]
    let camera_sda: hal::gpio::Pin<_, hal::gpio::FunctionI2C, hal::gpio::PullUp> =
        pins.gpio22.reconfigure();
    #[cfg(not(feature = "3inch"))]
    let camera_scl: hal::gpio::Pin<_, hal::gpio::FunctionI2C, hal::gpio::PullUp> =
        pins.gpio23.reconfigure();
    #[cfg(not(feature = "3inch"))]
    let camera_i2c = hal::I2C::i2c1(
        pac.I2C1,
        camera_sda,
        camera_scl,
        100.kHz(),
        &mut pac.RESETS,
        &clocks.system_clock,
    );
    #[cfg(feature = "3inch")]
    let mut camera = Ov5640::new(SharedI2c::new(&shared_i2c));
    #[cfg(not(feature = "3inch"))]
    let mut camera = Ov5640::new(camera_i2c);
    let mut camera_initialized = false;

    let _camera_pins = (
        pins.gpio0.into_function::<FunctionPio0>(),
        pins.gpio1.into_function::<FunctionPio0>(),
        pins.gpio2.into_function::<FunctionPio0>(),
        pins.gpio3.into_function::<FunctionPio0>(),
        pins.gpio4.into_function::<FunctionPio0>(),
        pins.gpio5.into_function::<FunctionPio0>(),
        pins.gpio6.into_function::<FunctionPio0>(),
        pins.gpio7.into_function::<FunctionPio0>(),
        pins.gpio8.into_function::<FunctionPio0>(),
        pins.gpio9.into_function::<FunctionPio0>(),
        pins.gpio10.into_function::<FunctionPio0>(),
    );
    // 3-cycle-per-byte YUV422 Y-only capture loop (zero `jmp` or `push`).
    // OV5640 register 0x4300 = 0x30 outputs `Y0, U0, Y1, V0...`; this loop
    // shifts each Y byte into the upper bits (ShiftDirection::Right) and skips
    // U/V bytes, autopushing 32-bit words `[Y0, Y1, Y2, Y3]` into an 8-word
    // joined RX FIFO. DMA counts the exact 19,200 words (76,800 bytes) per
    // frame into one half of `CAMERA_FRAME`.
    let capture_program = pio::pio_asm!(
        "wait 0 pin 8",
        "wait 1 pin 8",
        ".wrap_target",
        "wait 1 pin 10",
        "in pins, 8",
        "wait 0 pin 10",
        "wait 1 pin 10",
        "wait 0 pin 10",
        ".wrap"
    );
    let (mut pio, sm0, _, _, _) = pac.PIO0.split(&mut pac.RESETS);
    let installed = pio.install(&capture_program.program).unwrap();
    let capture_origin = installed.offset();
    let (mut capture_sm, camera_rx, _camera_tx) = PIOBuilder::from_installed_program(installed)
        .in_pin_base(0)
        .in_shift_direction(ShiftDirection::Right)
        .push_threshold(32)
        .autopush(true)
        .buffers(Buffers::OnlyRx)
        .clock_divisor_fixed_point(1, 0)
        .build(sm0);
    capture_sm.set_pindirs((0..=10).map(|pin| (pin, hal::pio::PinDir::Input)));
    capture_sm.clear_fifos();
    let mut capture_sm = Some(capture_sm);
    let mut camera_rx = Some(camera_rx);

    render_shared_to_lcd(&mut display, &mut lcd_dma, &fonts, &app, None, 0, || {
        #[cfg(feature = "debug")]
        usb_dev.poll(&mut serial);
        #[cfg(not(feature = "debug"))]
        usb_dev.poll();
    });
    let mut tracker = TouchTracker::new(GestureConfig::default());
    let mut was_touched = false;
    let mut release_misses = 0u8;
    let mut last_touch = (0, 0);
    let mut last_tick_us = 0u32;
    let mut hold_action = None;
    let mut rendered_hold_ticks = 0;
    let mut backlight_level = 0usize;
    const SESSION_TIMEOUT_US: u32 = 5 * 60 * 1_000_000;
    let mut last_activity_us = timer.get_counter_low();

    loop {
        #[cfg(feature = "debug")]
        usb_dev.poll(&mut serial);
        #[cfg(not(feature = "debug"))]
        usb_dev.poll();

        let now_us = timer.get_counter_low();
        if app.screen() != Screen::LoadWallet
            && now_us.wrapping_sub(last_activity_us) >= SESSION_TIMEOUT_US
        {
            app.expire_session();
            was_touched = false;
            release_misses = 0;
            hold_action = None;
            rendered_hold_ticks = 0;
            last_activity_us = timer.get_counter_low();
            render_shared_to_lcd(&mut display, &mut lcd_dma, &fonts, &app, None, 0, || {
                #[cfg(feature = "debug")]
                usb_dev.poll(&mut serial);
                #[cfg(not(feature = "debug"))]
                usb_dev.poll();
            });
            continue;
        }
        if app.screen() == Screen::Signed {
            run_signed_export(
                &app,
                &fonts,
                &mut display,
                &mut lcd_dma,
                &mut touch,
                backlight,
                &mut timer,
                &mut backlight_level,
                || {
                    #[cfg(feature = "debug")]
                    usb_dev.poll(&mut serial);
                    #[cfg(not(feature = "debug"))]
                    usb_dev.poll();
                },
            );
            app.navigate(Screen::Home);
            was_touched = false;
            release_misses = 0;
            hold_action = None;
            rendered_hold_ticks = 0;
            backlight_level = 0;
            backlight
                .set_duty_cycle(BACKLIGHT_DUTY[backlight_level])
                .unwrap();
            touch_irq.clear_interrupt(Interrupt::EdgeLow);
            render_shared_to_lcd(&mut display, &mut lcd_dma, &fonts, &app, None, 0, || {
                #[cfg(feature = "debug")]
                usb_dev.poll(&mut serial);
                #[cfg(not(feature = "debug"))]
                usb_dev.poll();
            });
            continue;
        }

        if matches!(
            app.screen(),
            Screen::Scan | Screen::SeedQrScan | Screen::CameraEntropy
        ) {
            let seed_qr = app.screen() == Screen::SeedQrScan;
            let camera_entropy = app.screen() == Screen::CameraEntropy;

            // Enable XCLK and bring OV5640 up lazily or wake from standby.
            xclk_pwm.enable();
            if !camera_initialized {
                timer.delay_ms(50);
                camera.init(&mut timer).unwrap();
                camera.set_output_format(CameraFormat::Yuv422).unwrap();
                camera.set_mirror(true).unwrap();
                camera.set_fast_frame_timing(true, &mut timer).unwrap();
                camera.set_test_pattern(false).unwrap();
                camera_initialized = true;
            } else {
                timer.delay_ms(10);
                camera.set_standby(false).unwrap();
                timer.delay_ms(30);
            }
            camera
                .set_exposure(if seed_qr || camera_entropy {
                    CameraExposure::General
                } else {
                    PSBT_EXPOSURE
                })
                .unwrap();
            let _ = camera.set_screen_gain_limit(!seed_qr && !camera_entropy);
            let mut sensor_zoom = SensorZoom::X1;
            let _ = camera.set_zoom_with_fast_vts(sensor_zoom);

            #[cfg(feature = "debug")]
            serial_debug::log_heap(&mut usb_dev, &mut serial, "scan-enter");
            let mut collector = BbqrCollector::<MAX_PSBT_BYTES>::new();
            let mut ur_collector = UrPsbtCollector::new();
            // 0 = unknown, 1 = BBQr, 2 = animated crypto-psbt UR.
            let mut scan_format = 0u8;
            let mut grayscale = if camera_entropy {
                vec![0u8; CAMERA_GRAY_WIDTH * CAMERA_GRAY_HEIGHT]
            } else {
                vec![]
            };
            let mut decoder = (!camera_entropy).then(
                QuircDecoder::<CAMERA_SCAN_WIDTH, CAMERA_SCAN_HEIGHT, CAMERA_QR_PAYLOAD_CAPACITY>::new,
            );
            #[cfg(feature = "debug")]
            serial_debug::log_heap(&mut usb_dev, &mut serial, "scan-decoder");
            #[cfg(feature = "debug")]
            if let Ok(regs) = camera.read_clock_timing() {
                serial_debug::log_camera_clocks(
                    &mut usb_dev,
                    &mut serial,
                    &mut timer,
                    &regs,
                    25_000_000,
                );
            }

            // Paint the opaque bottom overlay bar once before starting camera
            // DMA into `CAMERA_FRAME`. During scanning, the overlay is only
            // redrawn when progress or zoom changes (via `stream_band_dma16`).
            let returns_to_previous = seed_qr || camera_entropy;
            {
                let display_frame = unsafe { frame_mut() };
                draw_scan_overlay(
                    display_frame,
                    &fonts,
                    sensor_zoom,
                    (0, 0),
                    returns_to_previous,
                );
            }
            send_rows_dma16(
                &mut display,
                &mut lcd_dma,
                SCAN_PREVIEW_ROWS as u16,
                (DISPLAY_HEIGHT - SCAN_PREVIEW_ROWS) as u16,
                || {
                    #[cfg(feature = "debug")]
                    usb_dev.poll(&mut serial);
                    #[cfg(not(feature = "debug"))]
                    usb_dev.poll();
                },
            );
            let mut rendered_zoom = sensor_zoom;
            let mut rendered_progress = (0usize, 0usize);

            let mut scan_views = CameraScanViews::default();
            let mut complete = false;
            let mut cancelled = false;
            // Require release of the touch that opened the scanner before a
            // scanner control can fire.
            let mut scan_touch_active = true;
            let mut scan_last_touch = (0u16, 0u16);
            let mut scan_last_poll_us = timer.get_counter_low();
            let mut scan_tracker = TouchTracker::new(GestureConfig::default());
            let mut zoom_toggled = false;
            #[cfg(feature = "debug")]
            let mut scan_timing = serial_debug::ScanTiming::default();
            #[cfg(feature = "debug")]
            let mut last_timing_report = timer.get_counter_low();

            // Capture the initial frame into slot 0 before entering the
            // double-buffered pipeline.
            let mut ready_slot = 0usize;
            let (mut running_sm, mut bg_transfer) = start_luma_capture(
                capture_sm.take().unwrap(),
                capture_origin,
                camera_dma.take().unwrap(),
                camera_rx.take().unwrap(),
                ready_slot,
            );
            while !bg_transfer.is_done() {
                #[cfg(feature = "debug")]
                usb_dev.poll(&mut serial);
                #[cfg(not(feature = "debug"))]
                usb_dev.poll();
                let now = timer.get_counter_low();
                if (scan_touch_active || touch_irq_pending(&mut touch_irq))
                    && now.wrapping_sub(scan_last_poll_us) >= SCAN_TOUCH_POLL_US
                {
                    scan_last_poll_us = now;
                    poll_scan_touch(
                        &mut touch,
                        &mut scan_touch_active,
                        &mut scan_last_touch,
                        &mut scan_tracker,
                        &mut cancelled,
                        &mut zoom_toggled,
                    );
                }
                if cancelled {
                    break;
                }
                core::hint::spin_loop();
            }
            let (mut dma_ch, mut rx_fifo) = if cancelled {
                let stopped = running_sm.stop();
                let (ch, rx, _) = bg_transfer.abort();
                capture_sm = Some(stopped);
                (ch, rx)
            } else {
                let (ch, rx, _) = bg_transfer.wait();
                capture_sm = Some(running_sm.stop());
                (ch, rx)
            };

            while !complete && !cancelled {
                #[cfg(feature = "debug")]
                let frame_started = timer.get_counter_low();

                // Apply any zoom toggle before starting the next background capture.
                if zoom_toggled {
                    zoom_toggled = false;
                    let next_zoom = sensor_zoom.toggle();
                    if camera.set_zoom_with_fast_vts(next_zoom).is_ok() {
                        sensor_zoom = next_zoom;
                    }
                }

                // Immediately arm background Camera DMA into the opposite slot
                // so capture overlaps 100% with LCD preview + QR decoding.
                let back_slot = 1 - ready_slot;
                let (running, transfer) = start_luma_capture(
                    capture_sm.take().unwrap(),
                    capture_origin,
                    dma_ch,
                    rx_fifo,
                    back_slot,
                );
                running_sm = running;
                bg_transfer = transfer;

                // `ready_slot` is completely untouched while DMA writes `back_slot`.
                let luma = unsafe { luma_slot(ready_slot) };

                // Stream the 256-row grayscale preview over 16-bit SPI0 DMA
                // (~13.1 ms) while polling USB and GPIO29 touch latches.
                #[cfg(feature = "debug")]
                let lcd_started = timer.get_counter_low();
                stream_luma_preview_dma16(
                    &mut display,
                    &mut lcd_dma,
                    luma,
                    SCAN_PREVIEW_ROWS,
                    || {
                        #[cfg(feature = "debug")]
                        usb_dev.poll(&mut serial);
                        #[cfg(not(feature = "debug"))]
                        usb_dev.poll();
                        let now = timer.get_counter_low();
                        if (scan_touch_active || touch_irq_pending(&mut touch_irq))
                            && now.wrapping_sub(scan_last_poll_us) >= SCAN_TOUCH_POLL_US
                        {
                            scan_last_poll_us = now;
                            poll_scan_touch(
                                &mut touch,
                                &mut scan_touch_active,
                                &mut scan_last_touch,
                                &mut scan_tracker,
                                &mut cancelled,
                                &mut zoom_toggled,
                            );
                        }
                    },
                );
                #[cfg(feature = "debug")]
                let lcd_us = timer.get_counter_low().wrapping_sub(lcd_started);

                // Decode directly from the 8-bit luma slot (1 view per frame;
                // sticky on the active view during multipart PSBT collection).
                #[cfg(feature = "debug")]
                let decode_started = timer.get_counter_low();
                if !cancelled {
                    if camera_entropy {
                        if downsample_luma8(luma, DISPLAY_WIDTH, DISPLAY_HEIGHT, &mut grayscale)
                            .is_ok()
                        {
                            app.accept_camera_entropy(&grayscale);
                            complete = true;
                        }
                    } else {
                        let session_active = scan_format != 0;
                        scan_views.scan_single(session_active, |centered_zoom| {
                            if let Ok(view) =
                                Luma8View::<CAMERA_SCAN_WIDTH, CAMERA_SCAN_HEIGHT>::new(
                                    luma,
                                    DISPLAY_WIDTH,
                                    DISPLAY_HEIGHT,
                                    centered_zoom,
                                )
                            {
                                let decoded = decoder
                                    .as_mut()
                                    .unwrap()
                                    .decode_luma8_view_with_timing(&view, || 0);
                                if let Ok((Some(payload), _)) = decoded {
                                    if seed_qr {
                                        complete = app.accept_seed_qr(payload.0).is_ok();
                                    } else {
                                        let is_ur = payload
                                            .0
                                            .get(..3)
                                            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"ur:"));
                                        if is_ur && scan_format != 1 {
                                            scan_format = 2;
                                            match ur_collector.push(payload.0) {
                                                Ok(done) => complete = done,
                                                Err(
                                                    picosigner_qr::TransportError::MismatchedSession,
                                                ) => {
                                                    ur_collector = UrPsbtCollector::new();
                                                    complete =
                                                        ur_collector.push(payload.0).unwrap_or(false);
                                                }
                                                Err(_) => {}
                                            }
                                        } else if !is_ur && scan_format != 2 {
                                            scan_format = 1;
                                            match collector.push(payload.0) {
                                                Ok(done) => complete = done,
                                                Err(
                                                    picosigner_qr::TransportError::MismatchedSession,
                                                ) => {
                                                    collector = BbqrCollector::new();
                                                    complete =
                                                        collector.push(payload.0).unwrap_or(false);
                                                }
                                                Err(_) => {}
                                            }
                                        }
                                    }
                                    return true;
                                }
                            }
                            false
                        });
                    }
                }
                #[cfg(feature = "debug")]
                let decode_us = timer.get_counter_low().wrapping_sub(decode_started);

                let progress = match scan_format {
                    1 => collector.progress(),
                    2 => ur_collector.progress(),
                    _ => (0, 0),
                };
                if !complete
                    && !cancelled
                    && (progress != rendered_progress || sensor_zoom != rendered_zoom)
                {
                    rendered_progress = progress;
                    rendered_zoom = sensor_zoom;
                    stream_band_dma16(
                        &mut display,
                        &mut lcd_dma,
                        SCAN_PREVIEW_ROWS as u16,
                        (DISPLAY_HEIGHT - SCAN_PREVIEW_ROWS) as u16,
                        |strip| {
                            draw_scan_overlay_strip(
                                strip,
                                &fonts,
                                sensor_zoom,
                                progress,
                                returns_to_previous,
                            );
                        },
                        || {
                            #[cfg(feature = "debug")]
                            usb_dev.poll(&mut serial);
                            #[cfg(not(feature = "debug"))]
                            usb_dev.poll();
                        },
                    );
                }

                // Poll touch once more after decode before waiting on background capture.
                {
                    let now = timer.get_counter_low();
                    if (scan_touch_active || touch_irq_pending(&mut touch_irq))
                        && now.wrapping_sub(scan_last_poll_us) >= SCAN_TOUCH_POLL_US
                    {
                        scan_last_poll_us = now;
                        poll_scan_touch(
                            &mut touch,
                            &mut scan_touch_active,
                            &mut scan_last_touch,
                            &mut scan_tracker,
                            &mut cancelled,
                            &mut zoom_toggled,
                        );
                    }
                }

                // Wait for (or abort) the background capture into `back_slot`.
                #[cfg(feature = "debug")]
                let wait_started = timer.get_counter_low();
                if complete || cancelled {
                    let stopped = running_sm.stop();
                    let (ch, rx, _) = bg_transfer.abort();
                    capture_sm = Some(stopped);
                    dma_ch = ch;
                    rx_fifo = rx;
                } else {
                    while !bg_transfer.is_done() {
                        #[cfg(feature = "debug")]
                        usb_dev.poll(&mut serial);
                        #[cfg(not(feature = "debug"))]
                        usb_dev.poll();
                        let now = timer.get_counter_low();
                        if (scan_touch_active || touch_irq_pending(&mut touch_irq))
                            && now.wrapping_sub(scan_last_poll_us) >= SCAN_TOUCH_POLL_US
                        {
                            scan_last_poll_us = now;
                            poll_scan_touch(
                                &mut touch,
                                &mut scan_touch_active,
                                &mut scan_last_touch,
                                &mut scan_tracker,
                                &mut cancelled,
                                &mut zoom_toggled,
                            );
                            if cancelled {
                                break;
                            }
                        }
                        core::hint::spin_loop();
                    }
                    if cancelled {
                        let stopped = running_sm.stop();
                        let (ch, rx, _) = bg_transfer.abort();
                        capture_sm = Some(stopped);
                        dma_ch = ch;
                        rx_fifo = rx;
                    } else {
                        let (ch, rx, _) = bg_transfer.wait();
                        capture_sm = Some(running_sm.stop());
                        dma_ch = ch;
                        rx_fifo = rx;
                        ready_slot = back_slot;
                    }
                }
                #[cfg(feature = "debug")]
                {
                    let now = timer.get_counter_low();
                    scan_timing.capture_us = now.wrapping_sub(wait_started);
                    scan_timing.extract_us = 0;
                    scan_timing.decode_us = decode_us;
                    scan_timing.downscale_us = 0;
                    scan_timing.lcd_us = lcd_us;
                    scan_timing.frame_us = now.wrapping_sub(frame_started);
                    if now.wrapping_sub(last_timing_report) >= 1_000_000 {
                        last_timing_report = now;
                        serial_debug::log_scan_timing(&mut usb_dev, &mut serial, &scan_timing);
                    }
                }
            }

            camera_dma = Some(dma_ch);
            camera_rx = Some(rx_fifo);

            // Put OV5640 into software standby and gate XCLK while in UI menus.
            let _ = camera.set_standby(true);
            xclk_pwm.disable();

            // The decoder owns most of the QR heap. Release it before the app
            // copies the completed PSBT into its pending-review slot.
            drop(decoder);
            drop(grayscale);
            #[cfg(feature = "debug")]
            serial_debug::log_heap(&mut usb_dev, &mut serial, "scan-exit");
            if camera_entropy {
                if !complete {
                    app.navigate(Screen::EntropySources);
                }
            } else if seed_qr {
                if !complete {
                    app.navigate(Screen::ImportWallet);
                }
            } else if complete {
                let received = if scan_format == 2 {
                    ur_collector
                        .finish()
                        .ok()
                        .is_some_and(|psbt| app.receive_psbt(&psbt).is_ok())
                } else {
                    collector
                        .finish()
                        .ok()
                        .is_some_and(|psbt| app.receive_psbt(psbt).is_ok())
                };
                if !received {
                    app.navigate(Screen::Home);
                }
            } else {
                app.navigate(Screen::Home);
            }
            was_touched = false;
            release_misses = 0;
            hold_action = None;
            rendered_hold_ticks = 0;
            last_activity_us = timer.get_counter_low();
            touch_irq.clear_interrupt(Interrupt::EdgeLow);
            render_shared_to_lcd(&mut display, &mut lcd_dma, &fonts, &app, None, 0, || {
                #[cfg(feature = "debug")]
                usb_dev.poll(&mut serial);
                #[cfg(not(feature = "debug"))]
                usb_dev.poll();
            });
            continue;
        }

        // Only poll I2C0 when a finger is active or GPIO29 latched a new touch.
        let sample = if was_touched || touch_irq_pending(&mut touch_irq) {
            touch.sample().ok().flatten()
        } else {
            None
        };

        if let Some(sample) = sample {
            let point = sample.point;
            let now = timer.get_counter_low();
            last_activity_us = now;
            if sample.event == TouchEvent::Up && was_touched {
                // Explicit lift event from CST816D: commit release immediately.
                last_touch = (point.x, point.y);
                release_misses = 2;
            } else {
                release_misses = 0;
                if was_touched {
                    last_touch = (point.x, point.y);
                    // Advance hold ticks using wall-clock TIMER0 microseconds so
                    // hold duration stays accurate regardless of render time.
                    let mut ticked = false;
                    while now.wrapping_sub(last_tick_us) >= HOLD_TICK_US {
                        last_tick_us = last_tick_us.wrapping_add(HOLD_TICK_US);
                        let _ = tracker.event(UiEvent::Tick);
                        ticked = true;
                    }
                    if ticked {
                        let (progress, _) = tracker.hold_progress();
                        if progress > rendered_hold_ticks {
                            if let Some(action) = hold_action {
                                if let Some(bounds) = hold_bar_bounds(action) {
                                    draw_shared_progress_to_lcd(
                                        &mut display,
                                        &mut lcd_dma,
                                        rendered_hold_ticks,
                                        progress,
                                        bounds,
                                        || {
                                            #[cfg(feature = "debug")]
                                            usb_dev.poll(&mut serial);
                                            #[cfg(not(feature = "debug"))]
                                            usb_dev.poll();
                                        },
                                    );
                                }
                            }
                            rendered_hold_ticks = progress;
                        }
                    }
                } else {
                    hold_action = action_at_for_app(&app, point.x, point.y);
                    if hold_action.is_some() {
                        last_touch = (point.x, point.y);
                        last_tick_us = now;
                        let _ = tracker.event(UiEvent::TouchDown {
                            x: last_touch.0,
                            y: last_touch.1,
                        });
                        was_touched = true;
                        rendered_hold_ticks = 0;
                    }
                }
            }
        } else if was_touched {
            release_misses = release_misses.saturating_add(1);
        }

        // Require two consecutive empty polls (or an explicit CST816D Up event)
        // to debounce transient I2C drop-outs during long presses.
        if was_touched && release_misses >= 2 {
            was_touched = false;
            release_misses = 0;
            let action = hold_action;
            let mut redraw_screen = false;
            if let Some(gesture) = tracker.event(UiEvent::TouchUp {
                x: last_touch.0,
                y: last_touch.1,
            }) {
                // A hold that drifted off the sign button must not sign.
                let signing_off_button = matches!(action, Some(HoldAction::Sign))
                    && gesture.gesture == Gesture::Hold
                    && !in_button(last_touch.0, last_touch.1, REVIEW_SIGN_BUTTON);

                let effect = if signing_off_button {
                    Effect::None
                } else {
                    dispatch(&mut app, &mut entropy, &mut store, action, gesture.gesture)
                };
                redraw_screen = effect.needs_redraw();

                match effect {
                    Effect::RestartDevice => {
                        hal::reboot::reboot(
                            hal::reboot::RebootKind::Normal,
                            hal::reboot::RebootArch::Normal,
                        );
                    }
                    // Paint the "Deriving" screen before the blocking
                    // derivation so the wait is not a frozen frame.
                    Effect::RenderThenDerive => {
                        render_shared_to_lcd(
                            &mut display,
                            &mut lcd_dma,
                            &fonts,
                            &app,
                            None,
                            0,
                            || {
                                #[cfg(feature = "debug")]
                                usb_dev.poll(&mut serial);
                                #[cfg(not(feature = "debug"))]
                                usb_dev.poll();
                            },
                        );
                        finish_derivation(&mut app, &mut entropy, &mut store);
                    }
                    Effect::RenderThenSign => {
                        render_shared_to_lcd(
                            &mut display,
                            &mut lcd_dma,
                            &fonts,
                            &app,
                            None,
                            0,
                            || {
                                #[cfg(feature = "debug")]
                                usb_dev.poll(&mut serial);
                                #[cfg(not(feature = "debug"))]
                                usb_dev.poll();
                            },
                        );
                        match app.sign_after_hold(true) {
                            Ok(signed) => {
                                #[cfg(feature = "debug")]
                                serial_debug::log_signed_psbt(
                                    &mut usb_dev,
                                    &mut serial,
                                    &mut timer,
                                    &signed.bytes,
                                    &signed.taproot_debug,
                                );
                                #[cfg(not(feature = "debug"))]
                                let _ = signed;
                            }
                            Err(picosigner::app::AppError::Wallet(error)) => {
                                #[cfg(feature = "debug")]
                                serial_debug::log_signing_error(
                                    &mut usb_dev,
                                    &mut serial,
                                    &mut timer,
                                    &error,
                                );
                                #[cfg(not(feature = "debug"))]
                                let _ = error;
                                app.navigate(Screen::Review);
                            }
                            Err(_) => app.navigate(Screen::Review),
                        }
                    }
                    // The scan screen owns the camera; the loop above picks it
                    // up from the app state on the next pass.
                    Effect::BeginScan | Effect::BeginSeedQrScan => {}
                    Effect::CycleBrightness => {
                        backlight_level = (backlight_level + 1) % BACKLIGHT_DUTY.len();
                        backlight
                            .set_duty_cycle(BACKLIGHT_DUTY[backlight_level])
                            .unwrap();
                    }
                    // Leaving a QR screen returns the backlight to its floor.
                    Effect::DimBacklight => {
                        if backlight_level != 0 {
                            backlight_level = 0;
                            backlight
                                .set_duty_cycle(BACKLIGHT_DUTY[backlight_level])
                                .unwrap();
                        }
                    }
                    Effect::Redraw | Effect::None => {}
                }
            }
            if redraw_screen {
                render_shared_to_lcd(&mut display, &mut lcd_dma, &fonts, &app, None, 0, || {
                    #[cfg(feature = "debug")]
                    usb_dev.poll(&mut serial);
                    #[cfg(not(feature = "debug"))]
                    usb_dev.poll();
                });
            } else if let Some(bounds) = action.and_then(hold_bar_bounds) {
                // TouchUp consumes the gesture state. Any release short of the
                // hold threshold clears only the progress-bar row strip.
                reset_shared_hold_to_lcd(&mut display, &mut lcd_dma, bounds, || {
                    #[cfg(feature = "debug")]
                    usb_dev.poll(&mut serial);
                    #[cfg(not(feature = "debug"))]
                    usb_dev.poll();
                });
            }
            hold_action = None;
            rendered_hold_ticks = 0;
        }

        // Responsive 10 ms cadence while polling USB every 1 ms and waking
        // early if a new touch edge arrives on GPIO29.
        for _ in 0..10 {
            #[cfg(feature = "debug")]
            usb_dev.poll(&mut serial);
            #[cfg(not(feature = "debug"))]
            usb_dev.poll();
            if !was_touched && touch_irq.interrupt_status(Interrupt::EdgeLow) {
                break;
            }
            timer.delay_ms(1);
        }
    }
}

fn poll_scan_touch<Touch: TouchPoller>(
    touch: &mut Touch,
    scan_touch_active: &mut bool,
    scan_last_touch: &mut (u16, u16),
    scan_tracker: &mut TouchTracker,
    cancelled: &mut bool,
    zoom_toggled: &mut bool,
) {
    match touch.poll_point() {
        None if *scan_touch_active => {
            *scan_touch_active = false;
            if let Some(event) = scan_tracker.event(UiEvent::TouchUp {
                x: scan_last_touch.0,
                y: scan_last_touch.1,
            }) {
                match event.gesture {
                    Gesture::SwipeRight => *cancelled = true,
                    Gesture::Tap if point_in_u16_button(event.x, event.y, SCAN_CANCEL_BUTTON) => {
                        *cancelled = true;
                    }
                    Gesture::Tap if point_in_u16_button(event.x, event.y, SCAN_ZOOM_BUTTON) => {
                        *zoom_toggled = true;
                    }
                    _ => {}
                }
            }
        }
        None => {}
        Some(point) if !*scan_touch_active => {
            *scan_touch_active = true;
            *scan_last_touch = (point.x, point.y);
            let _ = scan_tracker.event(UiEvent::TouchDown {
                x: point.x,
                y: point.y,
            });
        }
        Some(point) => *scan_last_touch = (point.x, point.y),
    }
}

fn render_shared_to_lcd<CH: hal::dma::SingleChannel>(
    display: &mut Lcd,
    lcd_dma: &mut Option<CH>,
    fonts: &Fonts,
    app: &AppState,
    hold_action: Option<HoldAction>,
    hold_ticks: u16,
    poll_usb: impl FnMut(),
) {
    let display_frame = unsafe { frame_mut() };
    let mut target = PortraitFrame(display_frame);
    draw_shared_app(&mut target, fonts, app, hold_action, hold_ticks);
    drop(target);
    send_frame_dma16(display, lcd_dma, poll_usb);
}

fn draw_shared_progress_to_lcd<CH: hal::dma::SingleChannel>(
    display: &mut Lcd,
    lcd_dma: &mut Option<CH>,
    previous: u16,
    current: u16,
    bounds: (i32, i32, u32, u32),
    poll_usb: impl FnMut(),
) {
    let display_frame = unsafe { frame_mut() };
    let mut target = PortraitFrame(display_frame);
    shared_draw_hold_bar_progress(&mut target, previous, current, bounds);
    drop(target);
    send_rows_dma16(
        display,
        lcd_dma,
        bounds.1.max(0) as u16,
        bounds.3 as u16,
        poll_usb,
    );
}

fn reset_shared_hold_to_lcd<CH: hal::dma::SingleChannel>(
    display: &mut Lcd,
    lcd_dma: &mut Option<CH>,
    bounds: (i32, i32, u32, u32),
    poll_usb: impl FnMut(),
) {
    let display_frame = unsafe { frame_mut() };
    let mut target = PortraitFrame(display_frame);
    shared_reset_hold_bar(&mut target, bounds);
    drop(target);
    send_rows_dma16(
        display,
        lcd_dma,
        bounds.1.max(0) as u16,
        bounds.3 as u16,
        poll_usb,
    );
}
