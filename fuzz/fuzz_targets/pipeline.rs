#![no_main]

use libfuzzer_sys::fuzz_target;
use paperust_image::{ConvertConfig, ConvertError, Dither, Pipeline, RowSource, SourceInfo, Tone, row_size};

/// Rows of gray straight from the input, repeated when it runs out.
struct Bytes<'a> {
    width: u32,
    height: u32,
    data: &'a [u8],
    at: usize,
    row: Vec<u8>,
}

impl RowSource for Bytes<'_> {
    fn info(&self) -> SourceInfo {
        SourceInfo { width: self.width, height: self.height }
    }

    fn next_row(&mut self, _: &mut dyn FnMut() -> bool) -> Result<&[u8], ConvertError> {
        for pixel in &mut self.row {
            *pixel = self.data.get(self.at % self.data.len().max(1)).copied().unwrap_or(0);
            self.at += 1;
        }
        Ok(&self.row)
    }
}

// The pipeline on any size, any target size and every option: it writes a complete BMP of the
// size it announced, or refuses the image, and never panics.
fuzz_target!(|data: &[u8]| {
    let [w, h, mw, mh, flags, contrast, gamma, rest @ ..] = data else { return };
    let (width, height) = (u32::from(*w) * 3 + 1, u32::from(*h) * 3 + 1);
    let config = ConvertConfig {
        dither: [Dither::Atkinson, Dither::FloydSteinberg, Dither::Ordered][usize::from(flags % 3)],
        linear_light: flags & 4 != 0,
        tone: Tone { contrast: u16::from(*contrast) * 2, gamma: u16::from(*gamma) * 2 },
        ..ConvertConfig::new(i32::from(*mw) - 8, i32::from(*mh) - 8, flags & 8 != 0)
    };
    let source = Bytes { width, height, data: rest, at: 0, row: vec![0; width as usize] };
    let Ok(pipeline) = Pipeline::new(source, &config) else { return };
    let (out_width, out_height) = pipeline.out_size();
    let mut out = Vec::new();
    pipeline.run(&mut out, &mut || false).expect("an in-memory source and output never fail");
    let bpp = if config.one_bit { 1 } else { 2 };
    let palette = if config.one_bit { 8 } else { 16 };
    assert_eq!(out.len(), 54 + palette + row_size(out_width, bpp) * out_height);
});
