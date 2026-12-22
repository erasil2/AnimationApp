//! Single stream AVI 1.0. JPEG chunks are independently seekable keyframes.
use super::*;
use std::io::{Seek, SeekFrom, Write};

fn put(out: &mut Vec<u8>, words: &[u32]) {
    for w in words {
        out.extend(w.to_le_bytes());
    }
}

fn header(n: u32, fps: u32, count: u32, largest: u32, movi: u32) -> Vec<u8> {
    let mut h = b"RIFF".to_vec();
    put(&mut h, &[224 + movi + count * 16]);
    h.extend(b"AVI LIST");
    put(&mut h, &[192]);
    h.extend(b"hdrlavih");
    put(
        &mut h,
        &[
            56,
            1_000_000 / fps,
            largest.saturating_mul(fps),
            0,
            16,
            count,
            0,
            1,
            largest,
            n,
            n,
            0,
            0,
            0,
            0,
        ],
    );
    h.extend(b"LIST");
    put(&mut h, &[116]);
    h.extend(b"strlstrh");
    put(&mut h, &[56]);
    h.extend(b"vidsMJPG");
    put(
        &mut h,
        &[
            0,
            0,
            0,
            1,
            fps,
            0,
            count,
            largest,
            u32::MAX,
            0,
            0,
            n | (n << 16),
        ],
    );
    h.extend(b"strf");
    put(&mut h, &[40, 40, n, n, 1 | (24 << 16)]);
    h.extend(b"MJPG");
    put(&mut h, &[n * n * 3, 0, 0, 0, 0]);
    h.extend(b"LIST");
    put(&mut h, &[4 + movi]);
    h.extend(b"movi");
    debug_assert_eq!(h.len(), 224);
    h
}

pub(in crate::mcp::studio) fn encode(
    file: &mut tempfile::NamedTempFile,
    size: usize,
    fps: u32,
    times: &[f32],
    mut frame: impl FnMut(f32) -> Result<Vec<u8>>,
) -> Result<()> {
    let n = size as u32;
    file.write_all(&[0; 224])?;
    let mut index = Vec::new();
    let mut movi = 0u32;
    let mut largest = 0;
    let mut buf = Vec::new();
    for &time in times {
        buf.clear();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 90).encode(
            &frame(time)?,
            n,
            n,
            image::ExtendedColorType::Rgb8,
        )?;
        let len = buf.len() as u32;
        ensure!(movi < 2_000_000_000, "AVI too large. Shorten the range.");
        largest = largest.max(len);
        index.extend(b"00dc");
        put(&mut index, &[16, movi + 4, len]);
        file.write_all(b"00dc")?;
        file.write_all(&len.to_le_bytes())?;
        file.write_all(&buf)?;
        if len % 2 == 1 {
            file.write_all(&[0])?;
        }
        movi += 8 + len + (len % 2);
    }
    file.write_all(b"idx1")?;
    file.write_all(&(index.len() as u32).to_le_bytes())?;
    file.write_all(&index)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&header(n, fps, times.len() as u32, largest, movi))?;
    file.as_file().sync_all()?;
    Ok(())
}
