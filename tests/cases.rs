//! Cases of the C++ unit tests `BitmapHelpersTest`, `BitmapIdentityPaletteTest`,
//! `BitmapRowAccessTest`, `BmpPolarityRoundTripTest` and `BmpConversionTest`.

use std::io::Cursor;

use paperust_image::{
    BmpError, BmpReader, ConvertConfig, ConvertError, ImageFormat, RowSource, adjust_pixel, convert_bmp, detect_format,
    luminance, quantize_1bit, quantize_simple,
};

/// A BMP with a 40-byte info header: `palette` as BGRX entries, `rows` in storage order, each
/// padded to four bytes. A positive `height` is bottom-up.
fn bmp(width: i32, height: i32, bpp: u16, palette: &[[u8; 4]], rows: &[Vec<u8>]) -> Vec<u8> {
    let row_size = (width as usize * usize::from(bpp)).div_ceil(32) * 4;
    let offset = 54 + palette.len() * 4;
    let mut data = Vec::new();
    data.extend_from_slice(b"BM");
    data.extend_from_slice(&((offset + row_size * rows.len()) as u32).to_le_bytes());
    data.extend_from_slice(&[0; 4]);
    data.extend_from_slice(&(offset as u32).to_le_bytes());
    data.extend_from_slice(&40u32.to_le_bytes());
    data.extend_from_slice(&width.to_le_bytes());
    data.extend_from_slice(&height.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&bpp.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&((row_size * rows.len()) as u32).to_le_bytes());
    data.extend_from_slice(&2835u32.to_le_bytes());
    data.extend_from_slice(&2835u32.to_le_bytes());
    data.extend_from_slice(&(palette.len() as u32).to_le_bytes());
    data.extend_from_slice(&(palette.len() as u32).to_le_bytes());
    for entry in palette {
        data.extend_from_slice(entry);
    }
    for row in rows {
        let mut padded = row.clone();
        padded.resize(row_size, 0);
        data.extend_from_slice(&padded);
    }
    data
}

const BLACK_WHITE: [[u8; 4]; 2] = [[0, 0, 0, 0], [0xFF, 0xFF, 0xFF, 0]];
const FOUR_GRAYS: [[u8; 4]; 4] = [[0, 0, 0, 0], [0x55, 0x55, 0x55, 0], [0xAA, 0xAA, 0xAA, 0], [0xFF, 0xFF, 0xFF, 0]];

fn reader(data: Vec<u8>) -> BmpReader<Cursor<Vec<u8>>> {
    BmpReader::new(Cursor::new(data), false).expect("headers parse")
}

#[test]
fn gray_levels_of_colours() {
    for ((r, g, b), gray) in [
        ((0, 0, 0), 0),
        ((255, 255, 255), 255),
        ((255, 0, 0), 76),
        ((0, 255, 0), 149),
        ((0, 0, 255), 28),
        ((100, 0, 0), 30),
        ((0, 100, 0), 58),
        ((0, 0, 100), 11),
        ((50, 100, 150), 90),
    ] {
        assert_eq!(luminance(r, g, b), gray, "({r}, {g}, {b})");
    }
    for level in 0..=255 {
        assert_eq!(luminance(level, level, level), level, "gray stays gray");
    }
}

#[test]
fn quantization_and_tone() {
    for (gray, level) in
        [(0, 0), (44, 0), (45, 1), (69, 1), (70, 2), (139, 2), (140, 3), (255, 3), (22, 0), (57, 1), (100, 2), (200, 3)]
    {
        assert_eq!(quantize_simple(gray), level, "{gray}");
    }
    assert_eq!(adjust_pixel(128), 128);
    assert_eq!(adjust_pixel(0), 0);
    assert_eq!(adjust_pixel(255), 255);
    assert!((0..64).contains(&adjust_pixel(64)), "dark gray becomes darker");
    assert!((193..=255).contains(&adjust_pixel(192)), "light gray becomes lighter");
    for (gray, bit) in [(0, 0), (127, 0), (128, 1), (255, 1), (100, 0), (200, 1)] {
        assert_eq!(quantize_1bit(gray), bit, "{gray}");
    }
}

#[test]
fn identity_palettes() {
    let two_bit = |palette: &[[u8; 4]]| reader(bmp(4, -1, 2, palette, &[vec![0x1B]])).is_identity_palette();
    assert!(two_bit(&FOUR_GRAYS), "standard identity palette detected");
    let mut inverted = FOUR_GRAYS;
    inverted.reverse();
    assert!(!two_bit(&inverted), "inverted palette is not identity");
    assert!(!two_bit(&FOUR_GRAYS[..2]), "fewer than four colours is not identity");
    let mut coloured = FOUR_GRAYS;
    coloured[1] = [0x00, 0x00, 0xFF, 0];
    assert!(!two_bit(&coloured), "a coloured entry is not identity");
    let mut off = FOUR_GRAYS;
    off[2] = [0xAB, 0xAB, 0xAB, 0];
    assert!(!two_bit(&off), "off by one is not identity");
    let eight_bit = reader(bmp(4, -1, 8, &FOUR_GRAYS, &[vec![0, 1, 2, 3]]));
    assert!(!eight_bit.is_identity_palette(), "8 bits is not identity");
}

