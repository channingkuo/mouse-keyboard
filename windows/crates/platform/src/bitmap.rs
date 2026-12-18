//! Converts bounded clipboard bitmaps to and from PNG and packed DIB data.

use std::io::{self, Cursor};

const MAX_RGBA: usize = 32 * 1024 * 1024;
const MAX_EDGE: u32 = 8192;
const V5_HEADER: usize = 124;

pub(crate) struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid or unsupported clipboard bitmap",
    )
}

pub(crate) fn rgba_len(width: u32, height: u32) -> io::Result<usize> {
    if !(1..=MAX_EDGE).contains(&width) || !(1..=MAX_EDGE).contains(&height) {
        return Err(invalid());
    }
    let bytes = width as usize * height as usize * 4;
    if bytes > MAX_RGBA {
        return Err(invalid());
    }
    Ok(bytes)
}

pub(crate) fn from_png(bytes: &[u8]) -> io::Result<Bitmap> {
    if bytes.len() > MAX_RGBA {
        return Err(invalid());
    }
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    decoder.set_limits(png::Limits { bytes: MAX_RGBA });
    let info = decoder.read_header_info().map_err(io::Error::other)?;
    let (width, height) = (info.width, info.height);
    let rgba_size = rgba_len(width, height)?;
    let mut reader = decoder.read_info().map_err(io::Error::other)?;
    if reader.info().animation_control.is_some() {
        return Err(invalid());
    }
    let len = reader
        .output_buffer_size()
        .filter(|size| *size <= rgba_size)
        .ok_or_else(invalid)?;
    let mut pixels = vec![0; len];
    let frame = reader.next_frame(&mut pixels).map_err(io::Error::other)?;
    reader.finish().map_err(io::Error::other)?;
    pixels.truncate(frame.buffer_size());
    let pixel_width = frame.color_type.samples();
    if frame.bit_depth != png::BitDepth::Eight || pixels.len() != rgba_size / 4 * pixel_width {
        return Err(invalid());
    }
    let rgba = match frame.color_type {
        png::ColorType::Rgba => pixels,
        png::ColorType::Indexed => return Err(invalid()),
        color => {
            let mut rgba = Vec::with_capacity(rgba_size);
            for pixel in pixels.chunks_exact(pixel_width) {
                let converted = match color {
                    png::ColorType::Rgb => [pixel[0], pixel[1], pixel[2], 255],
                    png::ColorType::GrayscaleAlpha => [pixel[0], pixel[0], pixel[0], pixel[1]],
                    _ => [pixel[0], pixel[0], pixel[0], 255],
                };
                rgba.extend_from_slice(&converted);
            }
            rgba
        }
    };
    Ok(Bitmap {
        width,
        height,
        rgba,
    })
}

pub(crate) fn to_png(image: &Bitmap) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(io::Error::other)?;
    writer
        .write_image_data(&image.rgba)
        .map_err(io::Error::other)?;
    writer.finish().map_err(io::Error::other)?;
    if bytes.len() > MAX_RGBA {
        return Err(invalid());
    }
    Ok(bytes)
}

