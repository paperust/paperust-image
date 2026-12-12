//! Images for the e-ink screen, processed by rows so that no image is ever whole in memory.
//!
//! Port of the C++ firmware's `Bitmap`, `BitmapHelpers` and BMP path of `ImageConverter`: the
//! reader of BMP files, the tone curve and Atkinson dithering tuned to the panel, area-average
//! scaling and the writer of the 1- and 2-bit BMPs the reader draws. Output matches the C++
//! converter byte for byte (`tests/oracle.rs`).

mod bmp;
mod convert;
mod dither;
mod scale;

pub use bmp::{BmpError, BmpReader, MAX_HEIGHT, MAX_WIDTH, row_size, write_header};
pub use convert::{ConvertConfig, ConvertError, ImageFormat, RowEncoder, convert_bmp, detect_format};
pub use dither::{
    Atkinson1BitDitherer, AtkinsonDitherer, adjust_pixel, luminance, quantize_1bit, quantize_simple, rgb_to_gray,
};
pub use scale::{RowScaler, fit_size};
