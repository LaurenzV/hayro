//! Reading the pages of a PDF document.

use crate::content::{TypedIter, UntypedIter};
use crate::object::Array;
use crate::object::Dict;
use crate::object::Name;
use crate::object::Null;
use crate::object::ObjectIdentifier;
use crate::object::Rect;
use crate::object::Stream;
use crate::object::array::ArrayIter;
use crate::object::dict::keys::*;
use crate::object::{MaybeRef, Object};
use crate::sync::{FxHashMap, FxHashSet, OnceLock};
use crate::transform::Transform;
use crate::util::FloatExt;
use crate::xref::XRef;
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Deref;

/// A structure holding the pages of a PDF document.
pub struct Pages<'a> {
    pages: Vec<Page<'a>>,
    xref: &'a XRef,
}

impl<'a> Pages<'a> {
    /// Return the xref table (of the document the pages belong to).
    pub fn xref(&self) -> &'a XRef {
        self.xref
    }

    fn new(pages_dict: &Dict<'a>, xref: &'a XRef) -> Option<Self> {
        let mut pages = vec![];
        let pages_ctx = PagesContext::new();
        resolve_pages(pages_dict, &mut pages, pages_ctx, xref)?;

        Some(Self { pages, xref })
    }

    fn new_brute_force(xref: &'a XRef) -> Option<Self> {
        let mut pages = vec![];

        for object in xref.objects() {
            if let Some(dict) = object.cast::<Dict<'_>>()
                && let Some(page) = Page::new(&dict, &PagesContext::new(), xref, true)
            {
                pages.push(page);
            }
        }

        if pages.is_empty() {
            return None;
        }

        Some(Self { pages, xref })
    }
}

impl<'a> Deref for Pages<'a> {
    type Target = [Page<'a>];

    fn deref(&self) -> &Self::Target {
        &self.pages
    }
}

const POINTS_PER_INCH: f64 = 72.0;
const POINTS_PER_MM: f64 = 1.0 / (10.0 * 2.54) * POINTS_PER_INCH;

/// The dimension of an A4 page.
pub const A4: Rect = Rect {
    x0: 0.0,
    y0: 0.0,
    x1: 210.0 * POINTS_PER_MM,
    y1: 297.0 * POINTS_PER_MM,
};

/// A PDF page.
#[derive(Clone)]
pub struct Page<'a> {
    inner: Dict<'a>,
    media_box: Rect,
    crop_box: Rect,
    rotation: Rotation,
    page_streams: OnceLock<Option<Box<[u8]>>>,
    resources: Resources<'a>,
    xref: &'a XRef,
}

impl<'a> Page<'a> {
    /// Return the decoded content stream of the page.
    pub fn page_stream(&self) -> Option<&[u8]> {
        let convert_single = |s: Stream<'_>| {
            let data = s.decoded_data().ok()?;
            Some(data.into_owned())
        };

