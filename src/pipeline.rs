//! The common interface of the decoders, [`RowSource`], and the one conversion behind every
//! format, [`Pipeline`]: rows of gray in, scaled, toned, dithered and written as the 1- or 2-bit
//! BMP the reader draws.

use std::io::{self, Write};

use crate::bmp::row_size;
use crate::convert::{ConvertConfig, ConvertError, RowEncoder};
use crate::scale::{RowScaler, fit_size};

/// The size of the image a [`RowSource`] decodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceInfo {
    pub width: u32,
    pub height: u32,
}

/// A decoder that gives an image as rows of gray, top first: 0 is black, 255 white, colour
/// already reduced by [`crate::luminance`] and transparency laid on white.
///
/// Every row is asked for exactly once, in order; a decoder keeps only what the next rows need.
/// The row is lent from the decoder's own buffers (the MCU row of a JPEG, the band of a
/// progressive one), so the pipeline holds no copy of it. `should_abort` is polled as the
/// decoder sees fit inside a row; a request to stop ends the row with [`ConvertError::Aborted`].
pub trait RowSource {
    fn info(&self) -> SourceInfo;

    /// The next row: `width` grays.
    fn next_row(&mut self, should_abort: &mut dyn FnMut() -> bool) -> Result<&[u8], ConvertError>;

    /// After the last row: reads what is left of the input that decides whether the file was
    /// whole (checksums, the end of a compressed stream). Nothing by default.
    fn finish(&mut self, should_abort: &mut dyn FnMut() -> bool) -> Result<(), ConvertError> {
        let _ = should_abort;
        Ok(())
    }
}

impl<S: RowSource + ?Sized> RowSource for &mut S {
    fn info(&self) -> SourceInfo {
        (**self).info()
    }

    fn next_row(&mut self, should_abort: &mut dyn FnMut() -> bool) -> Result<&[u8], ConvertError> {
        (**self).next_row(should_abort)
    }

    fn finish(&mut self, should_abort: &mut dyn FnMut() -> bool) -> Result<(), ConvertError> {
        (**self).finish(should_abort)
    }
}

/// One conversion: the rows of a [`RowSource`] scaled to fit the configured size
/// ([`RowScaler`]), then toned, dithered and encoded ([`RowEncoder`]). Memory: one output row of
/// sums and the dithering rows of the output width, besides the decoder's own.
pub struct Pipeline<S> {
    source: S,
    scaler: RowScaler,
    config: ConvertConfig,
}

impl<S: RowSource> Pipeline<S> {
    /// [`ConvertError::TooLarge`] for an image the scaler cannot take (an empty one).
    pub fn new(source: S, config: &ConvertConfig) -> Result<Self, ConvertError> {
        let SourceInfo { width, height } = source.info();
        let size = |value: u32| i32::try_from(value).map_err(|_| ConvertError::TooLarge);
        let scaler = RowScaler::new(size(width)?, size(height)?, config.max_width, config.max_height)
            .ok_or(ConvertError::TooLarge)?;
        #[cfg(feature = "extra-dither")]
        let scaler = if config.linear_light { scaler.in_linear_light() } else { scaler };
        Ok(Self { source, scaler, config: *config })
    }

    /// The size of the BMP written.
    pub fn out_size(&self) -> (usize, usize) {
        (self.scaler.out_width(), self.scaler.out_height())
    }

    /// Writes the BMP: the header, then a row for every row the scaler completes. Once
    /// `should_abort` has asked to stop, any failure is reported as [`ConvertError::Aborted`].
    pub fn run<W: Write>(mut self, out: &mut W, should_abort: &mut dyn FnMut() -> bool) -> Result<(), ConvertError> {
        let mut requested = false;
        let mut poll = || {
            requested = requested || should_abort();
            requested
        };
        let result = self.write(out, &mut poll);
        match result {
            Err(_) if requested => Err(ConvertError::Aborted),
            result => result,
        }
    }

    fn write<W: Write>(&mut self, out: &mut W, should_abort: &mut dyn FnMut() -> bool) -> Result<(), ConvertError> {
        let height = self.source.info().height;
        let (out_width, out_height) = self.out_size();
        let config = &self.config;
        let mut encoder =
            RowEncoder::with_options(out, out_width, out_height, config.one_bit, config.dither, config.tone)?;
        let mut written = 0usize;
        let mut failure = None;
        for _ in 0..height {
            if should_abort() {
                return Err(ConvertError::Aborted);
            }
            let row = self.source.next_row(should_abort)?;
            // The scaler takes no more rows once every output row is out.
            self.scaler.accumulate(row, &mut |mean| match encoder.write_row(out, mean) {
                Ok(()) => {
                    written += 1;
                    true
                }
                Err(error) => {
                    failure = Some(error);
                    false
                }
            });
            if let Some(error) = failure.take() {
                return Err(error.into());
            }
        }
        self.source.finish(should_abort)?;
        if should_abort() {
            return Err(ConvertError::Aborted);
        }
        if written != out_height {
            return Err(io::Error::other("the scaler completed fewer rows than the image has").into());
        }
        Ok(())
    }
}

/// The memory of the [`Pipeline`] that converts an image of `width` x `height` with `config`:
/// the scaler's sums and counts, the output row and the dithering rows (the source row is the
/// decoder's).
pub(crate) fn pipeline_bytes(width: u32, height: u32, config: &ConvertConfig) -> usize {
    let size = |value: u32| i32::try_from(value).unwrap_or(i32::MAX);
    let (max_width, max_height) = (config.max_width, config.max_height);
    let (out_width, _) = fit_size(size(width), size(height), max_width, max_height);
    let out_width = usize::try_from(out_width).unwrap_or(usize::MAX);
    let scaling = max_width > 0 && max_height > 0 && (size(width) > max_width || size(height) > max_height);
    // Sums (four bytes, eight for the widest spans), counts and the mean.
    let scaler = if scaling { out_width.saturating_mul(13) } else { 0 };
    let bpp = if config.one_bit { 1 } else { 2 };
    // Atkinson keeps three rows of error; Floyd-Steinberg two and a toned row and its levels.
    let dither = out_width.saturating_add(4).saturating_mul(3 * 2);
    #[cfg(feature = "extra-dither")]
    let linear = if config.linear_light { 2 * 256 } else { 0 };
    #[cfg(not(feature = "extra-dither"))]
    let linear = 0;
    scaler.saturating_add(row_size(out_width, bpp)).saturating_add(dither) + linear
}
