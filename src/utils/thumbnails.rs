//! Now Playing thumbnail card generator — 1:1 port of `AoiMusic/utils/thumbnails.py`.
//!
//! Composites `assets/now_playing_base.png` (1280×720) with:
//! - Left rounded song artwork (182×182, r=18, at (44, 230), lilac 2px outline)
//! - Right circular bot avatar (350×350, at (824, 122), neon lilac 3px outline; falls back to song artwork)
//! - Exact dark glass plates covering template placeholder text while preserving icons & divider
//! - TrueType `assets/font.ttf` (bold) & `assets/font2.ttf` (regular) via `ab_glyph`
//! - Elapsed & total duration timestamps on the progress bar

use ab_glyph::{Font, FontRef, Glyph, PxScale, ScaleFont};
use anyhow::Result;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageBuffer, Rgba, RgbaImage};
use once_cell::sync::Lazy;
use regex::Regex;
use std::path::{Path, PathBuf};

const BASE_TEMPLATE_PATH: &str = "assets/now_playing_base.png";
const FONT_BOLD_PATH: &str = "assets/font.ttf";
const FONT_REG_PATH: &str = "assets/font2.ttf";
pub const BOT_AVATAR_CACHE_PATH: &str = "cache/bot_avatar.jpg";

static RE_HTML_TAGS: Lazy<Regex> = Lazy::new(|| Regex::new(r"<[^>]+>").unwrap());

/// Clean fancy Unicode Telegram display names / titles into readable text
/// matching `normalize_fancy_telegram_name` in `AoiMusic/utils/thumbnails.py`.
pub fn normalize_fancy_telegram_name(text: &str, max_len: usize) -> String {
    let stripped = RE_HTML_TAGS.replace_all(text, " ");
    let mut cleaned = String::with_capacity(stripped.len());
    for ch in stripped.chars() {
        let code = ch as u32;
        let ok = (32..=126).contains(&code)
            || (0x0900..=0x097F).contains(&code)
            || (0x00A0..=0x024F).contains(&code);
        if ok {
            cleaned.push(ch);
        } else {
            cleaned.push(' ');
        }
    }
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() > max_len && max_len > 1 {
        let mut out: String = chars[..max_len - 1].iter().collect();
        out.push('…');
        out
    } else {
        collapsed
    }
}

/// Center-crop and resize an image to exact `(target_w, target_h)` (matches `ImageOps.fit`).
fn cover_fit(img: &DynamicImage, target_w: u32, target_h: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return RgbaImage::from_pixel(target_w, target_h, Rgba([24, 12, 54, 255]));
    }
    let scale = (target_w as f32 / w as f32).max(target_h as f32 / h as f32);
    let new_w = ((w as f32 * scale).ceil() as u32).max(target_w);
    let new_h = ((h as f32 * scale).ceil() as u32).max(target_h);
    let resized = img.resize_exact(new_w, new_h, FilterType::Lanczos3);
    let crop_x = (new_w.saturating_sub(target_w)) / 2;
    let crop_y = (new_h.saturating_sub(target_h)) / 2;
    resized.crop_imm(crop_x, crop_y, target_w, target_h).to_rgba8()
}

