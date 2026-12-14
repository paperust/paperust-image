// Reference output of the C++ image converters and bitmap drawing, for paperust-image and
// paperust-gfx.
//
//   image_oracle IN OUT   convert the images of IN with ImageConverterFactory into
//                         <name>.<1|2>bit.bmp (results.txt lists what failed) and draw a scene
//                         of bitmaps with GfxRenderer: images_<scenario>.pbm
#include <Bitmap.h>
#include <GfxRenderer.h>
#include <ImageConverter.h>
#include <PackedCoverReducer.h>
#include <SDCardManager.h>

#include <cstdio>
#include <cstring>
#include <fstream>
#include <iterator>
#include <string>

namespace {

bool writePbm(const std::string& path, const papyrix::hal::Display& display) {
  std::ofstream file(path, std::ios::binary);
  file << "P4\n" << display.getDisplayWidth() << ' ' << display.getDisplayHeight() << '\n';
  // PBM: 1 is black. The framebuffer stores 0 as black.
  const size_t size = static_cast<size_t>(display.getDisplayWidthBytes()) * display.getDisplayHeight();
  for (size_t i = 0; i < size; ++i) file.put(static_cast<char>(~display.getFrameBuffer()[i]));
  return static_cast<bool>(file);
}

// Conversions: every input to 1 and 2 bits within 150 x 100, and the photo at full size. A
// conversion that fails writes no BMP; results.txt says which succeeded.
struct Conversion {
  const char* input;
  const char* output;
  int maxWidth;
  int maxHeight;
  bool oneBit;
};
const Conversion CONVERSIONS[] = {
    {"photo24", "photo24.1bit", 150, 100, true},   {"photo24", "photo24.2bit", 150, 100, false},
    {"palette8", "palette8.1bit", 150, 100, true}, {"palette8", "palette8.2bit", 150, 100, false},
    {"rgba32", "rgba32.1bit", 150, 100, true},     {"rgba32", "rgba32.2bit", 150, 100, false},
    {"photo24", "photo24.full.1bit", 0, 0, true},  {"photo24", "photo24.full.2bit", 0, 0, false},
    {"jpeg444", "jpeg444.1bit", 150, 100, true},   {"jpeg444", "jpeg444.2bit", 0, 0, false},
    {"jpeg422", "jpeg422.1bit", 0, 0, true},       {"jpeg422", "jpeg422.2bit", 150, 100, false},
    {"jpeg420", "jpeg420.1bit", 150, 100, true},   {"jpeg420", "jpeg420.2bit", 0, 0, false},
    {"jpeg_gray", "jpeg_gray.1bit", 0, 0, true},   {"jpeg_gray", "jpeg_gray.2bit", 100, 100, false},
    {"jpeg_exif", "jpeg_exif.2bit", 150, 100, false},
    {"jpeg_restart", "jpeg_restart.1bit", 0, 0, true},
    {"jpeg_restart", "jpeg_restart.2bit", 120, 90, false},
    {"jpeg_truncated", "jpeg_truncated.2bit", 0, 0, false},
    {"jpeg_corrupt", "jpeg_corrupt.2bit", 0, 0, false},
    {"jpeg_too_wide", "jpeg_too_wide.2bit", 0, 0, false},
    {"jpeg_progressive", "jpeg_progressive.2bit", 0, 0, false},
    {"jpeg_progressive", "jpeg_progressive.1bit", 150, 100, true},
    {"jpeg_progressive", "jpeg_progressive.full.2bit", 1000, 1000, false},
    {"jpeg_progressive444", "jpeg_progressive444.2bit", 150, 100, false},
    {"jpeg_progressive422", "jpeg_progressive422.1bit", 120, 120, true},
    {"jpeg_progressive_gray", "jpeg_progressive_gray.2bit", 300, 300, false},
    {"jpeg_progressive_restart", "jpeg_progressive_restart.2bit", 150, 100, false},
    {"jpeg_progressive_small", "jpeg_progressive_small.2bit", 100, 100, false},
    {"jpeg_progressive_truncated", "jpeg_progressive_truncated.2bit", 150, 100, false},
    {"png_gray8", "png_gray8.2bit", 0, 0, false},
    {"png_gray8", "png_gray8.1bit", 100, 60, true},
    {"png_gray1", "png_gray1.2bit", 0, 0, false},
    {"png_gray4", "png_gray4.2bit", 100, 100, false},
    {"png_gray16", "png_gray16.2bit", 0, 0, false},
    {"png_rgb", "png_rgb.2bit", 150, 100, false},
    {"png_rgb", "png_rgb.1bit", 0, 0, true},
    {"png_rgba", "png_rgba.2bit", 0, 0, false},
    {"png_gray_alpha", "png_gray_alpha.2bit", 0, 0, false},
    {"png_palette", "png_palette.2bit", 0, 0, false},
    {"png_palette", "png_palette.1bit", 90, 90, true},
    {"png_gray_trns", "png_gray_trns.2bit", 0, 0, false},
    {"png_rgb_trns", "png_rgb_trns.2bit", 0, 0, false},
    {"png_interlaced", "png_interlaced.2bit", 0, 0, false},
    {"png_truncated", "png_truncated.2bit", 0, 0, false},
    {"png_too_wide", "png_too_wide.2bit", 0, 0, false},
    {"png_gray2", "png_gray2.2bit", 0, 0, false},
    {"png_gray2", "png_gray2.1bit", 60, 40, true},
    {"png_rgb16", "png_rgb16.2bit", 0, 0, false},
    {"png_rgba16", "png_rgba16.2bit", 0, 0, false},
    {"png_rgba16", "png_rgba16.1bit", 40, 30, true},
    {"png_gray_alpha16", "png_gray_alpha16.2bit", 0, 0, false},
    {"png_palette1", "png_palette1.2bit", 0, 0, false},
    {"png_palette2", "png_palette2.2bit", 0, 0, false},
    {"png_palette8", "png_palette8.2bit", 0, 0, false},
    {"png_palette8", "png_palette8.1bit", 50, 50, true},
    {"png_trns_before_plte", "png_trns_before_plte.2bit", 0, 0, false},
    {"png_gray16_trns", "png_gray16_trns.2bit", 0, 0, false},
    {"png_rgb16_trns", "png_rgb16_trns.2bit", 0, 0, false},
    {"png_gray4_trns", "png_gray4_trns.2bit", 0, 0, false},
    {"png_plte_rgb", "png_plte_rgb.2bit", 0, 0, false},
    {"png_gama", "png_gama.2bit", 0, 0, false},
    {"png_split_idat", "png_split_idat.2bit", 0, 0, false},
    {"png_stored", "png_stored.2bit", 150, 100, false},
    {"png_fixed", "png_fixed.2bit", 150, 100, false},
    {"png_no_iend", "png_no_iend.2bit", 0, 0, false},
    {"png_trailing", "png_trailing.2bit", 0, 0, false},
    {"png_one_pixel", "png_one_pixel.2bit", 0, 0, false},
    {"png_one_pixel", "png_one_pixel.1bit", 0, 0, true},
    {"png_largest", "png_largest.1bit", 150, 100, true},
    {"png_bomb", "png_bomb.2bit", 0, 0, false},
    {"png_zlib_trailing_short", "png_zlib_trailing_short.2bit", 0, 0, false},
    {"png_zlib_trailing_long", "png_zlib_trailing_long.2bit", 0, 0, false},
    {"png_crc", "png_crc.2bit", 0, 0, false},
    {"png_crc_iend", "png_crc_iend.2bit", 0, 0, false},
    {"png_adler", "png_adler.2bit", 0, 0, false},
    {"png_filter", "png_filter.2bit", 0, 0, false},
    {"png_index", "png_index.2bit", 0, 0, false},
    {"png_zero_idat", "png_zero_idat.2bit", 0, 0, false},
    {"png_huge", "png_huge.2bit", 0, 0, false},
    {"png_too_tall", "png_too_tall.2bit", 0, 0, false},
    {"png_depth", "png_depth.2bit", 0, 0, false},
    {"png_color_type", "png_color_type.2bit", 0, 0, false},
    {"png_compression", "png_compression.2bit", 0, 0, false},
    {"png_no_plte", "png_no_plte.2bit", 0, 0, false},
    {"png_gama_long", "png_gama_long.2bit", 0, 0, false},
    {"png_cut_stream", "png_cut_stream.2bit", 0, 0, false},
    {"png_trns_rgba", "png_trns_rgba.2bit", 0, 0, false},
    {"png_interlaced_rgb16", "png_interlaced_rgb16.2bit", 0, 0, false},
};
const char* const INPUTS[] = {"photo24.bmp",     "palette8.bmp",       "rgba32.bmp",        "jpeg444.jpg",
                              "jpeg422.jpg",     "jpeg420.jpg",        "jpeg_gray.jpg",     "jpeg_exif.jpg",
                              "jpeg_restart.jpg", "jpeg_truncated.jpg", "jpeg_corrupt.jpg", "jpeg_too_wide.jpg",
                              "jpeg_progressive.jpg", "jpeg_progressive444.jpg", "jpeg_progressive422.jpg",
                              "jpeg_progressive_gray.jpg", "jpeg_progressive_restart.jpg",
                              "jpeg_progressive_small.jpg", "jpeg_progressive_truncated.jpg",
                              "png_gray8.png", "png_gray1.png", "png_gray4.png", "png_gray16.png", "png_rgb.png",
                              "png_rgba.png", "png_gray_alpha.png", "png_palette.png", "png_gray_trns.png",
                              "png_rgb_trns.png", "png_interlaced.png", "png_truncated.png", "png_too_wide.png", "png_gray2.png", "png_rgb16.png", "png_rgba16.png", "png_gray_alpha16.png", "png_palette1.png", "png_palette2.png", "png_palette8.png", "png_trns_before_plte.png", "png_gray16_trns.png", "png_rgb16_trns.png", "png_gray4_trns.png", "png_plte_rgb.png", "png_gama.png", "png_split_idat.png", "png_stored.png", "png_fixed.png", "png_no_iend.png", "png_trailing.png", "png_one_pixel.png", "png_largest.png", "png_bomb.png", "png_zlib_trailing_short.png", "png_zlib_trailing_long.png", "png_crc.png", "png_crc_iend.png", "png_adler.png", "png_filter.png", "png_index.png", "png_zero_idat.png", "png_huge.png", "png_too_tall.png", "png_depth.png", "png_color_type.png", "png_compression.png", "png_no_plte.png", "png_gama_long.png", "png_cut_stream.png", "png_trns_rgba.png", "png_interlaced_rgb16.png"};

const char* inputFile(const char* name) {
  for (const char* input : INPUTS) {
    if (std::string(input).rfind(std::string(name) + ".", 0) == 0) return input;
  }
  return nullptr;
}

// One draw call of the image scene; the same list is in paperust-gfx/tests/images.rs.
enum class DrawKind { Plain, OnWhite, Streamed };
struct ImageDraw {
  const char* file;
  DrawKind kind;
  bool dithering;
  int x, y, maxWidth, maxHeight;
};
const ImageDraw IMAGE_SCENE[] = {
    {"photo24.2bit.bmp", DrawKind::Plain, false, 10, 10, 0, 0},
    {"palette8.2bit.bmp", DrawKind::Plain, false, 170, 10, 100, 0},
    {"rgba32.1bit.bmp", DrawKind::Plain, false, 300, 10, 0, 0},
    {"photo24.bmp", DrawKind::Plain, true, 10, 130, 0, 0},
    {"palette8.bmp", DrawKind::Plain, false, 200, 130, 120, 60},
    {"rgba32.bmp", DrawKind::Plain, true, -20, 300, 0, 0},
    {"photo24.full.2bit.bmp", DrawKind::Plain, false, 100, 560, 133, 77},
    {"photo24.1bit.bmp", DrawKind::OnWhite, false, 330, 300, 80, 80},
    {"rgba32.2bit.bmp", DrawKind::OnWhite, false, 460, 420, 0, 0},
    {"photo24.full.1bit.bmp", DrawKind::Streamed, false, 250, 640, 0, 0},
    {"photo24.bmp", DrawKind::Plain, true, 20, 700, 90, 60},
};

// Cover reductions to thumbnails (PackedCoverReducer) of 1-bit conversions above: source,
// width, height. The same list is in paperust-image/tests/oracle.rs.
struct Reduction {
  const char* source;
  int width;
  int height;
};
const Reduction REDUCTIONS[] = {
    {"photo24.full.1bit", 77, 50}, {"jpeg_gray.1bit", 128, 65}, {"jpeg422.1bit", 201, 1},
    {"png_rgb.1bit", 179, 119},    {"jpeg422.1bit", 33, 149},   {"photo24.full.1bit", 180, 120},
};

std::string readFile(const std::string& path) {
  std::ifstream file(path, std::ios::binary);
  return std::string(std::istreambuf_iterator<char>(file), std::istreambuf_iterator<char>());
}

int renderImages(const std::string& in, const std::string& out) {
  SdMan.clearFiles();
  SdMan.clearWrittenFiles();
  for (const char* name : INPUTS) {
    const std::string data = readFile(in + "/" + name);
    if (data.empty()) return 1;
    SdMan.registerFile(std::string("/") + name, data);
  }
  std::ofstream results(out + "/results.txt", std::ios::binary);
  for (const auto& conversion : CONVERSIONS) {
    ImageConvertConfig config;
    config.maxWidth = conversion.maxWidth;
    config.maxHeight = conversion.maxHeight;
    config.oneBit = conversion.oneBit;
    const std::string target = std::string("/") + conversion.output + ".bmp";
    if (!ImageConverterFactory::convertToBmp(std::string("/") + inputFile(conversion.input), target, config)) {
      results << conversion.output << " failed\n";
      std::printf("%s failed\n", conversion.output);
      continue;
    }
    results << conversion.output << " ok\n";
    const std::string data = SdMan.getWrittenData(target);
    std::ofstream(out + "/" + conversion.output + ".bmp", std::ios::binary) << data;
    // Register the result for reading, as the converter wrote it to the mock's write store.
    SdMan.registerFile(target, data);
    std::printf("%s.bmp\n", conversion.output);
  }

  for (const auto& reduction : REDUCTIONS) {
    FsFile input = SdMan.open((std::string("/") + reduction.source + ".bmp").c_str(), O_RDONLY);
    Bitmap bitmap(input);
    const std::string name = std::string(reduction.source) + ".thumb" + std::to_string(reduction.width) + "x" +
                             std::to_string(reduction.height);
    FsFile output;
    if (bitmap.parseHeaders() != BmpReaderError::Ok || !SdMan.openFileForWrite("ORACLE", "/" + name + ".bmp", output) ||
        home_thumbnail::reducePackedCover(bitmap, output, reduction.width, reduction.height, nullptr) !=
            home_thumbnail::ReduceResult::Ready) {
      std::fprintf(stderr, "cannot reduce %s\n", name.c_str());
      return 1;
    }
    output.close();
    input.close();
    std::ofstream(out + "/" + name + ".bmp", std::ios::binary) << SdMan.getWrittenData("/" + name + ".bmp");
    std::printf("%s.bmp\n", name.c_str());
  }

  struct Scenario {
    const char* name;
    GfxRenderer::Orientation orientation;
    GfxRenderer::RenderMode mode;
    uint8_t ground;
  };
  const Scenario scenarios[] = {
      {"images_portrait", GfxRenderer::Portrait, GfxRenderer::BW, 0xFF},
      {"images_portrait_dark", GfxRenderer::Portrait, GfxRenderer::BW, 0x00},
      {"images_gray_msb", GfxRenderer::Portrait, GfxRenderer::GRAYSCALE_MSB, 0x00},
      {"images_gray_lsb", GfxRenderer::Portrait, GfxRenderer::GRAYSCALE_LSB, 0x00},
      {"images_landscape_cw", GfxRenderer::LandscapeClockwise, GfxRenderer::BW, 0xFF},
  };
  papyrix::hal::Display display;
  GfxRenderer renderer(display);
  renderer.begin();
  for (const auto& scenario : scenarios) {
    const size_t size = static_cast<size_t>(display.getDisplayWidthBytes()) * display.getDisplayHeight();
    memset(display.getFrameBuffer(), scenario.ground, size);
    renderer.setOrientation(scenario.orientation);
    renderer.setRenderMode(scenario.mode);
    for (const auto& draw : IMAGE_SCENE) {
      FsFile file = SdMan.open((std::string("/") + draw.file).c_str(), O_RDONLY);
      Bitmap bitmap(file, draw.dithering);
      if (bitmap.parseHeaders() != BmpReaderError::Ok) {
        std::fprintf(stderr, "cannot read %s\n", draw.file);
        return 1;
      }
      switch (draw.kind) {
        case DrawKind::Plain:
          renderer.drawBitmap(bitmap, draw.x, draw.y, draw.maxWidth, draw.maxHeight);
          break;
        case DrawKind::OnWhite:
          renderer.drawBitmapOnWhite(bitmap, draw.x, draw.y, draw.maxWidth, draw.maxHeight);
          break;
        case DrawKind::Streamed:
          if (!renderer.drawBitmapStreamed(bitmap, draw.x, draw.y)) {
            std::fprintf(stderr, "streamed drawing refused %s\n", draw.file);
            return 1;
          }
          break;
      }
      file.close();
    }
    if (!writePbm(out + "/" + scenario.name + ".pbm", display)) return 1;
    std::printf("%s.pbm\n", scenario.name);
  }
  return 0;
}

}  // namespace

int main(int argc, char** argv) {
  if (argc != 3) {
    std::fprintf(stderr, "usage: image_oracle IN OUT\n");
    return 2;
  }
  return renderImages(argv[1], argv[2]);
}
