use egui::{Context, FontData, FontDefinitions, FontFamily, FontId, RichText, TextStyle};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

pub const SEMIBOLD_FAMILY: &str = "SemiBold";

pub fn semibold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD_FAMILY.into()))
}

pub fn semibold_text(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(semibold_font(size))
}

/// Configure crisp OS-native Sans-Serif Regular, SemiBold/Bold, and Monospace fonts
/// with graceful fallback to egui's bundled fonts when running headless or in minimal containers.
pub fn install_ui_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let mut loaded_semibold = false;

    if let Some(reg_bytes) = load_first_existing(os_regular_font_candidates()) {
        fonts.font_data.insert(
            "os_sans_regular".to_owned(),
            Arc::new(FontData::from_owned(reg_bytes)),
        );
        if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
            fam.insert(0, "os_sans_regular".to_owned());
        }
    }

    if let Some(sb_bytes) = load_first_existing(os_semibold_font_candidates()) {
        fonts.font_data.insert(
            "os_sans_semibold".to_owned(),
            Arc::new(FontData::from_owned(sb_bytes)),
        );
        let mut chain = vec!["os_sans_semibold".to_owned()];
        if let Some(prop) = fonts.families.get(&FontFamily::Proportional) {
            chain.extend(prop.iter().cloned());
        }
        fonts
            .families
            .insert(FontFamily::Name(SEMIBOLD_FAMILY.into()), chain);
        loaded_semibold = true;
    }

    if !loaded_semibold {
        let fallback = fonts
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        fonts
            .families
            .insert(FontFamily::Name(SEMIBOLD_FAMILY.into()), fallback);
    }

    if let Some(mono_bytes) = load_first_existing(os_mono_font_candidates()) {
        fonts.font_data.insert(
            "os_mono".to_owned(),
            Arc::new(FontData::from_owned(mono_bytes)),
        );
        if let Some(fam) = fonts.families.get_mut(&FontFamily::Monospace) {
            fam.insert(0, "os_mono".to_owned());
        }
    }

    ctx.set_fonts(fonts);

    // Apply balanced, modern typographic scale across all standard text styles
    let mut style = (*ctx.style()).clone();
    let mut text_styles: BTreeMap<TextStyle, FontId> = style.text_styles.clone();
    text_styles.insert(TextStyle::Heading, semibold_font(18.0));
    text_styles.insert(TextStyle::Body, FontId::new(13.5, FontFamily::Proportional));
    text_styles.insert(TextStyle::Button, semibold_font(13.0));
    text_styles.insert(
        TextStyle::Small,
        FontId::new(11.5, FontFamily::Proportional),
    );
    text_styles.insert(
        TextStyle::Monospace,
        FontId::new(12.5, FontFamily::Monospace),
    );
    style.text_styles = text_styles;
    ctx.set_style(style);
}

fn load_first_existing(paths: &[&str]) -> Option<Vec<u8>> {
    for p in paths {
        let path = Path::new(p);
        if path.is_file() {
            if let Ok(bytes) = std::fs::read(path) {
                return Some(bytes);
            }
        }
    }
    None
}

fn os_regular_font_candidates() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &[
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\arial.ttf",
        ]
    }
    #[cfg(target_os = "macos")]
    {
        &[
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
        ]
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        &[
            "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
            "/usr/share/fonts/opentype/cantarell/Cantarell-Regular.otf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ]
    }
}

fn os_semibold_font_candidates() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &[
            r"C:\Windows\Fonts\seguisb.ttf",
            r"C:\Windows\Fonts\segoeuib.ttf",
            r"C:\Windows\Fonts\arialbd.ttf",
        ]
    }
    #[cfg(target_os = "macos")]
    {
        &[
            "/System/Library/Fonts/SFNSRounded.ttf",
            "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        ]
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        &[
            "/usr/share/fonts/truetype/inter/Inter-SemiBold.ttf",
            "/usr/share/fonts/opentype/cantarell/Cantarell-Bold.otf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        ]
    }
}

fn os_mono_font_candidates() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &[
            r"C:\Windows\Fonts\consola.ttf",
            r"C:\Windows\Fonts\cascadiamono.ttf",
        ]
    }
    #[cfg(target_os = "macos")]
    {
        &["/System/Library/Fonts/Supplemental/Courier New.ttf"]
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        &["/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"]
    }
}
