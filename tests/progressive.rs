//! Cases of the C++ unit test `ProgressiveJpegTest`, on its fixtures
//! (`testdata/images/progressive-fixtures`, made with libjpeg-turbo; `.y.pgm` files hold
//! independent luma references).

use std::io::{Cursor, Seek, SeekFrom};

use paperust_image::{MemoryBudget, ProgressiveError, ProgressiveInfo, decode_progressive, probe_progressive};

fn fixture(name: &str) -> Vec<u8> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/images/progressive-fixtures/").to_string() + name;
    std::fs::read(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

struct Decoded {
    result: Result<(), ProgressiveError>,
    info: ProgressiveInfo,
    pixels: Vec<u8>,
    bands: usize,
}

/// Probes and decodes from position 2, checking that both keep the position, as the C++ test
/// does; `abort` is polled throughout.
fn decode_with(bytes: &[u8], abort: &mut dyn FnMut() -> bool) -> Decoded {
    let mut file = Cursor::new(bytes);
    file.seek(SeekFrom::Start(2)).unwrap();
    let mut decoded = Decoded { result: Ok(()), info: ProgressiveInfo::default(), pixels: Vec::new(), bands: 0 };
    match probe_progressive(&mut file, abort) {
        Ok(info) => decoded.info = info,
        Err(error) => {
            decoded.result = Err(error);
            return decoded;
        }
    }
    assert_eq!(file.stream_position().unwrap(), 2, "probe keeps the position");
    let (mut pixels, mut bands) = (Vec::new(), 0);
    decoded.result = decode_progressive(
        &mut file,
        &decoded.info,
        &MemoryBudget::DEFAULT,
        abort,
        &mut |_, gray, width, rows, stride| {
            for row in 0..usize::from(rows) {
                pixels.extend_from_slice(&gray[row * usize::from(stride)..][..usize::from(width)]);
            }
            bands += 1;
            true
        },
    );
    assert_eq!(file.stream_position().unwrap(), 2, "decode keeps the position");
    decoded.pixels = pixels;
    decoded.bands = bands;
    decoded
}

fn decode(bytes: &[u8]) -> Decoded {
    decode_with(bytes, &mut || false)
}

#[test]
fn luma_matches_an_independent_decoder() {
    for name in ["color-420", "gray", "color-444-restart"] {
        let bytes = fixture(&format!("{name}.jpg"));
        let decoded = decode(&bytes);
        assert_eq!(decoded.result, Ok(()), "{name} decodes");
        let reference = fixture(&format!("{name}.y.pgm"));
        let text = String::from_utf8_lossy(&reference[..20]).to_string();
        let mut fields = text.split_ascii_whitespace();
        assert_eq!(fields.next(), Some("P5"));
        let width: usize = fields.next().unwrap().parse().unwrap();
        let height: usize = fields.next().unwrap().parse().unwrap();
        let pixels = &reference[reference.len() - width * height..];
        assert_eq!((usize::from(decoded.info.width), usize::from(decoded.info.height)), (width, height));
        assert_eq!(decoded.pixels.len(), pixels.len(), "{name}: every row");
        let largest = decoded.pixels.iter().zip(pixels).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(largest <= 1, "{name}: luma differs by {largest}");
        assert_ne!(bytes.len() % 512, 0, "the fixture ends in a partial input window");
    }
}

#[test]
fn constant_images_keep_their_level_and_the_scan_limit_holds() {
    for (name, level) in [
        ("black.jpg", 0),
        ("white.jpg", 255),
        ("gray-maximum.jpg", 128),
        ("color-maximum.jpg", 128),
        ("gray-32-scans.jpg", 128),
    ] {
        let decoded = decode(&fixture(name));
        assert_eq!(decoded.result, Ok(()), "{name} decodes");
        assert_eq!(decoded.pixels.len(), usize::from(decoded.info.width) * usize::from(decoded.info.height), "{name}");
        assert!(decoded.pixels.iter().all(|&pixel| pixel == level), "{name}: constant level {level}");
    }
    assert_eq!(decode(&fixture("gray-33-scans.jpg")).result, Err(ProgressiveError::Unsupported), "33 scans");
}

/// Marker segments of a JPEG: start of the 0xFF, end of the segment, marker.
fn segments(bytes: &[u8]) -> Vec<(usize, usize, u8)> {
    let mut result = Vec::new();
    let mut p = 2;
    while p < bytes.len() {
        if bytes[p] != 0xFF {
            p += 1;
            continue;
        }
        let start = p;
        p += 1;
        while bytes[p] == 0xFF {
            p += 1;
        }
        let marker = bytes[p];
        p += 1;
        if marker == 0 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if marker == 0xD9 {
            break;
        }
        let length = usize::from(bytes[p]) << 8 | usize::from(bytes[p + 1]);
        result.push((start, p + length, marker));
        p += length;
    }
    result
}

/// Pads with comment segments right after SOI to exactly `length` bytes.
fn pad_to(mut bytes: Vec<u8>, length: usize) -> Vec<u8> {
    while bytes.len() < length {
        let added = (length - bytes.len()).min(65537);
        let mut comment = vec![0u8; added];
        comment[..4].copy_from_slice(&[0xFF, 0xFE, ((added - 2) >> 8) as u8, (added - 2) as u8]);
        bytes.splice(2..2, comment);
    }
    bytes
}

#[test]
fn damaged_files_are_refused() {
    let valid = fixture("color-420.jpg");
    let markers = segments(&valid);
    let find = |marker: u8| *markers.iter().find(|segment| segment.2 == marker).unwrap();
    let (frame, scan, quant) = (find(0xC2), find(0xDA), find(0xDB));
    let next_after_scan = markers[markers.iter().position(|segment| segment.0 == scan.0).unwrap() + 1].0;
    let reject = |bytes: Vec<u8>, name: &str| assert!(decode(&bytes).result.is_err(), "{name}");

    reject(valid[..valid.len() - 2].to_vec(), "missing EOI");
    reject(valid[..scan.1].to_vec(), "missing entropy");
    let mut bad = valid.clone();
    bad.drain(scan.1..next_after_scan);
    reject(bad, "empty entropy with EOI");

    let mut bad = valid.clone();
    bad[frame.0 + 11] = 0x11;
    bad.splice(scan.0..scan.0, valid[frame.0..frame.1].iter().copied());
    let repeated = decode(&bad);
    assert!(repeated.result == Err(ProgressiveError::InvalidData) && repeated.pixels.is_empty(), "repeated frame");

    let patch = |offset: usize, value: u8| {
        let mut bad = valid.clone();
        bad[offset] = value;
        bad
    };
    reject(patch(scan.0 + 6, 0x40), "table selector cannot alias table zero");
    reject(patch(quant.0 + 5, 0), "zero quantizer");
    let mut bad = valid.clone();
    bad.drain(quant.0..quant.1);
    reject(bad, "missing quantizer");
    reject(patch(frame.0 + 13, valid[frame.0 + 10]), "duplicate frame IDs");
    reject(patch(scan.0 + 7, valid[scan.0 + 5]), "duplicate scan selectors");
    reject(patch(scan.1 - 1, 0x10), "refinement before first transmission");
    let mut bad = valid.clone();
    bad.splice(scan.0..scan.0, valid[scan.0..scan.1].iter().copied());
    reject(bad, "repeated first transmission");

    // The size of the file does not matter: it was refused over 512 KiB, which real covers are.
    for size in [512 * 1024, 512 * 1024 + 1, 3 * 1024 * 1024] {
        let padded = decode(&pad_to(valid.clone(), size));
        assert!(padded.result.is_ok() && padded.pixels == decode(&valid).pixels, "{size} bytes decode the same");
    }
}

#[test]
fn cancellation_stops_between_bands() {
    let valid = fixture("color-420.jpg");
    assert_eq!(decode_with(&valid, &mut || false).result, Ok(()));
    assert_eq!(decode_with(&valid, &mut || true).result, Err(ProgressiveError::Aborted), "immediate abort");

    // Abort as soon as one band has been handed out: no second band follows, and the position
    // of the file is back where it was (checked by `decode_with`).
    let bands = std::cell::Cell::new(0);
    let mut file = Cursor::new(&valid[..]);
    file.seek(SeekFrom::Start(2)).unwrap();
    let info = probe_progressive(&mut file, &mut || false).unwrap();
    let result =
        decode_progressive(&mut file, &info, &MemoryBudget::DEFAULT, &mut || bands.get() >= 1, &mut |_, _, _, _, _| {
            bands.set(bands.get() + 1);
            true
        });
    assert_eq!(result, Err(ProgressiveError::Aborted), "cancelled after a band");
    assert_eq!(bands.get(), 1, "stopped before a second band");
    assert_eq!(file.stream_position().unwrap(), 2, "position restored");

    // Every other moment of cancellation fails too.
    let mut total = 0;
    decode_with(&valid, &mut || {
        total += 1;
        false
    });
    for limit in 1..total {
        let mut polls = 0;
        let decoded = decode_with(&valid, &mut || {
            polls += 1;
            polls > limit
        });
        assert_eq!(decoded.result, Err(ProgressiveError::Aborted), "abort after {limit} polls");
    }
}

#[test]
fn a_band_callback_that_stops_is_not_success() {
    let valid = fixture("gray.jpg");
    let mut file = Cursor::new(&valid[..]);
    let info = probe_progressive(&mut file, &mut || false).unwrap();
    let result =
        decode_progressive(&mut file, &info, &MemoryBudget::DEFAULT, &mut || false, &mut |_, _, _, _, _| false);
    assert_eq!(result, Err(ProgressiveError::Stopped));
}

#[test]
fn cancellation_reaches_into_long_runs_of_fill_bytes() {
    // 8192 fill bytes before the frame marker, plain and inside a comment: the reader still
    // polls for cancellation while it crosses them.
    let valid = fixture("gray.jpg");
    let frame = valid.windows(2).position(|pair| pair == [0xFF, 0xC2]).unwrap();
    let mut fill = valid.clone();
    fill.splice(frame..frame, std::iter::repeat_n(0xFF, 8192));
    assert_eq!(decode(&fill).result, Ok(()), "fill bytes are allowed before a marker");
    let mut comment = vec![0xFF, 0xFE, 0x20, 0x02];
    comment.extend(std::iter::repeat_n(0xFF, 8192));
    let mut stuffed = valid.clone();
    stuffed.splice(frame..frame, comment);
    assert_eq!(decode(&stuffed).result, Ok(()), "a comment full of 0xFF is skipped");
    for bytes in [fill, stuffed] {
        let mut polls = 0;
        let decoded = decode_with(&bytes, &mut || {
            polls += 1;
            polls > 3
        });
        assert_eq!(decoded.result, Err(ProgressiveError::Aborted));
        assert!(decoded.pixels.is_empty());
    }
}
