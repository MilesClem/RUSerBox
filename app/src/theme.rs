//! Gruvbox display colors shared by application chrome and terminal rendering.

use ruserbox_terminal::Color;

mod palettes {
    // Semantic Gruvbox and Gruvbox Material palettes for RUSerBox.
    // See THIRD_PARTY_NOTICES.md.

    use super::{Accent, Brightness, Contrast, Family, Rgb, Surfaces, rgb};

    // Canonical anchors in upstream order: red, orange, yellow, green, aqua, blue, purple.
    pub(super) fn anchors(family: Family, brightness: Brightness) -> [Rgb; 7] {
        match (family, brightness) {
            (Family::Gruvbox, Brightness::Dark) => [
                0xfb_49_34, 0xfe_80_19, 0xfa_bd_2f, 0xb8_bb_26, 0x8e_c0_7c, 0x83_a5_98, 0xd3_86_9b,
            ],
            (Family::Gruvbox, Brightness::Light) => [
                0x9d_00_06, 0xaf_3a_03, 0xb5_76_14, 0x79_74_0e, 0x42_7b_58, 0x07_66_78, 0x8f_3f_71,
            ],
            (Family::Material, Brightness::Dark) => [
                0xea_69_62, 0xe7_8a_4e, 0xd8_a6_57, 0xa9_b6_65, 0x89_b4_82, 0x7d_ae_a3, 0xd3_86_9b,
            ],
            (Family::Material, Brightness::Light) => [
                0xc1_4a_4a, 0xc3_5e_0a, 0xb4_71_09, 0x6c_78_2e, 0x4c_7a_5d, 0x45_70_7a, 0x94_5e_80,
            ],
        }
        .map(rgb)
    }

    pub(super) fn surfaces(
        family: Family,
        contrast: Contrast,
        accent: Accent,
        brightness: Brightness,
    ) -> Surfaces {
        use {Accent::*, Brightness::*, Contrast::*, Family::*};
        match (family, contrast, brightness) {
            (Gruvbox, _, Light) => Surfaces {
                canvas: rgb(0xfb_f1_c7),
                panel: rgb(0xeb_db_b2),
                elevated: rgb(0xe0_d0_aa),
                border: rgb(0x5d_54_4a),
                foreground: rgb(0x3c_38_36),
                muted: rgb(0x50_49_45),
                accent: match accent {
                    Green => rgb(0x50_4d_09),
                    Blue => rgb(0x06_51_5f),
                },
                on_accent: rgb(0xfb_f1_c7),
                selection: match accent {
                    Green => rgb(0xe5_dc_a8),
                    Blue => rgb(0xd2_d9_ba),
                },
            },
            (Gruvbox, _, Dark) => Surfaces {
                canvas: rgb(0x28_28_28),
                panel: rgb(0x3c_38_36),
                elevated: rgb(0x46_40_3e),
                border: rgb(0xba_b1_a7),
                foreground: rgb(0xeb_db_b2),
                muted: rgb(0xd5_c4_a1),
                accent: match accent {
                    Green => rgb(0xdc_dd_92),
                    Blue => rgb(0xcd_db_d6),
                },
                on_accent: rgb(0x14_16_17),
                selection: match accent {
                    Green => rgb(0x45_45_28),
                    Blue => rgb(0x3a_41_3e),
                },
            },
            (Material, Hard, Light) => Surfaces {
                canvas: rgb(0xf9_f5_d7),
                panel: rgb(0xf3_ea_c7),
                elevated: rgb(0xf2_e5_bc),
                border: rgb(0x6b_60_55),
                foreground: rgb(0x65_47_35),
                muted: rgb(0x4f_38_29),
                accent: match accent {
                    Green => rgb(0x45_4d_1d),
                    Blue => rgb(0x30_4d_54),
                },
                on_accent: rgb(0xfb_f1_c7),
                selection: match accent {
                    Green => rgb(0xdd_e5_c2),
                    Blue => rgb(0xd9_e1_cc),
                },
            },
            (Material, Hard, Dark) => Surfaces {
                canvas: rgb(0x1d_20_21),
                panel: rgb(0x32_30_2f),
                elevated: rgb(0x3c_38_36),
                border: rgb(0xb1_a6_9b),
                foreground: rgb(0xd4_be_98),
                muted: rgb(0xdd_c7_a1),
                accent: match accent {
                    Green => rgb(0xdd_e3_c3),
                    Blue => rgb(0xd2_e3_df),
                },
                on_accent: rgb(0x14_16_17),
                selection: match accent {
                    Green => rgb(0x33_3e_34),
                    Blue => rgb(0x2e_3b_3b),
                },
            },
            (Material, Medium, Light) => Surfaces {
                canvas: rgb(0xfb_f1_c7),
                panel: rgb(0xf2_e5_bc),
                elevated: rgb(0xee_e0_b7),
                border: rgb(0x68_5d_52),
                foreground: rgb(0x65_47_35),
                muted: rgb(0x4f_38_29),
                accent: match accent {
                    Green => rgb(0x45_4d_1d),
                    Blue => rgb(0x30_4d_54),
                },
                on_accent: rgb(0xfb_f1_c7),
                selection: match accent {
                    Green => rgb(0xde_e2_b6),
                    Blue => rgb(0xda_de_c0),
                },
            },
            (Material, Medium, Dark) => Surfaces {
                canvas: rgb(0x28_28_28),
                panel: rgb(0x3a_37_35),
                elevated: rgb(0x45_40_3d),
                border: rgb(0xba_b1_a7),
                foreground: rgb(0xd4_be_98),
                muted: rgb(0xdd_c7_a1),
                accent: match accent {
                    Green => rgb(0xdd_e3_c3),
                    Blue => rgb(0xd2_e3_df),
                },
                on_accent: rgb(0x14_16_17),
                selection: match accent {
                    Green => rgb(0x3b_44_39),
                    Blue => rgb(0x37_41_41),
                },
            },
            (Material, Soft, Light) => Surfaces {
                canvas: rgb(0xf2_e5_bc),
                panel: rgb(0xeb_db_b2),
                elevated: rgb(0xe6_d5_ae),
                border: rgb(0x60_56_4d),
                foreground: rgb(0x65_47_35),
                muted: rgb(0x4f_38_29),
                accent: match accent {
                    Green => rgb(0x45_4d_1d),
                    Blue => rgb(0x30_4d_54),
                },
                on_accent: rgb(0xfb_f1_c7),
                selection: match accent {
                    Green => rgb(0xd7_d9_ae),
                    Blue => rgb(0xd3_d5_b8),
                },
            },
            (Material, Soft, Dark) => Surfaces {
                canvas: rgb(0x32_30_2f),
                panel: rgb(0x46_41_3e),
                elevated: rgb(0x50_49_45),
                border: rgb(0xc6_bf_b7),
                foreground: rgb(0xd4_be_98),
                muted: rgb(0xdd_c7_a1),
                accent: match accent {
                    Green => rgb(0xdd_e3_c3),
                    Blue => rgb(0xd2_e3_df),
                },
                on_accent: rgb(0x14_16_17),
                selection: match accent {
                    Green => rgb(0x42_4a_3e),
                    Blue => rgb(0x40_49_46),
                },
            },
        }
    }
}