#[test]
fn identity_rows_are_copied_and_others_remapped() {
    // 5 pixels: two bytes of levels, the third byte must stay untouched.
    let mut identity = reader(bmp(5, -1, 2, &FOUR_GRAYS, &[vec![0b0001_1011, 0b1100_0000]]));
    let (mut out, mut raw) = ([0xEEu8; 3], [0u8; 4]);
    identity.read_row(&mut out, &mut raw, 0).unwrap();
    assert_eq!(out, [0b0001_1011, 0b1100_0000, 0xEE]);

    let mut inverted_palette = FOUR_GRAYS;
    inverted_palette.reverse();
    let mut inverted = reader(bmp(4, -1, 2, &inverted_palette, &[vec![0b0001_1011]]));
    let mut out = [0u8; 1];
    inverted.read_row(&mut out, &mut raw, 0).unwrap();
    assert_eq!(out, [0b1110_0100], "the slow path maps every index through the palette");
}

#[test]
fn rows_are_read_in_any_order() {
    let rows: Vec<Vec<u8>> = (0..6).map(|row| vec![row * 10; 3]).collect();
    let grays: Vec<[u8; 4]> = (0..=255).map(|level| [level, level, level, 0]).collect();
    let mut bitmap = reader(bmp(3, -6, 8, &grays, &rows));
    assert!(bitmap.has_complete_pixel_data(), "complete pixel span accepted");
    let (mut gray, mut raw) = ([0u8; 3], [0u8; 4]);
    for row in [4, 1, 5, 0, 1] {
        bitmap.read_gray_row(&mut gray, &mut raw, row).unwrap();
        assert_eq!(gray, [row as u8 * 10; 3], "row {row}");
    }

    let mut truncated = bmp(3, -6, 8, &grays, &rows);
    truncated.truncate(truncated.len() - 2);
    let mut bitmap = reader(truncated);
    assert!(!bitmap.has_complete_pixel_data());
    assert_eq!(bitmap.read_gray_row(&mut gray, &mut raw, 5), Err(BmpError::ShortReadRow));
}

#[test]
fn an_unstated_palette_has_every_index() {
    // `colors used` 0 at 8 bits: 256 palette entries follow the header.
    let grays: Vec<[u8; 4]> = (0..=255).map(|level| [255 - level, 255 - level, 255 - level, 0]).collect();
    let mut data = bmp(3, -1, 8, &grays, &[vec![0, 1, 255]]);
    data[46..50].copy_from_slice(&0u32.to_le_bytes());
    data[50..54].copy_from_slice(&0u32.to_le_bytes());
    let mut bitmap = reader(data);
    let (mut gray, mut raw) = ([0u8; 3], [0u8; 4]);
    bitmap.read_gray_row(&mut gray, &mut raw, 0).unwrap();
    assert_eq!(gray, [255, 254, 0]);
}

#[test]
fn an_inverted_one_bit_palette_is_read_by_gray_rows_only() {
    let inverted = [[0xFF, 0xFF, 0xFF, 0], [0, 0, 0, 0]];
    let mut bitmap = reader(bmp(8, -1, 1, &inverted, &[vec![0x80]]));
    let (mut gray, mut raw) = ([0u8; 8], [0u8; 4]);
    bitmap.read_gray_row(&mut gray, &mut raw, 0).unwrap();
    assert_eq!((gray[0], gray[1]), (0, 255), "gray rows follow the palette");
    let mut levels = [0u8; 2];
    bitmap.read_row(&mut levels, &mut raw, 0).unwrap();
    assert_eq!(levels, [0b1100_0000, 0], "panel rows read a set bit as white, as in C++");
}

#[test]
fn one_bit_polarity_follows_the_palette() {
    // Bottom-up, 16 pixels: top row 0x80 0x00, bottom row 0x7F 0x00.
    let mut bitmap = reader(bmp(16, 2, 1, &BLACK_WHITE, &[vec![0x7F, 0], vec![0x80, 0]]));
    assert_eq!((bitmap.bpp(), bitmap.width(), bitmap.height()), (1, 16, 2));
    let (mut gray, mut raw) = ([0u8; 16], [0u8; 4]);
    bitmap.read_gray_row(&mut gray, &mut raw, 0).unwrap();
    assert_eq!((gray[0], gray[1], gray[15]), (255, 0, 0));
    bitmap.read_gray_row(&mut gray, &mut raw, 1).unwrap();
    assert_eq!((gray[0], gray[1], gray[7], gray[8]), (0, 255, 255, 0));
}

#[test]
fn bad_headers_are_refused() {
    let good = bmp(4, -1, 24, &[], &[vec![0; 12]]);
    let patched = |offset: usize, bytes: &[u8]| {
        let mut data = good.clone();
        data[offset..offset + bytes.len()].copy_from_slice(bytes);
        BmpReader::new(Cursor::new(data), false).err()
    };
    assert_eq!(patched(0, b"XM"), Some(BmpError::NotBmp));
    assert_eq!(patched(14, &12u32.to_le_bytes()), Some(BmpError::DibTooSmall));
    assert_eq!(patched(26, &2u16.to_le_bytes()), Some(BmpError::BadPlanes));
    assert_eq!(patched(28, &16u16.to_le_bytes()), Some(BmpError::UnsupportedBpp));
    assert_eq!(patched(30, &1u32.to_le_bytes()), Some(BmpError::UnsupportedCompression));
    assert_eq!(patched(46, &300u32.to_le_bytes()), Some(BmpError::PaletteTooLarge));
    assert_eq!(patched(46, &3u32.to_le_bytes()), Some(BmpError::InvalidData), "the palette overlaps the pixels");
    assert_eq!(patched(18, &0u32.to_le_bytes()), Some(BmpError::BadDimensions));
    assert_eq!(patched(22, &i32::MIN.to_le_bytes()), Some(BmpError::BadDimensions));
    assert_eq!(patched(18, &4000u32.to_le_bytes()), Some(BmpError::ImageTooLarge));
    assert_eq!(patched(10, &9999u32.to_le_bytes()), Some(BmpError::InvalidData));
    assert!(BmpReader::new(Cursor::new(vec![b'B', b'M']), false).is_err());
}

