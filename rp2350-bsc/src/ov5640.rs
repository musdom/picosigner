//! Minimal OV5640 RGB565 setup for the Waveshare RP2350-Touch-LCD-2.

use embedded_hal::{delay::DelayNs, i2c::I2c};

const ADDRESS: u8 = 0x3c;

/// Clock and frame-timing registers reported by [`Ov5640::read_clock_timing`].
///
/// 0x3034-0x3037 are the PLL chain, 0x3108 the system root dividers, 0x3824 the
/// manual DVP PCLK divider, 0x460c its enable bit, 0x380c-0x380f HTS/VTS, and
/// 0x3a02/0x3a03 the AEC maximum exposure in lines.
pub const CLOCK_TIMING_REGISTERS: [u16; 14] = [
    0x3034, 0x3035, 0x3036, 0x3037, 0x3108, 0x3824, 0x460c, 0x380c, 0x380d, 0x380e, 0x380f, 0x3a02,
    0x3a03, 0x3008,
];
const DELAY: u16 = 0xffff;

// Waveshare's portrait setup reads this centered 1440 x 1920 sensor window
// before scaling it to the 240 x 320 DVP output.
const WIDE_X_START: u16 = 352;
const WIDE_Y_START: u16 = 26;
const WIDE_X_END: u16 = 1792;
const WIDE_Y_END: u16 = 1946;

