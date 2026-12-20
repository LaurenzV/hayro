/*!
A crate for converting PDF pages into either `XObjects` or a new page via [`pdf-writer`](https://docs.rs/pdf-writer/).

This is an internal crate and not meant for external use. Therefore, it's not very
well-documented.
*/

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod primitive;

use crate::primitive::{WriteDirect, write_indirect};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use hayro_syntax::object::ObjRef;
use hayro_syntax::object::Object;
use hayro_syntax::object::dict::keys::{
    COLORSPACE, EXT_G_STATE, FONT, GROUP, PATTERN, PROPERTIES, SHADING, XOBJECT,
};
use hayro_syntax::page::{Page, Resources, Rotation};
use pdf_writer::{Chunk, Filter, Finish, Name, Rect, Ref};
use rustc_hash::FxHashMap;
use std::ops::Deref;

pub use hayro_syntax;
use hayro_syntax::Pdf;
pub use pdf_writer;
pub use pdf_writer::Settings as ChunkSettings;

/// Apply the extraction queries to the given PDF and return the results.
pub fn extract(
    pdf: &Pdf,
    new_ref: &mut dyn FnMut() -> Ref,
    chunk_settings: ChunkSettings,
    queries: &[ExtractionQuery],
) -> Result<ExtractionResult, ExtractionError> {
    let pages = pdf.pages();
    let mut ctx = ExtractionContext::new(new_ref, pdf);
    let mut chunk = Chunk::with_settings(chunk_settings);

    for query in queries {
        let page_index = query.page_index();
        let page = pages
            .get(page_index)
            .ok_or(ExtractionError::InvalidPageIndex(page_index))?;

        let root_ref = ctx.new_ref();

        match query {
            ExtractionQuery::XObject(_) => write_xobject(page, root_ref, &mut chunk, &mut ctx),
            ExtractionQuery::Page(_) => {
                write_page(page, root_ref, page_index, &mut chunk, &mut ctx);
            }
        }

        ctx.root_refs.push(root_ref);
    }

    write_dependencies(&mut chunk, &mut ctx);

    Ok(ExtractionResult {
        chunk,
        root_refs: ctx.root_refs,
        page_tree_parent_ref: ctx.page_tree_parent_ref,
    })
}

/// An extraction query.
#[derive(Copy, Clone, Debug)]
pub enum ExtractionQuery {
    /// Extract the page with the given index as an `XObject`.
    XObject(usize),
    /// Extract the page with the given index as a new page.
    Page(usize),
}

impl ExtractionQuery {
    fn page_index(self) -> usize {
        match self {
            Self::XObject(index) | Self::Page(index) => index,
        }
    }
}

/// The result of an extraction.
#[derive(Debug)]
pub struct ExtractionResult {
    /// The chunk containing all objects as well as their dependencies.
    pub chunk: Chunk,
    /// The root references of the pages/XObject, one for each extraction query.
    pub root_refs: Vec<Ref>,
    /// The reference to the page tree parent that was generated.
    pub page_tree_parent_ref: Ref,
}

/// An error that occurred during page extraction.
#[derive(Debug, Copy, Clone)]
pub enum ExtractionError {
    /// An invalid page index was given.
    InvalidPageIndex(usize),
}

struct ExtractionContext<'a> {
    to_visit_refs: Vec<ObjRef>,
    root_refs: Vec<Ref>,
    pdf: &'a Pdf,
    new_ref: &'a mut dyn FnMut() -> Ref,
    ref_map: FxHashMap<ObjRef, Option<Ref>>,
    cached_content_streams: FxHashMap<usize, Ref>,
    page_tree_parent_ref: Ref,
}

impl<'a> ExtractionContext<'a> {
    fn map_ref(&mut self, ref_: ObjRef) -> Option<Ref> {
        if let Some(mapped) = self.ref_map.get(&ref_) {
            return *mapped;
        }

        let exists = self.pdf.xref().get::<Object<'_>>(ref_.into()).is_some();
        let mapped = exists.then(|| self.new_ref());
        self.ref_map.insert(ref_, mapped);

        if mapped.is_some() {
            self.to_visit_refs.push(ref_);
        }

        mapped
    }

    fn new(new_ref: &'a mut dyn FnMut() -> Ref, pdf: &'a Pdf) -> Self {
        let page_tree_parent_ref = new_ref();
        Self {
            to_visit_refs: Vec::new(),
            pdf,
            new_ref,
            ref_map: FxHashMap::default(),
            cached_content_streams: FxHashMap::default(),
            root_refs: Vec::new(),
            page_tree_parent_ref,
        }
    }