/// 24-bit horizontal gradient, stored top-down or bottom-up (the C++ test's orientation).
fn gradient(width: i32, height: i32, top_down: bool) -> Vec<u8> {
    let rows: Vec<Vec<u8>> =
        (0..height).map(|_| (0..width).flat_map(|x| [((x * 255) / (width - 1).max(1)) as u8; 3]).collect()).collect();
    bmp(width, if top_down { -height } else { height }, 24, &[], &rows)
}

fn convert(source: &[u8], max_width: i32, max_height: i32, one_bit: bool) -> Result<Vec<u8>, ConvertError> {
    let mut out = Vec::new();
    let config = ConvertConfig::new(max_width, max_height, one_bit);
    convert_bmp(Cursor::new(source), &mut out, &config, &mut || false)?;
    Ok(out)
}

fn canonical(out: &[u8], width: i32, height: i32, bpp: u16) -> bool {
    let Ok(bitmap) = BmpReader::new(Cursor::new(out), false) else { return false };
    bitmap.has_complete_pixel_data()
        && bitmap.bpp() == bpp
        && bitmap.is_top_down()
        && (bitmap.width(), bitmap.height()) == (width, height)
}

#[test]
fn conversion_gives_canonical_bmps() {
    let out = convert(&gradient(32, 16, false), 0, 0, true).unwrap();
    assert!(canonical(&out, 32, 16, 1), "24-bit bottom-up becomes 1-bit top-down");
    assert_eq!(
        convert(&gradient(32, 16, true), 0, 0, true).unwrap(),
        convert(&gradient(32, 16, false), 0, 0, true).unwrap(),
        "storage order does not change the output"
    );

    // A 1-bit top-down checkerboard in the converter's own format passes through unchanged.
    let checker: Vec<Vec<u8>> = (0..10).map(|y| vec![if y % 2 == 0 { 0x55 } else { 0xAA }; 3]).collect();
    let source = bmp(24, -10, 1, &BLACK_WHITE, &checker);
    assert_eq!(convert(&source, 0, 0, true).unwrap(), source, "1-bit passthrough keeps every byte");

    let palette8 = [[0, 0, 0, 0], [0xFF, 0xFF, 0xFF, 0]];
    let rows: Vec<Vec<u8>> = (0..8).map(|y| (0..16).map(|x| ((x ^ y) & 1) as u8).collect()).collect();
    assert!(canonical(&convert(&bmp(16, 8, 8, &palette8, &rows), 0, 0, true).unwrap(), 16, 8, 1));

    assert!(canonical(&convert(&gradient(100, 50, true), 50, 25, true).unwrap(), 50, 25, 1), "scaled to fit");
    assert!(canonical(&convert(&gradient(100, 50, true), 0, 0, false).unwrap(), 100, 50, 2), "2-bit output");
}

#[test]
fn conversion_stops_on_request_and_on_damage() {
    let source = gradient(32, 16, true);
    let mut out = Vec::new();
    let config = ConvertConfig {
        max_width: 0,
        max_height: 0,
        one_bit: true,
        progressive_jpeg: true,
        ..ConvertConfig::default()
    };
    assert!(matches!(convert_bmp(Cursor::new(&source), &mut out, &config, &mut || true), Err(ConvertError::Aborted)));
    let truncated = &source[..source.len() - 10];
    assert!(matches!(convert(truncated, 0, 0, true), Err(ConvertError::Bmp(BmpError::ShortReadRow))));
}

#[test]
fn formats_by_signature() {
    assert_eq!(detect_format(&[0xFF, 0xD8, 0xFF]), Some(ImageFormat::Jpeg));
    assert_eq!(detect_format(b"\x89PNG\r\n\x1a\n...."), Some(ImageFormat::Png));
    assert_eq!(detect_format(b"BM...."), Some(ImageFormat::Bmp));
    assert_eq!(detect_format(b"GIF89a"), None);
    assert_eq!(detect_format(b""), None);
}

#[test]
fn fitted_sizes_of_jpeg_scaling() {
    // `JpegToBmpConverterTest`: everything fits 480 x 800, keeping the proportions.
    for ((width, height), expected) in [
        ((800, 400), (480, 240)),
        ((400, 900), (355, 800)),
        ((600, 600), (480, 480)),
        ((200, 300), (200, 300)),
        ((1200, 200), (480, 80)),
        ((200, 1600), (100, 800)),
        ((480, 800), (480, 800)),
        ((480, 600), (480, 600)),
        ((600, 800), (480, 640)),
        ((480, 1000), (384, 800)),
        ((960, 1600), (480, 800)),
        ((800, 300), (480, 180)),
        ((300, 1000), (240, 800)),
    ] {
        assert_eq!(paperust_image::fit_size(width, height, 480, 800), expected, "{width}x{height}");
    }
    assert_eq!(paperust_image::fit_size(10, 10, 2, 2), (2, 2));
    assert_eq!(paperust_image::fit_size(1000, 1000, 1, 1), (1, 1));
    assert_eq!(paperust_image::fit_size(1000, 1000, 0, 0), (1000, 1000), "a zero limit keeps the size");
    let (width, height) = paperust_image::fit_size(1920, 1080, 480, 800);
    assert!((width as f32 / height as f32 - 1920.0 / 1080.0).abs() < 0.01);
}