        self.page_streams
            .get_or_init(|| {
                if let Some(stream) = self.inner.get::<Stream<'_>>(CONTENTS) {
                    convert_single(stream)
                } else if let Some(array) = self.inner.get::<Array<'_>>(CONTENTS) {
                    let streams = array.filter_iter::<Stream<'_>>().flat_map(convert_single);

                    let mut collected = vec![];

                    for stream in streams {
                        collected.extend(stream);
                        // Streams must have at least one whitespace in-between.
                        collected.push(b' ');
                    }

                    Some(collected)
                } else {
                    None
                }
                .map(Vec::into_boxed_slice)
            })
            .as_deref()
    }

    /// Get the resources of the page.
    pub fn resources(&self) -> &Resources<'a> {
        &self.resources
    }

    /// Get the media box of the page.
    pub fn media_box(&self) -> Rect {
        self.media_box
    }

    /// Get the rotation of the page.
    pub fn rotation(&self) -> Rotation {
        self.rotation
    }

    /// Get the crop box of the page.
    pub fn crop_box(&self) -> Rect {
        self.crop_box
    }

    /// Return the intersection of crop box and media box.
    pub fn intersected_crop_box(&self) -> Rect {
        self.crop_box().intersect(self.media_box())
    }

    /// Return the dimensions of the intersected crop box, or A4 for zero-area pages.
    pub fn base_dimensions(&self) -> (f32, f32) {
        let crop_box = self.intersected_crop_box();

        if (crop_box.width() as f32).is_nearly_zero() || (crop_box.height() as f32).is_nearly_zero()
        {
            (A4.width() as f32, A4.height() as f32)
        } else {
            (
                crop_box.width().max(1.0) as f32,
                crop_box.height().max(1.0) as f32,
            )
        }
    }

    /// Return the rotated width and height of the page.
    pub fn render_dimensions(&self) -> (f32, f32) {
        let (mut base_width, mut base_height) = self.base_dimensions();

        if matches!(
            self.rotation(),
            Rotation::Horizontal | Rotation::FlippedHorizontal
        ) {
            core::mem::swap(&mut base_width, &mut base_height);
        }

        (base_width, base_height)
    }

    /// Return an untyped iterator over the operators of the page's content stream.
    pub fn operations(&self) -> UntypedIter<'_> {
        self.operations_impl().unwrap_or(UntypedIter::empty())
    }

    /// Get the raw dictionary of the page.
    pub fn raw(&self) -> &Dict<'a> {
        &self.inner
    }

    /// Get the xref table (of the document the page belongs to).
    pub fn xref(&self) -> &'a XRef {
        self.xref
    }

    /// Return a typed iterator over the operators of the page's content stream.
    pub fn typed_operations(&self) -> TypedIter<'_> {
        TypedIter::from_untyped(self.operations())
    }

    /// Return the initial transform for rendering the page.
    pub fn initial_transform(&self, invert_y: bool) -> Transform {
        let crop_box = self.intersected_crop_box();
        let (_, base_height) = self.base_dimensions();
        let (width, height) = self.render_dimensions();

        let horizontal_t = Transform::ROTATE_CW_90 * Transform::translate((0.0, -width as f64));
        let flipped_horizontal_t =
            Transform::translate((0.0, height as f64)) * Transform::ROTATE_CCW_90;

        let rotation_transform = match self.rotation() {
            Rotation::None => Transform::IDENTITY,
            Rotation::Horizontal => {
                if invert_y {
                    horizontal_t
                } else {
                    flipped_horizontal_t
                }
            }
            Rotation::Flipped => {
                Transform::scale(-1.0) * Transform::translate((-width as f64, -height as f64))
            }
            Rotation::FlippedHorizontal => {
                if invert_y {
                    flipped_horizontal_t
                } else {
                    horizontal_t
                }
            }
        };

        let inversion_transform = if invert_y {
            Transform::new([1.0, 0.0, 0.0, -1.0, 0.0, base_height as f64])
        } else {
            Transform::IDENTITY
        };

        rotation_transform
            * inversion_transform
            * Transform::translate((-crop_box.x0, -crop_box.y0))
    }

    fn new(
        dict: &Dict<'a>,
        ctx: &PagesContext<'a>,
        xref: &'a XRef,
        brute_force: bool,
    ) -> Option<Self> {
        if brute_force && !dict.contains_key(CONTENTS) {
            return None;
        }

        let media_box = dict.get::<Rect>(MEDIA_BOX).or(ctx.media_box).unwrap_or(A4);

        let crop_box = dict
            .get::<Rect>(CROP_BOX)
            .or(ctx.crop_box)
            .unwrap_or(media_box);

        let rotation = match dict
            .get::<i32>(ROTATE)
            .or(ctx.rotate)
            .unwrap_or(0)
            .rem_euclid(360)
        {
            0 => Rotation::None,
            90 => Rotation::Horizontal,
            180 => Rotation::Flipped,
            270 => Rotation::FlippedHorizontal,
            _ => Rotation::None,
        };

        let resources = Resources::new(
            dict.get::<Dict<'a>>(RESOURCES)
                .unwrap_or_else(|| ctx.resources.clone()),
        );

        Some(Self {
            inner: dict.clone(),
            media_box,
            crop_box,
            rotation,
            page_streams: OnceLock::new(),
            resources,
            xref,
        })
    }

    fn operations_impl(&self) -> Option<UntypedIter<'_>> {
        let stream = self.page_stream()?;
        let iter = UntypedIter::new(stream);

        Some(iter)
    }
}

/// The rotation of the page.
#[derive(Debug, Copy, Clone)]
pub enum Rotation {
    /// No rotation.
    None,
    /// A rotation of 90 degrees.
    Horizontal,
    /// A rotation of 180 degrees.
    Flipped,
    /// A rotation of 270 degrees.
    FlippedHorizontal,
}

