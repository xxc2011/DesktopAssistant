use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    REG_VALUE_TYPE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn argb(a: u8, r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    pub fn from_hex(hex: &str) -> Option<Self> {
        let s = hex.trim().trim_start_matches('#');
        match s.len() {
            6 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                Some(Self::rgb(r, g, b))
            }
            8 => {
                let a = u8::from_str_radix(&s[0..2], 16).ok()?;
                let r = u8::from_str_radix(&s[2..4], 16).ok()?;
                let g = u8::from_str_radix(&s[4..6], 16).ok()?;
                let b = u8::from_str_radix(&s[6..8], 16).ok()?;
                Some(Self::argb(a, r, g, b))
            }
            _ => None,
        }
    }

    pub fn to_hex_rgb(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn to_f32_rgba(self) -> (f32, f32, f32, f32) {
        (
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a as f32 / 255.0,
        )
    }

    pub fn to_colorref(self) -> u32 {
        (self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }
}

pub fn mix(a: Rgba, b: Rgba, t: f64) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u8, y: u8| -> u8 {
        ((x as f64) + ((y as f64) - (x as f64)) * t).round().clamp(0.0, 255.0) as u8
    };
    Rgba {
        r: lerp(a.r, b.r),
        g: lerp(a.g, b.g),
        b: lerp(a.b, b.b),
        a: lerp(a.a, b.a),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ThemePreset {
    pub id: &'static str,
    pub name: &'static str,
    pub style_tag: &'static str,
    pub grid_opacity: i32,
    pub todo_opacity: i32,
    pub note_opacity: i32,
    pub corner_radius: i32,
    pub is_transparent_default: bool,
    pub swatch_bg: Rgba,
    pub swatch_border: Rgba,
    pub swatch_accent: Rgba,
    pub wallpaper_tip: &'static str,
}

pub const PRESETS: &[ThemePreset] = &[
    ThemePreset {
        id: "system",
        name: "默认 · 全透明无界（跟随系统）",
        style_tag: "无界通透",
        grid_opacity: 0,
        todo_opacity: 0,
        note_opacity: 0,
        corner_radius: 8,
        is_transparent_default: true,
        swatch_bg: Rgba::argb(40, 255, 255, 255),
        swatch_border: Rgba::rgb(0x94, 0xA3, 0xB8),
        swatch_accent: Rgba::rgb(0x3B, 0x82, 0xF6),
        wallpaper_tip: "百搭任意壁纸（最大化展示壁纸原貌）",
    },
    ThemePreset {
        id: "frost_glass",
        name: "冰晶琉璃 · 浅磨砂冷白（配晴空/明亮壁纸）",
        style_tag: "通透冷白玻璃",
        grid_opacity: 62,
        todo_opacity: 68,
        note_opacity: 82,
        corner_radius: 12,
        is_transparent_default: false,
        swatch_bg: Rgba::rgb(0xF2, 0xF7, 0xFC),
        swatch_border: Rgba::rgb(0xB8, 0xD0, 0xE8),
        swatch_accent: Rgba::rgb(0x25, 0x63, 0xEB),
        wallpaper_tip: "蓝天白云、晴朗风景、海岸雪景、浅色插画壁纸",
    },
    ThemePreset {
        id: "obsidian_night",
        name: "黑曜深海 · 极夜半透黑（配星空/夜景壁纸）",
        style_tag: "极夜半透炭黑",
        grid_opacity: 72,
        todo_opacity: 76,
        note_opacity: 84,
        corner_radius: 10,
        is_transparent_default: false,
        swatch_bg: Rgba::rgb(0x10, 0x17, 0x26),
        swatch_border: Rgba::rgb(0x2A, 0x3B, 0x58),
        swatch_accent: Rgba::rgb(0x38, 0xBD, 0xF8),
        wallpaper_tip: "夜景星空、暗调摄影、高对比风景与纹理复杂壁纸",
    },
    ThemePreset {
        id: "morandi_sage",
        name: "青岚松雾 · 莫兰迪护眼绿（配森林/山水壁纸）",
        style_tag: "东方低饱和护眼",
        grid_opacity: 70,
        todo_opacity: 74,
        note_opacity: 86,
        corner_radius: 10,
        is_transparent_default: false,
        swatch_bg: Rgba::rgb(0xED, 0xF2, 0xEE),
        swatch_border: Rgba::rgb(0xBF, 0xD0, 0xC3),
        swatch_accent: Rgba::rgb(0x2E, 0x7D, 0x6B),
        wallpaper_tip: "森林山峦、自然风光、植物摄影、护眼青绿壁纸",
    },
    ThemePreset {
        id: "warm_latte",
        name: "暖杏茶雾 · 奶油羊皮暖棕（配日落/复古壁纸）",
        style_tag: "奶油羊皮琥珀",
        grid_opacity: 74,
        todo_opacity: 78,
        note_opacity: 88,
        corner_radius: 10,
        is_transparent_default: false,
        swatch_bg: Rgba::rgb(0xF8, 0xF2, 0xE9),
        swatch_border: Rgba::rgb(0xDA, 0xC9, 0xB4),
        swatch_accent: Rgba::rgb(0xC2, 0x65, 0x28),
        wallpaper_tip: "日落晚霞、暖阳建筑、木质桌面、胶片复古壁纸",
    },
    ThemePreset {
        id: "sakura_mist",
        name: "樱雾流霞 · 柔粉微醺玫瑰（配晚霞/花海壁纸）",
        style_tag: "轻柔樱灰玫瑰",
        grid_opacity: 66,
        todo_opacity: 70,
        note_opacity: 84,
        corner_radius: 12,
        is_transparent_default: false,
        swatch_bg: Rgba::rgb(0xFA, 0xF2, 0xF5),
        swatch_border: Rgba::rgb(0xE3, 0xC6, 0xD2),
        swatch_accent: Rgba::rgb(0xCC, 0x44, 0x72),
        wallpaper_tip: "朝霞云海、粉紫日落、花海摄影、日系柔和壁纸",
    },
    ThemePreset {
        id: "nordic_slate",
        name: "北欧峡湾 · 冷调靛灰极光（配雪山/极简壁纸）",
        style_tag: "极简蓝灰极光",
        grid_opacity: 74,
        todo_opacity: 78,
        note_opacity: 85,
        corner_radius: 8,
        is_transparent_default: false,
        swatch_bg: Rgba::rgb(0x22, 0x29, 0x38),
        swatch_border: Rgba::rgb(0x3A, 0x48, 0x61),
        swatch_accent: Rgba::rgb(0x5E, 0xEA, 0xD4),
        wallpaper_tip: "雪山冰川、极简几何、冷调海洋与深蓝风景壁纸",
    },
    ThemePreset {
        id: "cyber_dusk",
        name: "暮光紫霓 · 暗夜丝绒流光（配赛博/紫霞壁纸）",
        style_tag: "紫靛丝绒微光",
        grid_opacity: 70,
        todo_opacity: 74,
        note_opacity: 84,
        corner_radius: 11,
        is_transparent_default: false,
        swatch_bg: Rgba::rgb(0x1B, 0x17, 0x2B),
        swatch_border: Rgba::rgb(0x3E, 0x33, 0x61),
        swatch_accent: Rgba::rgb(0xC0, 0x84, 0xFC),
        wallpaper_tip: "赛博朋克、霓虹都市、紫霞暮色、科幻星空壁纸",
    },
    ThemePreset {
        id: "light",
        name: "纯净浅色 · 经典极简白",
        style_tag: "经典洁白卡片",
        grid_opacity: 78,
        todo_opacity: 82,
        note_opacity: 90,
        corner_radius: 8,
        is_transparent_default: false,
        swatch_bg: Rgba::rgb(0xFF, 0xFF, 0xFF),
        swatch_border: Rgba::rgb(0xDC, 0xE3, 0xED),
        swatch_accent: Rgba::rgb(0x3B, 0x82, 0xF6),
        wallpaper_tip: "浅色极简、明亮办公壁纸",
    },
    ThemePreset {
        id: "dark",
        name: "经典深色 · 沉稳午夜蓝",
        style_tag: "经典沉稳深蓝",
        grid_opacity: 80,
        todo_opacity: 84,
        note_opacity: 88,
        corner_radius: 8,
        is_transparent_default: false,
        swatch_bg: Rgba::rgb(0x1B, 0x29, 0x40),
        swatch_border: Rgba::rgb(0x33, 0x40, 0x5A),
        swatch_accent: Rgba::rgb(0x3B, 0x82, 0xF6),
        wallpaper_tip: "深色壁纸、夜间办公环境",
    },
];

pub fn is_valid_theme(id: &str) -> bool {
    PRESETS.iter().any(|p| p.id.eq_ignore_ascii_case(id))
}

pub fn find_preset(id: &str) -> &'static ThemePreset {
    PRESETS
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(id))
        .unwrap_or(&PRESETS[0])
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub is_dark: bool,
    pub accent: Rgba,
    pub accent_text: Rgba,
    pub text: Rgba,
    pub text_body: Rgba,
    pub text_sub: Rgba,
    pub panel_bg: Rgba,
    pub panel_sub: Rgba,
    pub panel_border: Rgba,
    pub divider: Rgba,
    pub border_clear: Rgba,
    pub row_hover: Rgba,
    pub success: Rgba,
    pub danger: Rgba,
}

