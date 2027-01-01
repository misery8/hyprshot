use anyhow::{bail, Error, Ok};
use cairo::{Format, ImageSurface};

pub const MAX_BLUR_RADIUS: i32 = 8;

struct ARgb {
    a: u32,
    r: u32,
    g: u32,
    b: u32,
}

impl ARgb {
    fn from_u32(p: u32) -> Self {
        Self {
            a: (p >> 24) & 0xff,
            r: (p >> 16) & 0xff,
            g: (p >> 8) & 0xff,
            b: p & 0xff,
        }
    }

    fn to_u32(&self) -> u32 {
        (self.a << 24) | (self.r << 16) | (self.g << 8) | self.b
    }
}

/// Creates a blurred version of a specific area of the source surface.
/// Returns a new ImageSurface containing only the blurred area.
/// Non-positive radii copy the region; larger radii are capped at MAX_BLUR_RADIUS.
pub fn blur_image_surface(
    source: &ImageSurface,
    x: f64,
    y: f64,
    width: i32,
    height: i32,
    radius: i32,
) -> Result<ImageSurface, Error> {
    if radius < 1 {
        return copy_region(source, x, y, width, height);
    }

    let mut blur_surface = ImageSurface::create(Format::ARgb32, width, height)
        .map_err(|e| anyhow::anyhow!("Failed to create surface: {:?}", e))?;

    {
        let cr = cairo::Context::new(&blur_surface)
            .map_err(|e| anyhow::anyhow!("Failed to create context: {:?}", e))?;
        cr.set_operator(cairo::Operator::Source);
        cr.set_source_surface(source, -x, -y)?;
        cr.paint()?;
    }

    apply_blur_in_place(&mut blur_surface, radius)?;

    Ok(blur_surface)
}

/// Internal function to apply blur to an existing surface (In-place)
fn apply_blur_in_place(surface: &mut ImageSurface, radius: i32) -> Result<(), Error> {
    let width = surface.width() as usize;
    let height = surface.height() as usize;

    if width == 0 || height == 0 {
        return Ok(());
    }

    let stride = surface.stride() as usize;

    let radius = radius.clamp(1, MAX_BLUR_RADIUS);
    let (kernel, kernel_sum) = generate_gaussian_kernel(radius)?;
    let kernel = &kernel[..(2 * radius + 1) as usize];

    {
        let mut data = surface
            .data()
            .map_err(|e| anyhow::anyhow!("Cairo error: {:?}", e))?;
        let stride_pixels = stride / 4;

        let pixels = unsafe {
            std::slice::from_raw_parts_mut(data.as_mut_ptr() as *mut u32, stride_pixels * height)
        };

        let mut temp_vec = vec![0u32; width * height];

        // Horizontal pass
        for y in 0..height {
            let row_offset = y * stride_pixels;
            for x in 0..width {
                let mut acc = (0, 0, 0, 0);
                for (k, &w) in kernel.iter().enumerate() {
                    let src_x =
                        (x as i32 + (k as i32 - radius)).clamp(0, width as i32 - 1) as usize;
                    let p = ARgb::from_u32(pixels[row_offset + src_x]);
                    acc.0 += p.a * w;
                    acc.1 += p.r * w;
                    acc.2 += p.g * w;
                    acc.3 += p.b * w;
                }
                temp_vec[y * width + x] = ARgb {
                    a: acc.0 / kernel_sum,
                    r: acc.1 / kernel_sum,
                    g: acc.2 / kernel_sum,
                    b: acc.3 / kernel_sum,
                }
                .to_u32();
            }
        }

        // Vertical pass
        for x in 0..width {
            for y in 0..height {
                let mut acc = (0, 0, 0, 0);
                for (k, &w) in kernel.iter().enumerate() {
                    let src_y =
                        (y as i32 + (k as i32 - radius)).clamp(0, height as i32 - 1) as usize;
                    let p = ARgb::from_u32(temp_vec[src_y * width + x]);
                    acc.0 += p.a * w;
                    acc.1 += p.r * w;
                    acc.2 += p.g * w;
                    acc.3 += p.b * w;
                }
                pixels[y * stride_pixels + x] = ARgb {
                    a: acc.0 / kernel_sum,
                    r: acc.1 / kernel_sum,
                    g: acc.2 / kernel_sum,
                    b: acc.3 / kernel_sum,
                }
                .to_u32();
            }
        }
    }

    surface.mark_dirty();
    Ok(())
}

