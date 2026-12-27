//! Winc 系列主题：为长时间写代码设计的四深四浅八套配色，也是默认的主题（深色「Winc 夜航」、
//! 浅色「Winc 晴昼」）。
//!
//! 取色按可测量的对比度约束：底色不用纯黑纯白；正文至少 7:1（WCAG AAA），次要文字与注释至少
//! 4.5:1，其余语法色至少 6:1，强调色底上的文字至少 4.5:1。「夜航」「远山」「晴昼」「宣纸」
//! 的语法色按 `OKLCH` 取相同的明度和彩度，只在色相上拉开距离，色相感知较弱的用户仍能靠明度
//! 区分；「玄绸」「素绸」「潜流」「浅滩」另以明度区分主次。Git 新增用偏青的绿、删除用偏橙的红，
//! 未跟踪用偏玫瑰的红，冲突用品红。

use super::*;

const fn hex(rgb: u32) -> Color {
    Color::hex(rgb)
}

/// 「Winc 夜航」：默认的深色主题，蓝灰炭底。
///
/// 橙色关键字、浅蓝函数、青色类型、海绿字符串、兰紫数字、浅金装饰器、粉色属性名；底色不用纯黑，
/// 避免长时间阅读时纯黑底与亮字之间的强对比。
pub static WINC_NIGHT: Palette = Palette::build(WINC_NIGHT_TOKENS);

pub(super) const WINC_NIGHT_TOKENS: Tokens = Tokens {
    dark: true,
    frame: hex(0x15171C),
    card: hex(0x1B1E24),
    popup: hex(0x23272E),
    text: hex(0xD4D8DF),
    text_muted: hex(0x959CA8),
    text_dim: hex(0x656C78),
    accent: hex(0x78AEF2),
    accent_fill: hex(0x3D6FC4),
    selection: hex(0x2C4468),
    gutter: [hex(0x4E5562), hex(0xA9B0BC)],
    error: hex(0xF07F7F),
    warning: hex(0xE2BA6A),
    git: [
        hex(0x72A7EC),
        hex(0x5FBFA0),
        hex(0xEB7F6C),
        hex(0xD898E0),
        hex(0xEB91A7),
    ],
    diff: [None; 3],
    syntax_extra: [None; EXTRA_SYNTAX_COUNT],
    tinted_tab: true,
    tinted_rows: true,
    syntax: [
        hex(0xD4D8DF),
        hex(0xD7915C),
        hex(0x6DDAD6),
        hex(0x75B18B),
        hex(0xC28EC4),
        hex(0x7F8796),
        hex(0x6FB7F0),
        hex(0xE4CF7A),
        hex(0xF9AEB9),
        hex(0x78AEF2),
    ],
    ansi: [
        hex(0x2A2E36),
        hex(0xEC7A7A),
        hex(0x8EC48A),
        hex(0xDDBB6E),
        hex(0x6FA6EE),
        hex(0xC890D0),
        hex(0x5FC6C2),
        hex(0xC9CED6),
        hex(0x6B7280),
        hex(0xF59A98),
        hex(0xA6D6A0),
        hex(0xEBCD88),
        hex(0x91BCF5),
        hex(0xDAAAE0),
        hex(0x80DAD6),
        hex(0xEEF0F4),
    ],
};

/// 「Winc 远山」：「Winc 夜航」的柔和版，底色亮一档的岩灰、正文稍暗，明暗反差小，适合白天开灯的
/// 房间；色相和「Winc 夜航」一一对应。
pub static WINC_SLATE: Palette = Palette::build(WINC_SLATE_TOKENS);

pub(super) const WINC_SLATE_TOKENS: Tokens = Tokens {
    dark: true,
    frame: hex(0x1E2127),
    card: hex(0x252930),
    popup: hex(0x2C3038),
    text: hex(0xCED3DB),
    text_muted: hex(0x99A0AC),
    text_dim: hex(0x6C7380),
    accent: hex(0x7DB2F2),
    accent_fill: hex(0x4472C2),
    selection: hex(0x35496B),
    gutter: [hex(0x575E6B), hex(0xADB4BF)],
    error: hex(0xF08585),
    warning: hex(0xE2BD70),
    git: [
        hex(0x78ABEC),
        hex(0x66C2A5),
        hex(0xEC8573),
        hex(0xDA9DE2),
        hex(0xEF98AB),
    ],
    diff: [None; 3],
    syntax_extra: [None; EXTRA_SYNTAX_COUNT],
    tinted_tab: true,
    tinted_rows: true,
    syntax: [
        hex(0xCED3DB),
        hex(0xDB9763),
        hex(0x72DCD8),
        hex(0x7DB892),
        hex(0xC895CA),
        hex(0x8A92A0),
        hex(0x76BCF2),
        hex(0xE6D282),
        hex(0xF9B3BE),
        hex(0x9ECBFF),
    ],
    ansi: [
        hex(0x343943),
        hex(0xEE8080),
        hex(0x93C88F),
        hex(0xDFBF74),
        hex(0x76ABEE),
        hex(0xCC96D4),
        hex(0x66CAC6),
        hex(0xCED3DB),
        hex(0x767D8A),
        hex(0xF6A09E),
        hex(0xABD9A5),
        hex(0xECD08E),
        hex(0x97C0F5),
        hex(0xDCAFE2),
        hex(0x86DCD8),
        hex(0xF0F2F5),
    ],
};

