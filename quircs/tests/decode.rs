use quircs::{DataType, EccLevel, Eci, Quirc};

#[test]
fn detects_and_decodes_upstream_fixture() {
    let image = image::open("tests/data/Hello+World.png")
        .unwrap()
        .into_luma8();
    let mut decoder = Quirc::default();
    let codes: Vec<_> = decoder
        .identify(image.width() as usize, image.height() as usize, &image)
        .collect::<Result<_, _>>()
        .unwrap();

    assert_eq!(codes.len(), 2);

    let hello = codes[0].decode().unwrap();
    assert_eq!(hello.version, 1);
    assert_eq!(hello.ecc_level, EccLevel::H);
    assert_eq!(hello.data_type, Some(DataType::Byte));
    assert_eq!(hello.eci, Some(Eci::Utf8));
    assert_eq!(hello.payload, b"Hello");

    let world = codes[1].decode().unwrap();
    assert_eq!(world.version, 1);
    assert_eq!(world.ecc_level, EccLevel::H);
    assert_eq!(world.data_type, Some(DataType::Byte));
    assert_eq!(world.eci, Some(Eci::Utf8));
    assert_eq!(world.payload, b"World");
}

#[test]
fn flipping_twice_preserves_a_code() {
    let image = image::open("tests/data/Hello+World.png")
        .unwrap()
        .into_luma8();
    let mut decoder = Quirc::default();
    let mut code = decoder
        .identify(image.width() as usize, image.height() as usize, &image)
        .next()
        .unwrap()
        .unwrap();
    let original = code.cell_bitmap;
    code.flip();
    code.flip();
    assert_eq!(code.cell_bitmap, original);
    assert_eq!(code.decode().unwrap().payload, b"Hello");
}

#[test]
fn lazy_row_identify_decodes_without_jiggle_and_bounds_checks_extract() {
    let image = image::open("tests/data/Hello+World.png")
        .unwrap()
        .into_luma8();
    let (w, h) = (image.width() as usize, image.height() as usize);
    let mut decoder = Quirc::default();
    let count = decoder.identify_rows_lazy(w, h, |y, row| {
        let src = &image.as_raw()[y * w..(y + 1) * w];
        for (dst, &px) in row.iter_mut().zip(src.iter()) {
            *dst = u16::from(px);
        }
    });
    assert_eq!(count, 2);
    assert_eq!(
        decoder.extract_grid(0).unwrap().decode().unwrap().payload,
        b"Hello"
    );
    decoder.jiggle_grid(1);
    assert_eq!(
        decoder.extract_grid(1).unwrap().decode().unwrap().payload,
        b"World"
    );
    assert!(decoder.extract_grid(count).is_err());
}