/// A structure keeping track of the resources of a page.
#[derive(Clone, Debug)]
pub struct Resources<'a> {
    /// The raw dictionary of external graphics states.
    pub ext_g_states: Dict<'a>,
    /// The raw dictionary of fonts.
    pub fonts: Dict<'a>,
    /// The raw dictionary of properties.
    pub properties: Dict<'a>,
    /// The raw dictionary of color spaces.
    pub color_spaces: Dict<'a>,
    /// The raw dictionary of x objects.
    pub x_objects: Dict<'a>,
    /// The raw dictionary of patterns.
    pub patterns: Dict<'a>,
    /// The raw dictionary of shadings.
    pub shadings: Dict<'a>,
}

impl<'a> Resources<'a> {
    /// Create a new `Resources` object.
    pub fn new(resources: Dict<'a>) -> Self {
        let ext_g_states = resources.get::<Dict<'_>>(EXT_G_STATE).unwrap_or_default();
        let fonts = resources.get::<Dict<'_>>(FONT).unwrap_or_default();
        let color_spaces = resources.get::<Dict<'_>>(COLORSPACE).unwrap_or_default();
        let x_objects = resources.get::<Dict<'_>>(XOBJECT).unwrap_or_default();
        let patterns = resources.get::<Dict<'_>>(PATTERN).unwrap_or_default();
        let shadings = resources.get::<Dict<'_>>(SHADING).unwrap_or_default();
        let properties = resources.get::<Dict<'_>>(PROPERTIES).unwrap_or_default();

        Self {
            ext_g_states,
            fonts,
            color_spaces,
            properties,
            x_objects,
            patterns,
            shadings,
        }
    }

