//! Board constants for the Waveshare RP2350-Touch-LCD-2.
//!
//! This is the default display profile.

pub mod constants;

use crate::profile::{BoardProfile, CameraPins, LcdPins, TouchBus, TouchController, TouchPins};

pub const BOARD_PROFILE: BoardProfile = BoardProfile {
    name: "Waveshare RP2350-Touch-LCD-2",
    width: constants::LCD_W,
    height: constants::LCD_H,
    lcd: LcdPins {
        spi: constants::LCD_SPI,
        sck: constants::PIN_LCD_SCK,
        mosi: constants::PIN_LCD_MOSI,
        dc: constants::PIN_LCD_DC,
        cs: constants::PIN_LCD_CS,
        reset: constants::PIN_LCD_RST,
        backlight: constants::PIN_LCD_BL,
    },
    touch_controller: TouchController::Cst816d,
    touch: TouchPins {
        bus: TouchBus::I2c0,
        sda: constants::PIN_TOUCH_SDA,
        scl: constants::PIN_TOUCH_SCL,
        reset: Some(constants::PIN_TOUCH_RST),
        interrupt: constants::PIN_TOUCH_INT,
        address: constants::TOUCH_ADDR,
    },
    camera: CameraPins {
        sda: constants::PIN_CAM_SDA,
        scl: constants::PIN_CAM_SCL,
        d0: constants::PIN_CAM_D0,
        vsync: constants::PIN_CAM_VSYNC,
        href: constants::PIN_CAM_HREF,
        pclk: constants::PIN_CAM_PCLK,
        xclk: constants::PIN_CAM_XCLK,
        sccb_bus: TouchBus::I2c1,
    },
};
