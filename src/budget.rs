//! How much a conversion may take: [`MemoryBudget`], one limit for every decoder instead of a
//! limit of its own.

/// The memory and the image size a conversion may take. Every decoder estimates what it needs
/// for an image from its header (its buffers and tables, the source row among them) and adds
/// the pipeline's rows (the scaler's sums, the output row, the dithering rows); an image over
/// the budget is refused as [`crate::ConvertError::TooLarge`] before anything large is
/// allocated, and a buffer within it that cannot be allocated as
/// [`crate::ConvertError::OutOfMemory`]. Memory never depends on
/// the image height or the file size, so the size limits are there for the time a conversion
/// takes, which grows with the area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryBudget {
    /// Bytes of working memory: the decoder and the pipeline together.
    pub bytes: usize,
    /// The largest source image, in pixels.
    pub max_width: u32,
    pub max_height: u32,
}

impl MemoryBudget {
    /// The limits the converters had before budgets: images of at most 2048 x 3072 pixels, and
    /// the memory the largest of them took in any common format (a progressive JPEG of 4:2:0
    /// colour, 2048 pixels wide, converted for a screen: about 110 KiB).
    pub const DEFAULT: Self = Self { bytes: 120 * 1024, max_width: 2048, max_height: 3072 };

    pub const fn new(bytes: usize, max_width: u32, max_height: u32) -> Self {
        Self { bytes, max_width, max_height }
    }
}

impl Default for MemoryBudget {
    fn default() -> Self {
        Self::DEFAULT
    }
}
