//! 应用图标：深绿圆角方块上的白色信封。托盘、窗口和安装包共用同一个图形。
//!
//! `assets/letterdesk.ico`（程序文件图标和安装包图标）由这里生成并提交到仓库；
//! 修改图形后运行 `LETTERDESK_WRITE_ICON=1 cargo test -p letterdesk-desktop icon` 重新生成。

const GREEN: [f32; 3] = [31.0, 91.0, 63.0];
const WHITE: [f32; 3] = [255.0, 255.0, 255.0];

/// ICO 文件中的尺寸。
#[cfg(test)]
pub const ICO_SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];

/// 单位正方形内一点的颜色；None 表示透明。
fn shade(x: f32, y: f32) -> Option<[f32; 3]> {
    // 圆角方块。
    const R: f32 = 0.19;
    let (cx, cy) = (x.clamp(R, 1.0 - R), y.clamp(R, 1.0 - R));
    if (x - cx).powi(2) + (y - cy).powi(2) > R * R {
        return None;
    }
    // 信封外框和两条折线，线宽按单位尺寸计。
    const W: f32 = 0.06;
    let (left, right, top, bottom) = (0.19, 0.81, 0.28, 0.72);
    let inside =
        |pad: f32| x >= left - pad && x <= right + pad && y >= top - pad && y <= bottom + pad;
    let border = inside(W / 2.0) && !inside(-W / 2.0);
    let segment = |(ax, ay): (f32, f32), (bx, by): (f32, f32)| {
        let (dx, dy) = (bx - ax, by - ay);
        let t = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        ((x - ax - t * dx).powi(2) + (y - ay - t * dy).powi(2)).sqrt() <= W / 2.0
    };
    let tip = (0.5, 0.53);
    let flap = segment((left, top), tip) || segment((right, top), tip);
    Some(if border || flap { WHITE } else { GREEN })
}

/// `size`×`size` 的 RGBA 像素，每个像素 4×4 超采样抗锯齿。
pub fn rgba(size: u32) -> Vec<u8> {
    const SAMPLES: u32 = 4;
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let (mut color, mut covered) = ([0.0f32; 3], 0u32);
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let x = (px as f32 + (sx as f32 + 0.5) / SAMPLES as f32) / size as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / SAMPLES as f32) / size as f32;
                    if let Some(c) = shade(x, y) {
                        covered += 1;
                        for i in 0..3 {
                            color[i] += c[i];
                        }
                    }
                }
            }
            if covered == 0 {
                pixels.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                for c in color {
                    pixels.push((c / covered as f32).round() as u8);
                }
                pixels.push((255 * covered / (SAMPLES * SAMPLES)) as u8);
            }
        }
    }
    pixels
}

/// 多尺寸 ICO 文件（每个尺寸为 32 位 DIB，Windows Vista 起支持 256 像素）。
#[cfg(test)]
pub fn ico() -> Vec<u8> {
    let images: Vec<Vec<u8>> = ICO_SIZES.iter().map(|&s| dib(s)).collect();
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(ICO_SIZES.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * ICO_SIZES.len() as u32;
    for (size, image) in ICO_SIZES.iter().zip(&images) {
        // 256 在目录项中写作 0。
        let edge = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[edge, edge, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(image.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += image.len() as u32;
    }
    for image in images {
        out.extend_from_slice(&image);
    }
    out
}

/// ICO 中的一张图：BITMAPINFOHEADER、自下而上的 BGRA 像素，以及全透明的 1 位掩码。
#[cfg(test)]
fn dib(size: u32) -> Vec<u8> {
    let pixels = rgba(size);
    let mask_row = size.div_ceil(32) * 4;
    let mut out = Vec::new();
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(size as i32).to_le_bytes());
    out.extend_from_slice(&(2 * size as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(size * size * 4 + mask_row * size).to_le_bytes());
    out.extend_from_slice(&[0; 16]);
    for row in (0..size).rev() {
        for col in 0..size {
            let i = ((row * size + col) * 4) as usize;
            out.extend_from_slice(&[pixels[i + 2], pixels[i + 1], pixels[i], pixels[i + 3]]);
        }
    }
    out.resize(out.len() + (mask_row * size) as usize, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_has_transparent_corners_and_an_opaque_center() {
        for size in [16, 32, 256] {
            let pixels = rgba(size);
            assert_eq!(pixels.len(), (size * size * 4) as usize);
            assert_eq!(pixels[3], 0, "{size} 像素：左上角透明");
            let center = ((size / 2 * size + size / 2) * 4) as usize;
            assert_eq!(pixels[center + 3], 255, "{size} 像素：中心不透明");
        }
    }

    #[test]
    fn ico_file_is_up_to_date() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/letterdesk.ico");
        let expected = ico();
        if std::env::var_os("LETTERDESK_WRITE_ICON").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &expected).unwrap();
        }
        let actual = std::fs::read(&path)
            .expect("缺少 assets/letterdesk.ico，请设置 LETTERDESK_WRITE_ICON=1 后运行测试生成");
        assert!(
            actual == expected,
            "assets/letterdesk.ico 与图形不一致，请设置 LETTERDESK_WRITE_ICON=1 后运行测试重新生成"
        );
        // 目录项数量与第一项尺寸。
        assert_eq!(
            u16::from_le_bytes([actual[4], actual[5]]),
            ICO_SIZES.len() as u16
        );
        assert_eq!(actual[6], 16);
    }
}