impl Palette {
    pub fn light() -> Self {
        Self {
            is_dark: false,
            accent: Rgba::rgb(0x3B, 0x82, 0xF6),
            accent_text: Rgba::rgb(0x25, 0x63, 0xEB),
            text: Rgba::rgb(0x1B, 0x24, 0x30),
            text_body: Rgba::rgb(0x2F, 0x3A, 0x4A),
            text_sub: Rgba::rgb(0x6B, 0x76, 0x88),
            panel_bg: Rgba::rgb(0xFF, 0xFF, 0xFF),
            panel_sub: Rgba::rgb(0xF6, 0xF8, 0xFC),
            panel_border: Rgba::rgb(0xE3, 0xE8, 0xEF),
            divider: Rgba::rgb(0xDC, 0xE3, 0xED),
            border_clear: Rgba::argb(90, 120, 128, 140),
            row_hover: Rgba::rgb(0xF1, 0xF5, 0xFB),
            success: Rgba::rgb(0x1E, 0x9E, 0x62),
            danger: Rgba::rgb(0xB4, 0x53, 0x09),
        }
    }

    pub fn dark() -> Self {
        Self {
            is_dark: true,
            accent: Rgba::rgb(0x3B, 0x82, 0xF6),
            accent_text: Rgba::rgb(0x93, 0xBE, 0xFB),
            text: Rgba::rgb(0xED, 0xF2, 0xFA),
            text_body: Rgba::rgb(0xC7, 0xD2, 0xE3),
            text_sub: Rgba::rgb(0x97, 0xA5, 0xBC),
            panel_bg: Rgba::rgb(0x1B, 0x29, 0x40),
            panel_sub: Rgba::rgb(0x11, 0x1C, 0x2E),
            panel_border: Rgba::rgb(0x33, 0x40, 0x5A),
            divider: Rgba::rgb(0x33, 0x40, 0x5A),
            border_clear: Rgba::argb(90, 150, 160, 175),
            row_hover: Rgba::rgb(0x2A, 0x44, 0x68),
            success: Rgba::rgb(0x1E, 0x9E, 0x62),
            danger: Rgba::rgb(0xE9, 0xA2, 0x3B),
        }
    }

