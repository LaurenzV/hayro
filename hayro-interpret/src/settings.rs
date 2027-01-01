use bitflags::bitflags;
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
    /// Which parts of a page should be rendered.
    pub render_content: RenderContent,
    /// The most operators interpreted for a page, including those of nested streams.
    pub max_operations: Option<u64>,
    /// Called regularly during interpretation, which stops once it returns `true`.
    pub cancel: Option<CancelFn>,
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
            render_content: RenderContent::all(),
            max_operations: None,
            cancel: None,
        }
    }
}

bitflags! {
    /// The parts of a page that should be rendered.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct RenderContent: u8 {
        /// The content stream of the page.
        const PAGE = 1 << 0;
        /// The annotations of the page.
        const ANNOTATIONS = 1 << 1;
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
    /// Interpretation stopped after `max_operations` operators.
    OperationLimitExceeded,
    /// Interpretation stopped because `cancel` returned `true`.
    Cancelled,
}

/// A callback function for resolving warnings during interpretation.
pub type WarningSinkFn = Arc<dyn Fn(InterpreterWarning) + Send + Sync>;

/// A callback function that tells whether interpretation should stop.
pub type CancelFn = Arc<dyn Fn() -> bool + Send + Sync>;
