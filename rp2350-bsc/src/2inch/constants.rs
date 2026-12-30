//! Waveshare RP2350-Touch-LCD-2 constants.

pub const LCD_W: u16 = 240;
pub const LCD_H: u16 = 320;
pub const DISPLAY_WIDTH: usize = LCD_W as usize;
pub const DISPLAY_HEIGHT: usize = LCD_H as usize;

pub const PIN_LCD_SCK: u8 = 18;
pub const PIN_LCD_MOSI: u8 = 19;
pub const PIN_LCD_DC: u8 = 16;
pub const PIN_LCD_CS: u8 = 17;
pub const PIN_LCD_BL: u8 = 15;
pub const PIN_LCD_RST: u8 = 20;

pub const PIN_TOUCH_SDA: u8 = 12;
pub const PIN_TOUCH_SCL: u8 = 13;
pub const PIN_TOUCH_RST: u8 = 20;
pub const PIN_TOUCH_INT: u8 = 29;
pub const TOUCH_ADDR: u8 = 0x15;

pub const PIN_CAM_D0: u8 = 0;
pub const PIN_CAM_VSYNC: u8 = 8;
pub const PIN_CAM_HREF: u8 = 9;
pub const PIN_CAM_PCLK: u8 = 10;
pub const PIN_CAM_XCLK: u8 = 11;

pub const PIN_CAM_SDA: u8 = 22;
pub const PIN_CAM_SCL: u8 = 23;

pub const LCD_SPI: u8 = 0;
pub const TOUCH_I2C: u8 = 0;
pub const CAMERA_I2C: u8 = 1;

pub const RESET_STEP_MS: u32 = 100;