fn copy_region(
    source: &ImageSurface,
    x: f64,
    y: f64,
    w: i32,
    h: i32,
) -> Result<ImageSurface, Error> {
    let surface = ImageSurface::create(Format::ARgb32, w, h)
        .map_err(|e| anyhow::anyhow!("Failed to create surface: {:?}", e))?;
    let cr = cairo::Context::new(&surface)?;
    cr.set_source_surface(source, -x, -y)?;
    cr.paint()?;
    Ok(surface)
}

fn generate_gaussian_kernel(
    radius: i32,
) -> Result<([u32; 2 * MAX_BLUR_RADIUS as usize + 1], u32), Error> {
    let size = (2 * radius + 1) as usize;
    let sigma = radius as f64 / 3.0;
    let mut kernel = [0u32; 2 * MAX_BLUR_RADIUS as usize + 1];
    let mut sum = 0u32;

    for (i, slot) in kernel.iter_mut().enumerate().take(size) {
        let x = (i as i32 - radius) as f64;
        let value = (-(x * x) / (2.0 * sigma * sigma)).exp();
        let scaled = (value * 1000.0).round() as u32;
        *slot = scaled;
        sum += scaled;
    }

    #[allow(unreachable_code)]
    if sum == 0 {
        bail!("Kernel sum is zero");
    }
    Ok((kernel, sum))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grayscale_surface(values: &[u8], width: i32, height: i32) -> ImageSurface {
        let data = values
            .iter()
            .flat_map(|&v| (0xff00_0000u32 | (u32::from(v) * 0x010101)).to_ne_bytes())
            .collect::<Vec<_>>();
        ImageSurface::create_for_data(data, Format::ARgb32, width, height, width * 4).unwrap()
    }

    fn pixels(surface: &mut ImageSurface) -> Vec<u32> {
        surface
            .data()
            .unwrap()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&pixel| u32::from_ne_bytes(pixel))
            .collect()
    }

    #[test]
    fn gaussian_blur_matches_reference_pixels_at_each_effective_radius() {
        let input = [0, 17, 200, 255, 240, 90, 11, 45, 100, 231, 4, 0];
        let source = grayscale_surface(&input, 4, 3);
        // Independently computed from centered, edge-clamped Gaussian convolution
        // with sigma = radius / 3 and integer truncation after each pass.
        let cases = [
            (-1, input),
            (0, input),
            (1, [2, 18, 195, 251, 233, 90, 13, 45, 102, 225, 6, 0]),
            (7, [86, 99, 114, 128, 92, 96, 100, 104, 96, 93, 87, 82]),
            (8, [86, 99, 112, 124, 90, 95, 100, 104, 93, 91, 89, 85]),
            (10, [86, 99, 112, 124, 90, 95, 100, 104, 93, 91, 89, 85]),
            (
                i32::MAX,
                [86, 99, 112, 124, 90, 95, 100, 104, 93, 91, 89, 85],
            ),
        ];

        for (radius, expected) in cases {
            let mut actual = blur_image_surface(&source, 0.0, 0.0, 4, 3, radius).unwrap();
            let expected: Vec<_> = expected
                .iter()
                .map(|&v| 0xff00_0000u32 | (u32::from(v) * 0x010101))
                .collect();
            assert_eq!(pixels(&mut actual), expected, "radius {radius}");
        }
    }

    #[test]
    fn region_outside_image_is_transparent_and_empty_or_invalid_dimensions_are_bounded() {
        let source = grayscale_surface(&[150], 1, 1);
        let mut crop = blur_image_surface(&source, -1.0, -1.0, 2, 2, 0).unwrap();
        assert_eq!(pixels(&mut crop), vec![0, 0, 0, 0xff96_9696]);
        let mut outside = blur_image_surface(&source, -2.0, -2.0, 1, 1, 8).unwrap();
        assert_eq!(pixels(&mut outside), vec![0]);
        assert!(blur_image_surface(&source, 0.0, 0.0, -1, 1, 8).is_err());
        let empty = blur_image_surface(&source, 0.0, 0.0, 0, 1, 8).unwrap();
        assert_eq!(empty.width(), 0);
    }
}
