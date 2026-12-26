//! Reads photos with ImageIO: everything macOS can show as a wallpaper, HEIC included, turned
//! the right way up and converted to sRGB.

use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::Mutex;

use anyhow::{Context, Result, ensure};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGImageByteOrderInfo, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, kCGColorSpaceSRGB,
};
use objc2_image_io::{
    CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
    kCGImageSourceThumbnailMaxPixelSize,
};

/// More than any screen shows; larger photos are reduced to it.
const MOST: i32 = 10_000;

pub fn read(photo: &Path) -> Result<image::RgbImage> {
    let picture = open(photo).context("macOS cannot read this picture")?;
    let (w, h) = (CGImage::width(Some(&picture)), CGImage::height(Some(&picture)));
    ensure!(w > 0 && h > 0, "the picture is empty");
    let mut px = vec![0u8; w * h * 4];
    unsafe {
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).context("no sRGB")?;
        let layout = CGImageAlphaInfo::NoneSkipLast.0 | CGImageByteOrderInfo::Order32Big.0;
        let canvas = CGBitmapContextCreate(px.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&space), layout)
            .context("cannot prepare the picture")?;
        let all = CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: w as f64, height: h as f64 } };
        CGContext::draw_image(Some(&canvas), all, Some(&picture));
        CGContext::flush(Some(&canvas));
    }
    let rgb = px.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    image::RgbImage::from_raw(w as u32, h as u32, rgb).context("cannot convert the picture")
}

/// Whether `read` can work. Asked again and again, so the good answers are kept.
pub fn readable(photo: &Path) -> bool {
    static GOOD: Mutex<Vec<PathBuf>> = Mutex::new(vec![]);
    if !photo.is_file() {
        return false;
    }
    if GOOD.lock().unwrap().iter().any(|p| p == photo) {
        return true;
    }
    let size = CFURL::from_file_path(photo)
        .and_then(|url| unsafe { CGImageSource::with_url(&url, None) })
        .map_or(0, |s| unsafe { s.count() });
    if size > 0 {
        GOOD.lock().unwrap().push(photo.to_path_buf());
    }
    size > 0
}

fn open(photo: &Path) -> Option<CFRetained<CGImage>> {
    unsafe {
        let url = CFURL::from_file_path(photo)?;
        let source = CGImageSource::with_url(&url, None)?;
        let most = CFNumber::new_i32(MOST);
        let yes = CFBoolean::new(true);
        let keys: [&CFString; 3] = [
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceCreateThumbnailWithTransform,
            kCGImageSourceThumbnailMaxPixelSize,
        ];
        let values: [&CFType; 3] = [yes, yes, &most];
        let options = CFDictionary::from_slices(&keys, &values);
        // A "thumbnail" as large as the photo itself: the only way to get it upright. A dynamic
        // wallpaper holds several pictures; this is the one macOS shows in its settings.
        let options = NonNull::from(&*options).cast::<CFDictionary>();
        source.thumbnail_at_index(source.primary_image_index(), Some(options.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_is_upright_and_keeps_its_colours() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/astronaut.png");
        let (a, b) = (read(Path::new(file)).unwrap(), image::open(file).unwrap().to_rgb8());
        assert_eq!(a.dimensions(), b.dimensions());
        let off: u64 = a.iter().zip(b.iter()).map(|(a, b)| a.abs_diff(*b) as u64).sum();
        let mean = off as f64 / a.len() as f64;
        assert!(mean < 2.0, "{mean}");
    }

    #[test]
    fn a_dynamic_wallpaper_opens() {
        let file = Path::new("/System/Library/CoreServices/DefaultDesktop.heic");
        if file.exists() {
            let p = read(file).unwrap();
            assert!(p.width() >= 1920 && p.width() <= MOST as u32, "{:?}", p.dimensions());
        }
    }
}
