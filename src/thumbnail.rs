//! Thumbnails of book covers for the home screen.
//!
//! Port of `home_thumbnail` and `PackedCoverReducer` of the C++ firmware: a 1-bit top-down
//! cover is reduced to fit 320 × 440 by averaging the source pixels under each output pixel and
//! dithering the averages again, one output row at a time.

use std::io::{Read, Seek, Write};

use crate::bmp::{BmpReader, row_size, write_header};
use crate::convert::ConvertError;
use crate::dither::Atkinson1BitDitherer;

/// Largest thumbnail.
pub const THUMBNAIL_MAX_WIDTH: i32 = 320;
pub const THUMBNAIL_MAX_HEIGHT: i32 = 440;

/// Size of the thumbnail of a cover: the cover's own if it fits, else scaled down to fit.
pub fn thumbnail_size(width: i32, height: i32) -> (i32, i32) {
    if width <= THUMBNAIL_MAX_WIDTH && height <= THUMBNAIL_MAX_HEIGHT {
        return (width, height);
    }
    let (w, h) = (width.max(1) as u64, height.max(1) as u64);
    if w * THUMBNAIL_MAX_HEIGHT as u64 > h * THUMBNAIL_MAX_WIDTH as u64 {
        (THUMBNAIL_MAX_WIDTH, ((h * THUMBNAIL_MAX_WIDTH as u64 / w) as i32).max(1))
    } else {
        (((w * THUMBNAIL_MAX_HEIGHT as u64 / h) as i32).max(1), THUMBNAIL_MAX_HEIGHT)
    }
}

/// Whether a BMP is a cover as the converters write it: complete, 1 bit, top-down, and within
/// `max_width` × `max_height` (0 for no limit).
pub fn is_packed_cover<R: Read + Seek>(bitmap: &BmpReader<R>, max_width: i32, max_height: i32) -> bool {
    bitmap.has_complete_pixel_data()
        && bitmap.bpp() == 1
        && bitmap.is_top_down()
        && (max_width <= 0 || bitmap.width() <= max_width)
        && (max_height <= 0 || bitmap.height() <= max_height)
}

/// Writes a 1-bit BMP of `width` × `height` reduced from the 1-bit top-down `bitmap`.
pub fn reduce_packed_cover<R: Read + Seek, W: Write>(
    bitmap: &mut BmpReader<R>,
    out: &mut W,
    width: i32,
    height: i32,
    should_abort: &mut dyn FnMut() -> bool,
) -> Result<(), ConvertError> {
    let (source_width, source_height) = (bitmap.width(), bitmap.height());
    let source_row_bytes = bitmap.row_bytes();
    if bitmap.bpp() != 1
        || !bitmap.is_top_down()
        || source_width <= 0
        || source_height <= 0
        || source_row_bytes == 0
        || width <= 0
        || height <= 0
        || width > source_width
        || height > source_height
    {
        return Err(ConvertError::Unsupported);
    }
    if should_abort() {
        return Err(ConvertError::Aborted);
    }
    // 16.16 fixed point: source pixels per output pixel.
    let scale_x = ((source_width as u64) << 16) / width as u64;
    let scale_y = ((source_height as u64) << 16) / height as u64;
    let max_source_rows = ((scale_y + 0xFFFF) >> 16) as usize + 1;
    let mut source_rows = vec![0u8; max_source_rows * source_row_bytes];
    let output_row_bytes = row_size(width as usize, 1);
    let mut output_row = vec![0u8; output_row_bytes];
    let mut ditherer = Atkinson1BitDitherer::new(width as usize);
    write_header(out, width, height, 1)?;
    let span = |index: i32, count: i32, scale: u64, source: i32| {
        let start = ((index as u64 * scale) >> 16) as i32;
        let mut end = if index + 1 == count { source } else { (((index + 1) as u64 * scale) >> 16) as i32 };
        if end <= start {
            end = start + 1;
        }
        (start, end.min(source))
    };
    let luminance = [bitmap.palette_luminance(0), bitmap.palette_luminance(1)];

    for y in 0..height {
        if should_abort() {
            return Err(ConvertError::Aborted);
        }
        let (y_start, y_end) = span(y, height, scale_y, source_height);
        let rows = (y_end - y_start) as usize;
        if rows == 0 || rows > max_source_rows {
            return Err(ConvertError::Unsupported);
        }
        for source_y in y_start..y_end {
            let slot = (source_y - y_start) as usize * source_row_bytes;
            bitmap.read_raw_row(&mut source_rows[slot..slot + source_row_bytes], source_y)?;
        }
        output_row.fill(0xFF);
        for x in 0..width {
            let (x_start, x_end) = span(x, width, scale_x, source_width);
            let (mut sum, mut count) = (0u32, 0u32);
            for row in source_rows.chunks(source_row_bytes).take(rows) {
                for source_x in x_start..x_end {
                    let source_x = source_x as usize;
                    let index = (row[source_x >> 3] >> (7 - (source_x & 7))) & 1;
                    sum += u32::from(luminance[usize::from(index)]);
                    count += 1;
                }
            }
            if count == 0 {
                return Err(ConvertError::Unsupported);
            }
            let average = ((sum + count / 2) / count) as i32;
            if ditherer.process_pixel_without_adjustment(average, x as usize) == 0 {
                output_row[x as usize >> 3] &= !(0x80u8 >> (x & 7));
            }
        }
        ditherer.next_row();
        if should_abort() {
            return Err(ConvertError::Aborted);
        }
        out.write_all(&output_row)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnails_fit_the_home_screen_box() {
        assert_eq!(thumbnail_size(300, 400), (300, 400));
        assert_eq!(thumbnail_size(480, 800), (264, 440));
        assert_eq!(thumbnail_size(800, 480), (320, 192));
        assert_eq!(thumbnail_size(5000, 1), (320, 1));
    }
}