    fn new_ref(&mut self) -> Ref {
        (self.new_ref)()
    }
}

fn write_xobject(
    page: &Page<'_>,
    xobj_ref: Ref,
    chunk: &mut Chunk,
    ctx: &mut ExtractionContext<'_>,
) {
    let encoded_stream = deflate_encode(page.page_stream().unwrap_or(b""));
    let mut x_object = chunk.form_xobject(xobj_ref, &encoded_stream);
    x_object.filter(Filter::FlateDecode);
    x_object.bbox(convert_rect(&page.crop_box()));
    x_object.matrix(
        page.initial_transform(false)
            .as_coeffs()
            .map(|coeff| coeff as f32),
    );

    serialize_resources(page.resources(), ctx, x_object.resources());

    let raw_dict = page.raw();

    if let Some(group) = raw_dict.get_raw::<Object<'_>>(GROUP) {
        group.write_direct(x_object.insert(Name(GROUP)), ctx);
    }

    x_object.finish();
}

fn write_page(
    page: &Page<'_>,
    page_ref: Ref,
    page_idx: usize,
    chunk: &mut Chunk,
    ctx: &mut ExtractionContext<'_>,
) {
    // Only content streams are shared: Acrobat rejects duplicate page references in the page tree.
    let stream_ref = if let Some(cached) = ctx.cached_content_streams.get(&page_idx) {
        *cached
    } else {
        let stream_ref = ctx.new_ref();

        chunk
            .stream(
                stream_ref,
                &deflate_encode(page.page_stream().unwrap_or(b"")),
            )
            .filter(Filter::FlateDecode);
        ctx.cached_content_streams.insert(page_idx, stream_ref);

        stream_ref
    };

    let mut pdf_page = chunk.page(page_ref);

    pdf_page
        .media_box(convert_rect(&page.media_box()))
        .crop_box(convert_rect(&page.crop_box()))
        .rotate(match page.rotation() {
            Rotation::None => 0,
            Rotation::Horizontal => 90,
            Rotation::Flipped => 180,
            Rotation::FlippedHorizontal => 270,
        })
        .parent(ctx.page_tree_parent_ref)
        .contents(stream_ref);

    let raw_dict = page.raw();

    if let Some(group) = raw_dict.get_raw::<Object<'_>>(GROUP) {
        group.write_direct(pdf_page.insert(Name(GROUP)), ctx);
    }

    serialize_resources(page.resources(), ctx, pdf_page.resources());

    pdf_page.finish();
}

fn write_dependencies(chunk: &mut Chunk, ctx: &mut ExtractionContext<'_>) {
    while let Some(ref_) = ctx.to_visit_refs.pop() {
        if let Some(object) = ctx.pdf.xref().get::<Object<'_>>(ref_.into())
            && let Some(new_ref) = ctx.map_ref(ref_)
        {
            write_indirect(&object, chunk, new_ref, ctx);
        }
    }
}

fn deflate_encode(data: &[u8]) -> Vec<u8> {
    use std::io::Write;

    let mut e = ZlibEncoder::new(Vec::new(), Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

// Written even when empty: /Resources is required and nothing can be inherited.
fn serialize_resources(
    resources: &Resources<'_>,
    ctx: &mut ExtractionContext<'_>,
    mut output: pdf_writer::writers::Resources<'_>,
) {
    for (dict, key) in [
        (&resources.ext_g_states, EXT_G_STATE),
        (&resources.shadings, SHADING),
        (&resources.patterns, PATTERN),
        (&resources.x_objects, XOBJECT),
        (&resources.color_spaces, COLORSPACE),
        (&resources.fonts, FONT),
        (&resources.properties, PROPERTIES),
    ] {
        if !dict.is_empty() {
            let mut output = output.insert(Name(key)).dict();

            for (name, obj) in dict.entries() {
                obj.write_direct(output.insert(Name(name.deref())), ctx);
            }
        }
    }
}

fn convert_rect(hy_rect: &hayro_syntax::object::Rect) -> Rect {
    Rect::new(
        hy_rect.x0 as f32,
        hy_rect.y0 as f32,
        hy_rect.x1 as f32,
        hy_rect.y1 as f32,
    )
}