fn image(name: &str) -> Vec<u8> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/images/").to_string() + name).unwrap()
}

#[test]
fn small_jpegs_keep_their_size_and_every_row() {
    // `JpegThumbnailCancellationTest`: a JPEG smaller than the limits is not upscaled.
    let mut out = Vec::new();
    let config = ConvertConfig {
        max_width: 1000,
        max_height: 1000,
        one_bit: true,
        progressive_jpeg: true,
        ..ConvertConfig::default()
    };
    paperust_image::convert_image(Cursor::new(image("jpeg_gray.jpg")), &mut out, &config, &mut || false).unwrap();
    assert_eq!(u16::from_le_bytes([out[28], out[29]]), 1, "1-bit output");
    assert_eq!(i32::from_le_bytes(out[18..22].try_into().unwrap()), 257);
    assert_eq!(i32::from_le_bytes(out[22..26].try_into().unwrap()), -131, "top-down at native height");
    assert_eq!(out.len(), 62 + paperust_image::row_size(257, 1) * 131, "every declared row");
}

#[test]
fn jpeg_conversion_stops_on_request_and_refuses_what_it_cannot_read() {
    // Baseline only, as on the C3 boards.
    let config = ConvertConfig {
        max_width: 0,
        max_height: 0,
        one_bit: false,
        progressive_jpeg: false,
        ..ConvertConfig::default()
    };
    let convert = |name: &str, abort_after: usize| {
        let mut calls = 0;
        paperust_image::convert_image(Cursor::new(image(name)), &mut Vec::new(), &config, &mut || {
            calls += 1;
            calls > abort_after
        })
    };
    assert!(matches!(convert("jpeg420.jpg", 0), Err(ConvertError::Aborted)), "cancelled before decoding");
    assert!(matches!(convert("jpeg420.jpg", 3), Err(ConvertError::Aborted)), "cancelled while decoding");
    assert!(convert("jpeg420.jpg", usize::MAX).is_ok());
    assert!(matches!(convert("jpeg_progressive.jpg", usize::MAX), Err(ConvertError::Unsupported)));
    assert!(matches!(convert("jpeg_too_wide.jpg", usize::MAX), Err(ConvertError::TooLarge)));
    assert!(matches!(convert("jpeg_corrupt.jpg", usize::MAX), Err(ConvertError::Jpeg(_))));
    let not_an_image =
        paperust_image::convert_image(Cursor::new(b"GIF89a".to_vec()), &mut Vec::new(), &config, &mut || false);
    assert!(matches!(not_an_image, Err(ConvertError::Unsupported)));
}

#[test]
fn progressive_jpeg_is_chosen_by_its_frame_marker() {
    let convert = |name: &str, max: i32, progressive_jpeg: bool| {
        let config = ConvertConfig { progressive_jpeg, ..ConvertConfig::new(max, max, false) };
        paperust_image::convert_image(Cursor::new(image(name)), &mut Vec::new(), &config, &mut || false)
    };
    assert!(convert("jpeg_progressive.jpg", 100, true).is_ok(), "the X4 Pro converts progressive JPEG");
    assert!(matches!(convert("jpeg_progressive.jpg", 100, false), Err(ConvertError::Unsupported)), "C3 refuses it");
    assert!(matches!(convert("jpeg_progressive.jpg", 0, true), Err(ConvertError::Unsupported)), "limits required");
    assert!(convert("jpeg420.jpg", 100, true).is_ok(), "baseline still goes to the baseline decoder");
    let mut file = Cursor::new(image("jpeg_progressive.jpg"));
    file.set_position(5);
    let kind = paperust_image::select_jpeg(&mut file, &mut || false).unwrap();
    assert_eq!((kind, file.position()), (Some(paperust_image::JpegKind::Progressive), 5), "position kept");
    // A request to stop while markers are walked means "no decoder", as in C++; the conversion
    // reports it as a cancellation.
    let mut file = Cursor::new(image("jpeg420.jpg"));
    assert_eq!(paperust_image::select_jpeg(&mut file, &mut || true).unwrap(), None);
    let config = ConvertConfig {
        max_width: 100,
        max_height: 100,
        one_bit: false,
        progressive_jpeg: true,
        ..ConvertConfig::default()
    };
    for limit in 0..600 {
        let mut polls = 0;
        let result = paperust_image::convert_image(
            Cursor::new(image("jpeg_progressive.jpg")),
            &mut Vec::new(),
            &config,
            &mut || {
                polls += 1;
                polls > limit
            },
        );
        if polls <= limit {
            assert!(result.is_ok(), "never cancelled");
            break;
        }
        assert!(matches!(result, Err(ConvertError::Aborted)), "cancelled at poll {limit}: {result:?}");
    }
}

