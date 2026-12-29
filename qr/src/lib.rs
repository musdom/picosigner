#![no_std]

//! Small, allocation-free seams for the camera QR path and BBQr transport.

extern crate alloc;

use alloc::vec::Vec;
use core::fmt;

pub mod matrix;

pub const MAX_PSBT_BYTES: usize = 32 * 1024;
/// Sparrow's normal-density BBQr uses up to 2000 encoded body characters,
/// plus alignment padding and an 8-byte header. This bounds the decoded QR
/// payload, independently of the camera resolution or assembled PSBT limit.
pub const CAMERA_QR_PAYLOAD_CAPACITY: usize = 2048;
pub const MAX_FRAGMENTS: usize = 256;
pub const MAX_INPUTS: usize = 64;
pub const MAX_OUTPUTS: usize = 64;
pub const MIN_MODULE_SCALE: usize = 2;
pub const QUIET_ZONE: usize = 4;
pub const DESCRIPTOR_QR_SIDE: usize = 49;
pub const DESCRIPTOR_QR_MODULES: usize = DESCRIPTOR_QR_SIDE * DESCRIPTOR_QR_SIDE;
pub const EXPORT_QR_SIDE: usize = 37;
pub const EXPORT_QR_MODULES: usize = EXPORT_QR_SIDE * EXPORT_QR_SIDE;
pub const COMPACT_SEED_QR_MAX_SIDE: usize = 25;
pub const COMPACT_SEED_QR_MAX_MODULES: usize = COMPACT_SEED_QR_MAX_SIDE * COMPACT_SEED_QR_MAX_SIDE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportError {
    InvalidHeader,
    InvalidPart,
    MismatchedSession,
    TooLarge,
    TooManyParts,
    Incomplete,
    OutputTooSmall,
    UnsupportedEncoding,
    InvalidDimensions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DescriptorQrError {
    TooLarge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactSeedQr {
    pub side: usize,
    pub modules: [bool; COMPACT_SEED_QR_MAX_MODULES],
}

/// Encode 128- or 256-bit BIP39 entropy as SeedSigner's binary
/// CompactSeedQR (QR versions 1-L and 2-L respectively).
pub fn encode_compact_seed_qr(entropy: &[u8]) -> Result<CompactSeedQr, DescriptorQrError> {
    let (side, data_bytes, ec_bytes) = match entropy.len() {
        16 => (21usize, 19usize, 7usize),
        32 => (25usize, 34usize, 10usize),
        _ => return Err(DescriptorQrError::TooLarge),
    };
    let mut data = [0u8; 34];
    data[0] = 0x40 | ((entropy.len() >> 4) as u8);
    data[1] = ((entropy.len() & 0x0f) as u8) << 4;
    let mut bit = 12;
    for &byte in entropy {
        for shift in (0..8).rev() {
            if byte & (1 << shift) != 0 {
                data[bit / 8] |= 1 << (7 - bit % 8);
            }
            bit += 1;
        }
    }
    bit = (bit + 4).min(data_bytes * 8);
    let mut pad = bit.div_ceil(8);
    let mut toggle = false;
    while pad < data_bytes {
        data[pad] = if toggle { 0x11 } else { 0xec };
        toggle = !toggle;
        pad += 1;
    }
    let ec = compact_reed_solomon(&data[..data_bytes], ec_bytes);
    let mut codewords = [0u8; 44];
    codewords[..data_bytes].copy_from_slice(&data[..data_bytes]);
    codewords[data_bytes..data_bytes + ec_bytes].copy_from_slice(&ec[..ec_bytes]);

    let mut result = CompactSeedQr {
        side,
        modules: [false; COMPACT_SEED_QR_MAX_MODULES],
    };
    let mut reserved = [false; COMPACT_SEED_QR_MAX_MODULES];
    compact_function_patterns(&mut result.modules, &mut reserved, side);
    compact_place_codewords(
        &mut result.modules,
        &reserved,
        side,
        &codewords[..data_bytes + ec_bytes],
    );
    for y in 0..side {
        for x in 0..side {
            let index = y * side + x;
            if !reserved[index] && (x + y) % 2 == 0 {
                result.modules[index] = !result.modules[index];
            }
        }
    }
    compact_format_info(&mut result.modules, side);
    Ok(result)
}

fn compact_reed_solomon(data: &[u8], degree: usize) -> [u8; 10] {
    let mut generator = [0u8; 11];
    generator[0] = 1;
    for i in 0..degree {
        let root = gf_pow(2, i);
        let mut next = [0u8; 11];
        for j in 0..=i {
            next[j] ^= generator[j];
            next[j + 1] ^= gf_mul(generator[j], root);
        }
        generator = next;
    }
    let mut remainder = [0u8; 10];
    for &byte in data {
        let factor = byte ^ remainder[0];
        for j in 0..degree - 1 {
            remainder[j] = remainder[j + 1] ^ gf_mul(factor, generator[j + 1]);
        }
        remainder[degree - 1] = gf_mul(factor, generator[degree]);
    }
    remainder
}

#[inline]

fn compact_function_patterns(modules: &mut [bool], reserved: &mut [bool], side: usize) {
    matrix::finder(modules, reserved, side, 0, 0);
    matrix::finder(modules, reserved, side, side - 7, 0);
    matrix::finder(modules, reserved, side, 0, side - 7);
    if side == 25 {
        for dy in 0..5 {
            for dx in 0..5 {
                matrix::set_function(
                    modules,
                    reserved,
                    side,
                    16 + dx,
                    16 + dy,
                    dx == 0 || dx == 4 || dy == 0 || dy == 4 || (dx == 2 && dy == 2),
                );
            }
        }
    }
    matrix::timing(modules, reserved, side);
    for &(x, y) in &[
        (0, 8),
        (1, 8),
        (2, 8),
        (3, 8),
        (4, 8),
        (5, 8),
        (7, 8),
        (8, 8),
        (8, 7),
        (8, 5),
        (8, 4),
        (8, 3),
        (8, 2),
        (8, 1),
        (8, 0),
    ] {
        reserved[matrix::index(side, x, y)] = true;
    }
    for y in side - 7..side {
        reserved[matrix::index(side, 8, y)] = true;
    }
    for x in side - 8..side {
        reserved[matrix::index(side, x, 8)] = true;
    }
    matrix::set_function(modules, reserved, side, 8, side - 8, true);
}

fn compact_place_codewords(modules: &mut [bool], reserved: &[bool], side: usize, codewords: &[u8]) {
    let mut bit = 0usize;
    let mut right = side - 1;
    let mut upward = true;
    while right > 0 {
        if right == 6 {
            right -= 1;
        }
        for vertical in 0..side {
            let y = if upward {
                side - 1 - vertical
            } else {
                vertical
            };
            for column in 0..2 {
                let x = right - column;
                let index = matrix::index(side, x, y);
                if !reserved[index] && bit < codewords.len() * 8 {
                    modules[index] = (codewords[bit / 8] >> (7 - bit % 8)) & 1 != 0;
                    bit += 1;
                }
            }
        }
        upward = !upward;
        right = right.saturating_sub(2);
    }
}

fn compact_format_info(modules: &mut [bool], side: usize) {
    let value = 0x77c4u16; // error correction L, mask 0
    let first = [
        (0, 8),
        (1, 8),
        (2, 8),
        (3, 8),
        (4, 8),
        (5, 8),
        (7, 8),
        (8, 8),
        (8, 7),
        (8, 5),
        (8, 4),
        (8, 3),
        (8, 2),
        (8, 1),
        (8, 0),
    ];
    for index in 0..15 {
        let bit = (value >> (14 - index)) & 1 != 0;
        let (x, y) = first[index];
        modules[matrix::index(side, x, y)] = bit;
        let (x, y) = if index < 7 {
            (8, side - 1 - index)
        } else {
            (side - 8 + (index - 7), 8)
        };
        modules[matrix::index(side, x, y)] = bit;
    }
}

/// Encode a Sparrow-compatible BIP-380 descriptor as a QR symbol.
///
/// This is a deliberately bounded byte-mode QR version 8/L encoder. The
/// descriptor export is public data, but it must still be encoded
/// deterministically and without borrowing a heap-backed QR image. Version 8
/// has 194 data codewords, covering BIP49, BIP84, BIP86 and FROST descriptors
/// including their checksums while retaining four-pixel modules on the display.
pub fn encode_descriptor_qr(
    data: &[u8],
    modules: &mut [bool; DESCRIPTOR_QR_MODULES],
) -> Result<(), DescriptorQrError> {
    const DATA_BYTES: usize = 194;
    if data.len() > DATA_BYTES - 2 {
        return Err(DescriptorQrError::TooLarge);
    }

    let mut payload = [0u8; DATA_BYTES];
    let bit_len = 12 + data.len() * 8;
    payload[0] = 0x40 | ((data.len() >> 4) as u8);
    payload[1] = ((data.len() & 0x0f) as u8) << 4;
    let mut bit = 12;
    for &byte in data {
        for shift in (0..8).rev() {
            if byte & (1 << shift) != 0 {
                payload[bit / 8] |= 1 << (7 - bit % 8);
            }
            bit += 1;
        }
    }
    // The byte-mode payload is already zero-filled after the data. Append the
    // terminator and the alternating QR pad bytes to the data codewords.
    if bit_len + 4 <= DATA_BYTES * 8 {
        bit = bit_len;
        bit += 4;
    }
    let mut pad = bit.div_ceil(8);
    let mut toggle = false;
    while pad < DATA_BYTES {
        payload[pad] = if toggle { 0x11 } else { 0xec };
        toggle = !toggle;
        pad += 1;
    }

    let codewords = build_codewords(&payload);

    let (function_colors, reserved_map) = functional_patterns();
    modules.copy_from_slice(&function_colors);
    let reserved = reserved_map;
    place_codewords(modules, &reserved, &codewords);

    // Mask 0 is the QR checkerboard mask. It is valid for every QR symbol;
    // fixed selection keeps the embedded implementation bounded and avoids a
    // second matrix copy for penalty scoring.
    for y in 0..DESCRIPTOR_QR_SIDE {
        for x in 0..DESCRIPTOR_QR_SIDE {
            if !reserved[y * DESCRIPTOR_QR_SIDE + x] && (x + y) % 2 == 0 {
                modules[y * DESCRIPTOR_QR_SIDE + x] = !modules[y * DESCRIPTOR_QR_SIDE + x];
            }
        }
    }
    format_info(modules);
    Ok(())
}

/// Encode one animated BBQr frame as a lower-density version 5/M symbol.
/// Version 5 holds up to 84 byte-mode characters and allows 5-pixel modules
/// on the 240-pixel portrait display, including the four-module quiet zone.
pub fn encode_export_qr(
    data: &[u8],
    modules: &mut [bool; EXPORT_QR_MODULES],
) -> Result<(), DescriptorQrError> {
    const DATA_BYTES: usize = 86;
    if data.len() > 84 {
        return Err(DescriptorQrError::TooLarge);
    }

    let mut payload = [0u8; DATA_BYTES];
    payload[0] = 0x40 | ((data.len() >> 4) as u8);
    payload[1] = ((data.len() & 0x0f) as u8) << 4;
    let mut bit = 12;
    for &byte in data {
        for shift in (0..8).rev() {
            if byte & (1 << shift) != 0 {
                payload[bit / 8] |= 1 << (7 - bit % 8);
            }
            bit += 1;
        }
    }
    bit = (bit + 4).min(DATA_BYTES * 8);
    let mut pad = bit.div_ceil(8);
    let mut toggle = false;
    while pad < DATA_BYTES {
        payload[pad] = if toggle { 0x11 } else { 0xec };
        toggle = !toggle;
        pad += 1;
    }

    let codewords = build_export_codewords(&payload);
    let (function_colors, reserved) = export_functional_patterns();
    modules.copy_from_slice(&function_colors);
    place_export_codewords(modules, &reserved, &codewords);
    for y in 0..EXPORT_QR_SIDE {
        for x in 0..EXPORT_QR_SIDE {
            let index = y * EXPORT_QR_SIDE + x;
            if !reserved[index] && (x + y) % 2 == 0 {
                modules[index] = !modules[index];
            }
        }
    }
    export_format_info(modules);
    Ok(())
}

fn build_export_codewords(payload: &[u8; 86]) -> [u8; 134] {
    let first_ec = reed_solomon_24(&payload[..43]);
    let second_ec = reed_solomon_24(&payload[43..]);
    let mut codewords = [0u8; 134];
    let mut output = 0;
    for index in 0..43 {
        codewords[output] = payload[index];
        codewords[output + 1] = payload[43 + index];
        output += 2;
    }
    for index in 0..24 {
        codewords[output] = first_ec[index];
        codewords[output + 1] = second_ec[index];
        output += 2;
    }
    codewords
}

fn export_functional_patterns() -> ([bool; EXPORT_QR_MODULES], [bool; EXPORT_QR_MODULES]) {
    let mut modules = [false; EXPORT_QR_MODULES];
    let mut reserved = [false; EXPORT_QR_MODULES];
    matrix::finder(&mut modules, &mut reserved, EXPORT_QR_SIDE, 0, 0);
    matrix::finder(&mut modules, &mut reserved, EXPORT_QR_SIDE, 30, 0);
    matrix::finder(&mut modules, &mut reserved, EXPORT_QR_SIDE, 0, 30);
    matrix::alignment(&mut modules, &mut reserved, EXPORT_QR_SIDE, 30, 30);
    matrix::timing(&mut modules, &mut reserved, EXPORT_QR_SIDE);
    export_reserve_format(&mut reserved);
    matrix::set_function(&mut modules, &mut reserved, EXPORT_QR_SIDE, 8, 29, true);
    (modules, reserved)
}

#[inline]

fn export_format_coordinates() -> [(usize, usize); 30] {
    [
        (0, 8),
        (1, 8),
        (2, 8),
        (3, 8),
        (4, 8),
        (5, 8),
        (7, 8),
        (8, 8),
        (8, 7),
        (8, 5),
        (8, 4),
        (8, 3),
        (8, 2),
        (8, 1),
        (8, 0),
        (8, 36),
        (8, 35),
        (8, 34),
        (8, 33),
        (8, 32),
        (8, 31),
        (8, 30),
        (29, 8),
        (30, 8),
        (31, 8),
        (32, 8),
        (33, 8),
        (34, 8),
        (35, 8),
        (36, 8),
    ]
}

fn export_reserve_format(reserved: &mut [bool; EXPORT_QR_MODULES]) {
    for (x, y) in export_format_coordinates() {
        reserved[matrix::index(EXPORT_QR_SIDE, x, y)] = true;
    }
}

fn export_format_info(modules: &mut [bool; EXPORT_QR_MODULES]) {
    let value = 0x5412u16; // error correction M, mask 0
    let coordinates = export_format_coordinates();
    for index in 0..15 {
        let bit = (value >> (14 - index)) & 1 != 0;
        let (x, y) = coordinates[index];
        modules[matrix::index(EXPORT_QR_SIDE, x, y)] = bit;
        let (x, y) = coordinates[index + 15];
        modules[matrix::index(EXPORT_QR_SIDE, x, y)] = bit;
    }
}

fn place_export_codewords(
    modules: &mut [bool; EXPORT_QR_MODULES],
    reserved: &[bool; EXPORT_QR_MODULES],
    codewords: &[u8; 134],
) {
    let mut x = 36i32;
    let mut y = 36i32;
    let mut bit = 0;
    loop {
        let adjusted = if x <= 6 { x + 1 } else { x };
        if adjusted <= 0 || bit >= codewords.len() * 8 {
            return;
        }
        if !reserved[matrix::index(EXPORT_QR_SIDE, x as usize, y as usize)] {
            modules[matrix::index(EXPORT_QR_SIDE, x as usize, y as usize)] =
                (codewords[bit / 8] >> (7 - bit % 8)) & 1 != 0;
            bit += 1;
        }
        match (EXPORT_QR_SIDE as i32 - adjusted) % 4 {
            2 if y > 0 => {
                y -= 1;
                x += 1;
            }
            0 if y < 36 => {
                y += 1;
                x += 1;
            }
            0 | 2 if x == 7 => x -= 2,
            _ => x -= 1,
        }
    }
}

fn build_codewords(payload: &[u8; 194]) -> [u8; 242] {
    // Version 8/L: two equal blocks of 97 data and 24 parity codewords.
    let mut codewords = [0u8; 242];
    let ec = [
        reed_solomon_24(&payload[..97]),
        reed_solomon_24(&payload[97..]),
    ];
    for index in 0..97 {
        for block in 0..2 {
            codewords[index * 2 + block] = payload[block * 97 + index];
        }
    }
    for index in 0..24 {
        for block in 0..2 {
            codewords[194 + index * 2 + block] = ec[block][index];
        }
    }
    codewords
}

fn functional_patterns() -> ([bool; DESCRIPTOR_QR_MODULES], [bool; DESCRIPTOR_QR_MODULES]) {
    let mut modules = [false; DESCRIPTOR_QR_MODULES];
    let mut reserved = [false; DESCRIPTOR_QR_MODULES];
    matrix::finder(&mut modules, &mut reserved, DESCRIPTOR_QR_SIDE, 0, 0);
    matrix::finder(&mut modules, &mut reserved, DESCRIPTOR_QR_SIDE, 42, 0);
    matrix::finder(&mut modules, &mut reserved, DESCRIPTOR_QR_SIDE, 0, 42);
    for &(x, y) in &[(6, 24), (24, 6), (24, 24), (42, 24), (24, 42), (42, 42)] {
        matrix::alignment(&mut modules, &mut reserved, DESCRIPTOR_QR_SIDE, x, y);
    }
    matrix::timing(&mut modules, &mut reserved, DESCRIPTOR_QR_SIDE);
    reserve_format(&mut reserved);
    matrix::set_function(&mut modules, &mut reserved, DESCRIPTOR_QR_SIDE, 8, 41, true);
    version_info(&mut modules, &mut reserved);
    (modules, reserved)
}

fn reserve_format(reserved: &mut [bool; DESCRIPTOR_QR_MODULES]) {
    let coords = [
        (0, 8),
        (1, 8),
        (2, 8),
        (3, 8),
        (4, 8),
        (5, 8),
        (7, 8),
        (8, 8),
        (8, 7),
        (8, 5),
        (8, 4),
        (8, 3),
        (8, 2),
        (8, 1),
        (8, 0),
        (8, 48),
        (8, 47),
        (8, 46),
        (8, 45),
        (8, 44),
        (8, 43),
        (8, 42),
        (41, 8),
        (42, 8),
        (43, 8),
        (44, 8),
        (45, 8),
        (46, 8),
        (47, 8),
        (48, 8),
    ];
    for (x, y) in coords {
        reserved[matrix::index(DESCRIPTOR_QR_SIDE, x, y)] = true;
    }
}

fn version_info(
    modules: &mut [bool; DESCRIPTOR_QR_MODULES],
    reserved: &mut [bool; DESCRIPTOR_QR_MODULES],
) {
    // Version 8 information word from the QR standard.
    let value = 0x085bcu32;
    for i in 0..18 {
        let bit = (value >> (17 - i)) & 1 != 0;
        let x1 = 5 - (i / 3);
        let offset = i % 3;
        matrix::set_function(modules, reserved, DESCRIPTOR_QR_SIDE, x1, 40 - offset, bit);
        matrix::set_function(
            modules,
            reserved,
            DESCRIPTOR_QR_SIDE,
            40 - offset,
            5 - (i / 3),
            bit,
        );
    }
}

fn format_info(modules: &mut [bool; DESCRIPTOR_QR_MODULES]) {
    let value = 0x77c4u16; // error correction L, mask 0
    let coords = [
        (0, 8),
        (1, 8),
        (2, 8),
        (3, 8),
        (4, 8),
        (5, 8),
        (7, 8),
        (8, 8),
        (8, 7),
        (8, 5),
        (8, 4),
        (8, 3),
        (8, 2),
        (8, 1),
        (8, 0),
        (8, 48),
        (8, 47),
        (8, 46),
        (8, 45),
        (8, 44),
        (8, 43),
        (8, 42),
        (41, 8),
        (42, 8),
        (43, 8),
        (44, 8),
        (45, 8),
        (46, 8),
        (47, 8),
        (48, 8),
    ];
    for i in 0..15 {
        let bit = (value >> (14 - i)) & 1 != 0;
        let (x, y) = coords[i];
        modules[matrix::index(DESCRIPTOR_QR_SIDE, x, y)] = bit;
        let (x, y) = coords[i + 15];
        modules[matrix::index(DESCRIPTOR_QR_SIDE, x, y)] = bit;
    }
}

fn place_codewords(
    modules: &mut [bool; DESCRIPTOR_QR_MODULES],
    reserved: &[bool; DESCRIPTOR_QR_MODULES],
    codewords: &[u8; 242],
) {
    let mut x = 48i32;
    let mut y = 48i32;
    let mut bit = 0;
    loop {
        let adjusted = if x <= 6 { x + 1 } else { x };
        if adjusted <= 0 || bit >= codewords.len() * 8 {
            return;
        }
        if !reserved[matrix::index(DESCRIPTOR_QR_SIDE, x as usize, y as usize)] {
            let value = (codewords[bit / 8] >> (7 - bit % 8)) & 1 != 0;
            modules[matrix::index(DESCRIPTOR_QR_SIDE, x as usize, y as usize)] = value;
            bit += 1;
        }
        let column_type = (49 - adjusted) % 4;
        match column_type {
            2 if y > 0 => {
                y -= 1;
                x += 1;
            }
            0 if y < 48 => {
                y += 1;
                x += 1;
            }
            0 | 2 if x == 7 => {
                x -= 2;
            }
            _ => {
                x -= 1;
            }
        }
    }
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut result = 0;
    while b != 0 {
        if b & 1 != 0 {
            result ^= a;
        }
        let high = a & 0x80;
        a <<= 1;
        if high != 0 {
            a ^= 0x1d;
        }
        b >>= 1;
    }
    result
}

fn gf_pow(mut value: u8, mut power: usize) -> u8 {
    let mut result = 1;
    while power != 0 {
        if power & 1 != 0 {
            result = gf_mul(result, value);
        }
        value = gf_mul(value, value);
        power >>= 1;
    }
    result
}

fn reed_solomon_24(data: &[u8]) -> [u8; 24] {
    let mut generator = [0u8; 25];
    generator[0] = 1;
    for i in 0..24 {
        let root = gf_pow(2, i);
        let mut next = [0u8; 25];
        for j in 0..=i {
            next[j] ^= generator[j];
            next[j + 1] ^= gf_mul(generator[j], root);
        }
        generator = next;
    }
    let mut remainder = [0u8; 24];
    for &byte in data {
        let factor = byte ^ remainder[0];
        for j in 0..23 {
            remainder[j] = remainder[j + 1] ^ gf_mul(factor, generator[j + 1]);
        }
        remainder[23] = gf_mul(factor, generator[24]);
    }
    remainder
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BbqrEncoding {
    Hex,
    Base32,
    ZlibBase32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BbqrHeader {
    pub encoding: BbqrEncoding,
    pub file_type: u8,
    pub parts: usize,
    pub index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QrPayload<'a>(pub &'a [u8]);

pub trait QrDecoder {
    type Error;
    fn decode(&mut self, grayscale: &[u8]) -> Result<Option<QrPayload<'_>>, Self::Error>;
}

#[cfg(any(feature = "embedded", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuircError {
    InvalidDimensions,
    PayloadTooLarge,
}

#[cfg(any(feature = "embedded", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuircTiming {
    pub identify_us: u32,
    pub decode_us: u32,
}

/// The production quircs adapter. It owns only quircs' reusable work state
/// and a bounded payload copy; callers never depend on the vendored decoder's
/// types or allocation behavior.
#[cfg(any(feature = "embedded", test))]
pub struct QuircDecoder<const W: usize, const H: usize, const P: usize> {
    decoder: quircs::Quirc,
    payload: heapless::Vec<u8, P>,
    prefer_flipped: bool,
}

#[cfg(any(feature = "embedded", test))]
fn decode_with_orientation(code: &mut quircs::Code, prefer_flipped: &mut bool) -> Option<Vec<u8>> {
    if *prefer_flipped {
        code.flip();
        if let Ok(data) = code.decode() {
            return Some(data.payload);
        }
        code.flip();
        if let Ok(data) = code.decode() {
            *prefer_flipped = false;
            return Some(data.payload);
        }
        None
    } else if let Ok(data) = code.decode() {
        Some(data.payload)
    } else {
        code.flip();
        if let Ok(data) = code.decode() {
            *prefer_flipped = true;
            return Some(data.payload);
        }
        None
    }
}

#[cfg(any(feature = "embedded", test))]
impl<const W: usize, const H: usize, const P: usize> QuircDecoder<W, H, P> {
    pub fn new() -> Self {
        let mut decoder = quircs::Quirc::new();
        decoder.resize(W, H);
        Self {
            decoder,
            payload: heapless::Vec::new(),
            prefer_flipped: false,
        }
    }

    /// Decode one grayscale frame and retain the identify/decode timings used
    /// by the QR diagnostic. The clock callback is deliberately supplied by
    /// the board binary so this crate stays hardware-independent.
    pub fn decode_with_timing<F>(
        &mut self,
        grayscale: &[u8],
        clock_micros: F,
    ) -> Result<(Option<QrPayload<'_>>, QuircTiming), QuircError>
    where
        F: FnMut() -> u32,
    {
        if grayscale.len() != W.checked_mul(H).unwrap_or(usize::MAX) {
            return Err(QuircError::InvalidDimensions);
        }

        self.decode_rows_with_timing(
            W,
            H,
            |y, row| {
                let src = &grayscale[y * W..(y + 1) * W];
                for (dst, &px) in row.iter_mut().zip(src.iter()) {
                    *dst = u16::from(px);
                }
            },
            clock_micros,
        )
    }

    /// Decode a stable luminance source without an intermediate grayscale copy.
    /// Samples each pixel once into `quircs`'s pixel workspace and runs
    /// `jiggle_perspective` lazily only when initial decoding fails.
    pub fn decode_luma_with_timing(
        &mut self,
        mut luma: impl FnMut(usize) -> u8,
        clock_micros: impl FnMut() -> u32,
    ) -> Result<(Option<QrPayload<'_>>, QuircTiming), QuircError> {
        self.decode_rows_with_timing(
            W,
            H,
            |y, row| {
                let base = y * W;
                for (x, dst) in row.iter_mut().enumerate() {
                    *dst = u16::from(luma(base + x));
                }
            },
            clock_micros,
        )
    }

    /// Decode a direct RGB565 view using its exact active dimensions (no
    /// synthetic white padding) and row-strided sampling.
    pub fn decode_rgb565_view_with_timing(
        &mut self,
        view: &Rgb565View<'_, W, H>,
        clock_micros: impl FnMut() -> u32,
    ) -> Result<(Option<QrPayload<'_>>, QuircTiming), QuircError> {
        let (vw, vh) = view.active_size();
        self.decode_rows_with_timing(vw, vh, |y, row| view.fill_row(y, row), clock_micros)
    }

    /// Decode a direct 8-bit luminance view using its exact active dimensions
    /// and row-strided sampling.
    pub fn decode_luma8_view_with_timing(
        &mut self,
        view: &Luma8View<'_, W, H>,
        clock_micros: impl FnMut() -> u32,
    ) -> Result<(Option<QrPayload<'_>>, QuircTiming), QuircError> {
        let (vw, vh) = view.active_size();
        self.decode_rows_with_timing(vw, vh, |y, row| view.fill_row(y, row), clock_micros)
    }

    /// Decode from a single-pass row sampler up to `W * H` pixels without
    /// reallocating the decoder's pixel workspace.
    pub fn decode_rows_with_timing(
        &mut self,
        width: usize,
        height: usize,
        fill_row: impl FnMut(usize, &mut [u16]),
        mut clock_micros: impl FnMut() -> u32,
    ) -> Result<(Option<QrPayload<'_>>, QuircTiming), QuircError> {
        let max_pixels = W.checked_mul(H).unwrap_or(0);
        let pixels = width.checked_mul(height).unwrap_or(usize::MAX);
        if width == 0 || height == 0 || pixels > max_pixels {
            return Err(QuircError::InvalidDimensions);
        }

        let identify_started = clock_micros();
        let grid_count = self.decoder.identify_rows_lazy(width, height, fill_row);
        let identify_us = clock_micros().wrapping_sub(identify_started);

        let decode_started = clock_micros();
        let mut decoded = None;
        for index in 0..grid_count {
            if let Ok(mut code) = self.decoder.extract_grid(index) {
                if let Some(payload) = decode_with_orientation(&mut code, &mut self.prefer_flipped)
                {
                    decoded = Some(payload);
                    break;
                }
            }
            // Fall back to perspective hill-climbing only when the initial
            // capstone/alignment transform failed ECC.
            self.decoder.jiggle_grid(index);
            if let Ok(mut code) = self.decoder.extract_grid(index) {
                if let Some(payload) = decode_with_orientation(&mut code, &mut self.prefer_flipped)
                {
                    decoded = Some(payload);
                    break;
                }
            }
        }
        let decode_us = clock_micros().wrapping_sub(decode_started);

        self.payload.clear();
        if let Some(decoded) = decoded {
            if decoded.len() > P {
                return Err(QuircError::PayloadTooLarge);
            }
            self.payload
                .extend_from_slice(&decoded)
                .map_err(|_| QuircError::PayloadTooLarge)?;
        }

        let payload = (!self.payload.is_empty()).then(|| QrPayload(self.payload.as_slice()));
        Ok((
            payload,
            QuircTiming {
                identify_us,
                decode_us,
            },
        ))
    }
}

#[cfg(any(feature = "embedded", test))]
impl<const W: usize, const H: usize, const P: usize> Default for QuircDecoder<W, H, P> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(feature = "embedded", test))]
impl<const W: usize, const H: usize, const P: usize> QrDecoder for QuircDecoder<W, H, P> {
    type Error = QuircError;

    fn decode(&mut self, grayscale: &[u8]) -> Result<Option<QrPayload<'_>>, Self::Error> {
        self.decode_with_timing(grayscale, || 0)
            .map(|(payload, _)| payload)
    }
}