    pub fn for_theme(mode: &str) -> Self {
        match mode.to_ascii_lowercase().as_str() {
            "light" => Self::light(),
            "dark" => Self::dark(),
            "frost_glass" => Self {
                is_dark: false,
                accent: Rgba::rgb(0x25, 0x63, 0xEB),
                accent_text: Rgba::rgb(0x1D, 0x4E, 0xD8),
                text: Rgba::rgb(0x12, 0x23, 0x38),
                text_body: Rgba::rgb(0x1E, 0x33, 0x4B),
                text_sub: Rgba::rgb(0x5A, 0x71, 0x8C),
                panel_bg: Rgba::rgb(0xF2, 0xF7, 0xFC),
                panel_sub: Rgba::rgb(0xE6, 0xEF, 0xF9),
                panel_border: Rgba::rgb(0xC7, 0xDA, 0xF0),
                divider: Rgba::rgb(0xC2, 0xD6, 0xEC),
                border_clear: Rgba::argb(155, 255, 255, 255),
                row_hover: Rgba::rgb(0xDF, 0xEC, 0xFA),
                success: Rgba::rgb(0x15, 0x80, 0x3D),
                danger: Rgba::rgb(0xB4, 0x53, 0x09),
            },
            "obsidian_night" => Self {
                is_dark: true,
                accent: Rgba::rgb(0x02, 0x84, 0xC7),
                accent_text: Rgba::rgb(0x38, 0xBD, 0xF8),
                text: Rgba::rgb(0xF0, 0xF6, 0xFC),
                text_body: Rgba::rgb(0xD5, 0xE1, 0xF0),
                text_sub: Rgba::rgb(0x8B, 0xA1, 0xBE),
                panel_bg: Rgba::rgb(0x10, 0x17, 0x26),
                panel_sub: Rgba::rgb(0x0B, 0x11, 0x1D),
                panel_border: Rgba::rgb(0x26, 0x36, 0x52),
                divider: Rgba::rgb(0x28, 0x39, 0x56),
                border_clear: Rgba::argb(110, 148, 192, 238),
                row_hover: Rgba::rgb(0x1C, 0x29, 0x40),
                success: Rgba::rgb(0x22, 0xC5, 0x5E),
                danger: Rgba::rgb(0xF5, 0x9E, 0x0B),
            },
            "morandi_sage" => Self {
                is_dark: false,
                accent: Rgba::rgb(0x2E, 0x7D, 0x6B),
                accent_text: Rgba::rgb(0x21, 0x63, 0x54),
                text: Rgba::rgb(0x1A, 0x2B, 0x24),
                text_body: Rgba::rgb(0x29, 0x3E, 0x35),
                text_sub: Rgba::rgb(0x5D, 0x73, 0x68),
                panel_bg: Rgba::rgb(0xED, 0xF2, 0xEE),
                panel_sub: Rgba::rgb(0xE1, 0xE9, 0xE3),
                panel_border: Rgba::rgb(0xC2, 0xD2, 0xC6),
                divider: Rgba::rgb(0xBC, 0xCE, 0xC0),
                border_clear: Rgba::argb(145, 165, 190, 174),
                row_hover: Rgba::rgb(0xD8, 0xE4, 0xDC),
                success: Rgba::rgb(0x25, 0x7A, 0x56),
                danger: Rgba::rgb(0xB4, 0x53, 0x09),
            },
            "warm_latte" => Self {
                is_dark: false,
                accent: Rgba::rgb(0xC2, 0x65, 0x28),
                accent_text: Rgba::rgb(0xA3, 0x4E, 0x18),
                text: Rgba::rgb(0x2D, 0x21, 0x18),
                text_body: Rgba::rgb(0x42, 0x33, 0x27),
                text_sub: Rgba::rgb(0x7C, 0x69, 0x58),
                panel_bg: Rgba::rgb(0xF8, 0xF2, 0xE9),
                panel_sub: Rgba::rgb(0xEF, 0xE6, 0xD8),
                panel_border: Rgba::rgb(0xDE, 0xCD, 0xB8),
                divider: Rgba::rgb(0xD8, 0xC6, 0xB0),
                border_clear: Rgba::argb(145, 214, 190, 160),
                row_hover: Rgba::rgb(0xEA, 0xE0, 0xD0),
                success: Rgba::rgb(0x2F, 0x7D, 0x4E),
                danger: Rgba::rgb(0xB9, 0x1C, 0x1C),
            },
            "sakura_mist" => Self {
                is_dark: false,
                accent: Rgba::rgb(0xCC, 0x44, 0x72),
                accent_text: Rgba::rgb(0xB0, 0x30, 0x5C),
                text: Rgba::rgb(0x2E, 0x1A, 0x24),
                text_body: Rgba::rgb(0x45, 0x2A, 0x38),
                text_sub: Rgba::rgb(0x83, 0x63, 0x73),
                panel_bg: Rgba::rgb(0xFA, 0xF2, 0xF5),
                panel_sub: Rgba::rgb(0xF2, 0xE5, 0xEB),
                panel_border: Rgba::rgb(0xE3, 0xC8, 0xD4),
                divider: Rgba::rgb(0xDF, 0xC1, 0xCE),
                border_clear: Rgba::argb(150, 240, 206, 220),
                row_hover: Rgba::rgb(0xEE, 0xDC, 0xE5),
                success: Rgba::rgb(0x1F, 0x8A, 0x5B),
                danger: Rgba::rgb(0xB4, 0x53, 0x09),
            },
            "nordic_slate" => Self {
                is_dark: true,
                accent: Rgba::rgb(0x0D, 0x94, 0x88),
                accent_text: Rgba::rgb(0x5E, 0xEA, 0xD4),
                text: Rgba::rgb(0xEC, 0xEF, 0xF4),
                text_body: Rgba::rgb(0xD4, 0xDC, 0xE8),
                text_sub: Rgba::rgb(0x95, 0xA4, 0xBC),
                panel_bg: Rgba::rgb(0x22, 0x29, 0x38),
                panel_sub: Rgba::rgb(0x1A, 0x20, 0x2D),
                panel_border: Rgba::rgb(0x3A, 0x47, 0x60),
                divider: Rgba::rgb(0x3B, 0x48, 0x61),
                border_clear: Rgba::argb(110, 165, 196, 224),
                row_hover: Rgba::rgb(0x2E, 0x38, 0x4D),
                success: Rgba::rgb(0x34, 0xD3, 0x99),
                danger: Rgba::rgb(0xFB, 0xBF, 0x24),
            },
            "cyber_dusk" => Self {
                is_dark: true,
                accent: Rgba::rgb(0x7C, 0x3A, 0xED),
                accent_text: Rgba::rgb(0xC0, 0x84, 0xFC),
                text: Rgba::rgb(0xF3, 0xEE, 0xFF),
                text_body: Rgba::rgb(0xDD, 0xD4, 0xF5),
                text_sub: Rgba::rgb(0x9E, 0x92, 0xBF),
                panel_bg: Rgba::rgb(0x1B, 0x17, 0x2B),
                panel_sub: Rgba::rgb(0x13, 0x10, 0x20),
                panel_border: Rgba::rgb(0x3C, 0x31, 0x5E),
                divider: Rgba::rgb(0x3F, 0x34, 0x62),
                border_clear: Rgba::argb(120, 188, 158, 244),
                row_hover: Rgba::rgb(0x2A, 0x23, 0x44),
                success: Rgba::rgb(0x34, 0xD3, 0x99),
                danger: Rgba::rgb(0xF5, 0x9E, 0x0B),
            },
            _ => {
                if system_uses_dark_theme() {
                    Self::dark()
                } else {
                    Self::light()
                }
            }
        }
    }
}