/// `ProgressiveJpegFactoryTest`: what the marker walk refuses before any decoder runs.
#[test]
fn the_marker_walk_refuses_damage_and_other_codings() {
    let config = ConvertConfig {
        max_width: 100,
        max_height: 100,
        one_bit: false,
        progressive_jpeg: true,
        ..ConvertConfig::default()
    };
    let convert =
        |bytes: Vec<u8>| paperust_image::convert_image(Cursor::new(bytes), &mut Vec::new(), &config, &mut || false);
    let valid = image("jpeg_progressive.jpg");
    let mut app1 = vec![0xFF, 0xD8, 0xFF, 0xE1, 0xFF, 0xF0];
    app1.extend_from_slice(&valid[2..40]);
    assert!(matches!(convert(app1), Err(ConvertError::Unsupported)), "a segment longer than the file");
    let frame = valid.windows(2).position(|pair| pair == [0xFF, 0xC2]).unwrap();
    let mut arithmetic = valid.clone();
    arithmetic[frame + 1] = 0xC9;
    assert!(matches!(convert(arithmetic), Err(ConvertError::Unsupported)), "arithmetic coding");
    assert!(convert(valid[..valid.len() - 2].to_vec()).is_err(), "no end of image");
}

/// `ProgressiveJpegConverterTest`: an extreme reduction keeps the gray of a constant image.
#[test]
fn a_progressive_image_reduced_to_one_pixel_keeps_its_gray() {
    let gray =
        std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/images/progressive-fixtures/gray-maximum.jpg"))
            .unwrap();
    for one_bit in [false, true] {
        let config = ConvertConfig::new(1, 1, one_bit);
        let mut out = Vec::new();
        paperust_image::convert_image(Cursor::new(&gray), &mut out, &config, &mut || false).unwrap();
        assert_eq!(i32::from_le_bytes(out[18..22].try_into().unwrap()), 1, "one pixel wide");
        let offset = u32::from_le_bytes(out[10..14].try_into().unwrap()) as usize;
        // Gray 128 survives the tone curve: white in 1 bit (bit 1), light gray in 2 bits (level 2).
        let mask = if one_bit { 0x80 } else { 0xC0 };
        assert_eq!(out[offset] & mask, 0x80, "one_bit {one_bit}");
    }
}

#[test]
fn the_decoder_reports_the_frame() {
    let decoder = paperust_image::JpegDecoder::new(Cursor::new(image("jpeg420.jpg"))).unwrap();
    let info = decoder.info();
    assert_eq!((info.width, info.height, info.components), (203, 157, 3));
    assert_eq!((info.mcu_width, info.mcu_height, info.mcus_per_row, info.mcus_per_col), (16, 16, 13, 10));
    assert_eq!(info.scan_type, paperust_image::ScanType::YH2V2);
    let gray = paperust_image::JpegDecoder::new(Cursor::new(image("jpeg_gray.jpg"))).unwrap().info();
    assert_eq!((gray.scan_type, gray.mcu_width, gray.mcus_per_row), (paperust_image::ScanType::Grayscale, 8, 33));
    assert!(paperust_image::JpegDecoder::new(Cursor::new(b"not a jpeg".to_vec())).is_err());
}

/// 4:4:0 (two luma blocks one above the other per MCU), made by libjpeg-turbo: picojpeg's luma
/// against djpeg's. The C++ converter takes the lower block from the wrong place and draws
/// black stripes; this port does not.
#[test]
fn vertically_subsampled_jpegs_decode_whole() {
    let decoder = paperust_image::JpegDecoder::new(Cursor::new(image("jpeg440.jpg"))).unwrap();
    assert_eq!(decoder.info().scan_type, paperust_image::ScanType::YH1V2);
    let mut rows = paperust_image::JpegRows::new(decoder, &ConvertConfig::default()).unwrap();
    let mut luma = Vec::new();
    for _ in 0..rows.info().height {
        luma.extend_from_slice(rows.next_row(&mut || false).unwrap());
    }
    assert!(matches!(rows.next_row(&mut || false), Err(ConvertError::InvalidData)), "no row past the last");
    let reference = image("jpeg440.y.pgm");
    let reference = &reference[reference.len() - 180 * 120..];
    assert_eq!(luma.len(), reference.len());
    let differences: Vec<u8> = luma.iter().zip(reference).map(|(a, b)| a.abs_diff(*b)).collect();
    let largest = *differences.iter().max().unwrap();
    let mean = differences.iter().map(|&d| f64::from(d)).sum::<f64>() / differences.len() as f64;
    // picojpeg's Winograd IDCT and libjpeg's differ by rounding only.
    assert!(largest <= 8 && mean < 1.0, "largest difference {largest}, mean {mean:.2}");

    let config = ConvertConfig {
        max_width: 0,
        max_height: 0,
        one_bit: false,
        progressive_jpeg: false,
        ..ConvertConfig::default()
    };
    let mut out = Vec::new();
    paperust_image::convert_image(Cursor::new(image("jpeg440_white.jpg")), &mut out, &config, &mut || false).unwrap();
    let row_bytes = paperust_image::row_size(64, 2);
    for (y, row) in out[70..].chunks(row_bytes).enumerate() {
        assert!(row[..16].iter().all(|&byte| byte == 0xFF), "row {y} of a white image is white");
    }
}