pub trait QrRenderer {
    type Error;
    fn render(&mut self, payload: &[u8]) -> Result<(), Self::Error>;
}

/// Tries both extraction views of a stable camera frame, starting with the
/// last successful view. Small symbols need the native-pixel center crop;
/// larger symbols may only fit in the downsampled full view.
#[derive(Default)]
pub struct CameraScanViews {
    centered: bool,
    sticky_misses: u8,
}

impl CameraScanViews {
    /// Number of consecutive missed frames to stay on the active view during an
    /// ongoing multipart scan before probing the alternate view.
    const STICKY_MISS_LIMIT: u8 = 4;

    /// `scan` extracts and decodes a view using the same reusable buffers and
    /// returns true on success. The camera frame must remain unchanged until
    /// this returns. Stop on success so one camera frame contributes at most
    /// one payload to an animated transport.
    pub fn scan(&mut self, mut scan: impl FnMut(bool) -> bool) {
        for centered in [self.centered, !self.centered] {
            if scan(centered) {
                self.centered = centered;
                self.sticky_misses = 0;
                break;
            }
        }
    }

    /// Scans at most one view per camera frame to halve CPU cost on empty or
    /// transition frames.
    ///
    /// When `session_active` is false, alternates views across frames until a
    /// symbol decodes. Once a multipart session is active, stays locked onto
    /// the successful view for several missed frames (such as animation
    /// transitions) before probing the alternate view.
    pub fn scan_single(
        &mut self,
        session_active: bool,
        mut scan: impl FnMut(bool) -> bool,
    ) -> bool {
        let centered = self.centered;
        if scan(centered) {
            self.sticky_misses = 0;
            return true;
        }
        if session_active {
            self.sticky_misses = self.sticky_misses.saturating_add(1);
            if self.sticky_misses >= Self::STICKY_MISS_LIMIT {
                self.centered = !self.centered;
                self.sticky_misses = 0;
            }
        } else {
            self.centered = !self.centered;
            self.sticky_misses = 0;
        }
        false
    }
}