/// Alpha-blend `src` over `dst`.
#[inline]
fn blend_pixel(dst: &mut Rgba<u8>, src: Rgba<u8>, alpha_mul: f32) {
    let sa = (src[3] as f32 / 255.0) * alpha_mul.clamp(0.0, 1.0);
    if sa <= 0.0 {
        return;
    }
    if sa >= 0.999 {
        *dst = Rgba([src[0], src[1], src[2], 255]);
        return;
    }
    let da = dst[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.0 {
        return;
    }
    let r = (src[0] as f32 * sa + dst[0] as f32 * da * (1.0 - sa)) / out_a;
    let g = (src[1] as f32 * sa + dst[1] as f32 * da * (1.0 - sa)) / out_a;
    let b = (src[2] as f32 * sa + dst[2] as f32 * da * (1.0 - sa)) / out_a;
    *dst = Rgba([
        r.round().clamp(0.0, 255.0) as u8,
        g.round().clamp(0.0, 255.0) as u8,
        b.round().clamp(0.0, 255.0) as u8,
        (out_a * 255.0).round().clamp(0.0, 255.0) as u8,
    ]);
}

/// Signed distance to a rounded rectangle centered at `(cx, cy)` with half-extents `(hx, hy)` and radius `r`.
#[inline]
fn sdf_rounded_rect(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    let out_dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let in_dist = qx.max(qy).min(0.0);
    out_dist + in_dist - r
}

/// Fill a solid rounded rectangle `[x0, y0, x1, y1]` with anti-aliased edges.
fn fill_rounded_rect(
    canvas: &mut RgbaImage,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    radius: f32,
    color: Rgba<u8>,
) {
    let cw = canvas.width() as i32;
    let ch = canvas.height() as i32;
    let cx = (x0 + x1) as f32 * 0.5;
    let cy = (y0 + y1) as f32 * 0.5;
    let hx = (x1 - x0) as f32 * 0.5;
    let hy = (y1 - y0) as f32 * 0.5;

    let min_x = x0.max(0);
    let max_x = x1.min(cw - 1);
    let min_y = y0.max(0);
    let max_y = y1.min(ch - 1);

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let d = sdf_rounded_rect(x as f32 + 0.5, y as f32 + 0.5, cx, cy, hx, hy, radius);
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let p = canvas.get_pixel_mut(x as u32, y as u32);
                blend_pixel(p, color, cov);
            }
        }
    }
}

/// Paste `src` at `(ox, oy)` clipped to a rounded rectangle, plus an outline border.
fn paste_rounded_image_with_outline(
    canvas: &mut RgbaImage,
    src: &RgbaImage,
    ox: i32,
    oy: i32,
    radius: f32,
    outline: Rgba<u8>,
    outline_w: f32,
) {
    let w = src.width() as i32;
    let h = src.height() as i32;
    let cw = canvas.width() as i32;
    let ch = canvas.height() as i32;
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let hx = w as f32 * 0.5;
    let hy = h as f32 * 0.5;

    for y in 0..h {
        let dy = oy + y;
        if dy < 0 || dy >= ch {
            continue;
        }
        for x in 0..w {
            let dx = ox + x;
            if dx < 0 || dx >= cw {
                continue;
            }
            let d = sdf_rounded_rect(x as f32 + 0.5, y as f32 + 0.5, cx, cy, hx, hy, radius);
            let inside = (0.5 - d).clamp(0.0, 1.0);
            if inside > 0.0 {
                let sp = *src.get_pixel(x as u32, y as u32);
                let dp = canvas.get_pixel_mut(dx as u32, dy as u32);
                blend_pixel(dp, sp, inside);
            }
            // Inner border ring matching Pillow `rounded_rectangle(..., outline=..., width=2)`
            let ring = (0.5 - d).clamp(0.0, 1.0) * (0.5 + d + outline_w).clamp(0.0, 1.0);
            if ring > 0.0 && d > -outline_w - 0.5 && d < 0.5 {
                let dp = canvas.get_pixel_mut(dx as u32, dy as u32);
                blend_pixel(dp, outline, ring);
            }
        }
    }
}

/// Paste `src` at `(ox, oy)` clipped to a circle, plus an outline border.
fn paste_circle_image_with_outline(
    canvas: &mut RgbaImage,
    src: &RgbaImage,
    ox: i32,
    oy: i32,
    outline: Rgba<u8>,
    outline_w: f32,
) {
    let w = src.width() as i32;
    let h = src.height() as i32;
    let cw = canvas.width() as i32;
    let ch = canvas.height() as i32;
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let r = (w.min(h) as f32) * 0.5;

    for y in 0..h {
        let dy = oy + y;
        if dy < 0 || dy >= ch {
            continue;
        }
        for x in 0..w {
            let dx = ox + x;
            if dx < 0 || dx >= cw {
                continue;
            }
            let dist = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let d = dist - r;
            let inside = (0.5 - d).clamp(0.0, 1.0);
            if inside > 0.0 {
                let sp = *src.get_pixel(x as u32, y as u32);
                let dp = canvas.get_pixel_mut(dx as u32, dy as u32);
                blend_pixel(dp, sp, inside);
            }
            let ring = (0.5 - d).clamp(0.0, 1.0) * (0.5 + d + outline_w).clamp(0.0, 1.0);
            if ring > 0.0 && d > -outline_w - 0.5 && d < 0.5 {
                let dp = canvas.get_pixel_mut(dx as u32, dy as u32);
                blend_pixel(dp, outline, ring);
            }
        }
    }
}

