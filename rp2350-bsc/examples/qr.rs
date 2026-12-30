#![no_std]
#![no_main]

extern crate alloc;

use embedded_hal::{delay::DelayNs, digital::InputPin, pwm::SetDutyCycle};
use fugit::RateExtU32;
use hal::{
    clocks::Clock,
    dma::{single_buffer, DMAExt},
    gpio::{FunctionPio0, Interrupt},
    pio::{Buffers, PIOBuilder, PIOExt, ShiftDirection},
};
use heapless::Vec as FixedVec;
use picosigner as _;
use picosigner::{
    heap,
    ui::{
        draw_qr_result, draw_scan_overlay, in_button, point_in_u16_button, Fonts,
        QR_RESULT_CANCEL_BUTTON, QR_RESULT_CONFIRM_BUTTON, SCAN_CANCEL_BUTTON, SCAN_ZOOM_BUTTON,
    },
};
use picosigner_qr::{CameraScanViews, Luma8View, QuircDecoder, CAMERA_QR_PAYLOAD_CAPACITY};
use picosigner_ui::{Gesture, GestureConfig, TouchTracker, UiEvent};
#[cfg(not(feature = "3inch"))]
use rp2350_bsc::Cst816d;
#[cfg(feature = "3inch")]
use rp2350_bsc::Ft6336u;
use rp2350_bsc::{
    framebuffer::{
        frame_mut, luma_slot, send_frame_dma16, send_rows_dma16, stream_band_dma16,
        stream_luma_preview_dma16, CameraLumaDmaTarget, PortraitFrame,
    },
    CameraExposure, CameraFormat, Orientation, Ov5640, SensorZoom, TouchPoint, CAMERA_SCAN_HEIGHT,
    CAMERA_SCAN_WIDTH, DISPLAY_HEIGHT, DISPLAY_WIDTH,
};
use rp235x_hal as hal;

#[link_section = ".start_block"]
#[used]
pub static IMAGE_DEF: hal::block::ImageDef = hal::block::ImageDef::secure_exe();

const XTAL_FREQ_HZ: u32 = 12_000_000;

// Select General for an exposure-only comparison with the original settings.
const QR_EXPOSURE: CameraExposure = CameraExposure::Screen;
const BACKLIGHT_DUTY: u16 = 80;
const SCAN_PREVIEW_ROWS: usize = 256;
const SCAN_TOUCH_POLL_US: u32 = 10_000;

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

