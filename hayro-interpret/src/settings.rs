pub use hayro_font::{CMapResolverFn, FontResolverFn};
use std::sync::Arc;

#[derive(Clone)]
/// Settings that should be applied during the interpretation process.
pub struct InterpreterSettings {
    /// Resolves fonts that aren't embedded in the PDF, including the standard 14 fonts.
    pub font_resolver: FontResolverFn,
    /// Resolves cmaps that aren't embedded in the PDF.
    pub cmap_resolver: CMapResolverFn,
    /// Receives the warnings emitted during interpretation.
    pub warning_sink: WarningSinkFn,
}

impl Default for InterpreterSettings {
    fn default() -> Self {
        Self {
            #[cfg(not(feature = "embed-fonts"))]
            font_resolver: Arc::new(|_| None),
            #[cfg(feature = "embed-fonts")]
            font_resolver: Arc::new(|query| match query {
                crate::font::FontQuery::Standard(s) => Some(s.font_data()),
                crate::font::FontQuery::Fallback(f) => Some(f.pick_standard_font().font_data()),
            }),
            #[cfg(feature = "embed-cmaps")]
            cmap_resolver: Arc::new(hayro_cmap::load_embedded),
            #[cfg(not(feature = "embed-cmaps"))]
            cmap_resolver: Arc::new(|_| None),
            warning_sink: Arc::new(|_| {}),
        }
    }
}

#[derive(Copy, Clone, Debug)]
/// Warnings that can occur while interpreting a PDF file.
#[non_exhaustive]
pub enum InterpreterWarning {
    /// A font could not be loaded.
    UnsupportedFont,
    /// An image failed to decode.
    ImageDecodeFailure,
    /// The normal appearance of an annotation could not be loaded.
    UnresolvedAnnotationAppearance,
}

/// A callback function for resolving warnings during interpretation.
pub type WarningSinkFn = Arc<dyn Fn(InterpreterWarning) + Send + Sync>;