pub type Rgb = [u8; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Brightness {
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    System,
    Light,
    Dark,
}

impl Mode {
    pub fn resolve(self, system: Brightness) -> Brightness {
        match self {
            Self::System => system,
            Self::Light => Brightness::Light,
            Self::Dark => Brightness::Dark,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Family {
    Gruvbox,
    #[default]
    Material,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Contrast {
    Hard,
    #[default]
    Medium,
    Soft,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Accent {
    Green,
    #[default]
    Blue,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Theme {
    pub mode: Mode,
    pub family: Family,
    pub contrast: Contrast,
    pub accent: Accent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Surfaces {
    pub canvas: Rgb,
    pub panel: Rgb,
    pub elevated: Rgb,
    pub border: Rgb,
    pub foreground: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub on_accent: Rgb,
    pub selection: Rgb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusColors {
    pub success: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    pub info: Rgb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChartColors {
    pub cpu: Rgb,
    pub memory: Rgb,
    pub disk_read: Rgb,
    pub disk_write: Rgb,
    pub download: Rgb,
    pub upload: Rgb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub brightness: Brightness,
    pub surfaces: Surfaces,
    pub status: StatusColors,
    pub charts: ChartColors,
    pub ansi: [Rgb; 16],
}

impl Theme {
    pub fn resolve(self, system: Brightness) -> Palette {
        let brightness = self.mode.resolve(system);
        let surfaces = palettes::surfaces(self.family, self.contrast, self.accent, brightness);
        let [red, orange, yellow, green, aqua, blue, purple] =
            palettes::anchors(self.family, brightness);
        let (cpu, download) = match self.accent {
            Accent::Green => (green, blue),
            Accent::Blue => (blue, green),
        };
        let bright = [red, green, yellow, blue, purple, aqua];
        let normal = match self.family {
            Family::Gruvbox => [
                0xcc_24_1d, 0x98_97_1a, 0xd7_99_21, 0x45_85_88, 0xb1_62_86, 0x68_9d_6a,
            ]
            .map(rgb),
            Family::Material => bright,
        };
        let [black, white, bright_white] = match brightness {
            Brightness::Dark => [0x28_28_28, 0xa8_99_84, 0xeb_db_b2],
            Brightness::Light => [0xfb_f1_c7, 0x7c6f64, 0x3c_38_36],
        }
        .map(rgb);
        let mut ansi = [black; 16];
        ansi[1..7].copy_from_slice(&normal);
        ansi[7] = white;
        ansi[8] = rgb(0x92_83_74);
        ansi[9..15].copy_from_slice(&bright);
        ansi[15] = bright_white;
        Palette {
            brightness,
            surfaces,
            status: StatusColors {
                success: green,
                warning: yellow,
                error: red,
                info: blue,
            },
            charts: ChartColors {
                cpu,
                memory: purple,
                disk_read: aqua,
                disk_write: yellow,
                download,
                upload: orange,
            },
            ansi,
        }
    }
}

impl Palette {
    pub fn terminal_colors(&self, foreground: Color, background: Color) -> (Rgb, Rgb) {
        (
            self.terminal_color(foreground, self.surfaces.foreground),
            self.terminal_color(background, self.surfaces.canvas),
        )
    }

    fn terminal_color(&self, color: Color, default: Rgb) -> Rgb {
        match color {
            Color::Default => default,
            Color::Rgb(red, green, blue) => [red, green, blue],
            Color::Indexed(index @ 0..=15) => self.ansi[usize::from(index)],
            Color::Indexed(index @ 16..=231) => {
                let index = index - 16;
                const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
                [index / 36, index / 6 % 6, index % 6].map(|level| LEVELS[usize::from(level)])
            }
            Color::Indexed(index) => [8 + 10 * (index - 232); 3],
        }
    }
}

const fn rgb(hex: u32) -> Rgb {
    let [_, r, g, b] = hex.to_be_bytes();
    [r, g, b]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_variants_and_system_mode_select_expected_surfaces() {
        for (family, contrast, expected_light, expected_dark) in [
            (Family::Gruvbox, Contrast::Medium, 0xfb_f1_c7, 0x28_28_28),
            (Family::Gruvbox, Contrast::Hard, 0xfb_f1_c7, 0x28_28_28),
            (Family::Gruvbox, Contrast::Soft, 0xfb_f1_c7, 0x28_28_28),
            (Family::Material, Contrast::Medium, 0xfb_f1_c7, 0x28_28_28),
            (Family::Material, Contrast::Hard, 0xf9_f5_d7, 0x1d_20_21),
            (Family::Material, Contrast::Soft, 0xf2_e5_bc, 0x32_30_2f),
        ] {
            for accent in [Accent::Green, Accent::Blue] {
                let theme = Theme {
                    family,
                    contrast,
                    accent,
                    ..Theme::default()
                };
                assert_eq!(
                    theme.resolve(Brightness::Dark).surfaces.canvas,
                    rgb(expected_dark)
                );
                let light = theme.resolve(Brightness::Light);
                assert_eq!(light.surfaces.canvas, rgb(expected_light));
                assert_eq!(
                    Theme {
                        mode: Mode::Light,
                        ..theme
                    }
                    .resolve(Brightness::Dark),
                    light
                );
                assert_eq!(
                    Theme {
                        mode: Mode::Dark,
                        ..theme
                    }
                    .resolve(Brightness::Light),
                    theme.resolve(Brightness::Dark)
                );
            }
        }
    }

    #[test]
    fn chart_accent_uses_the_canonical_anchor() {
        let blue = Theme::default().resolve(Brightness::Dark);
        let green = Theme {
            accent: Accent::Green,
            ..Theme::default()
        }
        .resolve(Brightness::Dark);
        assert_eq!(blue.charts.cpu, rgb(0x7d_ae_a3));
        assert_eq!(blue.charts.cpu, green.charts.download);
        assert_eq!(green.charts.cpu, blue.charts.download);
        assert_eq!(blue.ansi, green.ansi);
        assert_eq!(blue.surfaces.accent, rgb(0xd2_e3_df));
        assert_eq!(green.surfaces.accent, rgb(0xdd_e3_c3));
    }

    #[test]
    fn terminal_preserves_true_color_and_the_extended_ansi_range() {
        let classic = Theme {
            family: Family::Gruvbox,
            ..Theme::default()
        }
        .resolve(Brightness::Dark);
        assert_eq!(classic.ansi[1], rgb(0xcc_24_1d));
        assert_eq!(classic.ansi[9], rgb(0xfb_49_34));
        assert_eq!(
            classic.terminal_colors(Color::Default, Color::Default),
            (rgb(0xeb_db_b2), rgb(0x28_28_28))
        );
        assert_eq!(
            classic.terminal_colors(Color::Indexed(16), Color::Indexed(231)),
            ([0; 3], [255; 3])
        );
        assert_eq!(
            classic.terminal_colors(Color::Indexed(232), Color::Indexed(255)),
            ([8; 3], [238; 3])
        );
        assert_eq!(
            classic.terminal_colors(Color::Rgb(1, 2, 3), Color::Indexed(67)),
            ([1, 2, 3], [95, 135, 175])
        );
    }
}
