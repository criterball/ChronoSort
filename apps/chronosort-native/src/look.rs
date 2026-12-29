//! Fonts, sizes and the theme for egui. The colours themselves are in `colors`.

use crate::{BOLD, bold, colors};
use egui::{FontData, FontDefinitions, FontFamily, FontId, ThemePreference, vec2};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// Fonts of Windows that can be chosen: (id, name, file, file of the bold one). They are read from the PC, never
/// shipped; the first is our own.
const FONTS: [(&str, &str, &str, &str); 6] = [
    ("", "ChronoSort (Inter)", "", ""),
    ("segoe", "Segoe UI", "segoeui.ttf", "seguisb.ttf"),
    ("verdana", "Verdana (very readable)", "verdana.ttf", "verdanab.ttf"),
    ("tahoma", "Tahoma", "tahoma.ttf", "tahomabd.ttf"),
    ("georgia", "Georgia (serif)", "georgia.ttf", "georgiab.ttf"),
    ("consolas", "Consolas (fixed width)", "consola.ttf", "consolab.ttf"),
];

fn file(name: &str) -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os("SystemRoot")?).join("Fonts").join(name);
    p.is_file().then_some(p)
}

/// The fonts this PC has.
pub fn fonts_here() -> &'static [(&'static str, &'static str)] {
    static HERE: OnceLock<Vec<(&str, &str)>> = OnceLock::new();
    HERE.get_or_init(|| {
        let here = FONTS.iter().filter(|f| f.0.is_empty() || (file(f.2).is_some() && file(f.3).is_some()));
        here.map(|f| (f.0, f.1)).collect()
    })
}

/// A plain TrueType file of a sensible size: anything else is left alone.
fn read(name: &str) -> Option<FontData> {
    let b = std::fs::read(file(name)?).ok()?;
    (b.len() > 10_000 && b.starts_with(&[0, 1, 0, 0])).then(|| FontData::from_owned(b))
}

/// The icons come first, then the chosen font, then ChronoSort's own (Inter + Tabler icons, built by
/// fonts/build_font.py and embedded in the exe), and egui's behind them.
pub fn fonts(ctx: &egui::Context, id: &str) {
    ctx.set_fonts(definitions(id));
}

fn definitions(id: &str) -> FontDefinitions {
    let mut f = FontDefinitions::default();
    let own = |b: &'static [u8]| Arc::new(FontData::from_static(b));
    f.font_data.insert("cs-icons".into(), own(include_bytes!("../fonts/ChronoSortUI-Icons.ttf")));
    f.font_data.insert("cs-ui".into(), own(include_bytes!("../fonts/ChronoSortUI-Regular.ttf")));
    f.font_data.insert("cs-ui-semibold".into(), own(include_bytes!("../fonts/ChronoSortUI-SemiBold.ttf")));
    let chosen = FONTS.iter().find(|x| x.0 == id && !id.is_empty()).and_then(|x| Some((read(x.2)?, read(x.3)?)));
    let (mut plain, mut strong) = (vec!["cs-ui".to_string()], vec!["cs-ui-semibold".to_string()]);
    if let Some((a, b)) = chosen {
        f.font_data.insert("pc".into(), Arc::new(a));
        f.font_data.insert("pc-bold".into(), Arc::new(b));
        plain.splice(0..0, ["cs-icons".into(), "pc".into()]);
        strong.splice(0..0, ["cs-icons".into(), "pc-bold".into()]);
    }
    let behind = f.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    plain.extend(behind.iter().cloned());
    strong.extend(behind);
    f.families.insert(FontFamily::Proportional, plain);
    f.families.insert(FontFamily::Name(BOLD.into()), strong);
    f
}

/// Once, when the window opens.
pub fn start(ctx: &egui::Context, theme_id: &str, font: &str) {
    fonts(ctx, font);
    apply(ctx, colors::pick(theme_id, ctx.system_theme() == Some(egui::Theme::Light), false));
}

/// Every frame: change the colours when the theme, Windows or the screen changed.
pub fn theme(ctx: &egui::Context, id: &str, photos: bool) {
    // The title bar of the window. Our own style is the same for both of egui's themes.
    let bar = match id {
        colors::SYSTEM => ThemePreference::System,
        _ if colors::THEMES[colors::pick(id, false, false)].light => ThemePreference::Light,
        _ => ThemePreference::Dark,
    };
    if ctx.options(|o| o.theme_preference != bar || !o.sync_window_theme) {
        ctx.options_mut(|o| (o.theme_preference, o.sync_window_theme) = (bar, true));
    }
    let want = colors::pick(id, ctx.system_theme() == Some(egui::Theme::Light), photos);
    if want != colors::now() {
        apply(ctx, want);
        ctx.request_repaint();
    }
}

fn apply(ctx: &egui::Context, i: usize) {
    colors::set(i);
    let t = &colors::THEMES[i];
    ctx.all_styles_mut(|s| {
        use egui::TextStyle::*;
        s.visuals = t.visuals();
        s.text_styles.insert(Body, FontId::proportional(16.0));
        s.text_styles.insert(Button, FontId::proportional(16.0));
        s.text_styles.insert(Small, FontId::proportional(13.0));
        s.text_styles.insert(Heading, bold(22.0));
        s.spacing.button_padding = vec2(10.0, 5.0);
        s.spacing.interact_size.y = 28.0;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every font that can be chosen on this PC really loads (egui stops the program at a font it cannot read),
    /// and the icons and ordinary letters are there.
    #[test]
    fn the_fonts_of_this_pc_load() {
        for (id, name) in fonts_here() {
            let ctx = egui::Context::default();
            fonts(&ctx, id);
            ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
            ctx.fonts_mut(|f| {
                for family in [FontId::proportional(16.0), bold(16.0)] {
                    let text = format!("Größe é ñ ★ ✓ → {}{}", crate::icons::BACK, crate::icons::TRASH);
                    assert!(f.has_glyphs(&family, &text), "{name}");
                }
            });
        }
    }
}