/// Measure horizontal advance width of `text` in pixels for a given font & px size.
fn measure_text_width(font: &FontRef<'_>, size_px: f32, text: &str) -> f32 {
    let scaled = font.as_scaled(PxScale::from(size_px));
    let mut width = 0.0f32;
    let mut prev = None;
    for ch in text.chars() {
        let gid = scaled.glyph_id(ch);
        if let Some(p) = prev {
            width += scaled.kern(p, gid);
        }
        width += scaled.h_advance(gid);
        prev = Some(gid);
    }
    width
}

/// Render UTF-8 text onto `canvas` at top-left `(x, y)` using `ab_glyph`.
fn draw_text(
    canvas: &mut RgbaImage,
    font: &FontRef<'_>,
    size_px: f32,
    x: f32,
    y: f32,
    text: &str,
    color: Rgba<u8>,
) -> f32 {
    let scaled = font.as_scaled(PxScale::from(size_px));
    let baseline_y = y + scaled.ascent();
    let mut caret_x = x;
    let mut prev = None;
    let cw = canvas.width() as i32;
    let ch = canvas.height() as i32;

    for c in text.chars() {
        let gid = scaled.glyph_id(c);
        if let Some(p) = prev {
            caret_x += scaled.kern(p, gid);
        }
        let glyph: Glyph = gid.with_scale_and_position(
            PxScale::from(size_px),
            ab_glyph::point(caret_x, baseline_y),
        );
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            let min_x = bounds.min.x.floor() as i32;
            let min_y = bounds.min.y.floor() as i32;
            outlined.draw(|gx, gy, cov| {
                let px = min_x + gx as i32;
                let py = min_y + gy as i32;
                if px >= 0 && px < cw && py >= 0 && py < ch && cov > 0.0 {
                    let dst = canvas.get_pixel_mut(px as u32, py as u32);
                    blend_pixel(dst, color, cov);
                }
            });
        }
        caret_x += scaled.h_advance(gid);
        prev = Some(gid);
    }
    caret_x - x
}

