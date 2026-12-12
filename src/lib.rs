//! Images for the e-ink screen, processed by rows so that no image is ever whole in memory.
//!
//! Port of the C++ firmware's `Bitmap`, `BitmapHelpers`, picojpeg, `JpegToBmpConverter` and
//! `ImageConverter`: the reader of BMP files, baseline JPEG decoding one row of MCUs at a time,
//! the tone curve and Atkinson dithering tuned to the panel, area-average scaling and the writer
//! of the 1- and 2-bit BMPs the reader draws. Output matches the C++ converters byte for byte
//! (`tests/oracle.rs`).

mod bmp;
mod convert;
mod dither;
mod jpeg;
mod scale;

pub use bmp::{BmpError, BmpReader, MAX_HEIGHT, MAX_WIDTH, row_size, write_header};
pub use convert::{
    ConvertConfig, ConvertError, ImageFormat, RowEncoder, convert_bmp, convert_image, convert_jpeg, detect_format,
    is_progressive_or_arithmetic,
};
pub use dither::{
    Atkinson1BitDitherer, AtkinsonDitherer, adjust_pixel, luminance, quantize_1bit, quantize_simple, rgb_to_gray,
};
pub use jpeg::{ImageInfo, JpegDecoder, JpegError, ScanType};
pub use scale::{RowScaler, fit_size};
