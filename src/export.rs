//! Saving the image in another format, beside the original.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, ErrorKind, Write};
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::{ColorType, DynamicImage, ImageFormat, Rgb, RgbImage, RgbaImage};

use crate::decode::{self, Image};
use crate::view::Orientation;

const JPEG_QUALITY: u8 = 90;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    Png,
    Jpeg,
    WebP,
    Gif,
    Bmp,
    Tiff,
    Tga,
    Qoi,
}

impl Format {
    pub const ALL: [Format; 8] =
        [Format::Png, Format::Jpeg, Format::WebP, Format::Gif, Format::Bmp, Format::Tiff, Format::Tga, Format::Qoi];

    pub fn name(self) -> &'static str {
        match self {
            Format::Png => "PNG",
            Format::Jpeg => "JPEG",
            Format::WebP => "WebP",
            Format::Gif => "GIF",
            Format::Bmp => "BMP",
            Format::Tiff => "TIFF",
            Format::Tga => "TGA",
            Format::Qoi => "QOI",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Format::Png => "png",
            Format::Jpeg => "jpg",
            Format::WebP => "webp",
            Format::Gif => "gif",
            Format::Bmp => "bmp",
            Format::Tiff => "tiff",
            Format::Tga => "tga",
            Format::Qoi => "qoi",
        }
    }

    fn image_format(self) -> ImageFormat {
        match self {
            Format::Png => ImageFormat::Png,
            Format::Jpeg => ImageFormat::Jpeg,
            Format::WebP => ImageFormat::WebP,
            Format::Gif => ImageFormat::Gif,
            Format::Bmp => ImageFormat::Bmp,
            Format::Tiff => ImageFormat::Tiff,
            Format::Tga => ImageFormat::Tga,
            Format::Qoi => ImageFormat::Qoi,
        }
    }
}

/// What gets exported.
pub enum Source {
    /// The file, decoded again so nothing is lost to the 8-bit premultiplied
    /// pixels kept for display.
    File(PathBuf),
    /// An animation frame, as shown.
    Frame(DynamicImage),
}

impl Source {
    pub fn frame(img: &Image) -> Source {
        Source::Frame(unpremultiply(img))
    }
}

/// Saves `source`, turned as `orientation` shows it, as `format` in the folder
/// of `original`, named after it. Returns the new file's path.
pub fn export(source: Source, original: &Path, orientation: Orientation, format: Format) -> Result<PathBuf, String> {
    let img = match source {
        Source::File(path) => decode::decode_full(&fs::read(&path).map_err(|e| e.to_string())?, &path)?,
        Source::Frame(img) => img,
    };
    let img = convert(orient(img, orientation), format);
    let (path, file) = create_beside(original, format.extension()).map_err(|e| format!("couldn't create file: {e}"))?;
    if let Err(e) = write(&img, format, file) {
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

fn write(img: &DynamicImage, format: Format, file: File) -> Result<(), String> {
    let mut out = BufWriter::new(file);
    match format {
        Format::Jpeg => img.write_with_encoder(JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)),
        _ => img.write_to(&mut out, format.image_format()),
    }
    .map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())
}

/// Applies the view's mirroring, then its clockwise quarter turns.
fn orient(img: DynamicImage, o: Orientation) -> DynamicImage {
    let img = if o.flip { img.fliph() } else { img };
    match o.turns % 4 {
        1 => img.rotate90(),
        2 => img.rotate180(),
        3 => img.rotate270(),
        _ => img,
    }
}

/// Converts to a pixel type `format` can store, keeping as much as it allows.
fn convert(img: DynamicImage, format: Format) -> DynamicImage {
    let color = img.color();
    let alpha = color.has_alpha();
    let deep = color.bytes_per_pixel() > color.channel_count();
    match format {
        // PNG stores every integer type, grayscale and 16-bit included.
        Format::Png if !matches!(color, ColorType::Rgb32F | ColorType::Rgba32F) => img,
        Format::Png | Format::Tiff if deep => {
            if alpha {
                img.into_rgba16().into()
            } else {
                img.into_rgb16().into()
            }
        }
        // JPEG has no alpha.
        Format::Jpeg if alpha => over_white(&img.into_rgba8()).into(),
        _ if alpha => img.into_rgba8().into(),
        _ => img.into_rgb8().into(),
    }
}