    /// Get an external graphics state by name.
    pub fn get_ext_g_state(&self, name: &Name<'_>) -> Option<Dict<'a>> {
        self.ext_g_states.get(name)
    }

    /// Get a color space by name.
    pub fn get_color_space(&self, name: &Name<'_>) -> Option<Object<'a>> {
        self.color_spaces.get(name)
    }

    /// Get a font by name.
    pub fn get_font(&self, name: &Name<'_>) -> Option<Dict<'a>> {
        self.fonts.get(name)
    }

    /// Get a pattern by name.
    pub fn get_pattern(&self, name: &Name<'_>) -> Option<Object<'a>> {
        self.patterns.get(name)
    }

    /// Get an x object by name.
    pub fn get_x_object(&self, name: &Name<'_>) -> Option<Stream<'a>> {
        self.x_objects.get(name)
    }

    /// Get a shading by name.
    pub fn get_shading(&self, name: &Name<'_>) -> Option<Object<'a>> {
        self.shadings.get(name)
    }
}

/// The number of pages the page tree claims to have, unless that is implausible.
pub(crate) fn count(xref: &XRef) -> Option<usize> {
    xref.get::<Dict<'_>>(xref.trailer_data().pages_ref)?
        .get::<usize>(COUNT)
        .filter(|count| (1..0xF_FFFF).contains(count))
}

/// Find a page, or else the number of pages. `None` if there is no page tree.
///
/// `Count` and `Type` are often wrong, so this visits every page before it.
pub(crate) fn find(xref: &XRef, index: usize) -> Option<Result<Option<Page<'_>>, usize>> {
    let was_repaired = xref.is_repaired();
    let found = find_once(xref, index);

    // Objects that were missing at first might have been found by the repair.
    if !matches!(found, Some(Ok(Some(_)))) && xref.is_repaired() != was_repaired {
        return find_once(xref, index).or(found);
    }

    found
}

pub(crate) mod cached {
    use crate::page::Pages;
    use crate::xref::XRef;
    use core::ops::Deref;

    // Keep in sync with the `sync` module.
    #[cfg(feature = "std")]
    use std::sync::Arc;

    #[cfg(not(feature = "std"))]
    use alloc::rc::Rc as Arc;

    pub(crate) struct CachedPages {
        pages: Pages<'static>,
        // Must come after `pages`, which borrows from it.
        _xref: Arc<XRef>,
    }

    impl CachedPages {
        /// List the pages. If none can be found, the error is an empty list.
        pub(crate) fn new(xref: Arc<XRef>) -> Result<Self, Self> {
            // SAFETY:
            // - The XRef's location is stable in memory:
            //   - We wrapped it in a `Arc` (or `Rc` in `no_std`), which implements `StableDeref`.
            //   - The struct owns the `Arc`, ensuring that the inner value is not dropped during the whole
            //     duration.
            // - The internal 'static lifetime is not leaked because its rewritten
            //   to the self-lifetime in `pages()`.
            let xref_reference: &'static XRef = unsafe { core::mem::transmute(xref.deref()) };

            let pages = xref_reference
                .get(xref.trailer_data().pages_ref)
                .and_then(|p| Pages::new(&p, xref_reference))
                .or_else(|| Pages::new_brute_force(xref_reference));

            match pages {
                Some(pages) => Ok(Self { pages, _xref: xref }),
                None => Err(Self {
                    pages: Pages {
                        pages: alloc::vec![],
                        xref: xref_reference,
                    },
                    _xref: xref,
                }),
            }
        }

        pub(crate) fn get(&self) -> &Pages<'_> {
            &self.pages
        }
    }
}

#[derive(Debug, Clone)]
struct PagesContext<'a> {
    media_box: Option<Rect>,
    crop_box: Option<Rect>,
    rotate: Option<i32>,
    resources: Dict<'a>,
}

impl PagesContext<'_> {
    fn new() -> Self {
        Self {
            media_box: None,
            crop_box: None,
            rotate: None,
            resources: Dict::empty(),
        }
    }
}

fn find_once(xref: &XRef, mut index: usize) -> Option<Result<Option<Page<'_>>, usize>> {
    let root = xref.get::<Dict<'_>>(xref.trailer_data().pages_ref)?;
    // Different nodes can share the same kids, so those identify a node if they have an identifier.
    let kids_id = |dict: &Dict<'_>| dict.get_ref(KIDS).map(|kids| (kids.into(), true));
    let mut kids_ids = FxHashMap::default();
    kids_ids.extend(root.obj_id().zip(kids_id(&root)));

    let id = kids_id(&root).or(root.obj_id().map(|id| (id, false)));
    let mut stack = vec![PageTreeNode {
        id,
        kids: root.get::<Array<'_>>(KIDS)?.raw_iter(),
        dict: root,
        size: 0,
    }];
    // The size of each node, or `None` while inside of it.
    let mut sizes = FxHashMap::default();
    sizes.extend(id.map(|id| (id, None)));

    while let Some(node) = stack.last_mut() {
        let Some(kid) = node.kids.next() else {
            let PageTreeNode { id, size, .. } = stack.pop()?;
            sizes.extend(id.map(|id| (id, Some(size))));

            let Some(parent) = stack.last_mut() else {
                return Some(Err(size));
            };
            parent.size = parent.size.saturating_add(size);

            continue;
        };

        let mut skip = |id: Option<PageTreeId>| match id.and_then(|id| sizes.get(&id)) {
            Some(None) => true,
            Some(&Some(size)) if size <= index => {
                index -= size;
                node.size = node.size.saturating_add(size);

                true
            }
            _ => false,
        };

        let (dict, id) = match kid {
            MaybeRef::Ref(id) => {
                let id = ObjectIdentifier::from(id);

                if skip(Some(*kids_ids.get(&id).unwrap_or(&(id, false)))) {
                    continue;
                }

                let dict = xref.get::<Dict<'_>>(id);
                let kids = dict.as_ref().and_then(kids_id);
                kids_ids.extend(kids.map(|kids| (id, kids)));

                (dict, kids.or(Some((id, false))))
            }
            MaybeRef::NotRef(object) => {
                let dict = object.cast::<Dict<'_>>();
                let kids = dict.as_ref().and_then(kids_id);

                (dict, kids)
            }
        };

        if skip(id) {
            continue;
        }

        if let Some(dict) = &dict
            && dict.contains_key(KIDS)
            && dict.get::<Null>(KIDS).is_none()
        {
            let kids = dict.get::<Array<'_>>(KIDS);
            sizes.extend(id.map(|id| (id, kids.is_none().then_some(0))));
            stack.extend(kids.map(|kids| PageTreeNode {
                id,
                dict: dict.clone(),
                kids: kids.raw_iter(),
                size: 0,
            }));

            continue;
        }

        if index == 0 {
            return Some(Ok(dict.and_then(|dict| {
                let nodes = || stack.iter().rev().map(|node| &node.dict);
                let ctx = PagesContext {
                    media_box: nodes().find_map(|node| node.get(MEDIA_BOX)),
                    crop_box: nodes().find_map(|node| node.get(CROP_BOX)),
                    rotate: nodes().find_map(|node| node.get(ROTATE)),
                    resources: nodes()
                        .find_map(|node| node.get(RESOURCES))
                        .unwrap_or_default(),
                };

                Page::new(&dict, &ctx, xref, false)
            })));
        }

        index -= 1;
        node.size = node.size.saturating_add(1);
        sizes.extend(id.map(|id| (id, Some(1))));
    }

    None
}

fn resolve_pages<'a>(
    pages_dict: &Dict<'a>,
    entries: &mut Vec<Page<'a>>,
    ctx: PagesContext<'a>,
    xref: &'a XRef,
) -> Option<()> {
    let mut visited = FxHashSet::default();
    // Inline nodes have no identifier, so a cycle through them only shows in their `Kids`. The flag
    // is whether the xref was repaired, as `Kids` that couldn't be read are tried again after that.
    let mut visited_kids = FxHashSet::default();

    if let Some(id) = pages_dict.obj_id() {
        visited.insert(id);
    }

    if let Some(kids) = pages_dict.get_ref(KIDS).map(ObjectIdentifier::from) {
        visited_kids.extend([(kids, false), (kids, true)]);
    }

    let mut stack = vec![PageTreeFrame::new(pages_dict, ctx)?];

    while let Some(frame) = stack.last_mut() {
        let Some(kid) = frame.kids.next() else {
            stack.pop();

            continue;
        };

        let dict = match kid {
            MaybeRef::Ref(id) => {
                if !visited.insert(id.into()) {
                    continue;
                }

                xref.get::<Dict<'a>>(id.into())
            }
            MaybeRef::NotRef(object) => object.cast::<Dict<'_>>(),
        };

        let Some(dict) = dict else {
            continue;
        };

        match dict.get::<Name<'_>>(TYPE).as_deref() {
            Some(PAGES) => {
                let kids = dict.get_ref(KIDS).map(ObjectIdentifier::from);

                if kids.is_some_and(|kids| !visited_kids.insert((kids, xref.is_repaired()))) {
                    continue;
                }

                if let Some(child) = PageTreeFrame::new(&dict, frame.ctx.clone()) {
                    visited_kids.extend(kids.map(|kids| (kids, true)));
                    stack.push(child);
                }
            }
            // Lenient: treat a missing or unknown `Type` as a page (corpus 0083781).
            _ => {
                if let Some(page) = Page::new(&dict, &frame.ctx, xref, false) {
                    entries.push(page);
                }
            }
        }
    }

    Some(())
}