fn get(bytes: &[u8], offset: usize) -> io::Result<u32> {
    bytes
        .get(offset..offset + 4)
        .and_then(|field| field.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(invalid)
}

fn put(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

pub(crate) fn to_dib(image: &Bitmap) -> Vec<u8> {
    let mut bytes = vec![0; V5_HEADER];
    put(&mut bytes, 0, V5_HEADER as u32);
    put(&mut bytes, 4, image.width);
    put(&mut bytes, 8, (-(image.height as i32)) as u32);
    put(&mut bytes, 12, (32 << 16) | 1);
    put(&mut bytes, 16, 3);
    put(&mut bytes, 20, image.rgba.len() as u32);
    put(&mut bytes, 40, 0x00ff_0000);
    put(&mut bytes, 44, 0x0000_ff00);
    put(&mut bytes, 48, 0x0000_00ff);
    put(&mut bytes, 52, 0xff00_0000);
    put(&mut bytes, 56, 0x7352_4742); // LCS_sRGB
    put(&mut bytes, 108, 4); // LCS_GM_IMAGES
    bytes.reserve(image.rgba.len());
    for pixel in image.rgba.as_chunks::<4>().0 {
        bytes.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
    }
    bytes
}

pub(crate) fn from_dib(bytes: &[u8]) -> io::Result<Bitmap> {
    let header = get(bytes, 0)? as usize;
    if !matches!(header, 40 | 52 | 56 | 108 | V5_HEADER) || header > bytes.len() {
        return Err(invalid());
    }
    let width = get(bytes, 4)?;
    let signed_height = get(bytes, 8)? as i32;
    let height = signed_height.unsigned_abs();
    let rgba_size = rgba_len(width, height)?;
    let layout = get(bytes, 12)?;
    let depth = (layout >> 16) as usize;
    let compression = get(bytes, 16)?;
    if layout & 0xffff != 1
        || !matches!((depth, compression), (16 | 24 | 32, 0) | (16 | 32, 3 | 6))
        || get(bytes, 32)? != 0
    {
        return Err(invalid());
    }
    let bytes_per_pixel = depth / 8;
    let row_size = (width as usize * bytes_per_pixel).next_multiple_of(4);
    let mask_bytes = if compression == 6 { 16 } else { 12 };
    let pixel_offset = if header == 40 && compression != 0 {
        header + mask_bytes
    } else {
        header
    };
    let pixels = bytes
        .get(pixel_offset..pixel_offset + row_size * height as usize)
        .ok_or_else(invalid)?;
    let (red, green, blue, alpha) = if compression == 0 {
        if depth == 16 {
            (0x7c00, 0x03e0, 0x001f, 0)
        } else {
            (0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0)
        }
    } else {
        let alpha = if header >= 56 || compression == 6 {
            get(bytes, 52)?
        } else {
            0
        };
        (get(bytes, 40)?, get(bytes, 44)?, get(bytes, 48)?, alpha)
    };
    let masks = [red, green, blue, alpha];
    for (index, mask) in masks.into_iter().enumerate() {
        if mask == 0 && index == 3 {
            continue;
        }
        if mask == 0 || mask.leading_zeros() < (32 - depth) as u32 {
            return Err(invalid());
        }
        let normalized = mask >> mask.trailing_zeros();
        if normalized & normalized.wrapping_add(1) != 0
            || masks[index + 1..].iter().any(|other| mask & other != 0)
        {
            return Err(invalid());
        }
    }
    let mut rgba = Vec::with_capacity(rgba_size);
    let channel = |pixel: u32, mask: u32| -> u8 {
        let shift = mask.trailing_zeros();
        let max = u64::from(mask >> shift);
        let value = u64::from((pixel & mask) >> shift);
        ((value * 255 + max / 2) / max) as u8
    };
    for y in 0..height as usize {
        let row_no = if signed_height < 0 {
            y
        } else {
            height as usize - y - 1
        };
        let row = &pixels[row_no * row_size..][..width as usize * bytes_per_pixel];
        for pixel in row.chunks_exact(bytes_per_pixel) {
            let mut value = [0; 4];
            value[..bytes_per_pixel].copy_from_slice(pixel);
            let value = u32::from_le_bytes(value);
            rgba.extend_from_slice(&[
                channel(value, red),
                channel(value, green),
                channel(value, blue),
                if alpha == 0 {
                    255
                } else {
                    channel(value, alpha)
                },
            ]);
        }
    }
    Ok(Bitmap {
        width,
        height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_and_dib_preserve_rgba_order_and_transparency() {
        let image = Bitmap {
            width: 2,
            height: 2,
            rgba: vec![
                10, 20, 30, 0, 40, 50, 60, 127, 70, 80, 90, 255, 2, 3, 4, 200,
            ],
        };
        let png = to_png(&image).unwrap();
        assert_eq!(from_png(&png).unwrap().rgba, image.rgba);
        let dib = to_dib(&image);
        assert_eq!(from_dib(&dib).unwrap().rgba, image.rgba);
        assert!(from_dib(&dib[..dib.len() - 1]).is_err());
        assert!(from_png(&png[..png.len() / 2]).is_err());
        assert!(rgba_len(8192, 8192).is_err());
    }

    #[test]
    fn bottom_up_24_bit_dib_checks_padding_and_is_opaque() {
        let mut dib = vec![0; 40];
        put(&mut dib, 0, 40);
        put(&mut dib, 4, 1);
        put(&mut dib, 8, 2);
        put(&mut dib, 12, (24 << 16) | 1);
        dib.extend([1, 2, 3, 0, 5, 6, 7, 0]);
        assert_eq!(from_dib(&dib).unwrap().rgba, [7, 6, 5, 255, 3, 2, 1, 255]);
    }
}
