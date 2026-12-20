//! Images for the e-ink screen, processed by rows so that no image is ever whole in memory.
//!
//! Every decoder is a [`RowSource`], giving the image as rows of gray: BMP ([`BmpRows`]),
//! baseline JPEG one row of MCUs at a time ([`JpegRows`], picojpeg), progressive JPEG one band
//! at a time ([`ProgressiveDecoder`]) and PNG ([`PngRows`], derived from pngle, over
//! `miniz_oxide`). One [`Pipeline`] takes the rows of any of them through area-average scaling,
//! the tone curve and dithering (Atkinson tuned to the panel by default; Floyd-Steinberg and
//! ordered with the `extra-dither` feature) to the writer of the 1- and 2-bit BMPs the reader
//! draws. Besides, the reduction of covers to home-screen thumbnails (`PackedCoverReducer`). Derived from the C++ firmware's `Bitmap`, `BitmapHelpers`,
//! `JpegToBmpConverter` and `ImageConverter`; the conversions are compared with snapshots
//! (`tests/snapshots.rs`).

mod bmp;
mod budget;
mod convert;
mod dither;
mod jpeg;
mod pipeline;
mod png;
mod progressive;
mod scale;
mod thumbnail;

pub use bmp::{BmpError, BmpReader, BmpRows, MAX_HEIGHT, MAX_WIDTH, row_size, write_header};
pub use budget::MemoryBudget;
pub use convert::{
    ConvertConfig, ConvertError, ImageFormat, JpegKind, RowEncoder, convert_bmp, convert_image, convert_jpeg,
    convert_png, convert_progressive_jpeg, detect_format, is_progressive_or_arithmetic, select_jpeg,
};
pub use dither::{
    Atkinson1BitDitherer, AtkinsonDitherer, Dither, Tone, adjust_pixel, luminance, quantize_1bit, quantize_simple,
};
#[cfg(feature = "extra-dither")]
pub use dither::{FloydSteinbergDitherer, OrderedDitherer};
pub use jpeg::{ImageInfo, JpegDecoder, JpegError, JpegRows, ScanType};
pub use pipeline::{Pipeline, RowSource, SourceInfo};
pub use png::{PngError, PngRows};
pub use progressive::{
    BandSink, ComponentInfo, ProgressiveDecoder, ProgressiveError, ProgressiveInfo, band_bytes,
    decode as decode_progressive, probe as probe_progressive,
};
pub use scale::{RowScaler, fit_size};
pub use thumbnail::{THUMBNAIL_MAX_HEIGHT, THUMBNAIL_MAX_WIDTH, is_packed_cover, reduce_packed_cover, thumbnail_size};
