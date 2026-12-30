use eframe::egui::{Color32, FontData, FontDefinitions, FontFamily, FontId};

pub struct Theme {
    pub surface: Color32,
    pub well: Color32,
    pub line: Color32,
    pub grid: Color32,
    pub ink: Color32,
    pub ink2: Color32,
    pub ink3: Color32,
    /// Only for things Ngboom is changing right now.
    pub accent: Color32,
    pub on_accent: Color32,
}

const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

pub static LIGHT: Theme = Theme {
    surface: hex(0xffffff),
    well: hex(0xf1f2f4),
    line: hex(0xdfe2e6),
    grid: hex(0xd5d9de),
    ink: hex(0x16181c),
    ink2: hex(0x565c66),
    ink3: hex(0x7c838d),
    accent: hex(0xc2410c),
    on_accent: hex(0xffffff),
};

pub static DARK: Theme = Theme {
    surface: hex(0x22252a),
    well: hex(0x191b1f),
    line: hex(0x353a41),
    grid: hex(0x3a3f47),
    ink: hex(0xeceef1),
    ink2: hex(0xa7adb7),
    ink3: hex(0x7a818c),
    accent: hex(0xfb923c),
    on_accent: hex(0x1b1205),
};

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}
/// Has only the letters of "ngboom".
pub fn name(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("name".into()))
}

pub fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::empty();
    let files: [(&str, &'static [u8], &[FontFamily]); 4] = [
        (
            "medium",
            include_bytes!("../fonts/Inter-Medium.ttf"),
            &[FontFamily::Proportional, FontFamily::Monospace],
        ),
        (
            "semibold",
            include_bytes!("../fonts/Inter-SemiBold.ttf"),
            &[FontFamily::Name("semibold".into())],
        ),
        (
            "bold",
            include_bytes!("../fonts/Inter-Bold.ttf"),
            &[FontFamily::Name("bold".into())],
        ),
        (
            "name",
            include_bytes!("../fonts/Name.ttf"),
            &[FontFamily::Name("name".into())],
        ),
    ];
    for (name, data, families) in files {
        fonts
            .font_data
            .insert(name.into(), FontData::from_static(data).into());
        for family in families {
            fonts.families.insert(family.clone(), vec![name.into()]);
        }
    }
    fonts
}