/// Synchronous pixel-identical renderer matching `AoiMusic/utils/thumbnails.py:_render_pillow_card`.
#[allow(clippy::too_many_arguments)]
pub fn render_now_playing_card(
    title: &str,
    artist: &str,
    duration: &str,
    requester: &str,
    elapsed: &str,
    song_thumb: Option<&DynamicImage>,
    bot_avatar: Option<&DynamicImage>,
    output_path: &Path,
) -> Result<PathBuf> {
    // 1. Load 1280x720 base neon glass template
    let mut canvas: RgbaImage = if Path::new(BASE_TEMPLATE_PATH).exists() {
        let base = image::open(BASE_TEMPLATE_PATH)?;
        base.resize_exact(1280, 720, FilterType::Lanczos3).to_rgba8()
    } else {
        ImageBuffer::from_pixel(1280, 720, Rgba([12, 5, 36, 255]))
    };

    // 2. Left rounded box (Song Thumb) — pos (44, 230), size 182x182, r=18
    if let Some(img) = song_thumb {
        let fitted = cover_fit(img, 182, 182);
        paste_rounded_image_with_outline(
            &mut canvas,
            &fitted,
            44,
            230,
            18.0,
            Rgba([236, 210, 255, 235]),
            2.0,
        );
    }

    // 3. Right neon circle (Bot Avatar, fallback to Song Thumb) — pos (824, 122), size 350x350
    if let Some(circle_img) = bot_avatar.or(song_thumb) {
        let fitted = cover_fit(circle_img, 350, 350);
        paste_circle_image_with_outline(
            &mut canvas,
            &fitted,
            824,
            122,
            Rgba([244, 224, 255, 220]),
            3.0,
        );
    }

    // 4. Clean dark glass plates hiding template placeholder text while preserving icons & divider
    fill_rounded_rect(&mut canvas, 318, 236, 710, 328, 8.0, Rgba([9, 3, 31, 255]));
    fill_rounded_rect(&mut canvas, 318, 342, 710, 414, 8.0, Rgba([11, 4, 37, 255]));

    // 5. Load fonts (`assets/font.ttf` bold, `assets/font2.ttf` regular)
    let bold_bytes = std::fs::read(FONT_BOLD_PATH)?;
    let reg_bytes = std::fs::read(FONT_REG_PATH).unwrap_or_else(|_| bold_bytes.clone());
    let font_bold = FontRef::try_from_slice(&bold_bytes)?;
    let font_reg = FontRef::try_from_slice(&reg_bytes)?;

    let clean_title = {
        let t = normalize_fancy_telegram_name(title, 21);
        if t.is_empty() { "Untitled".to_string() } else { t }
    };
    let clean_artist = {
        let a = normalize_fancy_telegram_name(artist, 28);
        if a.is_empty() { "AoiMusic".to_string() } else { a }
    };
    let clean_req = {
        let r = normalize_fancy_telegram_name(requester, 16);
        if r.is_empty() { "User".to_string() } else { r }
    };
    let dur_text = if duration.trim().is_empty() { "00:00" } else { duration.trim() };
    let el_text = if elapsed.trim().is_empty() { "00:00" } else { elapsed.trim() };

    // 6. Draw text fields matching exact Python coordinates & colors
    draw_text(&mut canvas, &font_bold, 33.0, 326.0, 242.0, &clean_title, Rgba([255, 255, 255, 255]));
    draw_text(&mut canvas, &font_reg, 22.0, 326.0, 292.0, &clean_artist, Rgba([230, 217, 255, 255]));
    draw_text(
        &mut canvas,
        &font_reg,
        22.0,
        326.0,
        348.0,
        &format!("Duration : {dur_text}"),
        Rgba([243, 236, 255, 255]),
    );
    let prefix = "Requested by : ";
    let prefix_w = draw_text(
        &mut canvas,
        &font_reg,
        22.0,
        326.0,
        383.0,
        prefix,
        Rgba([243, 236, 255, 255]),
    );
    draw_text(
        &mut canvas,
        &font_bold,
        22.0,
        326.0 + prefix_w,
        383.0,
        &clean_req,
        Rgba([217, 70, 239, 255]),
    );

    // 7. Progress bar timestamps
    fill_rounded_rect(&mut canvas, 34, 468, 126, 502, 0.0, Rgba([6, 2, 26, 255]));
    draw_text(&mut canvas, &font_bold, 23.0, 34.0, 470.0, el_text, Rgba([255, 255, 255, 255]));

    fill_rounded_rect(&mut canvas, 630, 468, 728, 502, 0.0, Rgba([6, 2, 26, 255]));
    let dur_w = measure_text_width(&font_bold, 23.0, dur_text);
    draw_text(
        &mut canvas,
        &font_bold,
        23.0,
        (726.0 - dur_w).max(630.0),
        470.0,
        dur_text,
        Rgba([255, 255, 255, 255]),
    );

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    DynamicImage::ImageRgba8(canvas).save(output_path)?;
    Ok(output_path.to_path_buf())
}

