use std::io::{Seek, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use image::codecs::jpeg::JpegEncoder;

/// 图片与内容流使用独立对象，内存中只保留当前页和交叉引用偏移。
pub fn write_book(out: &mut (impl Write + Seek), pages: &[PathBuf]) -> Result<()> {
    ensure!(!pages.is_empty(), "没有可导出的页面");
    out.write_all(b"%PDF-1.4\n%\xff\xff\xff\xff\n")?;
    let mut offsets = vec![0];
    fn object(out: &mut (impl Write + Seek), offsets: &mut Vec<u64>) -> std::io::Result<()> {
        let id = offsets.len();
        offsets.push(out.stream_position()?);
        writeln!(out, "{id} 0 obj")
    }
    object(out, &mut offsets)?;
    writeln!(out, "<< /Type /Catalog /Pages 2 0 R >>\nendobj")?;
    object(out, &mut offsets)?;
    write!(out, "<< /Type /Pages /Count {} /Kids [", pages.len())?;
    for i in 0..pages.len() {
        write!(out, "{} 0 R ", 3 + i * 3)?;
    }
    writeln!(out, "] >>\nendobj")?;
    for (i, path) in pages.iter().enumerate() {
        let bytes = std::fs::read(path).with_context(|| format!("第 {} 页读取失败", i + 1))?;
        let image = image::load_from_memory(&bytes)?;
        let (w, h) = (image.width(), image.height());
        let rgb = if image.color().has_alpha() {
            // PDF 的漫画页使用白色底纸。
            let rgba = image.into_rgba8();
            image::RgbImage::from_fn(w, h, |x, y| {
                let [r, g, b, a] = rgba.get_pixel(x, y).0;
                let blend = |c: u8| (255 - (255 - u16::from(c)) * u16::from(a) / 255) as u8;
                image::Rgb([blend(r), blend(g), blend(b)])
            })
        } else {
            image.into_rgb8()
        };
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, 92).encode_image(&rgb)?;
        // 控制页面尺寸，同时保留嵌入图片的原始分辨率。
        let scale = (14400.0 / f64::from(w.max(h))).min(1.0);
        let (pw, ph) = (f64::from(w) * scale, f64::from(h) * scale);
        let img = 4 + i * 3;
        let contents = img + 1;
        object(out, &mut offsets)?;
        writeln!(
            out,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw:.4} {ph:.4}] /Resources << /XObject << /Im {img} 0 R >> >> /Contents {contents} 0 R >>\nendobj"
        )?;
        object(out, &mut offsets)?;
        writeln!(
            out,
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream",
            jpeg.len()
        )?;
        out.write_all(&jpeg)?;
        writeln!(out, "\nendstream\nendobj")?;
        let draw = format!("q {pw:.4} 0 0 {ph:.4} 0 0 cm /Im Do Q\n");
        object(out, &mut offsets)?;
        writeln!(
            out,
            "<< /Length {} >>\nstream\n{draw}endstream\nendobj",
            draw.len()
        )?;
    }
    let xref = out.stream_position()?;
    let size = offsets.len();
    writeln!(out, "xref\n0 {size}\n0000000000 65535 f ")?;
    for offset in &offsets[1..] {
        ensure!(*offset < 10_000_000_000, "PDF 文件过大");
        writeln!(out, "{offset:010} 00000 n ")?;
    }
    writeln!(
        out,
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )?;
    out.flush()?;
    Ok(())
}