/// 「Winc 晴昼」：默认的浅色主题，略带灰的白底。
///
/// 砖红关键字、蓝色函数、钢青类型、深绿字符串、靛紫数字、橄榄装饰器、梅红属性名；底色不用纯白，
/// 以降低屏幕亮度高时的眩光。
pub static WINC_DAY: Palette = Palette::build(WINC_DAY_TOKENS);

pub(super) const WINC_DAY_TOKENS: Tokens = Tokens {
    dark: false,
    frame: hex(0xE9EBEF),
    card: hex(0xFBFBFC),
    popup: hex(0xFFFFFF),
    text: hex(0x24272E),
    text_muted: hex(0x5C6370),
    text_dim: hex(0x9AA0AB),
    accent: hex(0x2B66D2),
    accent_fill: hex(0x2B66D2),
    selection: hex(0xC9DCFA),
    gutter: [hex(0xA4AAB5), hex(0x5A606B)],
    error: hex(0xC2373A),
    warning: hex(0x9A6200),
    git: [
        hex(0x2B66D2),
        hex(0x16805F),
        hex(0xC4432F),
        hex(0xA43F98),
        hex(0xB33959),
    ],
    diff: [None; 3],
    syntax_extra: [None; EXTRA_SYNTAX_COUNT],
    tinted_tab: true,
    tinted_rows: true,
    syntax: [
        hex(0x24272E),
        hex(0xA43E3A),
        hex(0x156686),
        hex(0x1D691A),
        hex(0x58309D),
        hex(0x6B717D),
        hex(0x0A59CA),
        hex(0x574504),
        hex(0x7E2166),
        hex(0x0A59CA),
    ],
    ansi: [
        hex(0x24272E),
        hex(0xC23B3B),
        hex(0x2E7D32),
        hex(0x8A6400),
        hex(0x2563C9),
        hex(0x8E3FB0),
        hex(0x0F7480),
        hex(0x6B7280),
        hex(0x575E6A),
        hex(0xD14B4B),
        hex(0x3C8F3F),
        hex(0x9E7400),
        hex(0x3577E0),
        hex(0xA052C4),
        hex(0x1A8794),
        hex(0xB4B9C2),
    ],
};

/// 「Winc 宣纸」：「Winc 晴昼」的暖色版，米白的纸底、暖灰的字。
///
/// 色相与「Winc 晴昼」一一对应，再按纸底略微压暗，使在暖色底上的对比度与「Winc 晴昼」一致。
pub static WINC_PAPER: Palette = Palette::build(WINC_PAPER_TOKENS);

pub(super) const WINC_PAPER_TOKENS: Tokens = Tokens {
    dark: false,
    frame: hex(0xEAE6DE),
    card: hex(0xF7F4EE),
    popup: hex(0xFCFAF6),
    text: hex(0x2A2824),
    text_muted: hex(0x5F5A52),
    text_dim: hex(0x9C968C),
    accent: hex(0x2A62C8),
    accent_fill: hex(0x2A62C8),
    selection: hex(0xD6E0EE),
    gutter: [hex(0xA9A398), hex(0x5F5A52)],
    error: hex(0xBB3434),
    warning: hex(0x935C00),
    git: [
        hex(0x2A62C8),
        hex(0x157A5A),
        hex(0xBC402C),
        hex(0x9D3B92),
        hex(0xAD3655),
    ],
    diff: [None; 3],
    syntax_extra: [None; EXTRA_SYNTAX_COUNT],
    tinted_tab: true,
    tinted_rows: true,
    syntax: [
        hex(0x2A2824),
        hex(0x9C3934),
        hex(0x12607E),
        hex(0x1B6318),
        hex(0x542D96),
        hex(0x6A665E),
        hex(0x0954C0),
        hex(0x524000),
        hex(0x781E5F),
        hex(0x0954C0),
    ],
    ansi: [
        hex(0x2A2824),
        hex(0xBA3737),
        hex(0x2C772F),
        hex(0x846000),
        hex(0x245EC0),
        hex(0x8A3CA9),
        hex(0x0E6E7A),
        hex(0x67625A),
        hex(0x55504A),
        hex(0xC94646),
        hex(0x388839),
        hex(0x966E00),
        hex(0x3370D6),
        hex(0x9A4FBC),
        hex(0x18818D),
        hex(0xB3ADA2),
    ],
};