/// A stable RGB565 frame sampled directly by the QR decoder. The wide view
/// uses integer downsampling and white padding to retain the full frame's
/// aspect ratio. The center view uses native pixels without resampling.
pub struct Rgb565View<'a, const W: usize, const H: usize> {
    pixels: &'a [u16],
    stride: usize,
    origin: (usize, usize),
    size: (usize, usize),
    padding: (usize, usize),
    step: usize,
}

impl<'a, const W: usize, const H: usize> Rgb565View<'a, W, H> {
    pub fn new(
        pixels: &'a [u16],
        width: usize,
        height: usize,
        centered: bool,
    ) -> Result<Self, TransportError> {
        if W == 0
            || H == 0
            || width < W
            || height < H
            || width
                .checked_mul(height)
                .is_none_or(|len| pixels.len() < len)
        {
            return Err(TransportError::InvalidDimensions);
        }
        let step = if centered {
            1
        } else {
            width.div_ceil(W).max(height.div_ceil(H))
        };
        let size = if centered {
            (W, H)
        } else {
            (width / step, height / step)
        };
        Ok(Self {
            pixels,
            stride: width,
            origin: if centered {
                ((width - W) / 2, (height - H) / 2)
            } else {
                (0, 0)
            },
            size,
            padding: ((W - size.0) / 2, (H - size.1) / 2),
            step,
        })
    }

    /// Unpadded active dimensions `(width, height)` for row-strided decoding.
    /// Decoding at this exact size avoids polluting Otsu thresholding with
    /// synthetic white padding columns.
    pub const fn active_size(&self) -> (usize, usize) {
        self.size
    }

