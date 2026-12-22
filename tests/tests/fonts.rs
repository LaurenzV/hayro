use crate::WORKSPACE_PATH;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_interpret::font::{FallbackFontQuery, FontData, FontQuery, StandardFont};
use hayro::hayro_interpret::hayro_cmap::CidFamily;
use std::sync::Arc;

pub(crate) fn interpreter_settings() -> InterpreterSettings {
    InterpreterSettings {
        font_resolver: Arc::new(|query| {
            let font = match query {
                FontQuery::Standard(font) => standard_font(font),
                FontQuery::Fallback(query) => noto_fallback(query)
                    .unwrap_or_else(|| standard_font(&query.pick_standard_font())),
            };
            Some((font, 0))
        }),
        ..Default::default()
    }
}

pub(crate) fn fallback_fonts() -> impl Iterator<Item = String> {
    ["jp", "kr", "sc"]
        .into_iter()
        .flat_map(|language| [true, false].map(|bold| noto_font(language, bold)))
}

// Liberation fonts instead of `embed-fonts`, since they have better coverage.
fn standard_font(font: &StandardFont) -> FontData {
    let data: &'static [u8] = match font {
        StandardFont::Helvetica => include_bytes!("../assets/LiberationSans-Regular.ttf"),
        StandardFont::HelveticaBold => include_bytes!("../assets/LiberationSans-Bold.ttf"),
        StandardFont::HelveticaOblique => include_bytes!("../assets/LiberationSans-Italic.ttf"),
        StandardFont::HelveticaBoldOblique => {
            include_bytes!("../assets/LiberationSans-BoldItalic.ttf")
        }
        StandardFont::Courier => include_bytes!("../assets/LiberationMono-Regular.ttf"),
        StandardFont::CourierBold => include_bytes!("../assets/LiberationMono-Bold.ttf"),
        StandardFont::CourierOblique => include_bytes!("../assets/LiberationMono-Italic.ttf"),
        StandardFont::CourierBoldOblique => {
            include_bytes!("../assets/LiberationMono-BoldItalic.ttf")
        }
        StandardFont::TimesRoman => include_bytes!("../assets/LiberationSerif-Regular.ttf"),
        StandardFont::TimesBold => include_bytes!("../assets/LiberationSerif-Bold.ttf"),
        StandardFont::TimesItalic => include_bytes!("../assets/LiberationSerif-Italic.ttf"),
        StandardFont::TimesBoldItalic => {
            include_bytes!("../assets/LiberationSerif-BoldItalic.ttf")
        }
        StandardFont::ZapfDingBats => include_bytes!("../../hayro-font/assets/FoxitDingbats.pfb"),
        StandardFont::Symbol => include_bytes!("../../hayro-font/assets/FoxitSymbol.pfb"),
    };

    Arc::new(data)
}

fn noto_fallback(query: &FallbackFontQuery) -> Option<FontData> {
    let language = match query.character_collection.as_ref()?.family {
        CidFamily::AdobeGB1 | CidFamily::AdobeCNS1 => "sc",
        CidFamily::AdobeJapan1 => "jp",
        CidFamily::AdobeKorea1 => "kr",
        _ => return None,
    };

    let path = WORKSPACE_PATH.join(noto_font(language, query.is_bold));
    Some(Arc::new(std::fs::read(path).ok()?))
}

fn noto_font(language: &str, bold: bool) -> String {
    let weight = if bold { "Bold" } else { "Regular" };
    format!("assets/NotoSansCJK{language}-{weight}.otf")
}
