//! Area-average scaling of gray rows as they stream in (`GrayscaleRowScaler` of the C++
//! firmware). Only one output row of sums is kept, so the image never has to be in memory.

/// The size an image of `width` by `height` takes when it must fit `max_width` by
/// `max_height`, keeping its proportions; an image that fits, or a zero limit, keeps its size.
/// Scale factors are `f32`, as in C++, so the rounding is the same.
pub fn fit_size(width: i32, height: i32, max_width: i32, max_height: i32) -> (i32, i32) {
    if max_width <= 0 || max_height <= 0 || (width <= max_width && height <= max_height) {
        return (width, height);
    }
    let scale = (max_width as f32 / width as f32).min(max_height as f32 / height as f32);
    (((width as f32 * scale) as i32).max(1), ((height as f32 * scale) as i32).max(1))
}

/// Turns source rows into output rows of [`fit_size`]. Downscaling averages the source pixels
/// that fall into an output pixel; upscaling repeats rows (it happens only through rounding).
pub struct RowScaler {
    source_width: usize,
    out_width: usize,
    out_height: u32,
    scaling: bool,
    scale_x: u32,
    scale_y: u32,
    next_out_start: u32,
    source_y: u32,
    out_y: u32,
    sums: Vec<u32>,
    counts: Vec<u32>,
    mean: Vec<u8>,
}

impl RowScaler {
    /// `None` for an empty source.
    pub fn new(source_width: i32, source_height: i32, max_width: i32, max_height: i32) -> Option<Self> {
        if source_width <= 0 || source_height <= 0 {
            return None;
        }
        let (out_width, out_height) = fit_size(source_width, source_height, max_width, max_height);
        let scaling = max_width > 0 && max_height > 0 && (source_width > max_width || source_height > max_height);
        // Fixed point 16.16: source pixels per output pixel.
        let scale_x = ((source_width as u32) << 16) / out_width as u32;
        let scale_y = ((source_height as u32) << 16) / out_height as u32;
        let buffer = if scaling { out_width as usize } else { 0 };
        Some(Self {
            source_width: source_width as usize,
            out_width: out_width as usize,
            out_height: out_height as u32,
            scaling,
            scale_x: if scaling { scale_x } else { 1 << 16 },
            scale_y: if scaling { scale_y } else { 1 << 16 },
            next_out_start: if scaling { scale_y } else { 1 << 16 },
            source_y: 0,
            out_y: 0,
            sums: vec![0; buffer],
            counts: vec![0; buffer],
            mean: vec![0; buffer],
        })
    }

    pub fn out_width(&self) -> usize {
        self.out_width
    }

    pub fn out_height(&self) -> usize {
        self.out_height as usize
    }

    pub fn needs_scaling(&self) -> bool {
        self.scaling
    }

    /// Takes one source row of the source width and calls `emit` with every output row it
    /// completes. Returns false when all output rows are out already or `emit` returns false.
    pub fn accumulate(&mut self, row: &[u8], emit: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        if self.out_y >= self.out_height {
            return false;
        }
        let row = &row[..self.source_width.min(row.len())];
        if !self.scaling {
            if !emit(row) {
                return false;
            }
            self.out_y += 1;
            return true;
        }

        for out_x in 0..self.out_width {
            let start = ((out_x as u32).wrapping_mul(self.scale_x) >> 16) as usize;
            let end = ((out_x as u32 + 1).wrapping_mul(self.scale_x) >> 16) as usize;
            let (mut sum, mut count) = (0u32, 0u32);
            for &pixel in row.iter().take(end.min(self.source_width)).skip(start) {
                sum += u32::from(pixel);
                count += 1;
            }
            // An output pixel narrower than a source pixel takes the one it starts in.
            if count == 0 && start < self.source_width {
                sum = u32::from(row.get(start).copied().unwrap_or(0));
                count = 1;
            }
            self.sums[out_x] = self.sums[out_x].wrapping_add(sum);
            self.counts[out_x] = self.counts[out_x].wrapping_add(count);
        }

        self.source_y += 1;
        let source_end = self.source_y << 16;
        // Every output row whose span ends within the rows read so far is complete.
        while source_end >= self.next_out_start && self.out_y < self.out_height {
            for (mean, (sum, count)) in self.mean.iter_mut().zip(self.sums.iter().zip(&self.counts)) {
                *mean = if *count > 0 { (sum / count) as u8 } else { 0 };
            }
            if !emit(&self.mean) {
                return false;
            }
            self.out_y += 1;
            self.next_out_start = (self.out_y + 1).wrapping_mul(self.scale_y);
            if source_end >= self.next_out_start {
                // Upscaling: the next output row repeats this one.
                continue;
            }
            self.sums.fill(0);
            self.counts.fill(0);
        }
        true
    }
}