    /// Fill one unpadded row (`0..self.size.1`) of 8-bit green luminance into
    /// `dst` (`dst.len() == self.size.0`) with zero divisions or padding checks.
    pub fn fill_row(&self, y: usize, dst: &mut [u16]) {
        let sy = self.origin.1 + y * self.step;
        let row = &self.pixels[sy * self.stride + self.origin.0..];
        if self.step == 1 {
            for (out, &px) in dst.iter_mut().zip(row.iter()) {
                *out = u16::from(green_luma(px));
            }
        } else {
            let mut sx = 0;
            for out in dst.iter_mut() {
                *out = u16::from(green_luma(row[sx]));
                sx += self.step;
            }
        }
    }

    /// Luminance for a decoder pixel in row-major order.
    pub fn luma(&self, index: usize) -> u8 {
        let (x, y) = (index % W, index / W);
        if x < self.padding.0
            || y < self.padding.1
            || x >= self.padding.0 + self.size.0
            || y >= self.padding.1 + self.size.1
        {
            return 255;
        }
        let sx = self.origin.0 + (x - self.padding.0) * self.step;
        let sy = self.origin.1 + (y - self.padding.1) * self.step;
        green_luma(self.pixels[sy * self.stride + sx])
    }
}

/// A stable 8-bit luminance (`Y`) frame sampled directly by the QR decoder.
///
/// Used by the YUV422 Y-only double-buffered camera pipeline: centered mode
/// reads a native `W x H` center crop, while wide mode reads an integer
/// downsampled view with exact unpadded dimensions (e.g. `120 x 160`).
pub struct Luma8View<'a, const W: usize, const H: usize> {
    pixels: &'a [u8],
    stride: usize,
    origin: (usize, usize),
    size: (usize, usize),
    step: usize,
}

impl<'a, const W: usize, const H: usize> Luma8View<'a, W, H> {
    pub fn new(
        pixels: &'a [u8],
        width: usize,
        height: usize,
        centered: bool,
    ) -> Result<Self, TransportError> {
        if W == 0
            || H == 0
            || width < W
            || height < H
            || width
                .checked_mul(height)
                .is_none_or(|len| pixels.len() < len)
        {
            return Err(TransportError::InvalidDimensions);
        }
        let step = if centered {
            1
        } else {
            width.div_ceil(W).max(height.div_ceil(H))
        };
        let size = if centered {
            (W, H)
        } else {
            (width / step, height / step)
        };
        Ok(Self {
            pixels,
            stride: width,
            origin: if centered {
                ((width - W) / 2, (height - H) / 2)
            } else {
                (0, 0)
            },
            size,
            step,
        })
    }

    pub const fn active_size(&self) -> (usize, usize) {
        self.size
    }

    /// Fill one unpadded row (`0..self.size.1`) into `dst` (`dst.len() == self.size.0`).
    pub fn fill_row(&self, y: usize, dst: &mut [u16]) {
        let sy = self.origin.1 + y * self.step;
        let row = &self.pixels[sy * self.stride + self.origin.0..];
        if self.step == 1 {
            for (out, &px) in dst.iter_mut().zip(row.iter()) {
                *out = u16::from(px);
            }
        } else {
            let mut sx = 0;
            for out in dst.iter_mut() {
                *out = u16::from(row[sx]);
                sx += self.step;
            }
        }
    }
}

/// Downsamples an 8-bit luminance camera frame by 2x into `dst` (`(width/2) x (height/2)`).
pub fn downsample_luma8(
    src: &[u8],
    width: usize,
    height: usize,
    dst: &mut [u8],
) -> Result<(), TransportError> {
    let out_w = width / 2;
    let out_h = height / 2;
    if width < 2
        || height < 2
        || width.checked_mul(height).is_none_or(|n| src.len() < n)
        || dst.len() < out_w * out_h
    {
        return Err(TransportError::InvalidDimensions);
    }
    for y in 0..out_h {
        let src_row = &src[y * 2 * width..];
        let dst_row = &mut dst[y * out_w..(y + 1) * out_w];
        for (x, out) in dst_row.iter_mut().enumerate() {
            *out = src_row[x * 2];
        }
    }
    Ok(())
}

/// A camera-sized RGB565 to grayscale conversion without an intermediate image.
pub fn extract_rgb565(
    src: &[u16],
    width: usize,
    height: usize,
    zoom: bool,
    dst: &mut [u8],
) -> Result<(), TransportError> {
    let out_w = width / 2;
    let out_h = height / 2;
    if width < 2
        || height < 2
        || width.checked_mul(height).is_none_or(|n| src.len() < n)
        || dst.len() < out_w * out_h
    {
        return Err(TransportError::InvalidDimensions);
    }
    for y in 0..out_h {
        for x in 0..out_w {
            let (sx, sy) = if zoom {
                ((width - out_w) / 2 + x, (height - out_h) / 2 + y)
            } else {
                (x * 2, y * 2)
            };
            let pixel = src[sy * width + sx];
            dst[y * out_w + x] = green_luma(pixel);
        }
    }
    Ok(())
}

/// Volatile variant for a DMA-owned camera buffer.
///
/// # Safety
/// `src` must be non-null and point to at least `width * height` readable
/// `u16` values for the duration of this call. The caller must ensure the DMA
/// producer is stopped or otherwise synchronized while the values are read.
pub unsafe fn extract_rgb565_volatile(
    src: *const u16,
    width: usize,
    height: usize,
    zoom: bool,
    dst: &mut [u8],
) -> Result<(), TransportError> {
    let out_w = width / 2;
    let out_h = height / 2;
    if width < 2 || height < 2 || dst.len() < out_w * out_h || src.is_null() {
        return Err(TransportError::InvalidDimensions);
    }
    for y in 0..out_h {
        for x in 0..out_w {
            let (sx, sy) = if zoom {
                ((width - out_w) / 2 + x, (height - out_h) / 2 + y)
            } else {
                (x * 2, y * 2)
            };
            dst[y * out_w + x] = green_luma(core::ptr::read_volatile(src.add(sy * width + sx)));
        }
    }
    Ok(())
}

#[inline]
pub fn green_luma(pixel: u16) -> u8 {
    let green = ((pixel >> 5) & 0x3f) as u8;
    (green << 2) | (green >> 4)
}

