# Host build of the C++ image converters (BMP, JPEG, PNG) and GfxRenderer's bitmap
# drawing, used as the reference for paperust-image and paperust-gfx. Configure with
# -DROOT=<papyrix-reader>.
cmake_minimum_required(VERSION 3.16)
project(paperust_image_oracle CXX C)

# pngle as the C++ tests pin it (the firmware's pngle 1.0.2).
include(FetchContent)
FetchContent_Declare(pngle
  URL https://codeload.github.com/kikuchan/pngle/tar.gz/745944757fc3f7c75cc65bdd197ef20aa30ad72a
  URL_HASH SHA256=3c0e6c5a4b70b6e207e7aa2a953caeb4d1360179ed6dbab2a295dca6af8e1b37)
FetchContent_Populate(pngle)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

file(GLOB LIB_SRC_DIRS LIST_DIRECTORIES true "${ROOT}/lib/*/src")
file(GLOB LIB_INCLUDE_DIRS LIST_DIRECTORIES true "${ROOT}/lib/*/include")
add_executable(image_oracle
  main.cpp
  ${ROOT}/lib/ImageConverter/src/ImageConverter.cpp
  ${ROOT}/lib/JpegToBmpConverter/src/JpegToBmpConverter.cpp
  ${ROOT}/lib/picojpeg/src/picojpeg.c
  ${ROOT}/lib/ProgressiveJpeg/src/ProgressiveJpeg.cpp
  ${ROOT}/lib/ImageConverter/src/ProgressiveJpegImageConverter.cpp
  ${ROOT}/lib/PngToBmpConverter/src/PngToBmpConverter.cpp
  ${pngle_SOURCE_DIR}/src/pngle.c
  ${pngle_SOURCE_DIR}/src/miniz.c
  ${ROOT}/tools/screens/Host.cpp
  ${ROOT}/lib/GfxRenderer/src/GfxRenderer.cpp
  ${ROOT}/lib/GfxRenderer/src/Bitmap.cpp
  ${ROOT}/lib/GfxRenderer/src/BitmapHelpers.cpp
  ${ROOT}/lib/GfxRenderer/src/HomeThumbnail.cpp
  ${ROOT}/lib/GfxRenderer/src/PackedCoverReducer.cpp
  ${ROOT}/lib/FsHelpers/src/FsHelpers.cpp
  ${ROOT}/lib/EpdFont/src/EpdFont.cpp
  ${ROOT}/lib/EpdFont/src/EpdFontFamily.cpp
  ${ROOT}/lib/EpdFont/src/StreamingEpdFont.cpp
  ${ROOT}/lib/ExternalFont/src/ExternalFont.cpp
  ${ROOT}/lib/ScriptDetector/src/ScriptDetector.cpp
  ${ROOT}/lib/Utf8/src/Utf8.cpp
  ${ROOT}/lib/ThaiShaper/src/ThaiClusterBuilder.cpp
  ${ROOT}/lib/ThaiShaper/src/ThaiCharacter.cpp
  ${ROOT}/lib/ArabicShaper/src/ArabicShaper.cpp
  ${ROOT}/lib/ArabicShaper/src/ArabicCharacter.cpp
  ${ROOT}/lib/BoardSupport/src/TouchBackend.cpp
  ${ROOT}/lib/BoardSupport/src/TouchTransform.cpp
  ${ROOT}/lib/BoardSupport/src/HardwareIdentity.cpp
  ${ROOT}/lib/BoardSupport/src/BoardProfiles.cpp
  ${ROOT}/test/mocks/platform_stubs.cpp
)
# The X4 Pro target: it has progressive JPEG (the C3 boards do not).
target_compile_definitions(image_oracle PRIVATE TEST_BUILD PAPYRIX_TARGET_X4PRO=1 PAPYRIX_VERSION="host-oracle")
target_include_directories(image_oracle PRIVATE
  ${pngle_SOURCE_DIR}/src
  ${ROOT}/tools/screens
  ${ROOT}/lib/GfxRenderer/src
  ${ROOT}/lib/EpdFont/src
  ${ROOT}/lib/ExternalFont/src
  ${ROOT}/lib/ThaiShaper/src
  ${ROOT}/test/mocks
  ${ROOT}/test/common
  ${ROOT}/src
  ${ROOT}/src/core
  ${LIB_SRC_DIRS}
  ${LIB_INCLUDE_DIRS}
)
# Arduino.h is C++: force it on C++ sources only (picojpeg is C).
target_compile_options(image_oracle PRIVATE -ffunction-sections -fdata-sections
  $<$<COMPILE_LANGUAGE:CXX>:-include Arduino.h>)
target_link_options(image_oracle PRIVATE -Wl,--gc-sections)
