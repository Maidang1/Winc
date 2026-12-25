//! 工作区底色：由一个主色算出窗口从上到下的渐变，以及卡片圆角、侧栏文字衬底需要的单点颜色。
//!
//! 结果都是不透明的颜色，绘制时不需要透出桌面。

use super::Color;

/// 渐变取几个色标。渲染器在线性空间插值，按 sRGB 预先算好几个点，中段才与设计稿一致。
pub const TINT_STOPS: usize = 5;

/// 可选的工作区主色，第 0 个起依次分配给新的工作区。
pub const SWATCHES: [u32; 8] = [
    0x7873AF, 0x4691C3, 0x3EB489, 0xD87249, 0xC07A98, 0xD37B8B, 0xC1575C, 0xE3AC38,
];

/// 「所有工作区」等没有主色的范围使用的中性灰。
pub const NEUTRAL: u32 = 0x8E8E93;

/// 主色统一到的饱和度和亮度：不同色相放在一起深浅一致。
const SATURATION: f32 = 0.36;
const LIGHTNESS: f32 = 0.527;
/// 渐变下端比上端亮多少。
const LIFT: f32 = 0.25;

/// 一个工作区的窗口底色：上下两端的颜色，中间按 sRGB 线性过渡。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tint {
    /// 窗口上沿的颜色。
    pub top: Color,
    /// 窗口下沿的颜色。
    pub bottom: Color,
}

impl Tint {
    /// 由主色 `rgb` 算出底色；只取它的色相，接近灰色时按中性色处理。
    #[must_use]
    pub fn new(rgb: u32, dark: bool) -> Self {
        let (hue, gray) = hue_of(rgb);
        let saturation = if gray { 0.0 } else { SATURATION };
        let strength = if gray { 0.12 } else { 0.36 };
        let alpha = strength * if dark { 0.5 } else { 0.75 };
        let under = if dark { 36.0 } else { 246.0 } / 255.0;
        let mix = |lightness: f32| {
            let (r, g, b) = hsl(hue, saturation, lightness);
            let over = |c: f32| under + (c - under) * alpha;
            pack(over(r), over(g), over(b))
        };
        Self {
            top: mix(LIGHTNESS),
            bottom: mix(LIGHTNESS + LIFT),
        }
    }

    /// 窗口高度 `share`（0 为上沿，1 为下沿）处的颜色。
    #[must_use]
    pub fn at(&self, share: f32) -> Color {
        if share >= 1.0 {
            return self.bottom;
        }
        self.top.mix(self.bottom, share.max(0.0))
    }

    /// 两个底色之间的过渡，`share` 为 1 时是 `other`。
    #[must_use]
    pub fn between(&self, other: &Self, share: f32) -> Self {
        let share = share.clamp(0.0, 1.0);
        Self {
            top: self.top.mix(other.top, share),
            bottom: self.bottom.mix(other.bottom, share),
        }
    }

    /// 从上到下的色标：`(颜色, 位置)`。
    #[must_use]
    pub fn stops(&self) -> [(Color, f32); TINT_STOPS] {
        std::array::from_fn(|i| {
            let at = i as f32 / (TINT_STOPS - 1) as f32;
            (self.at(at), at)
        })
    }
}

/// 返回主色中第一个没有被 `used` 占用的序号；都用过时按已用数量循环。
#[must_use]
pub fn free_swatch(used: &[u8]) -> u8 {
    (0..SWATCHES.len() as u8)
        .find(|i| !used.contains(i))
        .unwrap_or((used.len() % SWATCHES.len()) as u8)
}

fn pack(r: f32, g: f32, b: f32) -> Color {
    let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u32;
    Color::hex((byte(r) << 16) | (byte(g) << 8) | byte(b))
}

/// 返回 `rgb` 的色相（0 到 1）以及它是否接近灰色。
fn hue_of(rgb: u32) -> (f32, bool) {
    let part = |shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0;
    let (r, g, b) = (part(16), part(8), part(0));
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    if d < 0.06 {
        return (0.0, true);
    }
    let sector = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (sector / 6.0, false)
}

fn hsl(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let m = l - c / 2.0;
    let channel = |offset: f32| {
        let k = (h * 6.0 + offset).rem_euclid(6.0);
        let v = (2.0 - (k - 2.0).abs()).clamp(0.0, 1.0);
        m + c * (1.0 - v)
    };
    (channel(5.0), channel(3.0), channel(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsl_matches_known_colors() {
        let close = |a: (f32, f32, f32), b: (f32, f32, f32)| {
            (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01 && (a.2 - b.2).abs() < 0.01
        };
        assert!(close(hsl(0.0, 1.0, 0.5), (1.0, 0.0, 0.0)));
        assert!(close(hsl(1.0 / 3.0, 1.0, 0.5), (0.0, 1.0, 0.0)));
        assert!(close(hsl(2.0 / 3.0, 1.0, 0.5), (0.0, 0.0, 1.0)));
    }

    #[test]
    fn swatches_are_reused_only_when_exhausted() {
        assert_eq!(free_swatch(&[]), 0);
        assert_eq!(free_swatch(&[0, 2]), 1);
        let all: Vec<u8> = (0..SWATCHES.len() as u8).collect();
        assert_eq!(free_swatch(&all), 0);
    }

    #[test]
    fn stops_run_from_top_to_bottom() {
        let tint = Tint::new(SWATCHES[0], false);
        let stops = tint.stops();
        assert_eq!(stops[0], (tint.top, 0.0));
        assert_eq!(stops[TINT_STOPS - 1], (tint.bottom, 1.0));
        assert_eq!(tint.at(0.0), tint.top);
    }
}
