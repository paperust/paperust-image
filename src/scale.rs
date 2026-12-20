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
    sums: Sums,
    counts: Vec<u32>,
    mean: Vec<u8>,
    /// Gray to linear light, when the average is taken in linear light.
    #[cfg(feature = "extra-dither")]
    linear: Option<Box<[u16; 256]>>,
}

/// The sums of the output row: four bytes a pixel, or eight where a span of source pixels could
/// overflow that (very large images scaled very small, or light on 0 to 65535).
enum Sums {
    Narrow(Vec<u32>),
    Wide(Vec<u64>),
}

impl Sums {
    /// Sums for `count` output pixels that each take at most `most` of `max_value`.
    fn new(count: usize, most: u64, max_value: u64) -> Self {
        if most.saturating_mul(max_value) <= u64::from(u32::MAX) {
            Sums::Narrow(vec![0; count])
        } else {
            Sums::Wide(vec![0; count])
        }
    }

    fn add(&mut self, index: usize, value: u64) {
        match self {
            // The bound of `new` keeps the sum within `u32`.
            Sums::Narrow(sums) => sums[index] = sums[index].wrapping_add(value as u32),
            Sums::Wide(sums) => sums[index] = sums[index].wrapping_add(value),
        }
    }

    fn get(&self, index: usize) -> u64 {
        match self {
            Sums::Narrow(sums) => u64::from(sums[index]),
            Sums::Wide(sums) => sums[index],
        }
    }

    fn clear(&mut self) {
        match self {
            Sums::Narrow(sums) => sums.fill(0),
            Sums::Wide(sums) => sums.fill(0),
        }
    }
}

/// The linear light of every gray, on 0 to 65535: sRGB's curve.
#[cfg(feature = "extra-dither")]
fn linear_table() -> Box<[u16; 256]> {
    let mut table = Box::new([0u16; 256]);
    for (gray, entry) in table.iter_mut().enumerate() {
        let v = gray as f32 / 255.0;
        let linear = if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        *entry = (linear * 65535.0).round() as u16;
    }
    table
}

/// The gray whose linear light is nearest to `light`.
#[cfg(feature = "extra-dither")]
fn gray_of(table: &[u16; 256], light: u64) -> u8 {
    let above = table.partition_point(|&entry| u64::from(entry) < light);
    match above {
        0 => 0,
        256.. => 255,
        // The nearer of the grays below and above.
        _ if light - u64::from(table[above - 1]) < u64::from(table[above]) - light => (above - 1) as u8,
        _ => above as u8,
    }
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
            sums: Sums::new(buffer, Self::most_per_pixel(scale_x, scale_y), 255),
            counts: vec![0; buffer],
            mean: vec![0; buffer],
            #[cfg(feature = "extra-dither")]
            linear: None,
        })
    }

    /// Averages in linear light: each source gray is taken by its light (sRGB's curve) and the
    /// mean light turned back into gray, so that fine black-and-white detail keeps the gray it
    /// has from afar instead of turning darker.
    #[cfg(feature = "extra-dither")]
    pub fn in_linear_light(mut self) -> Self {
        self.linear = Some(linear_table());
        let most = Self::most_per_pixel(self.scale_x, self.scale_y);
        self.sums = Sums::new(self.mean.len(), most, 65535);
        self
    }

    /// The most source pixels one output pixel takes, with a margin for rounding: a span of
    /// `scale` source pixels, 16.16 fixed point, starts and ends within pixels.
    fn most_per_pixel(scale_x: u32, scale_y: u32) -> u64 {
        let span = |scale: u32| u64::from(scale >> 16) + 2;
        span(scale_x) * span(scale_y)
    }

    /// What a source gray adds to a sum: its light, or the gray itself.
    fn light(&self, pixel: u8) -> u64 {
        #[cfg(feature = "extra-dither")]
        if let Some(table) = &self.linear {
            return u64::from(table[usize::from(pixel)]);
        }
        u64::from(pixel)
    }

    /// The gray of an average of [`Self::light`].
    fn gray(&self, average: u64) -> u8 {
        #[cfg(feature = "extra-dither")]
        if let Some(table) = &self.linear {
            return gray_of(table, average);
        }
        // The mean of gray values is a gray value.
        average as u8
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
            let light = |pixel: u8| self.light(pixel);
            let (mut sum, mut count) = (0u64, 0u32);
            for &pixel in row.iter().take(end.min(self.source_width)).skip(start) {
                sum += light(pixel);
                count += 1;
            }
            // An output pixel narrower than a source pixel takes the one it starts in.
            if count == 0 && start < self.source_width {
                sum = light(row.get(start).copied().unwrap_or(0));
                count = 1;
            }
            self.sums.add(out_x, sum);
            self.counts[out_x] = self.counts[out_x].wrapping_add(count);
        }

        self.source_y += 1;
        let source_end = self.source_y << 16;
        // Every output row whose span ends within the rows read so far is complete.
        while source_end >= self.next_out_start && self.out_y < self.out_height {
            let mut means = std::mem::take(&mut self.mean);
            for (out_x, (mean, count)) in means.iter_mut().zip(&self.counts).enumerate() {
                let average = if *count > 0 { self.sums.get(out_x) / u64::from(*count) } else { 0 };
                *mean = self.gray(average);
            }
            self.mean = means;
            if !emit(&self.mean) {
                return false;
            }
            self.out_y += 1;
            self.next_out_start = (self.out_y + 1).wrapping_mul(self.scale_y);
            if source_end >= self.next_out_start {
                // Upscaling: the next output row repeats this one.
                continue;
            }
            self.sums.clear();
            self.counts.fill(0);
        }
        true
    }
}
