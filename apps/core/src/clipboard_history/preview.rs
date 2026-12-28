//! Read one cache image on explicit preview, without trusting the file size, IHDR,
//! or animation metadata. The capture writer produces static 8-bit RGBA PNGs.
use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
};

const MAX_FILE_BYTES: u64 = 32 << 20;

pub(super) fn read_capture_png(path: &Path, dimension_limit: u32) -> Option<image::RgbaImage> {
    let file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    // Even if another writer grows the file after metadata(), don't read beyond
    // the inspected length or hand an unbounded stream to the decoder.
    let mut compressed = Vec::new();
    compressed.try_reserve_exact(meta.len() as usize).ok()?;
    file.take(meta.len()).read_to_end(&mut compressed).ok()?;
    let mut decoder =
        png::Decoder::new_with_limits(Cursor::new(compressed), png::Limits { bytes: 8 << 20 });
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let info = decoder.read_header_info().ok()?;
    let (w, h) = (info.width, info.height);
    if w == 0
        || h == 0
        || w > dimension_limit
        || h > dimension_limit
        || info.bit_depth != png::BitDepth::Eight
        || info.color_type != png::ColorType::Rgba
    {
        return None;
    }
    let mut reader = decoder.read_info().ok()?;
    if reader.info().animation_control.is_some() {
        return None;
    }
    let len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if reader.output_buffer_size()? != len {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).ok()?;
    bytes.resize(len, 0);
    if reader.next_frame(&mut bytes).ok()?.buffer_size() != len {
        return None;
    }
    image::RgbaImage::from_raw(w, h, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_uses_only_bounded_static_capture_pixels() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("synthetic.png");
        assert!(read_capture_png(&p, 2560).is_none());
        let mut writer = png::Encoder::new(std::fs::File::create(&p).unwrap(), 2, 1);
        writer.set_color(png::ColorType::Rgba);
        writer.set_depth(png::BitDepth::Eight);
        writer
            .write_header()
            .unwrap()
            .write_image_data(&[1, 2, 3, 255, 3, 2, 1, 255])
            .unwrap();
        assert_eq!(read_capture_png(&p, 2560).unwrap().dimensions(), (2, 1));
        assert!(read_capture_png(&p, 1).is_none());
        std::fs::write(&p, b"not a png").unwrap();
        assert!(read_capture_png(&p, 2560).is_none());
        File::create(&p)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        assert!(read_capture_png(&p, 2560).is_none());
    }
}