fn over_white(rgba: &RgbaImage) -> RgbImage {
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0.map(u32::from);
        let mix = |c: u32| ((c * a + 255 * (255 - a) + 127) / 255) as u8;
        Rgb([mix(r), mix(g), mix(b)])
    })
}

fn unpremultiply(img: &Image) -> DynamicImage {
    let raw = img.pixels.iter().flat_map(|p| {
        let [a, r, g, b] = p.to_be_bytes();
        let straight = |c: u8| if a == 0 { 0 } else { ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 };
        [straight(r), straight(g), straight(b), a]
    });
    let rgba = DynamicImage::from(RgbaImage::from_raw(img.width, img.height, raw.collect()).unwrap());
    if img.has_alpha { rgba } else { rgba.into_rgb8().into() }
}

/// Creates `<stem>.<extension>` beside `original`, or `<stem> (n).<extension>`
/// if that's taken. Never overwrites anything.
fn create_beside(original: &Path, extension: &str) -> io::Result<(PathBuf, File)> {
    let dir = original.parent().unwrap_or(Path::new("."));
    let stem = original.file_stem().unwrap_or(original.as_os_str());
    for n in 0u32.. {
        let mut name = stem.to_os_string();
        if n > 0 {
            name.push(format!(" ({n})"));
        }
        name.push(".");
        name.push(extension);
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("no free file name"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory per test; tests run in parallel.
    fn scratch(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rimg-export-test-{}-{test}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A 3x2 image with a transparent corner, so orientation and alpha handling show.
    fn sample() -> DynamicImage {
        let mut img = RgbaImage::new(3, 2);
        img.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        img.put_pixel(2, 1, image::Rgba([0, 0, 255, 0]));
        img.into()
    }

    #[test]
    fn every_format_round_trips() {
        let dir = scratch("formats");
        let original = dir.join("sample.png");
        for format in Format::ALL {
            let turned = Orientation { turns: 1, flip: false };
            let path = export(Source::Frame(sample()), &original, turned, format).unwrap();
            assert_eq!(path.extension().unwrap(), format.extension());
            let back = image::open(&path).unwrap_or_else(|e| panic!("{}: {e}", format.name()));
            // Rotated a quarter turn clockwise: 3x2 becomes 2x3, red moves to the top right.
            assert_eq!((back.width(), back.height()), (2, 3), "{}", format.name());
            let top_right = back.to_rgba8().get_pixel(1, 0).0;
            assert!(top_right[0] > 200 && top_right[1] < 60, "{}: {top_right:?}", format.name());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn never_overwrites() {
        let dir = scratch("names");
        let original = dir.join("photo.png");
        fs::write(&original, b"").unwrap();
        let first = create_beside(&original, "png").unwrap().0;
        let second = create_beside(&original, "png").unwrap().0;
        assert_eq!(first.file_name().unwrap(), "photo (1).png");
        assert_eq!(second.file_name().unwrap(), "photo (2).png");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn jpeg_flattens_onto_white() {
        let img = convert(sample(), Format::Jpeg);
        assert_eq!(img.color(), ColorType::Rgb8);
        assert_eq!(img.to_rgb8().get_pixel(2, 1).0, [255, 255, 255]);
    }

    #[test]
    fn png_keeps_16_bit() {
        let deep: DynamicImage = image::ImageBuffer::<image::Rgb<u16>, _>::new(2, 2).into();
        assert_eq!(convert(deep.clone(), Format::Png).color(), ColorType::Rgb16);
        assert_eq!(convert(deep, Format::WebP).color(), ColorType::Rgb8);
    }
}