/// Async helper: downloads song thumbnail (if URL), loads cached `cache/bot_avatar.jpg`,
/// renders `cache/card_<hash>.png`, and prunes old cached cards (> 40 files).
pub async fn build_now_playing_card(
    title: &str,
    artist: &str,
    duration: &str,
    requester: &str,
    elapsed: &str,
    song_thumb_url: Option<&str>,
) -> Result<PathBuf> {
    // Stable FNV-1a key (DefaultHasher is randomly keyed per instance, so
    // the cache almost never hit and a new PNG was rendered every track).
    let mut hash: u64 = 0xcbf29ce484222325;
    for part in [title, artist, duration, requester, elapsed, song_thumb_url.unwrap_or("")] {
        for b in part.as_bytes() {
            hash ^= *b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let key = format!("{hash:016x}");
    let out_path = PathBuf::from(format!("cache/card_{key}.png"));
    if out_path.exists() {
        return Ok(out_path);
    }

    // Download remote song artwork if provided
    let song_thumb: Option<DynamicImage> = if let Some(url) = song_thumb_url {
        // https only, no private/local hosts, no local-file reads.
        let host_ok = reqwest::Url::parse(url)
            .map(|u| {
                u.scheme() == "https"
                    && u.host_str().is_some_and(|h| {
                        let h = h.to_ascii_lowercase();
                        h != "localhost"
                            && !h.starts_with("127.")
                            && !h.starts_with("10.")
                            && !h.starts_with("192.168.")
                            && !h.starts_with("169.254.")
                            && !h.ends_with(".local")
                            && !h.contains(':')
                    })
            })
            .unwrap_or(false);
        if host_ok {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(8))
                .build()
                .ok();
            if let Some(c) = client {
                if let Ok(resp) = c.get(url).send().await {
                    if resp.status().is_success() {
                        if let Ok(bytes) = resp.bytes().await {
                            if bytes.len() > 5 * 1024 * 1024 {
                                None
                            } else {
                                image::load_from_memory(&bytes)
                                    .ok()
                                    .filter(|img| img.width() <= 4096 && img.height() <= 4096)
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    // Load cached bot avatar if present
    let bot_avatar = if Path::new(BOT_AVATAR_CACHE_PATH).exists() {
        image::open(BOT_AVATAR_CACHE_PATH).ok()
    } else {
        None
    };

    let t = title.to_string();
    let a = artist.to_string();
    let d = duration.to_string();
    let r = requester.to_string();
    let e = elapsed.to_string();
    let out_clone = out_path.clone();

    let rendered = tokio::task::spawn_blocking(move || {
        render_now_playing_card(
            &t,
            &a,
            &d,
            &r,
            &e,
            song_thumb.as_ref(),
            bot_avatar.as_ref(),
            &out_clone,
        )
    })
    .await??;

    // Prune cache/card_*.png if > 40 files
    if let Ok(mut rd) = tokio::fs::read_dir("cache").await {
        let mut cards: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
        while let Ok(Some(entry)) = rd.next_entry().await {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.starts_with("card_") && name.ends_with(".png") {
                    let mtime = entry
                        .metadata()
                        .await
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                    cards.push((mtime, p));
                }
            }
        }
        if cards.len() > 40 {
            cards.sort_by_key(|(t, _)| *t);
            for (_, p) in cards.into_iter().take(15) {
                let _ = tokio::fs::remove_file(p).await;
            }
        }
    }

    Ok(rendered)
}

/// Backward-compatible wrapper preserving previous public signature.
pub fn generate_now_playing_thumbnail(
    artwork: Option<&DynamicImage>,
    output_path: &Path,
) -> Result<PathBuf> {
    render_now_playing_card(
        "AoiMusic Track",
        "AoiMusic",
        "03:45",
        "User",
        "00:00",
        artwork,
        None,
        output_path,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_fancy_telegram_names() {
        assert_eq!(
            normalize_fancy_telegram_name("<b>Kesariya — Brahmastra</b> 🎵", 21),
            "Kesariya Brahmastra"
        );
        assert_eq!(
            normalize_fancy_telegram_name("A very very long song title here", 15),
            "A very very lo…"
        );
    }

    #[test]
    fn renders_exact_1280x720_now_playing_card() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("card.png");
        let thumb = DynamicImage::ImageRgba8(ImageBuffer::from_pixel(
            300,
            300,
            Rgba([140, 60, 220, 255]),
        ));
        let path = render_now_playing_card(
            "Kesariya",
            "Arijit Singh",
            "04:28",
            "Ram Kashyap",
            "01:12",
            Some(&thumb),
            None,
            &out,
        )
        .unwrap();
        assert!(path.exists());
        let img = image::open(&path).unwrap();
        assert_eq!(img.dimensions(), (1280, 720));
    }
}