/// 「Winc 玄绸」：取自应用图标的深色主题，石墨底、白丝带、一道蓝色折面。
///
/// 界面只有一种彩色：折面的蓝用于强调、当前标签、选中行和关键字。语法色也收敛：函数接近丝带的
/// 白，类型和属性名是低彩度的冷色，只有字符串和数字用暖色，与蓝色相对。
pub static WINC_ONYX: Palette = Palette::build(WINC_ONYX_TOKENS);

pub(super) const WINC_ONYX_TOKENS: Tokens = Tokens {
    dark: true,
    frame: hex(0x0E0E11),
    card: hex(0x17181B),
    popup: hex(0x212226),
    text: hex(0xDCDDE3),
    text_muted: hex(0x989AA5),
    text_dim: hex(0x686A75),
    accent: hex(0x8FB0FF),
    accent_fill: hex(0x3A66F5),
    selection: hex(0x2A3A6B),
    gutter: [hex(0x50525C), hex(0xB4B6C0)],
    error: hex(0xF47A79),
    warning: hex(0xE8BD6D),
    git: [
        hex(0x87A8F7),
        hex(0x68C2A2),
        hex(0xE77B60),
        hex(0xDB93DE),
        hex(0xEC93A8),
    ],
    diff: [None; 3],
    syntax_extra: [None; EXTRA_SYNTAX_COUNT],
    tinted_tab: true,
    tinted_rows: true,
    syntax: [
        hex(0xDCDDE3),
        hex(0x8FB0FF),
        hex(0x91C8D6),
        hex(0xD9B887),
        hex(0xEB9E84),
        hex(0x82848F),
        hex(0xF8F8FA),
        hex(0xC9A8E3),
        hex(0xC4C4E4),
        hex(0x8FB0FF),
    ],
    ansi: [
        hex(0x2A2B30),
        hex(0xF17776),
        hex(0x78C995),
        hex(0xE8BD6D),
        hex(0x759BF5),
        hex(0xCE95DF),
        hex(0x7AC9D7),
        hex(0xD2D3DA),
        hex(0x6E707B),
        hex(0xFB9795),
        hex(0x8EE0AB),
        hex(0xF6D389),
        hex(0x8FB0FF),
        hex(0xE0B0EE),
        hex(0x9ADEEA),
        hex(0xF8F8FA),
    ],
};

/// 「Winc 素绸」：「Winc 玄绸」的浅色版，以丝带的银白作底、图标底板的墨色作字。
///
/// 色相与「Winc 玄绸」一一对应；函数由最亮的白换成最深的墨，在两套里都是最醒目的一档。
pub static WINC_SILK: Palette = Palette::build(WINC_SILK_TOKENS);

pub(super) const WINC_SILK_TOKENS: Tokens = Tokens {
    dark: false,
    frame: hex(0xE4E5EA),
    card: hex(0xFAFAFC),
    popup: hex(0xFFFFFF),
    text: hex(0x232429),
    text_muted: hex(0x5B5D68),
    text_dim: hex(0x9A9CA7),
    accent: hex(0x2F58DE),
    accent_fill: hex(0x3A66F5),
    selection: hex(0xCBD8FF),
    gutter: [hex(0xA2A4AF), hex(0x55575F)],
    error: hex(0xBE2E31),
    warning: hex(0x93640C),
    git: [
        hex(0x2F58DE),
        hex(0x207E5D),
        hex(0xB94129),
        hex(0x9A40A1),
        hex(0xAF355C),
    ],
    diff: [None; 3],
    syntax_extra: [None; EXTRA_SYNTAX_COUNT],
    tinted_tab: true,
    tinted_rows: true,
    syntax: [
        hex(0x232429),
        hex(0x2A4FCB),
        hex(0x1D6177),
        hex(0x784D1E),
        hex(0x92361F),
        hex(0x6A6C77),
        hex(0x0B0B0D),
        hex(0x6E3F8D),
        hex(0x514E80),
        hex(0x2A4FCB),
    ],
    ansi: [
        hex(0x232429),
        hex(0xBE2E31),
        hex(0x287C42),
        hex(0x906606),
        hex(0x2F58DE),
        hex(0x8A3AA0),
        hex(0x097689),
        hex(0x6A6C77),
        hex(0x55575F),
        hex(0xD34443),
        hex(0x348F4F),
        hex(0xA57710),
        hex(0x3A66F5),
        hex(0x9F50B7),
        hex(0x0E899F),
        hex(0xB6B8C2),
    ],
};