pub fn system_uses_dark_theme() -> bool {
    unsafe {
        let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
            .encode_utf16()
            .collect();
        let val_name: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut data: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut kind = REG_VALUE_TYPE::default();
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            Some(&mut kind),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        ok && kind == REG_DWORD && data == 0
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AdaptiveColors {
    pub fg: Rgba,
    pub glow: Rgba,
    pub sub: Rgba,
}

impl AdaptiveColors {
    pub const FALLBACK_LIGHT: Self = Self {
        fg: Rgba::rgb(0x14, 0x1A, 0x22),
        glow: Rgba::argb(140, 255, 255, 255),
        sub: Rgba::rgb(0x3A, 0x45, 0x52),
    };

    pub const FALLBACK_DARK: Self = Self {
        fg: Rgba::rgb(0xF2, 0xF6, 0xFB),
        glow: Rgba::argb(205, 0, 0, 0),
        sub: Rgba::rgb(0xD5, 0xDE, 0xEA),
    };

    pub fn for_luma(luma: f64) -> Option<Self> {
        if luma < 0.0 {
            return None;
        }
        if luma >= 0.72 {
            Some(Self {
                fg: Rgba::rgb(0x14, 0x1A, 0x22),
                glow: Rgba::argb(140, 255, 255, 255),
                sub: Rgba::rgb(0x39, 0x42, 0x4E),
            })
        } else if luma >= 0.36 {
            Some(Self {
                fg: Rgba::rgb(0xF2, 0xF6, 0xFB),
                glow: Rgba::argb(215, 0, 0, 0),
                sub: Rgba::rgb(0xDC, 0xE4, 0xEF),
            })
        } else {
            Some(Self {
                fg: Rgba::rgb(0xF2, 0xF6, 0xFB),
                glow: Rgba::argb(205, 0, 0, 0),
                sub: Rgba::rgb(0xD5, 0xDE, 0xEA),
            })
        }
    }

    pub fn resolve(luma: f64, palette: &Palette) -> Self {
        Self::for_luma(luma).unwrap_or(if palette.is_dark {
            Self::FALLBACK_DARK
        } else {
            Self::FALLBACK_LIGHT
        })
    }
}
