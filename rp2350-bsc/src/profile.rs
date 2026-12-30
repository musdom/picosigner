//! Profile-neutral board pin and peripheral descriptions.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TouchBus {
    I2c0,
    I2c1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TouchController {
    Cst816d,
    Ft6336u,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LcdPins {
    pub spi: u8,
    pub sck: u8,
    pub mosi: u8,
    pub dc: u8,
    pub cs: u8,
    pub reset: u8,
    pub backlight: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TouchPins {
    pub bus: TouchBus,
    pub sda: u8,
    pub scl: u8,
    pub reset: Option<u8>,
    pub interrupt: u8,
    pub address: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CameraPins {
    pub sda: u8,
    pub scl: u8,
    pub d0: u8,
    pub vsync: u8,
    pub href: u8,
    pub pclk: u8,
    pub xclk: u8,
    pub sccb_bus: TouchBus,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BoardProfile {
    pub name: &'static str,
    pub width: u16,
    pub height: u16,
    pub lcd: LcdPins,
    pub touch_controller: TouchController,
    pub touch: TouchPins,
    pub camera: CameraPins,
}
