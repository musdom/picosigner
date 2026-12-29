//! Board constants for the Waveshare RP2350-Touch-LCD-3.5.
//!
//! This module is selected by the `3inch` feature. The 2-inch profile remains
//! the default. Hardware details are from the upstream Waveshare demo and are
//! not yet validated on a physical board.

pub mod constants;

use crate::profile::{BoardProfile, CameraPins, LcdPins, TouchBus, TouchController, TouchPins};

pub const BOARD_PROFILE: BoardProfile = BoardProfile {
    name: "Waveshare RP2350-Touch-LCD-3.5",
    width: constants::LCD_W,
    height: constants::LCD_H,
    lcd: LcdPins {
        spi: 0,
        sck: constants::PIN_LCD_SCK,
        mosi: constants::PIN_LCD_MOSI,
        dc: constants::PIN_LCD_DC,
        cs: constants::PIN_LCD_CS,
        reset: constants::PIN_LCD_RST,
        backlight: constants::PIN_LCD_BL,
    },
    touch_controller: TouchController::Ft6336u,
    touch: TouchPins {
        bus: TouchBus::I2c1,
        sda: constants::PIN_I2C1_SDA,
        scl: constants::PIN_I2C1_SCL,
        reset: Some(constants::PIN_TOUCH_RST),
        interrupt: constants::PIN_TOUCH_INT,
        address: constants::TOUCH_ADDR,
    },
    camera: CameraPins {
        sda: constants::PIN_I2C1_SDA,
        scl: constants::PIN_I2C1_SCL,
        d0: constants::PIN_CAM_D0,
        vsync: constants::PIN_CAM_VSYNC,
        href: constants::PIN_CAM_HREF,
        pclk: constants::PIN_CAM_PCLK,
        xclk: constants::PIN_CAM_XCLK,
        sccb_bus: TouchBus::I2c1,
    },
};