trait TouchPoller {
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

fn wait_for_result_ack<Touch, D>(touch: &mut Touch, timer: &mut hal::Timer<D>)
where
    Touch: TouchPoller,
    D: hal::timer::TimerDevice,
{
    let mut released = false;
    loop {
        match touch.poll_point() {
            None => released = true,
            Some(point)
                if released
                    && (in_button(point.x, point.y, QR_RESULT_CANCEL_BUTTON)
                        || in_button(point.x, point.y, QR_RESULT_CONFIRM_BUTTON)) =>
            {
                return;
            }
            _ => {}
        }
        timer.delay_ms(20);
    }
}

fn poll_diag_touch<Touch: TouchPoller>(
    touch: &mut Touch,
    scan_touch_active: &mut bool,
    scan_last_touch: &mut (u16, u16),
    scan_tracker: &mut TouchTracker,
    zoom_toggled: &mut bool,
    reset_decoder: &mut bool,
) {
    match touch.poll_point() {
        None if *scan_touch_active => {
            *scan_touch_active = false;
            if let Some(event) = scan_tracker.event(UiEvent::TouchUp {
                x: scan_last_touch.0,
                y: scan_last_touch.1,
            }) {
                match event.gesture {
                    Gesture::Tap if point_in_u16_button(event.x, event.y, SCAN_ZOOM_BUTTON) => {
                        *zoom_toggled = true;
                    }
                    Gesture::Tap if point_in_u16_button(event.x, event.y, SCAN_CANCEL_BUTTON) => {
                        *reset_decoder = true;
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

#[hal::entry]
fn main() -> ! {
    unsafe { heap::init() };
    let fonts = Fonts::load();

    let mut pac = hal::pac::Peripherals::take().unwrap();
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
    #[cfg(not(feature = "3inch"))]
    let backlight = {
        let backlight_pwm = &mut pwm_slices.pwm7;
        backlight_pwm.set_div_int(1);
        backlight_pwm.set_top(BACKLIGHT_DUTY);
        backlight_pwm.enable();
        let backlight = &mut backlight_pwm.channel_b;
        backlight.output_to(pins.gpio15);
        backlight
    };
    #[cfg(feature = "3inch")]
    let backlight = {
        let backlight_pwm = &mut pwm_slices.pwm3;
        backlight_pwm.set_div_int(1);
        backlight_pwm.set_top(BACKLIGHT_DUTY);
        backlight_pwm.enable();
        let backlight = &mut backlight_pwm.channel_a;
        backlight.output_to(pins.gpio22);
        backlight
    };

    let xclk_pwm = &mut pwm_slices.pwm5;
    xclk_pwm.set_div_int(1);
    xclk_pwm.set_top(5);
    xclk_pwm.enable();
    let xclk = &mut xclk_pwm.channel_b;
    xclk.output_to(pins.gpio11);
    xclk.set_duty_cycle(3).unwrap();
    timer.delay_ms(50);

    let mut display = picosigner::init_display!(
        pac,
        pins,
        delay: &mut timer,
        freq: clocks.peripheral_clock.freq(),
        orientation: Orientation::PortraitTouchAligned,
    );
    backlight.set_duty_cycle(BACKLIGHT_DUTY).unwrap();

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
    camera.init(&mut timer).unwrap();
    camera.set_output_format(CameraFormat::Yuv422).unwrap();
    camera.set_mirror(true).unwrap();
    camera.set_fast_frame_timing(true, &mut timer).unwrap();
    camera.set_zoom_with_fast_vts(SensorZoom::X1).unwrap();
    camera.set_exposure(QR_EXPOSURE).unwrap();
    let _ = camera.set_screen_gain_limit(true);
    camera.set_test_pattern(false).unwrap();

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
    let (mut capture_sm, mut camera_rx, _camera_tx) = PIOBuilder::from_installed_program(installed)
        .in_pin_base(0)
        .in_shift_direction(ShiftDirection::Right)
        .push_threshold(32)
        .autopush(true)
        .buffers(Buffers::OnlyRx)
        .clock_divisor_fixed_point(1, 0)
        .build(sm0);
    capture_sm.set_pindirs((0..=10).map(|pin| (pin, hal::pio::PinDir::Input)));
    capture_sm.clear_fifos();

    let dma = pac.DMA.split(&mut pac.RESETS);
    let mut camera_dma = dma.ch0;
    let mut lcd_dma = Some(dma.ch1);
    let mut decoder =
        QuircDecoder::<CAMERA_SCAN_WIDTH, CAMERA_SCAN_HEIGHT, CAMERA_QR_PAYLOAD_CAPACITY>::new();
    let mut sensor_zoom = SensorZoom::X1;
    let mut scan_views = CameraScanViews::default();
    let mut scan_touch_active = false;
    let mut scan_last_touch = (0u16, 0u16);
    let mut scan_last_poll_us = timer.get_counter_low();
    let mut scan_tracker = TouchTracker::new(GestureConfig::default());
    let mut zoom_toggled = false;
    let mut reset_decoder = false;

    loop {
        // Paint the bottom overlay bar before arming double-buffered capture.
        {
            let display_frame = unsafe { frame_mut() };
            let mut target = PortraitFrame(display_frame);
            draw_scan_overlay(
                &mut target,
                &fonts,
                sensor_zoom.factor(),
                (0, 0),
                picosigner::icons::BitcoinIcon::Cross,
            );
        }
        send_rows_dma16(
            &mut display,
            &mut lcd_dma,
            SCAN_PREVIEW_ROWS as u16,
            (DISPLAY_HEIGHT - SCAN_PREVIEW_ROWS) as u16,
            || {},
        );
        let mut rendered_zoom = sensor_zoom;

        // Capture initial frame into slot 0.
        let mut ready_slot = 0usize;
        let (running, transfer) = start_luma_capture(
            capture_sm,
            capture_origin,
            camera_dma,
            camera_rx,
            ready_slot,
        );
        let (ch, rx, _) = transfer.wait();
        capture_sm = running.stop();
        camera_dma = ch;
        camera_rx = rx;

        let mut decoded_payload = FixedVec::<u8, CAMERA_QR_PAYLOAD_CAPACITY>::new();

        while decoded_payload.is_empty() {
            if zoom_toggled {
                zoom_toggled = false;
                let next_zoom = sensor_zoom.toggle();
                if camera.set_zoom_with_fast_vts(next_zoom).is_ok() {
                    sensor_zoom = next_zoom;
                }
            }
            if reset_decoder {
                reset_decoder = false;
                decoder = QuircDecoder::new();
                scan_views = CameraScanViews::default();
            }

            let back_slot = 1 - ready_slot;
            let (running_sm, bg_transfer) =
                start_luma_capture(capture_sm, capture_origin, camera_dma, camera_rx, back_slot);

            let luma = unsafe { luma_slot(ready_slot) };
            stream_luma_preview_dma16(&mut display, &mut lcd_dma, luma, SCAN_PREVIEW_ROWS, || {
                let now = timer.get_counter_low();
                if (scan_touch_active || touch_irq_pending(&mut touch_irq))
                    && now.wrapping_sub(scan_last_poll_us) >= SCAN_TOUCH_POLL_US
                {
                    scan_last_poll_us = now;
                    poll_diag_touch(
                        &mut touch,
                        &mut scan_touch_active,
                        &mut scan_last_touch,
                        &mut scan_tracker,
                        &mut zoom_toggled,
                        &mut reset_decoder,
                    );
                }
            });

            scan_views.scan_single(false, |centered_zoom| {
                if let Ok(view) = Luma8View::<CAMERA_SCAN_WIDTH, CAMERA_SCAN_HEIGHT>::new(
                    luma,
                    DISPLAY_WIDTH,
                    DISPLAY_HEIGHT,
                    centered_zoom,
                ) {
                    if let Ok((Some(payload), _)) =
                        decoder.decode_luma8_view_with_timing(&view, || 0)
                    {
                        let _ = decoded_payload.extend_from_slice(payload.0);
                        return true;
                    }
                }
                false
            });

            if decoded_payload.is_empty() && sensor_zoom != rendered_zoom {
                rendered_zoom = sensor_zoom;
                stream_band_dma16(
                    &mut display,
                    &mut lcd_dma,
                    SCAN_PREVIEW_ROWS as u16,
                    (DISPLAY_HEIGHT - SCAN_PREVIEW_ROWS) as u16,
                    |strip| {
                        draw_scan_overlay(
                            strip,
                            &fonts,
                            sensor_zoom.factor(),
                            (0, 0),
                            picosigner::icons::BitcoinIcon::Cross,
                        );
                    },
                    || {},
                );
            }

            if !decoded_payload.is_empty() {
                capture_sm = running_sm.stop();
                let (ch, rx, _) = bg_transfer.abort();
                camera_dma = ch;
                camera_rx = rx;
            } else {
                while !bg_transfer.is_done() {
                    let now = timer.get_counter_low();
                    if (scan_touch_active || touch_irq_pending(&mut touch_irq))
                        && now.wrapping_sub(scan_last_poll_us) >= SCAN_TOUCH_POLL_US
                    {
                        scan_last_poll_us = now;
                        poll_diag_touch(
                            &mut touch,
                            &mut scan_touch_active,
                            &mut scan_last_touch,
                            &mut scan_tracker,
                            &mut zoom_toggled,
                            &mut reset_decoder,
                        );
                    }
                    core::hint::spin_loop();
                }
                let (ch, rx, _) = bg_transfer.wait();
                capture_sm = running_sm.stop();
                camera_dma = ch;
                camera_rx = rx;
                ready_slot = back_slot;
            }
        }

        let display_frame = unsafe { frame_mut() };
        {
            let mut target = PortraitFrame(display_frame);
            draw_qr_result(&mut target, &fonts, &decoded_payload);
        }
        send_frame_dma16(&mut display, &mut lcd_dma, || {});
        wait_for_result_ack(&mut touch, &mut timer);
        scan_touch_active = true;
    }
}

#[link_section = ".bi_entries"]
#[used]
pub static PICOTOOL_ENTRIES: [hal::binary_info::EntryAddr; 5] = [
    hal::binary_info::rp_cargo_bin_name!(),
    hal::binary_info::rp_cargo_version!(),
    hal::binary_info::rp_program_description!(c"OV5640 QR scanner"),
    hal::binary_info::rp_cargo_homepage_url!(),
    hal::binary_info::rp_program_build_attribute!(),
];