struct PageTreeFrame<'a> {
    kids: ArrayIter<'a>,
    ctx: PagesContext<'a>,
}

impl<'a> PageTreeFrame<'a> {
    fn new(dict: &Dict<'a>, mut ctx: PagesContext<'a>) -> Option<Self> {
        let kids = dict.get::<Array<'a>>(KIDS)?.raw_iter();
        ctx.media_box = dict.get::<Rect>(MEDIA_BOX).or(ctx.media_box);
        ctx.crop_box = dict.get::<Rect>(CROP_BOX).or(ctx.crop_box);
        ctx.rotate = dict.get::<i32>(ROTATE).or(ctx.rotate);
        if let Some(resources) = dict.get::<Dict<'a>>(RESOURCES) {
            ctx.resources = resources;
        }

        Some(Self { kids, ctx })
    }
}

// The identifier of a node, or of its kids if the flag is set.
type PageTreeId = (ObjectIdentifier, bool);

struct PageTreeNode<'a> {
    id: Option<PageTreeId>,
    dict: Dict<'a>,
    kids: ArrayIter<'a>,
    size: usize,
}

#[cfg(test)]
mod tests {
    use crate::pdf::Pdf;

    fn page_count(objects: &str) -> usize {
        let data = format!(
            "%PDF-1.7\n1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj\n{objects}\ntrailer <</Root 1 0 R>>"
        );

        Pdf::new(data.into_bytes()).unwrap().pages().len()
    }

    #[test]
    fn page_tree_cycle_through_inline_nodes() {
        let count = page_count(
            "2 0 obj <</Type/Pages/Kids 3 0 R>> endobj
3 0 obj [<</Type/Page>> <</Type/Pages/Kids 4 0 R>>] endobj
4 0 obj [<</Type/Pages/Kids 3 0 R>> <</Type/Pages/Kids 4 0 R>> <</Type/Page>>] endobj",
        );

        assert_eq!(count, 2);
    }

    #[test]
    fn page_tree_nodes_with_shared_kids() {
        let mut objects = String::from("2 0 obj <</Type/Pages/Kids 3 0 R>> endobj\n");

        for id in 3..43 {
            let node = format!("<</Type/Pages/Kids {} 0 R>>", id + 1);
            objects += &format!("{id} 0 obj [{node} {node}] endobj\n");
        }

        objects += "43 0 obj [<</Type/Page>>] endobj";

        assert_eq!(page_count(&objects), 1);
    }
}
