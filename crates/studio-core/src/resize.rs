use image::imageops::FilterType;
use image::{DynamicImage, Rgba, RgbaImage};

pub fn resize_exact(image: &DynamicImage, width: u32, height: u32) -> DynamicImage {
    image.resize_exact(width.max(1), height.max(1), FilterType::Lanczos3)
}

pub fn resize_to_fit(image: &DynamicImage, max_width: u32, max_height: u32) -> DynamicImage {
    image.resize(max_width.max(1), max_height.max(1), FilterType::Lanczos3)
}

/// Resizes canvas dimensions without scaling the contents.
/// Existing pixels are preserved starting at the top-left (0, 0).
/// Any newly exposed region is filled with `bg_color`.
pub fn canvas_resize(
    img: &RgbaImage,
    new_width: u32,
    new_height: u32,
    bg_color: Rgba<u8>,
) -> RgbaImage {
    let mut new_img = RgbaImage::new(new_width, new_height);
    if new_width == 0 || new_height == 0 {
        return new_img;
    }
    let dst_stride = new_width as usize * 4;
    let src_stride = img.width() as usize * 4;
    let copied = src_stride.min(dst_stride);
    let bg_row = bg_color.0.repeat(new_width as usize);
    for (y, row) in new_img.chunks_exact_mut(dst_stride).enumerate() {
        if y < img.height() as usize {
            let start = y * src_stride;
            row[..copied].copy_from_slice(&img.as_raw()[start..start + copied]);
            row[copied..].copy_from_slice(&bg_row[copied..]);
        } else {
            row.copy_from_slice(&bg_row);
        }
    }

    new_img
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_canvas_resize_expand() {
        let mut original = RgbaImage::from_pixel(10, 10, Rgba([255, 0, 0, 255]));
        original.put_pixel(0, 0, Rgba([0, 255, 0, 255]));
        let bg = Rgba([255, 255, 255, 255]);

        let resized = canvas_resize(&original, 20, 30, bg);
        assert_eq!(resized.width(), 20);
        assert_eq!(resized.height(), 30);

        // Preserved top-left
        assert_eq!(*resized.get_pixel(0, 0), Rgba([0, 255, 0, 255]));
        assert_eq!(*resized.get_pixel(9, 9), Rgba([255, 0, 0, 255]));

        // Expanded area filled with bg
        assert_eq!(*resized.get_pixel(15, 5), bg);
        assert_eq!(*resized.get_pixel(5, 20), bg);
        assert_eq!(*resized.get_pixel(19, 29), bg);
    }

    #[test]
    fn test_canvas_resize_shrink() {
        let original = RgbaImage::from_pixel(50, 50, Rgba([100, 150, 200, 255]));
        let bg = Rgba([0, 0, 0, 255]);

        let resized = canvas_resize(&original, 25, 20, bg);
        assert_eq!(resized.width(), 25);
        assert_eq!(resized.height(), 20);
        assert_eq!(*resized.get_pixel(0, 0), Rgba([100, 150, 200, 255]));
        assert_eq!(*resized.get_pixel(24, 19), Rgba([100, 150, 200, 255]));
    }

    #[test]
    fn test_canvas_resize_empty() {
        let original = RgbaImage::from_pixel(10, 10, Rgba([255, 0, 0, 255]));
        let bg = Rgba([0, 0, 0, 255]);

        let resized = canvas_resize(&original, 0, 0, bg);
        assert_eq!(resized.width(), 0);
        assert_eq!(resized.height(), 0);
    }
}