#[test]
fn fitted_sizes_of_png_scaling() {
    // `PngScalingTest`: everything fits 464 x 765, keeping the proportions.
    for ((width, height), expected) in [
        ((800, 400), (464, 232)),
        ((300, 1000), (229, 765)),
        ((200, 300), (200, 300)),
        ((464, 765), (464, 765)),
        ((464, 500), (464, 500)),
        ((463, 764), (463, 764)),
        ((600, 600), (464, 464)),
    ] {
        assert_eq!(paperust_image::fit_size(width, height, 464, 765), expected, "{width}x{height}");
    }
    for (width, height) in [(928, 1530), (465, 764), (4000, 3000), (1920, 1080)] {
        let (w, h) = paperust_image::fit_size(width, height, 464, 765);
        assert!((1..=464).contains(&w) && (1..=765).contains(&h), "{width}x{height} -> {w}x{h}");
    }
}

#[test]
fn png_conversion_refuses_what_it_cannot_read() {
    let config = ConvertConfig {
        max_width: 0,
        max_height: 0,
        one_bit: true,
        progressive_jpeg: false,
        ..ConvertConfig::default()
    };
    let convert =
        |name: &str| paperust_image::convert_image(Cursor::new(image(name)), &mut Vec::new(), &config, &mut || false);
    assert!(matches!(convert("png_interlaced.png"), Err(ConvertError::Unsupported)), "interlaced");
    assert!(matches!(convert("png_too_wide.png"), Err(ConvertError::TooLarge)));
    assert!(convert("png_truncated.png").is_err());
    assert!(convert("png_gray1.png").is_ok());
    let mut calls = 0;
    let cancelled =
        paperust_image::convert_image(Cursor::new(image("png_rgb.png")), &mut Vec::new(), &config, &mut || {
            calls += 1;
            calls > 5
        });
    assert!(matches!(cancelled, Err(ConvertError::Aborted)));
}

/// pngle skips text chunks of any size; so does the port, without holding them in memory.
#[test]
fn png_metadata_of_any_size_is_skipped() {
    let original = image("png_gray8.png");
    let mut body = b"tEXtComment\0".to_vec();
    body.extend(std::iter::repeat_n(b'x', 600_000));
    let mut chunk = ((body.len() - 4) as u32).to_be_bytes().to_vec();
    chunk.extend_from_slice(&body);
    chunk.extend_from_slice(&crc32(&body).to_be_bytes());
    // After the 8-byte signature and the 25-byte IHDR chunk.
    let mut with_text = original.clone();
    with_text.splice(33..33, chunk);
    let config = ConvertConfig {
        max_width: 0,
        max_height: 0,
        one_bit: false,
        progressive_jpeg: false,
        ..ConvertConfig::default()
    };
    let convert = |bytes: &[u8]| {
        let mut out = Vec::new();
        paperust_image::convert_image(Cursor::new(bytes), &mut out, &config, &mut || false).map(|()| out)
    };
    assert_eq!(convert(&with_text).unwrap(), convert(&original).unwrap());
}

