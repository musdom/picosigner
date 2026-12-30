//! Minimal CST816D touch controller support for the Waveshare board.

use embedded_hal::i2c::I2c;

#[cfg(not(feature = "3inch"))]
const ADDRESS: u8 = 0x15;
#[cfg(not(feature = "3inch"))]
const FINGER_NUM: u8 = 0x02;
#[cfg(not(feature = "3inch"))]
const CHIP_ID: u8 = 0xa7;
#[cfg(not(feature = "3inch"))]
const IRQ_PULSE_WIDTH: u8 = 0xed;
#[cfg(not(feature = "3inch"))]
const NORMAL_SCAN_PERIOD: u8 = 0xee;
#[cfg(not(feature = "3inch"))]
const IRQ_CONTROL: u8 = 0xfa;
#[cfg(not(feature = "3inch"))]
const DISABLE_AUTO_SLEEP: u8 = 0xfe;

/// CST816D touch event flag reported in register `0x03` bits `[7:6]`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TouchEvent {
    Down,
    Up,
    Contact,
    Unknown,
}

/// A touch sample with both coordinates and the CST816D event flag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TouchSample {
    pub point: TouchPoint,
    pub event: TouchEvent,
}

/// A touch point in the controller's native portrait coordinate system.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TouchPoint {
    pub x: u16,
    pub y: u16,
}

#[cfg(not(feature = "3inch"))]
pub struct Cst816d<I2C> {
    i2c: I2C,
}

#[cfg(not(feature = "3inch"))]
impl<I2C> Cst816d<I2C>
where
    I2C: I2c,
{
    pub fn new(i2c: I2C) -> Self {
        Self { i2c }
    }

    /// Configures point reporting using the settings from Waveshare's C demo.
    ///
    /// The LCD reset sequence also resets the CST816D because GPIO20 is shared
    /// by both devices, so no separate reset pulse is needed here.
    pub fn init(&mut self) -> Result<u8, I2C::Error> {
        let chip_id = self.read_register(CHIP_ID)?;
        self.write_register(DISABLE_AUTO_SLEEP, 0x01)?;
        self.write_register(IRQ_CONTROL, 0x41)?;
        self.write_register(IRQ_PULSE_WIDTH, 0x01)?;
        self.write_register(NORMAL_SCAN_PERIOD, 0x01)?;
        Ok(chip_id)
    }

    /// Enables or disables the CST816D automatic low-power sleep mode.
    pub fn set_auto_sleep(&mut self, enabled: bool) -> Result<(), I2C::Error> {
        self.write_register(DISABLE_AUTO_SLEEP, u8::from(!enabled))
    }

    /// Returns the current touch sample (coordinates and event flag), or `None`
    /// when no finger is present.
    pub fn sample(&mut self) -> Result<Option<TouchSample>, I2C::Error> {
        // Finger count followed by X high/low and Y high/low.
        let mut data = [0u8; 5];
        self.i2c.write_read(ADDRESS, &[FINGER_NUM], &mut data)?;
        if data[0] & 0x0f == 0 {
            return Ok(None);
        }

        let event = match data[1] >> 6 {
            0 => TouchEvent::Down,
            1 => TouchEvent::Up,
            2 => TouchEvent::Contact,
            _ => TouchEvent::Unknown,
        };
        let x = (u16::from(data[1] & 0x0f) << 8) | u16::from(data[2]);
        let y = (u16::from(data[3] & 0x0f) << 8) | u16::from(data[4]);
        Ok(Some(TouchSample {
            point: TouchPoint { x, y },
            event,
        }))
    }

    /// Returns the current touch point, or `None` when no finger is present.
    pub fn point(&mut self) -> Result<Option<TouchPoint>, I2C::Error> {
        Ok(self.sample()?.map(|sample| sample.point))
    }

    fn read_register(&mut self, register: u8) -> Result<u8, I2C::Error> {
        let mut value = 0;
        self.i2c
            .write_read(ADDRESS, &[register], core::slice::from_mut(&mut value))?;
        Ok(value)
    }

    fn write_register(&mut self, register: u8, value: u8) -> Result<(), I2C::Error> {
        self.i2c.write(ADDRESS, &[register, value])
    }
}

/// FT6336U touch controller support for the 3.5-inch board.
#[cfg(feature = "3inch")]
pub struct Ft6336u<I2C> {
    i2c: I2C,
    address: u8,
}

#[cfg(feature = "3inch")]
impl<I2C> Ft6336u<I2C>
where
    I2C: I2c,
{
    pub fn new(i2c: I2C) -> Self {
        Self::new_at(i2c, 0x38)
    }

    pub fn new_at(i2c: I2C, address: u8) -> Self {
        Self { i2c, address }
    }

    /// Reads the FT6336U chip ID. The 3.5-inch demo expects 0x64.
    pub fn init(&mut self) -> Result<u8, I2C::Error> {
        self.read_register(0xa3)
    }

    pub fn sample(&mut self) -> Result<Option<TouchSample>, I2C::Error> {
        let mut status = [0u8; 1];
        self.i2c.write_read(self.address, &[0x02], &mut status)?;
        if status[0] & 0x0f == 0 {
            return Ok(None);
        }

        let mut data = [0u8; 6];
        self.i2c.write_read(self.address, &[0x03], &mut data)?;
        let x = ((u16::from(data[0] & 0x0f) << 8) | u16::from(data[1])) & 0x0fff;
        let y = ((u16::from(data[2] & 0x0f) << 8) | u16::from(data[3])) & 0x0fff;
        Ok(Some(TouchSample {
            point: TouchPoint { x, y },
            event: TouchEvent::Contact,
        }))
    }

    pub fn point(&mut self) -> Result<Option<TouchPoint>, I2C::Error> {
        Ok(self.sample()?.map(|sample| sample.point))
    }

    fn read_register(&mut self, register: u8) -> Result<u8, I2C::Error> {
        let mut value = [0u8; 1];
        self.i2c.write_read(self.address, &[register], &mut value)?;
        Ok(value[0])
    }
}