/// 「Winc 潜流」：深色主题，墨蓝底，青绿强调色。
///
/// 蓝色关键字、青绿类型、海绿字符串、浅青函数、金色装饰器；数字用珊瑚色，与整体的冷色相对。
pub static WINC_UNDERTOW: Palette = Palette::build(WINC_UNDERTOW_TOKENS);

pub(super) const WINC_UNDERTOW_TOKENS: Tokens = Tokens {
    dark: true,
    frame: hex(0x071521),
    card: hex(0x0F1E2B),
    popup: hex(0x192835),
    text: hex(0xD4E0EA),
    text_muted: hex(0x8B9EAE),
    text_dim: hex(0x5D6E7D),
    accent: hex(0x5ECBCB),
    accent_fill: hex(0x0A8282),
    selection: hex(0x194848),
    gutter: [hex(0x445563), hex(0xA4B7C8)],
    error: hex(0xFF9592),
    warning: hex(0xDAB060),
    git: [
        hex(0x87BAFD),
        hex(0x7BCBA1),
        hex(0xFE9881),
        hex(0xE19AE5),
        hex(0xF896AD),
    ],
    diff: [None; 3],
    syntax_extra: [None; EXTRA_SYNTAX_COUNT],
    tinted_tab: true,
    tinted_rows: true,
    syntax: [
        hex(0xD4E0EA),
        hex(0x80BDFB),
        hex(0x6AD6CF),
        hex(0x8ECFA4),
        hex(0xFB9989),
        hex(0x778999),
        hex(0x88E0F6),
        hex(0xD8B260),
        hex(0xBBC0F1),
        hex(0x80BDFB),
    ],
    ansi: [
        hex(0x20303D),
        hex(0xF28882),
        hex(0x76BE86),
        hex(0xCBA553),
        hex(0x75AEF5),
        hex(0xCC91DA),
        hex(0x69BAC3),
        hex(0xBDD1E2),
        hex(0x627483),
        hex(0xFFABA5),
        hex(0x8FD89E),
        hex(0xE5BF6D),
        hex(0x9DC7FE),
        hex(0xE7AAF5),
        hex(0x83D4DD),
        hex(0xF0F6FB),
    ],
};

/// 「Winc 浅滩」：「Winc 潜流」的浅色版，淡蓝白底，湖青强调色。
///
/// 语法色的分工与「Winc 潜流」相同，按浅色底压暗。
pub static WINC_SHOAL: Palette = Palette::build(WINC_SHOAL_TOKENS);

pub(super) const WINC_SHOAL_TOKENS: Tokens = Tokens {
    dark: false,
    frame: hex(0xDFE8ED),
    card: hex(0xF5F9FC),
    popup: hex(0xFCFEFF),
    text: hex(0x1E2529),
    text_muted: hex(0x545C60),
    text_dim: hex(0x949DA1),
    accent: hex(0x016F82),
    accent_fill: hex(0x067F94),
    selection: hex(0xC2E1E9),
    gutter: [hex(0x9DA6AB), hex(0x52595E)],
    error: hex(0xA8353A),
    warning: hex(0x805C03),
    git: [
        hex(0x3464A0),
        hex(0x1F744F),
        hex(0xA43D29),
        hex(0x87458B),
        hex(0x99415A),
    ],
    diff: [None; 3],
    syntax_extra: [None; EXTRA_SYNTAX_COUNT],
    tinted_tab: true,
    tinted_rows: true,
    syntax: [
        hex(0x1E2529),
        hex(0x215DB3),
        hex(0x03696E),
        hex(0x216C42),
        hex(0xA8372E),
        hex(0x697276),
        hex(0x045C82),
        hex(0x7E581B),
        hex(0x62559B),
        hex(0x215DB3),
    ],
    ansi: [
        hex(0x282F33),
        hex(0xA74543),
        hex(0x317A45),
        hex(0x856302),
        hex(0x346AAC),
        hex(0x875093),
        hex(0x1E767F),
        hex(0x626A6F),
        hex(0x4F575B),
        hex(0xBE5A56),
        hex(0x478F59),
        hex(0x9B771F),
        hex(0x497FC3),
        hex(0x9C64A9),
        hex(0x388B94),
        hex(0xB0B9BE),
    ],
};