// Halving both source dimensions makes the OV5640 scaler produce a centered
// 2x digital zoom without increasing the DVP output size or data volume.
const ZOOM_2X_X_START: u16 = 712;
const ZOOM_2X_Y_START: u16 = 506;
const ZOOM_2X_X_END: u16 = 1432;
const ZOOM_2X_Y_END: u16 = 1466;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SensorZoom {
    X1,
    X2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CameraExposure {
    /// Waveshare brightness thresholds and uniform exposure metering.
    General,
    /// Lower brightness target and center-weighted metering for displayed QR codes.
    Screen,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CameraFormat {
    /// 16-bit RGB565 (`{R4:0, G5:3}`, `{G2:0, B4:0}`).
    Rgb565,
    /// 16-bit YUV422 (`Y0, U0, Y1, V0...`) for Y-only 8-bit luma capture.
    Yuv422,
}

impl SensorZoom {
    pub const fn factor(self) -> u8 {
        match self {
            Self::X1 => 1,
            Self::X2 => 2,
        }
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::X1 => Self::X2,
            Self::X2 => Self::X1,
        }
    }
}

#[derive(Debug)]
pub enum Error<E> {
    Bus(E),
    WrongChipId(u16),
}

pub struct Ov5640<I2C> {
    i2c: I2C,
}

impl<I2C> Ov5640<I2C>
where
    I2C: I2c,
{
    pub fn new(i2c: I2C) -> Self {
        Self { i2c }
    }

    /// Configures 240 x 320 RGB565 output using Waveshare's register sequence.
    pub fn init(&mut self, delay: &mut impl DelayNs) -> Result<(), Error<I2C::Error>> {
        let id = (u16::from(self.read(0x300a)?) << 8) | u16::from(self.read(0x300b)?);
        if id != 0x5640 {
            return Err(Error::WrongChipId(id));
        }

        for &(register, value) in SENSOR_DEFAULT_REGS {
            if register == DELAY {
                delay.delay_ms(u32::from(value));
            } else {
                self.write(register, value as u8)?;
            }
        }

        self.write_pair(0x3800, WIDE_X_START, WIDE_Y_START)?;
        self.write_pair(0x3804, WIDE_X_END, WIDE_Y_END)?;
        self.write_pair(0x3808, 240, 320)?;
        self.write_pair(0x380c, 2592, 1944)?;
        self.write_pair(0x3810, 16, 14)?;

        let isp_control = self.read(0x5001)? | 0x20;
        self.write(0x5001, isp_control)?;
        delay.delay_ms(50);

        for &(register, value) in &[
            (0x3820, 0x01),
            (0x3821, 0x00),
            (0x4514, 0xaa),
            (0x4520, 0x0b),
            (0x3814, 0x31),
            (0x3815, 0x31),
        ] {
            self.write(register, value)?;
        }
        delay.delay_ms(50);

        for &(register, value) in &[
            (0x3039, 0x00),
            (0x3034, 0x1a),
            (0x3035, 0x11),
            // Keep Waveshare's proven PLL multiplier. Raising this also raises
            // PCLK; doubling it made the PIO sampler miss byte edges and
            // corrupted captured frames.
            (0x3036, 0x0b),
            (0x3037, 0x01),
            (0x3108, 0x16),
            (0x3824, 0x04),
            (0x460c, 0x22),
            (0x3103, 0x13),
        ] {
            self.write(register, value)?;
        }
        delay.delay_ms(50);

        self.write(0x501f, 0x01)?;
        self.write(0x4300, 0x61)?;
        delay.delay_ms(50);
        Ok(())
    }

    /// Selects a centered sensor crop while retaining 240 x 320 output.
    ///
    /// This zoom happens before the OV5640's scaler, so it preserves more
    /// source detail than cropping the already-scaled DVP frame on the RP2350.
    /// It does not change the output buffer size or external pixel-clock rate.
    pub fn set_zoom(&mut self, zoom: SensorZoom) -> Result<(), Error<I2C::Error>> {
        let (x_start, y_start, x_end, y_end) = match zoom {
            SensorZoom::X1 => (WIDE_X_START, WIDE_Y_START, WIDE_X_END, WIDE_Y_END),
            SensorZoom::X2 => (
                ZOOM_2X_X_START,
                ZOOM_2X_Y_START,
                ZOOM_2X_X_END,
                ZOOM_2X_Y_END,
            ),
        };

        self.write_pair(0x3800, x_start, y_start)?;
        self.write_pair(0x3804, x_end, y_end)
    }

    /// Selects a centered sensor crop and tightens `VTS` / AEC max exposure
    /// for 2x zoom, where the active subsampled readout is only ~480 lines.
    pub fn set_zoom_with_fast_vts(&mut self, zoom: SensorZoom) -> Result<(), Error<I2C::Error>> {
        self.set_zoom(zoom)?;
        let (vts, max_exp) = match zoom {
            SensorZoom::X1 => (996u16, 984u16),
            SensorZoom::X2 => (520u16, 508u16),
        };
        self.write_pair(0x380c, 2592, vts)?;
        self.write(0x3a02, (max_exp >> 8) as u8)?;
        self.write(0x3a03, max_exp as u8)?;
        self.write(0x3a14, (max_exp >> 8) as u8)?;
        self.write(0x3a15, max_exp as u8)
    }

    /// Switches the OV5640 ISP/DVP output format (`0x501f` and `0x4300`).
    ///
    /// Both formats transmit 2 bytes per pixel on the DVP bus, so PCLK and
    /// line timing stay unchanged. `Yuv422` (`0x4300 = 0x30`) outputs
    /// `Y0, U0, Y1, V0...` per OV5640 datasheet Table 6-5.
    pub fn set_output_format(&mut self, format: CameraFormat) -> Result<(), Error<I2C::Error>> {
        match format {
            CameraFormat::Rgb565 => {
                self.write(0x501f, 0x01)?;
                self.write(0x4300, 0x61)
            }
            CameraFormat::Yuv422 => {
                self.write(0x501f, 0x00)?;
                self.write(0x4300, 0x30)
            }
        }
    }

    /// Enables or disables horizontal mirroring in the OV5640 ISP and sensor
    /// (`0x3821` bits `[2:1]`, per OV5640 datasheet Table 7-7).
    ///
    /// Mirroring in the sensor aligns DVP rows with `Orientation::PortraitTouchAligned`
    /// at zero CPU cost.
    pub fn set_mirror(&mut self, enabled: bool) -> Result<(), Error<I2C::Error>> {
        self.write(0x3821, if enabled { 0x06 } else { 0x00 })
    }

    /// Enters or exits software standby (`0x3008`: `0x42` standby, `0x02` stream).
    /// Preserves configured sensor registers while idling outside scan screens.
    pub fn set_standby(&mut self, standby: bool) -> Result<(), Error<I2C::Error>> {
        self.write(0x3008, if standby { 0x42 } else { 0x02 })
    }

    /// Limits maximum analog gain (`0x3a18/0x3a19`) to reduce edge noise on
    /// backlit displays when `low_noise` is true (`0x0078` ~7.5x vs default
    /// `0x00f8` ~15.5x).
    pub fn set_screen_gain_limit(&mut self, low_noise: bool) -> Result<(), Error<I2C::Error>> {
        self.write(0x3a18, 0x00)?;
        self.write(0x3a19, if low_noise { 0x78 } else { 0xf8 })
    }

    /// Selects automatic exposure settings without changing frame timing,
    /// white balance, gain limits, or image processing.
    ///
    /// Register meanings: OV5640 datasheet sections 4.5.2 and 4.6.1.4.
    /// https://files.waveshare.com/upload/d/da/OV5640_DataSheet.pdf
    /// Screen is an initial tuning profile that needs validation on hardware.
    pub fn set_exposure(&mut self, profile: CameraExposure) -> Result<(), Error<I2C::Error>> {
        // Keep exposure and gain automatic, preserving the other control bits.
        let manual = self.read(0x3503)?;
        self.write(0x3503, manual & !0x03)?;
        // Night mode can lengthen exposure across frames. Both profiles keep
        // it disabled (also the sensor reset default); retain anti-banding bits.
        let aec = self.read(0x3a00)?;
        self.write(0x3a00, aec & !0x04)?;

        // Inner stability band, fast convergence limits, and outer stability
        // band. General reproduces SENSOR_DEFAULT_REGS, including hysteresis.
        let thresholds = match profile {
            CameraExposure::General => [0x30, 0x28, 0x60, 0x30, 0x26, 0x14],
            CameraExposure::Screen => [0x24, 0x1c, 0x48, 0x28, 0x18, 0x0e],
        };
        for (register, value) in [0x3a0f, 0x3a10, 0x3a11, 0x3a1b, 0x3a1e, 0x3a1f]
            .into_iter()
            .zip(thresholds)
        {
            self.write(register, value)?;
        }

        // Sixteen metering zones in a 4x4 grid, two weights per register.
        // Give each of the middle four zones weight 8, and the periphery 1.
        // Keeping the outer zones nonzero still accommodates off-center codes.
        let weights = match profile {
            CameraExposure::General => [0x11; 8],
            CameraExposure::Screen => [0x11, 0x11, 0x81, 0x18, 0x81, 0x18, 0x11, 0x11],
        };
        for (offset, value) in weights.into_iter().enumerate() {
            self.write(0x5688 + offset as u16, value)?;
        }
        Ok(())
    }

    /// Enables or disables the sensor's static color-bar test pattern.
    pub fn set_test_pattern(&mut self, enabled: bool) -> Result<(), Error<I2C::Error>> {
        self.write(0x503d, if enabled { 0x80 } else { 0x00 })
    }

    /// Doubles PCLK to halve the frame readout period.
    ///
    /// The PLL multiplier is doubled (0x3036 0x0b -> 0x16) while the manual DVP
    /// divider stays at 4, taking PCLK from 17.19 MHz to 34.38 MHz and the frame
    /// period from ~150 ms to ~75 ms:
    ///
    /// ```text
    /// XCLK 25 MHz * mult / sysdiv / root(4) / dvp = PCLK
    /// frame = HTS(2592) * VTS / PCLK
    /// ```
    ///
    /// This requires the tightened PIO capture loop (autopush, no explicit
    /// `push block`). The earlier version of this method also doubled the DVP
    /// divider to 0x08, which cancelled the multiplier exactly and left PCLK
    /// unchanged at 17.19 MHz — it was a no-op despite its name.
    ///
    /// At 34.38 MHz the PIO has ~13.3 ns of slack against a 14.5 ns PCLK
    /// half-period. That is a narrow margin: if frames come back torn or
    /// skewed, disable this first.
    pub fn set_fast_frame_timing(
        &mut self,
        enabled: bool,
        delay: &mut impl DelayNs,
    ) -> Result<(), Error<I2C::Error>> {
        // The init table ends with 0x3008 = 0x02, which takes the sensor out of
        // software standby, so by this point it is already streaming. Writing a
        // new PLL multiplier while streaming does not relock the PLL and the
        // change is silently ignored — the reason an earlier version of this
        // method appeared to do nothing. Drop back into standby around the
        // clock writes and let the PLL settle before streaming again.
        self.write(0x3008, 0x42)?;
        if enabled {
            // Keep the DVP divider at Waveshare's value so the doubled PLL
            // multiplier actually reaches PCLK.
            self.write(0x3824, 0x04)?;
            self.write(0x3036, 0x16)?;
        } else {
            // Lower the PLL first before restoring Waveshare's PCLK divider.
            self.write(0x3036, 0x0b)?;
            self.write(0x3824, 0x04)?;
        }
        self.write(0x3008, 0x02)?;
        delay.delay_ms(50);
        Ok(())
    }

    /// Halves the vertical frame period (VTS) for roughly 2x sensor FPS.
    ///
    /// The 1440 x 1920 window is read out with 2x subsampling (0x3814/0x3815),
    /// so the effective vertical readout is ~960 lines; VTS 996 leaves margin
    /// while staying above the AEC exposure limit of 984 lines (0x3a02/0x3a03),
    /// which therefore needs no adjustment. HTS remains at the proven 2592.
    /// Needs bench validation; disable if frames come back corrupted.
    pub fn set_fast_frame_period(&mut self, enabled: bool) -> Result<(), Error<I2C::Error>> {
        self.write_pair(0x380c, 2592, if enabled { 996 } else { 1944 })
    }

    /// Registers that determine PCLK and the frame period, for diagnostics.
    ///
    /// Returned in the order of [`CLOCK_TIMING_REGISTERS`]. Reading these back
    /// is the only reliable way to tell what the sensor is actually running:
    /// writes to the clock path are silently ignored while the sensor is
    /// streaming, so a write returning `Ok` does not mean it took effect.
    pub fn read_clock_timing(
        &mut self,
    ) -> Result<[u8; CLOCK_TIMING_REGISTERS.len()], Error<I2C::Error>> {
        let mut out = [0u8; CLOCK_TIMING_REGISTERS.len()];
        for (slot, register) in out.iter_mut().zip(CLOCK_TIMING_REGISTERS) {
            *slot = self.read(register)?;
        }
        Ok(out)
    }

    fn write_pair(
        &mut self,
        register: u16,
        first: u16,
        second: u16,
    ) -> Result<(), Error<I2C::Error>> {
        self.write(register, (first >> 8) as u8)?;
        self.write(register + 1, first as u8)?;
        self.write(register + 2, (second >> 8) as u8)?;
        self.write(register + 3, second as u8)
    }

    fn write(&mut self, register: u16, value: u8) -> Result<(), Error<I2C::Error>> {
        self.i2c
            .write(ADDRESS, &[(register >> 8) as u8, register as u8, value])
            .map_err(Error::Bus)
    }

    fn read(&mut self, register: u16) -> Result<u8, Error<I2C::Error>> {
        let mut value = [0];
        self.i2c
            .write_read(
                ADDRESS,
                &[(register >> 8) as u8, register as u8],
                &mut value,
            )
            .map_err(Error::Bus)?;
        Ok(value[0])
    }
}

// This table is intentionally kept aligned with Waveshare's C/02-CAM OV5640
// setup. DELAY entries contain milliseconds instead of register values.
const SENSOR_DEFAULT_REGS: &[(u16, u16)] = &[
    (0x3008, 0x82),
    (DELAY, 10),
    (0x3008, 0x42),
    (0x3103, 0x13),
    (0x3017, 0xff),
    (0x3018, 0xff),
    (0x302c, 0xc3),
    // PCLK active high, gated outside active HREF, VSYNC active high. Gating
    // makes every PCLK edge presented to PIO correspond to valid image data.
    (0x4740, 0x25),
    (0x4713, 0x02),
    (0x5001, 0x83),
    (0x3000, 0x20),
    (DELAY, 10),
    (0x3002, 0x1c),
    (0x3004, 0xff),
    (0x3006, 0xc3),
    (0x5000, 0xa7),
    (0x5001, 0xa3),
    (0x5003, 0x08),
    (0x370c, 0x02),
    (0x3634, 0x40),
    (0x3a02, 0x03),
    (0x3a03, 0xd8),
    (0x3a08, 0x01),
    (0x3a09, 0x27),
    (0x3a0a, 0x00),
    (0x3a0b, 0xf6),
    (0x3a0d, 0x04),
    (0x3a0e, 0x03),
    (0x3a0f, 0x30),
    (0x3a10, 0x28),
    (0x3a11, 0x60),
    (0x3a13, 0x43),
    (0x3a14, 0x03),
    (0x3a15, 0xd8),
    (0x3a18, 0x00),
    (0x3a19, 0xf8),
    (0x3a1b, 0x30),
    (0x3a1e, 0x26),
    (0x3a1f, 0x14),
    (0x3600, 0x08),
    (0x3601, 0x33),
    (0x3c01, 0xa4),
    (0x3c04, 0x28),
    (0x3c05, 0x98),
    (0x3c06, 0x00),
    (0x3c07, 0x08),
    (0x3c08, 0x00),
    (0x3c09, 0x1c),
    (0x3c0a, 0x9c),
    (0x3c0b, 0x40),
    (0x460c, 0x22),
    (0x4001, 0x02),
    (0x4004, 0x02),
    (0x5180, 0xff),
    (0x5181, 0xf2),
    (0x5182, 0x00),
    (0x5183, 0x14),
    (0x5184, 0x25),
    (0x5185, 0x24),
    (0x5186, 0x09),
    (0x5187, 0x09),
    (0x5188, 0x09),
    (0x5189, 0x75),
    (0x518a, 0x54),
    (0x518b, 0xe0),
    (0x518c, 0xb2),
    (0x518d, 0x42),
    (0x518e, 0x3d),
    (0x518f, 0x56),
    (0x5190, 0x46),
    (0x5191, 0xf8),
    (0x5192, 0x04),
    (0x5193, 0x70),
    (0x5194, 0xf0),
    (0x5195, 0xf0),
    (0x5196, 0x03),
    (0x5197, 0x01),
    (0x5198, 0x04),
    (0x5199, 0x12),
    (0x519a, 0x04),
    (0x519b, 0x00),
    (0x519c, 0x06),
    (0x519d, 0x82),
    (0x519e, 0x38),
    (0x5381, 0x1e),
    (0x5382, 0x5b),
    (0x5383, 0x08),
    (0x5384, 0x0a),
    (0x5385, 0x7e),
    (0x5386, 0x88),
    (0x5387, 0x7c),
    (0x5388, 0x6c),
    (0x5389, 0x10),
    (0x538a, 0x01),
    (0x538b, 0x98),
    (0x5300, 0x10),
    (0x5301, 0x10),
    (0x5302, 0x18),
    (0x5303, 0x19),
    (0x5304, 0x10),
    (0x5305, 0x10),
    (0x5306, 0x08),
    (0x5307, 0x16),
    (0x5308, 0x40),
    (0x5309, 0x10),
    (0x530a, 0x10),
    (0x530b, 0x04),
    (0x530c, 0x06),
    (0x5480, 0x01),
    (0x5481, 0x00),
    (0x5482, 0x1e),
    (0x5483, 0x3b),
    (0x5484, 0x58),
    (0x5485, 0x66),
    (0x5486, 0x71),
    (0x5487, 0x7d),
    (0x5488, 0x83),
    (0x5489, 0x8f),
    (0x548a, 0x98),
    (0x548b, 0xa6),
    (0x548c, 0xb8),
    (0x548d, 0xca),
    (0x548e, 0xd7),
    (0x548f, 0xe3),
    (0x5490, 0x1d),
    (0x5580, 0x04),
    (0x5583, 0x40),
    (0x5584, 0x10),
    (0x5586, 0x20),
    (0x5587, 0x00),
    (0x5588, 0x01),
    (0x5589, 0x10),
    (0x558a, 0x00),
    (0x558b, 0xf8),
    (0x501d, 0x40),
    (0x3008, 0x02),
    (0x3c00, 0x04),
    (DELAY, 300),
];

#[cfg(test)]
mod tests {
    use super::*;
    use embedded_hal::i2c::{ErrorKind, ErrorType, Operation};
    use std::{collections::BTreeMap, vec::Vec};

    #[derive(Default)]
    struct SensorBus {
        registers: BTreeMap<u16, u8>,
        writes: Vec<u16>,
        fail_at: Option<u16>,
    }

    impl ErrorType for SensorBus {
        type Error = ErrorKind;
    }

    impl I2c for SensorBus {
        fn transaction(
            &mut self,
            address: u8,
            operations: &mut [Operation<'_>],
        ) -> Result<(), Self::Error> {
            assert_eq!(address, ADDRESS);
            match operations {
                [Operation::Write(bytes)] => {
                    assert_eq!(bytes.len(), 3);
                    let register = u16::from_be_bytes([bytes[0], bytes[1]]);
                    if self.fail_at == Some(register) {
                        return Err(ErrorKind::Other);
                    }
                    self.registers.insert(register, bytes[2]);
                    self.writes.push(register);
                }
                [Operation::Write(bytes), Operation::Read(out)] => {
                    assert_eq!(bytes.len(), 2);
                    assert_eq!(out.len(), 1);
                    let register = u16::from_be_bytes([bytes[0], bytes[1]]);
                    out[0] = self.registers.get(&register).copied().unwrap_or(0);
                }
                _ => panic!("unexpected sensor transaction"),
            }
            Ok(())
        }
    }

    #[test]
    fn screen_exposure_remains_automatic_and_preserves_other_controls() {
        let mut camera = Ov5640::new(SensorBus::default());
        camera.i2c.registers.insert(0x3503, 0xa7);
        camera.i2c.registers.insert(0x3a00, 0x7c);
        camera.set_exposure(CameraExposure::Screen).unwrap();
        // Only manual exposure/gain and night-mode bits may be cleared.
        assert_eq!(camera.i2c.registers[&0x3503], 0xa4);
        assert_eq!(camera.i2c.registers[&0x3a00], 0x78);

        let r = &camera.i2c.registers;
        assert!(r[&0x3a1f] < r[&0x3a1e]);
        assert!(r[&0x3a1e] < r[&0x3a10]);
        assert!(r[&0x3a10] < r[&0x3a0f]);
        assert!(r[&0x3a0f] < r[&0x3a1b]);
        assert!(r[&0x3a1b] < r[&0x3a11]);
        for y in 0..4u16 {
            for x in 0..4u16 {
                let zone = y * 4 + x;
                let weight = (r[&(0x5688 + zone / 2)] >> ((zone % 2) * 4)) & 0xf;
                let center = (1..=2).contains(&x) && (1..=2).contains(&y);
                assert_eq!(weight, if center { 8 } else { 1 });
            }
        }
        // No clock, frame period, exposure duration, gain ceiling, AWB, or ISP
        // writes: the sensor continues adapting to the brightness of the scene.
        assert!(camera.i2c.writes.iter().all(|r| matches!(
            r,
            0x3503 | 0x3a00 | 0x3a0f | 0x3a10 | 0x3a11 | 0x3a1b | 0x3a1e | 0x3a1f | 0x5688..=0x568f
        )));

        camera.set_exposure(CameraExposure::General).unwrap();
        for register in [0x3a0f, 0x3a10, 0x3a11, 0x3a1b, 0x3a1e, 0x3a1f] {
            let original = SENSOR_DEFAULT_REGS
                .iter()
                .find(|(r, _)| *r == register)
                .unwrap()
                .1;
            assert_eq!(camera.i2c.registers[&register], original as u8);
        }
        for register in 0x5688..=0x568f {
            assert_eq!(camera.i2c.registers[&register], 0x11);
        }
    }

    #[test]
    fn exposure_configuration_stops_on_bus_failure() {
        let mut camera = Ov5640::new(SensorBus {
            fail_at: Some(0x3a0f),
            ..SensorBus::default()
        });
        assert!(matches!(
            camera.set_exposure(CameraExposure::Screen),
            Err(Error::Bus(ErrorKind::Other))
        ));
        assert_eq!(camera.i2c.writes, [0x3503, 0x3a00]);
    }

    #[test]
    fn format_mirror_standby_and_zoom_vts_write_expected_registers() {
        let mut camera = Ov5640::new(SensorBus::default());
        camera.set_output_format(CameraFormat::Yuv422).unwrap();
        assert_eq!(camera.i2c.registers[&0x501f], 0x00);
        assert_eq!(camera.i2c.registers[&0x4300], 0x30);

        camera.set_output_format(CameraFormat::Rgb565).unwrap();
        assert_eq!(camera.i2c.registers[&0x501f], 0x01);
        assert_eq!(camera.i2c.registers[&0x4300], 0x61);

        camera.set_mirror(true).unwrap();
        assert_eq!(camera.i2c.registers[&0x3821], 0x06);
        camera.set_mirror(false).unwrap();
        assert_eq!(camera.i2c.registers[&0x3821], 0x00);

        camera.set_standby(true).unwrap();
        assert_eq!(camera.i2c.registers[&0x3008], 0x42);
        camera.set_standby(false).unwrap();
        assert_eq!(camera.i2c.registers[&0x3008], 0x02);

        camera.set_zoom_with_fast_vts(SensorZoom::X2).unwrap();
        assert_eq!(
            (u16::from(camera.i2c.registers[&0x380e]) << 8)
                | u16::from(camera.i2c.registers[&0x380f]),
            520
        );
        assert_eq!(
            (u16::from(camera.i2c.registers[&0x3a02]) << 8)
                | u16::from(camera.i2c.registers[&0x3a03]),
            508
        );

        camera.set_zoom_with_fast_vts(SensorZoom::X1).unwrap();
        assert_eq!(
            (u16::from(camera.i2c.registers[&0x380e]) << 8)
                | u16::from(camera.i2c.registers[&0x380f]),
            996
        );
        assert_eq!(
            (u16::from(camera.i2c.registers[&0x3a02]) << 8)
                | u16::from(camera.i2c.registers[&0x3a03]),
            984
        );
    }
}