/// Draws a QR module matrix through the board/UI-owned surface.
pub trait ModuleSurface {
    type Error;
    fn module(&mut self, x: usize, y: usize) -> Result<(), Self::Error>;
}
pub fn render_modules<S: ModuleSurface>(
    surface: &mut S,
    modules: &[bool],
    side: usize,
    scale: usize,
) -> Result<(), RenderError<S::Error>> {
    if scale < MIN_MODULE_SCALE || side.checked_mul(side) != Some(modules.len()) {
        return Err(RenderError::InvalidDimensions);
    }
    for y in 0..side {
        for x in 0..side {
            if modules[y * side + x] {
                for dy in 0..scale {
                    for dx in 0..scale {
                        surface
                            .module(
                                QUIET_ZONE * scale + x * scale + dx,
                                QUIET_ZONE * scale + y * scale + dy,
                            )
                            .map_err(RenderError::Surface)?;
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub enum RenderError<E> {
    InvalidDimensions,
    Surface(E),
}

const B32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const HEX: &[u8; 16] = b"0123456789ABCDEF";

fn b36(n: usize) -> Option<u8> {
    if n < 10 {
        Some(b'0' + n as u8)
    } else if n < 36 {
        Some(b'A' + (n as u8 - 10))
    } else {
        None
    }
}
fn from_b36(c: u8) -> Option<usize> {
    match c {
        b'0'..=b'9' => Some((c - b'0') as usize),
        b'A'..=b'Z' => Some((c - b'A' + 10) as usize),
        _ => None,
    }
}

pub fn parse_header(part: &[u8]) -> Result<(BbqrHeader, &[u8]), TransportError> {
    if part.len() < 8 || &part[..2] != b"B$" {
        return Err(TransportError::InvalidHeader);
    }
    let encoding = match part[2] {
        b'H' => BbqrEncoding::Hex,
        b'2' => BbqrEncoding::Base32,
        b'Z' => BbqrEncoding::ZlibBase32,
        _ => return Err(TransportError::UnsupportedEncoding),
    };
    let parts = from_b36(part[4]).ok_or(TransportError::InvalidHeader)? * 36
        + from_b36(part[5]).ok_or(TransportError::InvalidHeader)?;
    let index = from_b36(part[6]).ok_or(TransportError::InvalidHeader)? * 36
        + from_b36(part[7]).ok_or(TransportError::InvalidHeader)?;
    if parts == 0 || parts > MAX_FRAGMENTS || index >= parts {
        return Err(TransportError::TooManyParts);
    }
    Ok((
        BbqrHeader {
            encoding,
            file_type: part[3],
            parts,
            index,
        },
        &part[8..],
    ))
}

fn decode_hex(input: &[u8], out: &mut [u8]) -> Result<usize, TransportError> {
    if input.len() % 2 != 0 || out.len() < input.len() / 2 {
        return Err(TransportError::InvalidPart);
    }
    for (i, pair) in input.chunks_exact(2).enumerate() {
        let hi = HEX
            .iter()
            .position(|&x| x == pair[0])
            .ok_or(TransportError::InvalidPart)?;
        let lo = HEX
            .iter()
            .position(|&x| x == pair[1])
            .ok_or(TransportError::InvalidPart)?;
        out[i] = ((hi << 4) | lo) as u8;
    }
    Ok(input.len() / 2)
}
fn decode_b32(input: &[u8], out: &mut [u8]) -> Result<usize, TransportError> {
    if input.len() % 8 == 1 {
        return Err(TransportError::InvalidPart);
    }
    let mut acc = 0u32;
    let mut bits = 0usize;
    let mut n = 0;
    for &c in input {
        let v = B32
            .iter()
            .position(|&x| x == c)
            .ok_or(TransportError::InvalidPart)? as u32;
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            if n >= out.len() {
                return Err(TransportError::TooLarge);
            }
            out[n] = (acc >> bits) as u8;
            n += 1;
            // Keep only the not-yet-emitted tail. Without this mask, a
            // large fragment eventually overflows the u32 accumulator even
            // though the decoder is otherwise correctly bounded.
            acc = if bits == 0 {
                0
            } else {
                acc & ((1u32 << bits) - 1)
            };
        }
    }
    if bits != 0 && (acc & ((1 << bits) - 1)) != 0 {
        return Err(TransportError::InvalidPart);
    }
    Ok(n)
}

#[derive(Clone, Copy)]
struct Part {
    seen: bool,
    offset: usize,
    len: usize,
}
impl Part {
    const EMPTY: Self = Self {
        seen: false,
        offset: 0,
        len: 0,
    };
}

pub struct BbqrCollector<const N: usize = MAX_PSBT_BYTES> {
    data: [u8; N],
    parts: [Part; MAX_FRAGMENTS],
    header: Option<BbqrHeader>,
    chunk: usize,
    seen: usize,
}
impl<const N: usize> BbqrCollector<N> {
    pub const fn new() -> Self {
        Self {
            data: [0; N],
            parts: [Part::EMPTY; MAX_FRAGMENTS],
            header: None,
            chunk: 0,
            seen: 0,
        }
    }
    pub fn push(&mut self, input: &[u8]) -> Result<bool, TransportError> {
        let (h, body) = parse_header(input)?;
        if let Some(old) = self.header {
            if old.encoding != h.encoding || old.file_type != h.file_type || old.parts != h.parts {
                return Err(TransportError::MismatchedSession);
            }
        }
        if self.parts[h.index].seen {
            // A retransmitted index is intentionally ignored. This also
            // avoids allowing a malformed duplicate to disturb a valid
            // session that already recorded this fragment.
            return Ok(self.is_complete());
        }
        let len = match h.encoding {
            BbqrEncoding::Hex => {
                if body.len() % 2 != 0 {
                    return Err(TransportError::InvalidPart);
                }
                body.len() / 2
            }
            BbqrEncoding::Base32 | BbqrEncoding::ZlibBase32 => {
                if body.len() % 8 == 1 {
                    return Err(TransportError::InvalidPart);
                }
                body.len().checked_mul(5).ok_or(TransportError::TooLarge)? / 8
            }
        };
        if len == 0 {
            return Err(TransportError::InvalidPart);
        }
        let capacity = core::cmp::min(N, MAX_PSBT_BYTES);
        if len > capacity {
            return Err(TransportError::TooLarge);
        }
        if h.index + 1 != h.parts {
            if self.chunk == 0 {
                self.chunk = len;
            } else if self.chunk != len {
                return Err(TransportError::InvalidPart);
            }
        }
        // Do not infer the common chunk size from a runt received first.
        // It is established by the first non-final fragment.
        // A final runt may arrive first. It is held at offset zero until a
        // regular part reveals the common chunk size, then moved into place.
        if h.index + 1 != h.parts && self.seen > 0 {
            let final_index = h.parts - 1;
            let final_part = self.parts[final_index];
            if final_part.seen && final_part.offset == 0 {
                if final_part.len > self.chunk {
                    return Err(TransportError::InvalidPart);
                }
                let final_offset = final_index
                    .checked_mul(self.chunk)
                    .ok_or(TransportError::TooLarge)?;
                if final_offset
                    .checked_add(final_part.len)
                    .ok_or(TransportError::TooLarge)?
                    > capacity
                {
                    return Err(TransportError::TooLarge);
                }
                self.data.copy_within(0..final_part.len, final_offset);
                self.parts[final_index].offset = final_offset;
            }
        }
        let offset = h
            .index
            .checked_mul(self.chunk)
            .ok_or(TransportError::TooLarge)?;
        if offset.checked_add(len).ok_or(TransportError::TooLarge)? > capacity {
            return Err(TransportError::TooLarge);
        }
        let destination = &mut self.data[offset..offset + len];
        match h.encoding {
            BbqrEncoding::Hex => decode_hex(body, destination)?,
            BbqrEncoding::Base32 | BbqrEncoding::ZlibBase32 => decode_b32(body, destination)?,
        };
        if self.header.is_none() {
            self.header = Some(h);
        }
        self.parts[h.index] = Part {
            seen: true,
            offset,
            len,
        };
        self.seen += 1;
        Ok(self.is_complete())
    }
    fn is_complete(&self) -> bool {
        self.header.map_or(false, |h| self.seen == h.parts)
    }
    pub fn is_complete_session(&self) -> bool {
        self.is_complete()
    }
    /// Number of unique fragments received and total fragments expected.
    pub fn progress(&self) -> (usize, usize) {
        self.header
            .map_or((0, 0), |header| (self.seen.min(header.parts), header.parts))
    }
    pub fn finish(&mut self) -> Result<&[u8], TransportError> {
        let h = self.header.ok_or(TransportError::Incomplete)?;
        if self.seen != h.parts {
            return Err(TransportError::Incomplete);
        }
        let mut end = 0;
        for i in 0..h.parts {
            let p = self.parts[i];
            if !p.seen {
                return Err(TransportError::Incomplete);
            };
            end = end.max(p.offset + p.len);
        }
        if h.encoding == BbqrEncoding::ZlibBase32 {
            let limit = core::cmp::min(N, MAX_PSBT_BYTES);
            let v = miniz_oxide::inflate::decompress_to_vec_with_limit(&self.data[..end], limit)
                .map_err(|_| TransportError::InvalidPart)?;
            let n = v.len();
            self.data[..n].copy_from_slice(&v);
            Ok(&self.data[..n])
        } else {
            Ok(&self.data[..end])
        }
    }
    pub fn as_bytes(&self) -> Result<&[u8], TransportError> {
        if self
            .header
            .map_or(false, |h| h.encoding == BbqrEncoding::ZlibBase32)
        {
            Err(TransportError::Incomplete)
        } else if self.is_complete() {
            let end = self
                .parts
                .iter()
                .take(self.header.unwrap().parts)
                .map(|p| p.offset + p.len)
                .max()
                .unwrap_or(0);
            Ok(&self.data[..end])
        } else {
            Err(TransportError::Incomplete)
        }
    }
}

pub struct BbqrEncoder;
impl BbqrEncoder {
    pub fn encode<const M: usize>(
        data: &[u8],
        file_type: u8,
        encoding: BbqrEncoding,
        chunk_bytes: usize,
        out: &mut [heapless::Vec<u8, M>],
    ) -> Result<usize, TransportError> {
        if data.len() > MAX_PSBT_BYTES || chunk_bytes == 0 {
            return Err(TransportError::TooLarge);
        }
        let compressed = if encoding == BbqrEncoding::ZlibBase32 {
            Some(miniz_oxide::deflate::compress_to_vec(data, 9))
        } else {
            None
        };
        let source = compressed.as_deref().unwrap_or(data);
        if source.len() > MAX_PSBT_BYTES {
            return Err(TransportError::TooLarge);
        }
        let parts = source
            .len()
            .checked_add(chunk_bytes - 1)
            .ok_or(TransportError::TooLarge)?
            / chunk_bytes;
        if parts == 0 || parts > MAX_FRAGMENTS || parts > out.len() {
            return Err(TransportError::TooManyParts);
        }
        for i in 0..parts {
            let body =
                &source[i * chunk_bytes..core::cmp::min(source.len(), (i + 1) * chunk_bytes)];
            let mut encoded = heapless::Vec::<u8, M>::new();
            let code = match encoding {
                BbqrEncoding::Hex => b'H',
                BbqrEncoding::Base32 | BbqrEncoding::ZlibBase32 => {
                    if encoding == BbqrEncoding::ZlibBase32 {
                        b'Z'
                    } else {
                        b'2'
                    }
                }
            };
            for &c in body {
                if encoding == BbqrEncoding::Hex {
                    encoded
                        .extend_from_slice(&[HEX[(c >> 4) as usize], HEX[(c & 15) as usize]])
                        .map_err(|_| TransportError::OutputTooSmall)?;
                }
            }
            if encoding != BbqrEncoding::Hex {
                let mut acc = 0u32;
                let mut bits = 0;
                for &c in body {
                    acc = (acc << 8) | c as u32;
                    bits += 8;
                    while bits >= 5 {
                        bits -= 5;
                        encoded
                            .push(B32[((acc >> bits) & 31) as usize])
                            .map_err(|_| TransportError::OutputTooSmall)?;
                    }
                }
                if bits > 0 {
                    encoded
                        .push(B32[((acc << (5 - bits)) & 31) as usize])
                        .map_err(|_| TransportError::OutputTooSmall)?;
                }
            }
            let mut header = [0u8; 8];
            header[..4].copy_from_slice(&[b'B', b'$', code, file_type]);
            header[4] = b36(parts / 36).ok_or(TransportError::TooManyParts)?;
            header[5] = b36(parts % 36).unwrap();
            header[6] = b36(i / 36).unwrap();
            header[7] = b36(i % 36).unwrap();
            out[i].clear();
            out[i]
                .extend_from_slice(&header)
                .map_err(|_| TransportError::OutputTooSmall)?;
            out[i]
                .extend_from_slice(&encoded)
                .map_err(|_| TransportError::OutputTooSmall)?;
        }
        Ok(parts)
    }
}

/// A bounded BBQr sequence that renders one frame at a time without allocating.
pub struct BbqrExport<'a> {
    source: &'a [u8],
    chunk_bytes: usize,
    parts: usize,
}

impl<'a> BbqrExport<'a> {
    pub fn new_psbt(data: &'a [u8], chunk_bytes: usize) -> Result<Self, TransportError> {
        if data.is_empty() || data.len() > MAX_PSBT_BYTES || chunk_bytes == 0 {
            return Err(TransportError::TooLarge);
        }
        let parts = data
            .len()
            .checked_add(chunk_bytes - 1)
            .ok_or(TransportError::TooLarge)?
            / chunk_bytes;
        // RFC 4648 Base32 consumes five input bytes per eight output
        // characters. BBQr requires all non-final blocks to contain complete
        // bytes, without padding bits between fragments.
        if parts > 1 && chunk_bytes % 5 != 0 {
            return Err(TransportError::InvalidPart);
        }
        if parts == 0 || parts > MAX_FRAGMENTS {
            return Err(TransportError::TooManyParts);
        }
        Ok(Self {
            source: data,
            chunk_bytes,
            parts,
        })
    }

    pub fn frame_count(&self) -> usize {
        self.parts
    }

    pub fn frame<const M: usize>(
        &self,
        index: usize,
        out: &mut heapless::Vec<u8, M>,
    ) -> Result<(), TransportError> {
        if index >= self.parts {
            return Err(TransportError::InvalidPart);
        }
        let start = index
            .checked_mul(self.chunk_bytes)
            .ok_or(TransportError::TooLarge)?;
        let end = core::cmp::min(self.source.len(), start + self.chunk_bytes);
        let body = &self.source[start..end];

        out.clear();
        let mut header = [0u8; 8];
        header[..4].copy_from_slice(b"B$2P");
        header[4] = b36(self.parts / 36).ok_or(TransportError::TooManyParts)?;
        header[5] = b36(self.parts % 36).ok_or(TransportError::TooManyParts)?;
        header[6] = b36(index / 36).ok_or(TransportError::TooManyParts)?;
        header[7] = b36(index % 36).ok_or(TransportError::TooManyParts)?;
        out.extend_from_slice(&header)
            .map_err(|_| TransportError::OutputTooSmall)?;

        let mut acc = 0u32;
        let mut bits = 0;
        for &byte in body {
            acc = (acc << 8) | byte as u32;
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                out.push(B32[((acc >> bits) & 31) as usize])
                    .map_err(|_| TransportError::OutputTooSmall)?;
            }
        }
        if bits > 0 {
            out.push(B32[((acc << (5 - bits)) & 31) as usize])
                .map_err(|_| TransportError::OutputTooSmall)?;
        }
        Ok(())
    }
}

impl fmt::Debug for BbqrCollector<MAX_PSBT_BYTES> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BbqrCollector")
            .field("seen", &self.seen)
            .finish()
    }
}

/// Bounded collector for Sparrow's animated `ur:crypto-psbt` fountain QRs.
pub struct UrPsbtCollector {
    decoder: ur::fountain::Decoder,
    psbt: Option<Vec<u8>>,
    accepted_count: usize,
    parts: usize,
    /// `(len, fnv64)` of the last valid frame processed, to skip heap
    /// allocation and CBOR/bytewords parsing on consecutive identical frames.
    last_frame_sig: Option<(usize, u64)>,
}

fn payload_sig(bytes: &[u8]) -> (usize, u64) {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (bytes.len(), hash)
}

impl UrPsbtCollector {
    pub fn new() -> Self {
        Self {
            decoder: ur::fountain::Decoder::default(),
            psbt: None,
            accepted_count: 0,
            parts: 0,
            last_frame_sig: None,
        }
    }

    pub fn push(&mut self, input: &[u8]) -> Result<bool, TransportError> {
        let sig = payload_sig(input);
        if self.last_frame_sig == Some(sig) {
            return Ok(self.psbt.is_some() || self.decoder.complete());
        }
        let text = core::str::from_utf8(input).map_err(|_| TransportError::InvalidPart)?;
        let normalized = text.to_ascii_lowercase();
        if !normalized.starts_with("ur:crypto-psbt/") {
            return Err(TransportError::InvalidHeader);
        }
        let (kind, decoded) = ur::decode(&normalized).map_err(|_| TransportError::InvalidPart)?;
        match kind {
            ur::ur::Kind::SinglePart => {
                self.psbt = Some(decode_cbor_bytes_owned(decoded)?);
                self.parts = 1;
                self.accepted_count = 1;
            }
            ur::ur::Kind::MultiPart => {
                let (sequence, parts, message_len) = fountain_limits(&decoded)?;
                // We use the bounded fountain decoder directly, so validate the
                // URI indices here as ur::Decoder::receive would do.
                let indices = normalized
                    .strip_prefix("ur:crypto-psbt/")
                    .and_then(|rest| rest.split_once('/'))
                    .and_then(|(indices, _)| indices.split_once('-'))
                    .ok_or(TransportError::InvalidPart)?;
                let index = indices
                    .0
                    .parse::<usize>()
                    .map_err(|_| TransportError::InvalidPart)?;
                let total = indices
                    .1
                    .parse::<usize>()
                    .map_err(|_| TransportError::InvalidPart)?;
                if sequence == 0 || index != sequence || total != parts {
                    return Err(TransportError::InvalidPart);
                }
                if parts == 0 || parts > MAX_FRAGMENTS || message_len > MAX_PSBT_BYTES + 5 {
                    return Err(TransportError::TooLarge);
                }
                if self.parts != 0 && self.parts != parts {
                    return Err(TransportError::MismatchedSession);
                }
                let part: ur::fountain::Part =
                    minicbor::decode(&decoded).map_err(|_| TransportError::InvalidPart)?;
                let accepted = self
                    .decoder
                    .receive(part)
                    .map_err(|_| TransportError::MismatchedSession)?;
                self.parts = parts;
                // Fountain repair frames received after the first animation
                // cycle still carry useful information. Count every unique
                // equation accepted by the decoder, but never count repeats.
                if accepted {
                    self.accepted_count = self.accepted_count.saturating_add(1);
                }
            }
        }
        self.last_frame_sig = Some(sig);
        Ok(self.psbt.is_some() || self.decoder.complete())
    }

    /// Estimated useful fountain equations and the source fragment count.
    pub fn progress(&self) -> (usize, usize) {
        if self.psbt.is_some() || self.decoder.complete() {
            let total = self.parts.max(1);
            (total, total)
        } else {
            // An accepted equation can occasionally be algebraically
            // redundant. Reserve a full bar for verified reconstruction.
            (
                self.accepted_count.min(self.parts.saturating_sub(1)),
                self.parts,
            )
        }
    }

    pub fn finish(&mut self) -> Result<Vec<u8>, TransportError> {
        if let Some(psbt) = self.psbt.take() {
            return Ok(psbt);
        }
        if !self.decoder.complete() {
            return Err(TransportError::Incomplete);
        }
        let decoder = core::mem::take(&mut self.decoder);
        let message = decoder
            .message()
            .map_err(|_| TransportError::InvalidPart)?
            .ok_or(TransportError::Incomplete)?;
        // Release fountain fragments before handing the reassembled message
        // to CBOR decoding; this keeps peak heap use bounded on the board.
        drop(decoder);
        decode_cbor_bytes_owned(message)
    }
}

impl Default for UrPsbtCollector {
    fn default() -> Self {
        Self::new()
    }
}

fn fountain_limits(cbor: &[u8]) -> Result<(usize, usize, usize), TransportError> {
    if cbor.first() != Some(&0x85) {
        return Err(TransportError::InvalidPart);
    }
    let mut offset = 1;
    let sequence = cbor_uint(cbor, &mut offset)?;
    let parts = cbor_uint(cbor, &mut offset)?;
    let message_len = cbor_uint(cbor, &mut offset)?;
    Ok((sequence, parts, message_len))
}

fn decode_cbor_bytes_owned(mut cbor: Vec<u8>) -> Result<Vec<u8>, TransportError> {
    let mut offset = 0;
    let len = cbor_len(&cbor, &mut offset, 2)?;
    if len > MAX_PSBT_BYTES || offset.checked_add(len) != Some(cbor.len()) {
        return Err(TransportError::TooLarge);
    }
    cbor.copy_within(offset.., 0);
    cbor.truncate(len);
    Ok(cbor)
}

fn cbor_uint(cbor: &[u8], offset: &mut usize) -> Result<usize, TransportError> {
    cbor_len(cbor, offset, 0)
}

fn cbor_len(cbor: &[u8], offset: &mut usize, expected_major: u8) -> Result<usize, TransportError> {
    let initial = *cbor.get(*offset).ok_or(TransportError::InvalidPart)?;
    *offset += 1;
    if initial >> 5 != expected_major {
        return Err(TransportError::InvalidPart);
    }
    let additional = initial & 0x1f;
    let bytes = match additional {
        value @ 0..=23 => return Ok(value as usize),
        24 => 1,
        25 => 2,
        26 => 4,
        _ => return Err(TransportError::InvalidPart),
    };
    if offset.checked_add(bytes).is_none_or(|end| end > cbor.len()) {
        return Err(TransportError::InvalidPart);
    }
    let mut value = 0usize;
    for &byte in &cbor[*offset..*offset + bytes] {
        value = value
            .checked_mul(256)
            .and_then(|value| value.checked_add(byte as usize))
            .ok_or(TransportError::TooLarge)?;
    }
    *offset += bytes;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn qr_image(payload: &[u8]) -> Vec<u8> {
        let qr = qrcode::QrCode::with_error_correction_level(payload, qrcode::EcLevel::L).unwrap();
        let side = qr.width();
        let scale = 3;
        assert!((side + 8) * scale <= 512);
        let offset = (512 - side * scale) / 2;
        let mut image = vec![255; 512 * 512];
        for y in 0..side {
            for x in 0..side {
                if qr[(x, y)] == qrcode::Color::Dark {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            image[(offset + y * scale + dy) * 512 + offset + x * scale + dx] = 0;
                        }
                    }
                }
            }
        }
        image
    }

    #[test]
    fn camera_payload_accepts_normal_density_bbqr_full_parts_and_final_runt() {
        let mut psbt = vec![0; 1300];
        psbt[..5].copy_from_slice(b"psbt\xff");
        let mut frames = [
            heapless::Vec::<u8, CAMERA_QR_PAYLOAD_CAPACITY>::new(),
            heapless::Vec::new(),
        ];
        BbqrEncoder::encode(&psbt, b'P', BbqrEncoding::Base32, 1250, &mut frames).unwrap();
        assert_eq!(frames[0].len(), 2008);
        assert!(frames[1].len() < 1024);
        let full = qr_image(&frames[0]);
        let runt = qr_image(&frames[1]);

        // Isolate the payload-copy limit with ideal images: the old capacity
        // accepts only the final runt, so a scan can stall with partial progress.
        let mut old = QuircDecoder::<512, 512, 1024>::new();
        assert_eq!(old.decode(&full), Err(QuircError::PayloadTooLarge));
        assert_eq!(old.decode(&runt).unwrap().unwrap().0, frames[1].as_slice());
        drop(old);

        let mut decoder = QuircDecoder::<512, 512, CAMERA_QR_PAYLOAD_CAPACITY>::new();
        let mut collector = BbqrCollector::<MAX_PSBT_BYTES>::new();
        assert!(!collector
            .push(decoder.decode(&runt).unwrap().unwrap().0)
            .unwrap());
        assert_eq!(collector.progress(), (1, 2));
        assert!(collector
            .push(decoder.decode(&full).unwrap().unwrap().0)
            .unwrap());
        assert_eq!(collector.finish().unwrap(), psbt);

        // Increasing the supported frame size must retain a hard payload bound.
        let oversized = qr_image(&vec![b'A'; CAMERA_QR_PAYLOAD_CAPACITY + 1]);
        assert_eq!(decoder.decode(&oversized), Err(QuircError::PayloadTooLarge));
    }

    #[test]
    fn animated_crypto_psbt_ur_roundtrip() {
        let psbt = b"psbt\xffanimated test payload";
        let mut cbor = vec![0x58, psbt.len() as u8];
        cbor.extend_from_slice(psbt);
        let mut encoder = ur::Encoder::new(&cbor, 6, "crypto-psbt").unwrap();
        let parts = encoder.fragment_count();
        let mut collector = UrPsbtCollector::new();
        let first = encoder.next_part().unwrap().to_uppercase();
        assert!(!collector.push(first.as_bytes()).unwrap());
        assert_eq!(collector.progress(), (1, parts));
        assert!(!collector.push(first.as_bytes()).unwrap());
        assert_eq!(collector.progress(), (1, parts));
        while !collector
            .push(encoder.next_part().unwrap().to_uppercase().as_bytes())
            .unwrap()
        {}
        assert_eq!(collector.progress(), (parts, parts));
        assert_eq!(collector.finish().unwrap(), psbt);

        // Starting midway through a looping animation should still show
        // progress when the first scanned frame is a fountain repair frame.
        let mut encoder = ur::Encoder::new(&cbor, 6, "crypto-psbt").unwrap();
        for _ in 0..parts {
            encoder.next_part().unwrap();
        }
        let mut collector = UrPsbtCollector::new();
        assert!(!collector
            .push(encoder.next_part().unwrap().as_bytes())
            .unwrap());
        assert_eq!(collector.progress(), (1, parts));
    }

    #[test]
    fn crypto_psbt_ur_rejects_forged_indices_without_advancing() {
        let cbor = b"\x45psbt\xff";
        let mut encoder = ur::Encoder::new(cbor, 3, "crypto-psbt").unwrap();
        let first = encoder.next_part().unwrap();
        let payload = first.rsplit('/').next().unwrap();
        let mut collector = UrPsbtCollector::new();
        for indices in ["0-2", "1-0", "2-2", "1-3"] {
            let forged = alloc::format!("ur:crypto-psbt/{indices}/{payload}");
            assert_eq!(
                collector.push(forged.as_bytes()),
                Err(TransportError::InvalidPart)
            );
            assert_eq!(collector.progress(), (0, 0));
        }
        assert!(!collector.push(first.as_bytes()).unwrap());
        assert!(collector
            .push(encoder.next_part().unwrap().as_bytes())
            .unwrap());
        assert_eq!(collector.finish().unwrap(), b"psbt\xff");
    }

    #[test]
    fn crypto_psbt_ur_verifies_reassembled_message_checksum() {
        let cbor = b"\x45psbt\xff";
        let mut encoder = ur::Encoder::new(cbor, cbor.len(), "crypto-psbt").unwrap();
        let frame = encoder.next_part().unwrap();
        let (_, mut decoded) = ur::decode(&frame).unwrap();
        // Corrupt only the message data, preserving valid CBOR and the
        // original fountain checksum. Re-encode a valid outer bytewords CRC.
        *decoded.last_mut().unwrap() ^= 1;
        let body = ur::bytewords::encode(&decoded, ur::bytewords::Style::Minimal);
        let forged = alloc::format!("ur:crypto-psbt/1-1/{body}");
        let mut collector = UrPsbtCollector::new();
        assert!(collector.push(forged.as_bytes()).unwrap());
        assert_eq!(collector.finish(), Err(TransportError::InvalidPart));

        // A failed transfer must not prevent a fresh valid scan.
        let mut collector = UrPsbtCollector::new();
        assert!(collector.push(frame.as_bytes()).unwrap());
        assert_eq!(collector.finish().unwrap(), b"psbt\xff");
    }

    #[test]
    fn animated_ur_recovers_after_missing_initial_cycle_and_most_frames() {
        // Model joining a running laptop animation and decoding only one in
        // five frames. The systematic (unmixed) first cycle is entirely missed.
        let mut psbt = vec![0; 4096];
        for (i, byte) in psbt.iter_mut().enumerate() {
            *byte = (i.wrapping_mul(73) ^ (i >> 3)) as u8;
        }
        psbt[..5].copy_from_slice(b"psbt\xff");
        let mut cbor = vec![0x59, 0x10, 0x00];
        cbor.extend_from_slice(&psbt);
        let mut encoder = ur::Encoder::new(&cbor, 100, "crypto-psbt").unwrap();
        let parts = encoder.fragment_count();
        for _ in 0..parts * 2 {
            encoder.next_part().unwrap();
        }
        // Restarting the receiver must work even though the sender continues
        // producing repair frames instead of restarting its initial cycle.
        for _ in 0..2 {
            let mut collector = UrPsbtCollector::new();
            let mut complete = false;
            for frame in 0..parts * 100 {
                let part = encoder.next_part().unwrap().to_uppercase();
                if frame % 5 != 0 {
                    continue;
                }
                complete = collector.push(part.as_bytes()).unwrap();
                if complete {
                    break;
                }
                let progress = collector.progress();
                assert!(!collector.push(part.as_bytes()).unwrap());
                assert_eq!(collector.progress(), progress);
            }
            assert!(complete, "repair frames must reconstruct the message");
            assert_eq!(collector.finish().unwrap(), psbt);
        }
    }

    #[test]
    fn crypto_psbt_ur_rejects_other_types_and_oversized_headers() {
        let cbor = [0x44, b'p', b's', b'b', b't'];
        let other = ur::ur::encode(&cbor, &ur::Type::Bytes);
        assert_eq!(
            UrPsbtCollector::new().push(other.as_bytes()),
            Err(TransportError::InvalidHeader)
        );

        let oversized = [0x85, 0x01, 0x01, 0x1a, 0x00, 0x01, 0x00, 0x01];
        assert_eq!(fountain_limits(&oversized), Ok((1, 1, 65_537)));
    }

    #[test]
    fn shuffled_duplicates_and_hex() {
        let input = b"0123456789abcdef";
        let mut out = [
            heapless::Vec::<u8, 64>::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
        ];
        let n = BbqrEncoder::encode(input, b'P', BbqrEncoding::Hex, 4, &mut out).unwrap();
        let mut c = BbqrCollector::<64>::new();
        assert_eq!(c.progress(), (0, 0));
        assert!(!c.push(&out[2]).unwrap());
        assert_eq!(c.progress(), (1, 4));
        assert!(!c.push(&out[0]).unwrap());
        assert!(!c.push(&out[0]).unwrap());
        assert_eq!(c.progress(), (2, 4));
        assert!(!c.push(&out[1]).unwrap());
        assert!(c.push(&out[3]).unwrap());
        assert_eq!(c.progress(), (4, 4));
        assert_eq!(c.finish().unwrap(), input);
        assert_eq!(n, 4);
    }
    #[test]
    fn base32_roundtrip() {
        let input = b"hello BBQr";
        let mut out = [
            heapless::Vec::<u8, 64>::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
        ];
        BbqrEncoder::encode(input, b'P', BbqrEncoding::Base32, 4, &mut out).unwrap();
        let mut c = BbqrCollector::<64>::new();
        for p in &out {
            if !p.is_empty() {
                c.push(p).unwrap();
            }
        }
        assert_eq!(c.finish().unwrap(), input);
    }

    #[test]
    fn zlib_roundtrip_and_limit() {
        let input = b"repeated PSBT-like data repeated PSBT-like data repeated PSBT-like data";
        let mut out = [
            heapless::Vec::<u8, 128>::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
            heapless::Vec::new(),
        ];
        let n = BbqrEncoder::encode(input, b'P', BbqrEncoding::ZlibBase32, 8, &mut out).unwrap();
        let mut c = BbqrCollector::<128>::new();
        for part in out.iter().take(n).rev() {
            c.push(part).unwrap();
        }
        assert_eq!(c.finish().unwrap(), input);
    }

    #[test]
    fn streaming_psbt_export_roundtrips() {
        let input = b"psbt\xffsigned payload signed payload signed payload";
        let export = BbqrExport::new_psbt(input, 10).unwrap();
        let mut collector = BbqrCollector::<128>::new();
        for index in 0..export.frame_count() {
            let mut frame = heapless::Vec::<u8, 64>::new();
            export.frame(index, &mut frame).unwrap();
            collector.push(&frame).unwrap();
        }
        assert_eq!(collector.finish().unwrap(), input);
    }

    #[test]
    fn streaming_export_frames_fit_display_qr() {
        let mut input = [0u8; 1024];
        let mut state = 0x9e37_79b9u32;
        for byte in &mut input {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            *byte = state as u8;
        }
        let export = BbqrExport::new_psbt(&input, 45).unwrap();
        for index in 0..export.frame_count() {
            let mut frame = heapless::Vec::<u8, 84>::new();
            export.frame(index, &mut frame).unwrap();
            assert!(frame.len() <= 84);
            let mut modules = [false; EXPORT_QR_MODULES];
            encode_export_qr(&frame, &mut modules).unwrap();
        }
    }

    #[test]
    fn streaming_export_reassembles_as_one_base32_payload() {
        let mut input = [0u8; 1024];
        for (index, byte) in input.iter_mut().enumerate() {
            *byte = index.wrapping_mul(37) as u8;
        }
        let export = BbqrExport::new_psbt(&input, 45).unwrap();
        let mut encoded = Vec::new();
        for index in 0..export.frame_count() {
            let mut frame = heapless::Vec::<u8, 84>::new();
            export.frame(index, &mut frame).unwrap();
            encoded.extend_from_slice(&frame[8..]);
        }
        let mut decoded = vec![0u8; encoded.len() * 5 / 8];
        let decoded_len = decode_b32(&encoded, &mut decoded).unwrap();
        assert_eq!(&decoded[..decoded_len], &input);
    }

    #[test]
    fn streaming_export_rejects_padded_non_final_blocks() {
        assert_eq!(
            BbqrExport::new_psbt(&[0u8; 100], 47).map(|_| ()),
            Err(TransportError::InvalidPart)
        );
    }

    #[test]
    fn export_qr_matches_reference_encoder_for_mask_zero() {
        let input =
            b"B$2P0300ABCDEFGHIJKLMNOPQRSTUVWXYZ234567ABCDEFGHIJKLMNOPQRSTUVWXYZ234567ABCDEFGHIJKL";
        assert_eq!(input.len(), 84);
        let mut actual = [false; EXPORT_QR_MODULES];
        encode_export_qr(input, &mut actual).unwrap();

        let version = qrcode::Version::Normal(5);
        let level = qrcode::EcLevel::M;
        let mut bits = qrcode::bits::Bits::new(version);
        bits.push_byte_data(input).unwrap();
        bits.push_terminator(level).unwrap();
        let raw = bits.into_bytes();
        let (data, ec) = qrcode::ec::construct_codewords(&raw, version, level).unwrap();
        let mut canvas = qrcode::canvas::Canvas::new(version, level);
        canvas.draw_all_functional_patterns();
        canvas.draw_data(&data, &ec);
        canvas.apply_mask(qrcode::canvas::MaskPattern::Checkerboard);
        for (index, color) in canvas.into_colors().into_iter().enumerate() {
            assert_eq!(
                actual[index],
                color == qrcode::Color::Dark,
                "module {index}"
            );
        }
    }

    #[test]
    fn compact_seed_qr_matches_reference_byte_mode() {
        for entropy in [&[0x35u8; 16][..], &[0xa7u8; 32][..]] {
            let actual = encode_compact_seed_qr(entropy).unwrap();
            let version = qrcode::Version::Normal(if entropy.len() == 16 { 1 } else { 2 });
            let level = qrcode::EcLevel::L;
            let mut bits = qrcode::bits::Bits::new(version);
            bits.push_byte_data(entropy).unwrap();
            bits.push_terminator(level).unwrap();
            let raw = bits.into_bytes();
            let (data, ec) = qrcode::ec::construct_codewords(&raw, version, level).unwrap();
            let mut canvas = qrcode::canvas::Canvas::new(version, level);
            canvas.draw_all_functional_patterns();
            canvas.draw_data(&data, &ec);
            canvas.apply_mask(qrcode::canvas::MaskPattern::Checkerboard);
            for (index, color) in canvas.into_colors().into_iter().enumerate() {
                assert_eq!(
                    actual.modules[index],
                    color == qrcode::Color::Dark,
                    "module {index}, version {version:?}"
                );
            }
        }
    }

    #[test]
    fn direct_camera_views_preserve_wide_sampling_and_expand_native_crop() {
        let pixels: Vec<u16> = (0..240 * 320).map(|i| ((i % 64) as u16) << 5).collect();
        let original = pixels.clone();
        let wide = Rgb565View::<160, 160>::new(&pixels, 240, 320, false).unwrap();
        let native = Rgb565View::<160, 160>::new(&pixels, 240, 320, true).unwrap();
        let mut old_wide = vec![0; 120 * 160];
        extract_rgb565(&pixels, 240, 320, false, &mut old_wide).unwrap();
        for y in 0..160 {
            for x in 0..160 {
                let expected = if (20..140).contains(&x) {
                    old_wide[y * 120 + x - 20]
                } else {
                    255
                };
                assert_eq!(wide.luma(y * 160 + x), expected);
                assert_eq!(
                    native.luma(y * 160 + x),
                    green_luma(pixels[(80 + y) * 240 + 40 + x])
                );
            }
        }
        assert_eq!(pixels, original);
        assert!(Rgb565View::<160, 160>::new(&pixels[..100], 240, 320, true).is_err());
        assert!(Rgb565View::<0, 160>::new(&pixels, 240, 320, true).is_err());
        assert!(Rgb565View::<160, 160>::new(&pixels, 120, 320, true).is_err());
    }

    #[test]
    fn native_camera_view_decodes_ur_symbol_wider_than_old_crop() {
        let mut cbor = vec![0x58, 150];
        cbor.extend_from_slice(&[0x5a; 150]);
        let mut encoder = ur::Encoder::new(&cbor, 80, "crypto-psbt").unwrap();
        let part = encoder.next_part().unwrap().to_uppercase();
        let qr = qrcode::QrCode::with_error_correction_level(&part, qrcode::EcLevel::L).unwrap();
        let side = qr.width();
        let scale = 3;
        assert!(side * scale > 120 && side * scale < 160);
        let (left, top) = ((240 - side * scale) / 2, (320 - side * scale) / 2);
        let mut pixels = vec![0xffff; 240 * 320];
        for y in 0..side {
            for x in 0..side {
                if qr[(x, y)] == qrcode::Color::Dark {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            pixels[(top + y * scale + dy) * 240 + left + x * scale + dx] = 0;
                        }
                    }
                }
            }
        }
        let mut old_gray = vec![0; 120 * 160];
        extract_rgb565(&pixels, 240, 320, true, &mut old_gray).unwrap();
        let mut old = QuircDecoder::<120, 160, CAMERA_QR_PAYLOAD_CAPACITY>::new();
        assert_eq!(old.decode(&old_gray).unwrap(), None);
        drop(old);

        let view = Rgb565View::<160, 160>::new(&pixels, 240, 320, true).unwrap();
        let mut decoder = QuircDecoder::<160, 160, CAMERA_QR_PAYLOAD_CAPACITY>::new();
        let (decoded, _) = decoder
            .decode_luma_with_timing(|index| view.luma(index), || 0)
            .unwrap();
        assert_eq!(decoded.unwrap().0, part.as_bytes());
        // The existing grayscale API uses exactly the same recognition path.
        let gray: Vec<u8> = (0..160 * 160).map(|index| view.luma(index)).collect();
        assert_eq!(decoder.decode(&gray).unwrap().unwrap().0, part.as_bytes());
    }

    #[test]
    fn camera_views_retry_same_frame_and_keep_successful_view() {
        let mut views = CameraScanViews::default();
        // Small animated symbols only decode in the center crop. Every frame
        // must contribute, including the first, which starts with the wide view.
        for frame in 0..4 {
            let mut attempts = vec![];
            let mut decoded = 0;
            views.scan(|centered| {
                attempts.push(centered);
                if centered {
                    decoded += 1;
                }
                centered
            });
            assert_eq!(decoded, 1);
            assert_eq!(
                attempts,
                if frame == 0 {
                    vec![false, true]
                } else {
                    vec![true]
                }
            );
        }

        // A torn animation frame fails both views without losing the preference.
        let mut attempts = vec![];
        views.scan(|centered| {
            attempts.push(centered);
            false
        });
        assert_eq!(attempts, [true, false]);

        // Moving closer can make the symbol too large for the center crop.
        attempts.clear();
        views.scan(|centered| {
            attempts.push(centered);
            !centered
        });
        assert_eq!(attempts, [true, false]);
        attempts.clear();
        views.scan(|centered| {
            attempts.push(centered);
            true
        });
        assert_eq!(attempts, [false]);
    }

    #[test]
    fn single_view_scan_alternates_when_idle_and_sticks_during_session() {
        let mut views = CameraScanViews::default();
        // Idle misses alternate views (1 attempt per frame).
        let mut seen = vec![];
        for _ in 0..4 {
            assert!(!views.scan_single(false, |c| {
                seen.push(c);
                false
            }));
        }
        assert_eq!(seen, [false, true, false, true]);

        // Succeeding on center locks onto center during an active session.
        assert!(views.scan_single(false, |c| c == false));
        assert!(views.scan_single(true, |c| {
            assert!(!c);
            true
        }));
        // Up to 3 consecutive misses stay on the locked view; the 4th flips it.
        seen.clear();
        for _ in 0..5 {
            assert!(!views.scan_single(true, |c| {
                seen.push(c);
                false
            }));
        }
        assert_eq!(seen, [false, false, false, false, true]);
    }

    #[test]
    fn luma8_and_rgb565_row_views_decode_unpadded_wide_and_mirrored_frames() {
        let payload = b"B$2P0100JBSWY3DPEHPK3PXP";
        let qr = qrcode::QrCode::with_error_correction_level(payload, qrcode::EcLevel::L).unwrap();
        let side = qr.width();
        let scale = 6; // 6 * 25 = 150px wide -> fits in 240x320 wide (120x160 @ 3px/mod)
        let (left, top) = ((240 - side * scale) / 2, (320 - side * scale) / 2);
        let mut luma = vec![240u8; 240 * 320];
        let mut rgb = vec![0xffffu16; 240 * 320];
        for y in 0..side {
            for x in 0..side {
                if qr[(x, y)] == qrcode::Color::Dark {
                    // Mirror horizontally to exercise prefer_flipped orientation caching.
                    let mx = side - 1 - x;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let idx = (top + y * scale + dy) * 240 + left + mx * scale + dx;
                            luma[idx] = 16;
                            rgb[idx] = 0;
                        }
                    }
                }
            }
        }

        let wide_luma = Luma8View::<160, 160>::new(&luma, 240, 320, false).unwrap();
        assert_eq!(wide_luma.active_size(), (120, 160));
        let mut decoder = QuircDecoder::<160, 160, CAMERA_QR_PAYLOAD_CAPACITY>::new();
        let (decoded, _) = decoder
            .decode_luma8_view_with_timing(&wide_luma, || 0)
            .unwrap();
        assert_eq!(decoded.unwrap().0, payload);
        assert!(decoder.prefer_flipped);
        // Second decode succeeds using the cached flipped orientation directly.
        let wide_rgb = Rgb565View::<160, 160>::new(&rgb, 240, 320, false).unwrap();
        assert_eq!(wide_rgb.active_size(), (120, 160));
        let (decoded2, _) = decoder
            .decode_rgb565_view_with_timing(&wide_rgb, || 0)
            .unwrap();
        assert_eq!(decoded2.unwrap().0, payload);

        // Downsample helper for camera entropy.
        let mut small = vec![0u8; 120 * 160];
        downsample_luma8(&luma, 240, 320, &mut small).unwrap();
        assert_eq!(small[0], luma[0]);
    }

    #[test]
    fn extraction_is_bounded_and_uses_green_channel() {
        let src = [0xf800, 0x07e0, 0x001f, 0xffff];
        let mut dst = [0; 1];
        extract_rgb565(&src, 2, 2, false, &mut dst).unwrap();
        assert_eq!(dst[0], green_luma(0xf800));
    }
    #[test]
    fn malformed_is_rejected() {
        let mut c = BbqrCollector::<64>::new();
        assert_eq!(c.push(b"B$HP0100A"), Err(TransportError::InvalidPart));
        assert_eq!(c.push(b"B$HP0000"), Err(TransportError::TooManyParts));
        let mut c = BbqrCollector::<64>::new();
        assert_eq!(c.push(b"B$2P0100A"), Err(TransportError::InvalidPart));
        let mut c = BbqrCollector::<64>::new();
        assert_eq!(
            c.push(b"B$XP010000"),
            Err(TransportError::UnsupportedEncoding)
        );
    }

    #[test]
    fn limits_reject_oversized_sessions_and_part_counts() {
        assert_eq!(parse_header(b"B$HP7S00"), Err(TransportError::TooManyParts));

        let input = b"abcdefgh";
        let mut out = [heapless::Vec::<u8, 32>::new(), heapless::Vec::new()];
        BbqrEncoder::encode(input, b'P', BbqrEncoding::Hex, 4, &mut out).unwrap();
        let mut collector = BbqrCollector::<6>::new();
        assert!(!collector.push(&out[0]).unwrap());
        assert_eq!(collector.push(&out[1]), Err(TransportError::TooLarge));
    }

    #[test]
    fn long_base32_fragment_stays_bounded() {
        let input = [0xa5u8; 1024];
        let mut out = [heapless::Vec::<u8, 1700>::new()];
        BbqrEncoder::encode(&input, b'P', BbqrEncoding::Base32, 1024, &mut out).unwrap();
        let mut collector = BbqrCollector::<1024>::new();
        assert!(collector.push(&out[0]).unwrap());
        assert_eq!(collector.finish().unwrap(), input);
    }

    #[test]
    fn descriptor_qr_matches_reference_encoder_for_mask_zero() {
        let input = b"tr([deadbeef/86h/1h/0h]xpub6CUGRUonJvQ2h9m1z2H3q4R5s6T7u8V9w0X1Y2Z3a4b5c6d7e8f9g0h1i2j3k4l5m6n7o8p9q0r1s2t3u4v5w6x7y8z<0;1>/*)#checksum";
        let mut actual = [false; DESCRIPTOR_QR_MODULES];
        encode_descriptor_qr(input, &mut actual).unwrap();

        let version = qrcode::Version::Normal(8);
        let level = qrcode::EcLevel::L;
        let mut bits = qrcode::bits::Bits::new(version);
        bits.push_byte_data(input).unwrap();
        bits.push_terminator(level).unwrap();
        let raw = bits.into_bytes();
        let mut ours_raw = [0u8; 194];
        ours_raw[0] = 0x40 | ((input.len() >> 4) as u8);
        ours_raw[1] = ((input.len() & 0x0f) as u8) << 4;
        let mut raw_bit = 12;
        for &byte in input {
            for shift in (0..8).rev() {
                if byte & (1 << shift) != 0 {
                    ours_raw[raw_bit / 8] |= 1 << (7 - raw_bit % 8);
                }
                raw_bit += 1;
            }
        }
        let mut raw_pad = (12 + input.len() * 8 + 4).div_ceil(8);
        let mut raw_toggle = false;
        while raw_pad < 194 {
            ours_raw[raw_pad] = if raw_toggle { 0x11 } else { 0xec };
            raw_toggle = !raw_toggle;
            raw_pad += 1;
        }
        assert_eq!(&ours_raw[..], &raw[..]);
        let reference_ec = qrcode::ec::create_error_correction_code(&raw[..97], 24);
        assert_eq!(&reed_solomon_24(&raw[..97])[..], &reference_ec[..]);
        let (data, ec) = qrcode::ec::construct_codewords(&raw, version, level).unwrap();
        let ours_codewords = build_codewords(&raw.try_into().unwrap());
        let mut reference_codewords = [0u8; 242];
        reference_codewords[..194].copy_from_slice(&data);
        reference_codewords[194..].copy_from_slice(&ec);
        assert_eq!(&ours_codewords[..], &reference_codewords[..]);
        let (function_colors, reserved) = functional_patterns();
        let mut zero_modules = function_colors;
        place_codewords(&mut zero_modules, &reserved, &[0u8; 242]);
        let mut zero_canvas = qrcode::canvas::Canvas::new(version, level);
        zero_canvas.draw_all_functional_patterns();
        zero_canvas.draw_data(&[0u8; 194], &[0u8; 48]);
        for (index, color) in zero_canvas.clone().into_colors().into_iter().enumerate() {
            assert_eq!(
                zero_modules[index],
                color == qrcode::Color::Dark,
                "zero placement module {index}"
            );
        }
        let (_, reserved) = functional_patterns();
        for y in 0..DESCRIPTOR_QR_SIDE {
            for x in 0..DESCRIPTOR_QR_SIDE {
                if (38..=40).contains(&x) && y <= 5 || x <= 5 && (38..=42).contains(&y) {
                    continue;
                }
                assert_eq!(
                    reserved[matrix::index(DESCRIPTOR_QR_SIDE, x, y)],
                    qrcode::canvas::is_functional(version, 49, x as i16, y as i16),
                    "functional module {x},{y}"
                );
            }
        }
        let mut canvas = qrcode::canvas::Canvas::new(version, level);
        canvas.draw_all_functional_patterns();
        canvas.draw_data(&data, &ec);
        canvas.apply_mask(qrcode::canvas::MaskPattern::Checkerboard);
        let expected = canvas.into_colors();
        for (index, color) in expected.into_iter().enumerate() {
            assert_eq!(
                actual[index],
                color == qrcode::Color::Dark,
                "module {index}"
            );
        }
    }
}