/// One budget for every decoder: the default one refuses what the converters refused before
/// (over 2048 x 3072 pixels) as `TooLarge`, a larger one takes it, and a small one refuses what
/// does not fit its memory, before anything large is allocated.
#[test]
fn every_format_converts_within_the_budget() {
    let wide_bmp = gradient(3000, 4, true);
    let wide_png = {
        // 3000 x 4, 8-bit gray, one zlib block of zeros (filter byte and pixels).
        let raw = vec![0u8; 4 * 3001];
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = |kind: &[u8; 4], data: &[u8]| {
            png.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let mut body = kind.to_vec();
            body.extend_from_slice(data);
            png.extend_from_slice(&body);
            png.extend_from_slice(&crc32(&body).to_be_bytes());
        };
        let mut ihdr = 3000u32.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&4u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
        chunk(b"IHDR", &ihdr);
        chunk(b"IDAT", &miniz_zlib(&raw));
        chunk(b"IEND", &[]);
        png
    };
    let wide_jpeg = image("jpeg_too_wide.jpg");
    let large = paperust_image::MemoryBudget::new(1 << 20, 8192, 8192);
    let small = paperust_image::MemoryBudget::new(16 * 1024, 8192, 8192);
    for (name, file) in [("bmp", &wide_bmp), ("png", &wide_png), ("jpeg", &wide_jpeg)] {
        let convert = |budget| {
            let config = ConvertConfig { budget, ..ConvertConfig::new(480, 800, false) };
            paperust_image::convert_image(Cursor::new(file), &mut Vec::new(), &config, &mut || false)
        };
        assert!(matches!(convert(paperust_image::MemoryBudget::DEFAULT), Err(ConvertError::TooLarge)), "{name}");
        assert!(convert(large).is_ok(), "{name} within a larger budget");
        assert!(matches!(convert(small), Err(ConvertError::TooLarge)), "{name} over a small budget");
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// A zlib stream of `data` in stored blocks.
fn miniz_zlib(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = data.chunks(65535).collect();
    for (index, block) in blocks.iter().enumerate() {
        out.push(u8::from(index + 1 == blocks.len()));
        let len = block.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(block);
    }
    let (mut s1, mut s2) = (1u32, 0u32);
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    out.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
    out
}

/// The default tone curve is the panel's (`adjust_pixel`); gamma lightens or darkens the middle
/// and leaves black and white.
#[test]
fn tone_curves() {
    let table = paperust_image::Tone::DEFAULT.table();
    for (gray, &toned) in table.iter().enumerate() {
        assert_eq!(i32::from(toned), adjust_pixel(gray as i32), "gray {gray}");
    }
    #[cfg(feature = "extra-dither")]
    {
        let flat = paperust_image::Tone { contrast: 100, gamma: 100 }.table();
        assert!(flat.iter().enumerate().all(|(gray, &toned)| usize::from(toned) == gray), "identity");
        let light = paperust_image::Tone { contrast: 100, gamma: 150 }.table();
        let dark = paperust_image::Tone { contrast: 100, gamma: 70 }.table();
        assert!(light[128] > 128 && dark[128] < 128);
        assert_eq!((light[0], light[255], dark[0], dark[255]), (0, 255, 0, 255));
    }
}

/// The ditherers keep the gray of a flat field: the mean of the levels shown is near the gray
/// (Floyd-Steinberg and ordered closer than Atkinson, which drops a quarter of the error).
#[test]
#[cfg(feature = "extra-dither")]
fn dithering_keeps_the_gray_of_a_flat_field() {
    use paperust_image::{Dither, FloydSteinbergDitherer, OrderedDitherer};
    let (width, height) = (64, 64);
    for one_bit in [true, false] {
        let shown = |level: u8| {
            if one_bit { [0.0, 255.0][usize::from(level)] } else { [15.0, 30.0, 80.0, 210.0][usize::from(level)] }
        };
        for gray in [20u8, 60, 100, 160, 200] {
            for dither in [Dither::FloydSteinberg, Dither::Ordered] {
                let mut fs = FloydSteinbergDitherer::new(width, one_bit);
                let mut ordered = OrderedDitherer::new(one_bit);
                let (row, mut levels) = (vec![gray; width], vec![0u8; width]);
                let mut total = 0.0;
                for _ in 0..height {
                    match dither {
                        Dither::FloydSteinberg => fs.process_row(&row, &mut levels),
                        _ => ordered.process_row(&row, &mut levels),
                    }
                    total += levels.iter().map(|&level| shown(level)).sum::<f64>();
                }
                let mean = total / (width * height) as f64;
                // Below the darkest level or above the brightest the field is flat.
                let (low, high) = if one_bit { (0.0, 255.0) } else { (15.0, 210.0) };
                let expected = f64::from(gray).clamp(low, high);
                assert!((mean - expected).abs() < 6.0, "{dither:?} one_bit {one_bit} gray {gray}: mean {mean:.1}");
            }
        }
    }
}

/// Every dithering and tone gives a complete BMP of the same size; only Atkinson with the
/// panel's tone gives the bytes of the default.
#[test]
#[cfg(feature = "extra-dither")]
fn conversion_options() {
    use paperust_image::{Dither, Tone};
    let source = image("png_rgb.png");
    let convert = |config: ConvertConfig| {
        let mut out = Vec::new();
        paperust_image::convert_image(Cursor::new(&source), &mut out, &config, &mut || false).unwrap();
        out
    };
    for one_bit in [true, false] {
        let base = ConvertConfig::new(60, 40, one_bit);
        let default = convert(base);
        assert_eq!(convert(ConvertConfig { dither: Dither::Atkinson, tone: Tone::DEFAULT, ..base }), default);
        for config in [
            ConvertConfig { dither: Dither::FloydSteinberg, ..base },
            ConvertConfig { dither: Dither::Ordered, ..base },
            ConvertConfig { linear_light: true, ..base },
            ConvertConfig { tone: Tone { contrast: 110, gamma: 120 }, ..base },
        ] {
            let out = convert(config);
            assert_eq!(out.len(), default.len(), "{config:?}");
            assert_ne!(out, default, "{config:?}");
        }
    }
}

/// A black-and-white checkerboard reduced by half is gray: 127 when gray values are averaged,
/// the gray of half the light (188) in linear light.
#[test]
#[cfg(feature = "extra-dither")]
fn linear_light_averaging() {
    let mut scaler = paperust_image::RowScaler::new(4, 2, 2, 1).unwrap();
    let mut linear = paperust_image::RowScaler::new(4, 2, 2, 1).unwrap().in_linear_light();
    let rows = [[0u8, 255, 0, 255], [255, 0, 255, 0]];
    let (mut gamma_mean, mut linear_mean) = (Vec::new(), Vec::new());
    for row in rows {
        scaler.accumulate(&row, &mut |mean| {
            gamma_mean = mean.to_vec();
            true
        });
        linear.accumulate(&row, &mut |mean| {
            linear_mean = mean.to_vec();
            true
        });
    }
    assert_eq!(gamma_mean, [127, 127]);
    assert_eq!(linear_mean, [188, 188]);
}

/// `jpeg` with the size in its frame header set to `width` x `height`.
fn with_frame_size(mut jpeg: Vec<u8>, width: u16, height: u16) -> Vec<u8> {
    let at = jpeg.windows(2).position(|pair| pair[0] == 0xFF && matches!(pair[1], 0xC0 | 0xC2)).unwrap();
    jpeg[at + 5..at + 7].copy_from_slice(&height.to_be_bytes());
    jpeg[at + 7..at + 9].copy_from_slice(&width.to_be_bytes());
    jpeg
}

/// Every public decoder entry point checks its budget against the header before it allocates
/// the buffers the header asks for, and refuses headers of the largest sizes.
#[test]
fn hostile_headers_are_refused_before_allocating() {
    use paperust_image::{
        BmpRows, JpegDecoder, JpegRows, MemoryBudget, PngError, PngRows, ProgressiveDecoder, ProgressiveError,
        ProgressiveInfo, decode_progressive, probe_progressive,
    };
    let default = ConvertConfig::default();
    let wide = MemoryBudget::new(64 * 1024, 65535, 65535);
    let in_wide = ConvertConfig { budget: wide, ..ConvertConfig::default() };

    // Baseline JPEG: a frame of 65535 x 65535 asks for 1 MiB of MCU rows.
    let mut reached = 0;
    for (width, height) in [(65535, 65535), (65535, 8), (16384, 8), (2049, 8)] {
        let jpeg = with_frame_size(image("jpeg420.jpg"), width, height);
        // picojpeg refuses some sizes itself.
        let Ok(decoder) = JpegDecoder::new(Cursor::new(jpeg.clone())) else { continue };
        assert!(matches!(JpegRows::new(decoder, &default), Err(ConvertError::TooLarge)), "{width}x{height}");
        let decoder = JpegDecoder::new(Cursor::new(jpeg)).unwrap();
        let fits = width <= 2049;
        assert_eq!(JpegRows::new(decoder, &in_wide).is_ok(), fits, "{width}x{height}");
        reached += 1;
    }
    assert!(reached >= 2, "the budget is what refuses most of them");

    // Progressive JPEG: 65535 wide would make a band stride past `u16`; 8000 x 8000 is over the
    // default budget, for the converter and for the band decoder alike.
    let progressive = image("jpeg_progressive.jpg");
    let real = probe_progressive(&mut Cursor::new(progressive.clone()), &mut || false).unwrap();
    let decode = |width: u16, height: u16, budget: &MemoryBudget| {
        // The entry points take a frame from anywhere, not only from `probe_progressive`.
        let info = ProgressiveInfo { width, height, ..real };
        let rows = ProgressiveDecoder::new(Cursor::new(progressive.clone()), &info, &default, &mut || false).err();
        let mut file = Cursor::new(progressive.clone());
        let bands = decode_progressive(&mut file, &info, budget, &mut || false, &mut |_, _, _, _, _| true);
        (rows, bands)
    };
    let (rows, bands) = decode(65535, 65535, &wide);
    assert!(matches!(rows, Some(ConvertError::Progressive(ProgressiveError::InvalidData))));
    assert_eq!(bands, Err(ProgressiveError::InvalidData));
    let (rows, bands) = decode(8000, 8000, &MemoryBudget::DEFAULT);
    assert!(matches!(rows, Some(ConvertError::TooLarge)));
    assert_eq!(bands, Err(ProgressiveError::TooLarge));
    let (_, bands) = decode(8000, 8000, &wide);
    assert_eq!(bands, Err(ProgressiveError::TooLarge), "over the bytes of a budget of any size");
    let probed =
        probe_progressive(&mut Cursor::new(with_frame_size(image("jpeg_progressive.jpg"), 65535, 65535)), &mut || {
            false
        });
    assert!(probed.is_err(), "nor does the probe take such a frame");

    // PNG: the size is refused from the first 24 bytes, the memory from IHDR.
    let png = |width: u32, height: u32| {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = b"IHDR".to_vec();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[16, 6, 0, 0, 0]);
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(&ihdr);
        png.extend_from_slice(&crc32(&ihdr).to_be_bytes());
        png
    };
    for (width, height) in [(65535, 65535), (u32::MAX, 1), (1, u32::MAX)] {
        let rows = PngRows::new(Cursor::new(png(width, height)), &default, &mut || false);
        assert!(matches!(rows, Err(ConvertError::TooLarge)), "{width}x{height}");
    }
    // 65535 RGBA pixels of 16 bits: a scanline of 512 KiB, over 64 KiB.
    let rows = PngRows::new(Cursor::new(png(65535, 65535)), &in_wide, &mut || false);
    assert!(matches!(rows, Err(ConvertError::TooLarge)));
    let rows = PngRows::new(Cursor::new(png(16, 16)[..20].to_vec()), &default, &mut || false);
    assert!(matches!(rows, Err(ConvertError::Io(_)) | Err(ConvertError::Png(PngError::Incomplete))));

    // BMP: the rows are checked against the budget before they are allocated.
    let file = gradient(64, 64, true);
    let tiny = ConvertConfig { budget: MemoryBudget::new(256, 2048, 3072), ..ConvertConfig::default() };
    let rows = BmpRows::new(reader(file.clone()), &tiny);
    assert!(matches!(rows, Err(ConvertError::TooLarge)));
    let mut rows = BmpRows::new(reader(file), &default).unwrap();
    for _ in 0..64 {
        rows.next_row(&mut || false).unwrap();
    }
    assert!(matches!(rows.next_row(&mut || false), Err(ConvertError::InvalidData)), "no row past the last");
    let mut huge = bmp(1, 1, 24, &[], &[vec![0; 4]]);
    huge[18..22].copy_from_slice(&65535i32.to_le_bytes());
    let converted = convert_bmp(Cursor::new(huge), &mut Vec::new(), &in_wide, &mut || false);
    assert!(converted.is_err());
}
