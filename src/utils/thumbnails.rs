//! Now-Playing thumbnail compositor using pure Rust `image` crate and `assets/now_playing_base.png`.

use anyhow::Result;
use image::{imageops, DynamicImage, GenericImageView, ImageFormat};
use std::path::{Path, PathBuf};

/// Composite a track cover image onto `assets/now_playing_base.png` and save to `output_path`.
pub fn generate_now_playing_thumbnail(
    cover_bytes: Option<&[u8]>,
    base_template_path: &Path,
    output_path: &Path,
) -> Result<PathBuf> {
    let mut canvas = if base_template_path.exists() {
        image::open(base_template_path)?
    } else {
        DynamicImage::new_rgba8(1280, 720)
    };

    if let Some(bytes) = cover_bytes {
        if let Ok(cover) = image::load_from_memory(bytes) {
            let (cw, ch) = canvas.dimensions();
            let target_size = (ch as f32 * 0.62) as u32;
            let resized = cover.resize_to_fill(
                target_size,
                target_size,
                imageops::FilterType::Lanczos3,
            );
            let x = (cw / 12) as i64;
            let y = ((ch.saturating_sub(target_size)) / 2) as i64;
            imageops::overlay(&mut canvas, &resized, x, y);
        }
    }

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    canvas.save_with_format(output_path, ImageFormat::Png)?;
    Ok(output_path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn generates_thumbnail_from_base_asset() {
        let dir = tempdir().unwrap();
        let out = dir.path().join("np.png");
        let base = Path::new("assets/now_playing_base.png");
        let res = generate_now_playing_thumbnail(None, base, &out).unwrap();
        assert!(res.exists());
        assert!(std::fs::metadata(res).unwrap().len() > 100);
    }
}
