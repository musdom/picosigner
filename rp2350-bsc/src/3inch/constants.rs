//! Waveshare RP2350-Touch-LCD-3.5 constants (RP2350B, 16 MB flash).
//! Source: github.com/waveshareteam/RP2350-Touch-LCD-3.5 @ c82c147
//! Not tested on hardware.

pub const LCD_W: u16 = 320;
pub const LCD_H: u16 = 480;
pub const DISPLAY_WIDTH: usize = LCD_W as usize;
pub const DISPLAY_HEIGHT: usize = LCD_H as usize;

// LCD: ST7796, SPI0, mode 0, MSB first, write-only (no MISO)
pub const PIN_LCD_SCK: u8 = 18;
pub const PIN_LCD_MOSI: u8 = 19;
pub const PIN_LCD_DC: u8 = 20;
pub const PIN_LCD_CS: u8 = 21;
pub const PIN_LCD_BL: u8 = 22; // PWM, high = on
pub const PIN_LCD_RST: u8 = 23;

// Touch: FT6336U on I2C1 at 400 kHz
pub const PIN_I2C1_SDA: u8 = 34;
pub const PIN_I2C1_SCL: u8 = 35;
pub const PIN_TOUCH_RST: u8 = 24; // separate from LCD reset
pub const PIN_TOUCH_INT: u8 = 25; // demo: pull-up off-chip or internal, rising edge
pub const TOUCH_ADDR: u8 = 0x38;
pub const TOUCH_REG_CHIP_ID: u8 = 0xA3; // expect 0x64
pub const TOUCH_REG_STATUS: u8 = 0x02; // low nibble = finger count
pub const TOUCH_REG_P1: u8 = 0x03; // XH, XL, YH, YL; 12 bits per axis

// Camera (OV5640 DVP); SCCB shares I2C1 with touch
pub const PIN_CAM_D0: u8 = 0; // D0..D7 = GPIO0..7
pub const PIN_CAM_VSYNC: u8 = 8;
pub const PIN_CAM_HREF: u8 = 9;
pub const PIN_CAM_PCLK: u8 = 10;
pub const PIN_CAM_XCLK: u8 = 11;

pub const MADCTL_PORTRAIT: u8 = 0x48;
pub const MADCTL_LANDSCAPE: u8 = 0x28; // swap width and height

/// Hardware reset: RST high, low, high, holding each for this long.
pub const RESET_STEP_MS: u32 = 100;

/// (command, parameters, delay after in ms), in the demo's order (portrait).
pub const INIT: &[(u8, &[u8], u32)] = &[
    (0x11, &[], 120), // sleep out
    (0x36, &[MADCTL_PORTRAIT], 0),
    (0x3A, &[0x05], 0), // RGB565
    (0xF0, &[0xC3], 0), // unlock extended commands
    (0xF0, &[0x96], 0),
    (0xB4, &[0x01], 0),
    (0xB7, &[0xC6], 0),
    (0xC0, &[0x80, 0x45], 0),
    (0xC1, &[0x13], 0),
    (0xC2, &[0xA7], 0),
    (0xC5, &[0x0A], 0),
    (0xE8, &[0x40, 0x8A, 0x00, 0x00, 0x29, 0x19, 0xA5, 0x33], 0),
    (
        0xE0,
        &[
            0xD0, 0x08, 0x0F, 0x06, 0x06, 0x33, 0x30, 0x33, 0x47, 0x17, 0x13, 0x13, 0x2B, 0x31,
        ],
        0,
    ),
    (
        0xE1,
        &[
            0xD0, 0x0A, 0x11, 0x0B, 0x09, 0x07, 0x2F, 0x33, 0x47, 0x38, 0x15, 0x16, 0x2C, 0x32,
        ],
        0,
    ),
    (0xF0, &[0x3C], 0), // lock extended commands
    (0xF0, &[0x69], 120),
    (0x21, &[], 0), // inversion on
    (0x29, &[], 0), // display on
];
