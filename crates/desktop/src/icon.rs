//! 应用图标：深绿圆角方块上一前一后两个对话气泡，前面的白色气泡里是信封的折线——
//! “Parley”（交谈）的邮件客户端。托盘、窗口和安装包共用同一个图形。
//!
//! `assets/letterdesk.ico`（程序文件图标和安装包图标）由这里生成并提交到仓库；
//! 修改图形后运行 `LETTERDESK_WRITE_ICON=1 cargo test -p letterdesk-desktop icon` 重新生成。
//! 文件名沿用旧名称，安装包和 Windows 资源的引用不变。

/// 背景自上而下的渐变（与界面的强调色 `--accent` 同一色系）。
const GREEN_TOP: [f32; 3] = [42.0, 122.0, 85.0];
const GREEN_BOTTOM: [f32; 3] = [24.0, 77.0, 53.0];
/// 后面的气泡。
const MINT: [f32; 3] = [167.0, 216.0, 189.0];
const WHITE: [f32; 3] = [255.0, 255.0, 255.0];

/// ICO 文件中的尺寸。
#[cfg(test)]
pub const ICO_SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];

type Point = (f32, f32);

/// 圆角矩形的有向距离（内部为负）：中心 `(cx, cy)`，半宽 `hw`，半高 `hh`，圆角 `r`。
fn rounded_rect(x: f32, y: f32, (cx, cy): Point, (hw, hh): Point, r: f32) -> f32 {
    let qx = (x - cx).abs() - (hw - r);
    let qy = (y - cy).abs() - (hh - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn in_triangle(x: f32, y: f32, [a, b, c]: [Point; 3]) -> bool {
    let side = |p: Point, q: Point| (x - q.0) * (p.1 - q.1) - (p.0 - q.0) * (y - q.1);
    let (d1, d2, d3) = (side(a, b), side(b, c), side(c, a));
    let negative = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let positive = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(negative && positive)
}

/// 点到线段的距离。
fn segment(x: f32, y: f32, (ax, ay): Point, (bx, by): Point) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let t = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (x - ax - t * dx).hypot(y - ay - t * dy)
}

/// 对话气泡：圆角矩形加一个尾巴。
struct Bubble {
    center: Point,
    half: Point,
    tail: [Point; 3],
}

impl Bubble {
    const RADIUS: f32 = 0.085;

    fn contains(&self, x: f32, y: f32) -> bool {
        rounded_rect(x, y, self.center, self.half, Self::RADIUS) <= 0.0
            || in_triangle(x, y, self.tail)
    }
}

const BACK: Bubble = Bubble {
    center: (0.405, 0.35),
    half: (0.235, 0.175),
    tail: [(0.24, 0.465), (0.34, 0.465), (0.22, 0.615)],
};
const FRONT: Bubble = Bubble {
    center: (0.595, 0.565),
    half: (0.245, 0.185),
    tail: [(0.66, 0.685), (0.76, 0.685), (0.80, 0.84)],
};

/// 单位正方形内一点的颜色；None 表示透明。
fn shade(x: f32, y: f32) -> Option<[f32; 3]> {
    if rounded_rect(x, y, (0.5, 0.5), (0.5, 0.5), 0.22) > 0.0 {
        return None;
    }
    let mix = |a: [f32; 3], b: [f32; 3], t: f32| [0, 1, 2].map(|i| a[i] * (1.0 - t) + b[i] * t);
    let background = mix(GREEN_TOP, GREEN_BOTTOM, y);
    if FRONT.contains(x, y) {
        // 信封的折线，颜色与背景中部相同。
        const W: f32 = 0.052;
        const INSET: f32 = 0.075;
        let ((cx, cy), (hw, hh)) = (FRONT.center, FRONT.half);
        let top = cy - hh + INSET;
        let tip = (cx, cy + 0.035);
        let fold = segment(x, y, (cx - hw + INSET, top), tip) <= W / 2.0
            || segment(x, y, (cx + hw - INSET, top), tip) <= W / 2.0;
        return Some(if fold {
            mix(GREEN_TOP, GREEN_BOTTOM, 0.5)
        } else {
            WHITE
        });
    }
    // 前面气泡外留一圈背景色的缝，两个气泡分得开。
    const GAP: f32 = 0.04;
    let gap = rounded_rect(
        x,
        y,
        FRONT.center,
        (FRONT.half.0 + GAP, FRONT.half.1 + GAP),
        Bubble::RADIUS + GAP,
    ) <= 0.0;
    Some(if BACK.contains(x, y) && !gap {
        MINT
    } else {
        background
    })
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
