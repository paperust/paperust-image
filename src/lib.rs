//! Images for the e-ink screen, processed by rows so that no image is ever whole in memory.
//!
//! Port of the C++ firmware's `Bitmap`, `BitmapHelpers`, picojpeg, `JpegToBmpConverter` and
//! `ImageConverter`: the reader of BMP files, baseline JPEG decoding one row of MCUs at a time,
//! progressive JPEG decoding one band at a time (`ProgressiveJpeg`), streaming PNG decoding
//! (pngle with its tinfl, and `PngToBmpConverter`),
//! the tone curve and Atkinson dithering tuned to the panel, area-average scaling and the writer
//! of the 1- and 2-bit BMPs the reader draws, and the reduction of covers to home-screen
//! thumbnails (`PackedCoverReducer`). Output matches the C++ converters byte for byte
//! (`tests/oracle.rs`).

mod bmp;
mod convert;
mod dither;
mod inflate;
mod jpeg;
mod pngle;
mod progressive;
mod scale;
mod thumbnail;

pub use bmp::{BmpError, BmpReader, MAX_HEIGHT, MAX_WIDTH, row_size, write_header};
pub use convert::{
    ConvertConfig, ConvertError, ImageFormat, JpegKind, RowEncoder, convert_bmp, convert_image, convert_jpeg,
    convert_png, convert_progressive_jpeg, decode_jpeg_rows, detect_format, is_progressive_or_arithmetic, select_jpeg,
};
pub use dither::{
    Atkinson1BitDitherer, AtkinsonDitherer, adjust_pixel, luminance, quantize_1bit, quantize_simple, rgb_to_gray,
};
pub use jpeg::{ImageInfo, JpegDecoder, JpegError, ScanType};
pub use pngle::PngError;
pub use progressive::{
    BandSink, ComponentInfo, ProgressiveError, ProgressiveInfo, band_bytes, decode as decode_progressive,
    probe as probe_progressive,
};
pub use scale::{RowScaler, fit_size};
pub use thumbnail::{THUMBNAIL_MAX_HEIGHT, THUMBNAIL_MAX_WIDTH, is_packed_cover, reduce_packed_cover, thumbnail_size};
