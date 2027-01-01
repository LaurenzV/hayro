//! Reading the pages of a PDF document.

use crate::object::Array;
use crate::object::Dict;
use crate::object::Name;
use crate::object::Rect;
use crate::object::Stream;
use crate::object::array::ArrayIter;
use crate::object::dict::keys::*;
use crate::object::{MaybeRef, Object, OwnedObject};
use crate::sync::FxHashSet;
use crate::transform::Transform;
use crate::util::FloatExt;
use crate::xref::XRef;
use alloc::borrow::Cow;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Default)]
pub(crate) struct PageList {
    entries: Vec<PageEntry>,
    inherited: Vec<Inherited>,
}

impl PageList {
    pub(crate) fn new(xref: &XRef) -> Option<Self> {
        let root = root_node(xref)?;
        let mut list = Self::from_entries(vec![]);
        let mut visited = FxHashSet::default();
        // Inline nodes have no identifier, so a cycle through them only shows in their `Kids`.
        let mut visited_kids = FxHashSet::default();
        let mut stack = vec![];

        visited.extend(xref.root()?.get_ref(PAGES));
        visited_kids.extend(root.get_ref(KIDS));
        stack.extend(list.add_node(&root, 0));

        while let Some((kids, inherited_index)) = stack.last_mut() {
            let Some(kid) = kids.next() else {
                stack.pop();

                continue;
            };

            let dict = match &kid {
                MaybeRef::Ref(id) => {
                    if !visited.insert(*id) {
                        continue;
                    }

                    xref.get::<Dict<'_>>(*id)
                }
                MaybeRef::NotRef(object) => object.clone().cast::<Dict<'_>>(),
            };

            let Some(dict) = dict else {
                continue;
            };

            match dict.get::<Name<'_>>(TYPE).as_deref() {
                Some(PAGES) => {
                    let kids = dict.get_ref(KIDS);

                    if kids.is_none_or(|kids| visited_kids.insert(kids)) {
                        let node = list.add_node(&dict, *inherited_index);
                        stack.extend(node);
                    }
                }
                // Lenient: treat a missing or unknown `Type` as a page (corpus 0083781).
                _ => list.entries.push(PageEntry {
                    page: kid.to_owned(),
                    inherited_index: *inherited_index,
                }),
            }
        }

        Some(list)
    }

    pub(crate) fn new_brute_force(xref: &XRef) -> Option<Self> {
        let entries = xref
            .objects()
            .filter_map(|(id, object)| {
                let dict = object.cast::<Dict<'_>>()?;

                dict.contains_key(CONTENTS).then(|| PageEntry {
                    page: id.into(),
                    inherited_index: 0,
                })
            })
            .collect::<Vec<_>>();

        (!entries.is_empty()).then(|| Self::from_entries(entries))
    }

    pub(crate) fn get<'a>(&'a self, index: usize, xref: &'a XRef) -> Option<Page<'a>> {
        Some(self.page(self.entries.get(index)?, xref))
    }

    pub(crate) fn iter<'a>(
        &'a self,
        xref: &'a XRef,
    ) -> impl DoubleEndedIterator<Item = Page<'a>> + ExactSizeIterator {
        self.entries.iter().map(|entry| self.page(entry, xref))
    }

    fn page<'a>(&'a self, entry: &'a PageEntry, xref: &'a XRef) -> Page<'a> {
        Page {
            inner: resolve_dict(&entry.page, xref).unwrap_or_default(),
            inherited: &self.inherited[entry.inherited_index],
            xref,
        }
    }

    fn from_entries(entries: Vec<PageEntry>) -> Self {
        Self {
            entries,
            inherited: vec![Inherited::default()],
        }
    }

    fn add_node<'a>(
        &mut self,
        dict: &Dict<'a>,
        parent_index: usize,
    ) -> Option<(ArrayIter<'a>, usize)> {
        let kids = dict.get::<Array<'a>>(KIDS)?.items();

        if [MEDIA_BOX, CROP_BOX, ROTATE, RESOURCES]
            .iter()
            .all(|key| !dict.contains_key(key))
        {
            return Some((kids, parent_index));
        }

        // Many nodes can share the same resources, so only inline ones are copied.
        let resources = dict
            .get::<Dict<'_>>(RESOURCES)
            .and_then(|_| dict.get_raw(RESOURCES))
            .map(|resources| resources.to_owned());
        let parent = &self.inherited[parent_index];
        let inherited = Inherited {
            media_box: dict.get::<Rect>(MEDIA_BOX).or(parent.media_box),
            crop_box: dict.get::<Rect>(CROP_BOX).or(parent.crop_box),
            rotate: dict.get::<i32>(ROTATE).or(parent.rotate),
            resources: resources.or_else(|| parent.resources.clone()),
        };
        self.inherited.push(inherited);

        Some((kids, self.inherited.len() - 1))
    }
}

pub(crate) fn root_node(xref: &XRef) -> Option<Dict<'_>> {
    let root = xref.root()?.get::<Dict<'_>>(PAGES)?;
    root.get::<Array<'_>>(KIDS)?;

    Some(root)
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
pub struct Page<'a> {
    inner: Dict<'a>,
    inherited: &'a Inherited,
    xref: &'a XRef,
}

impl<'a> Page<'a> {
    /// Decode the content of the page.
    pub fn content(&self) -> Cow<'a, [u8]> {
        if let Some(stream) = self.inner.get::<Stream<'a>>(CONTENTS) {
            return stream.decoded_data().unwrap_or_default();
        }

        let streams = self.inner.get::<Array<'a>>(CONTENTS).unwrap_or_default();
        let mut data = vec![];

        for stream in streams.filter_iter::<Stream<'a>>() {
            if let Ok(decoded) = stream.decoded_data() {
                data.extend_from_slice(&decoded);
                // Streams must have at least one whitespace in-between.
                data.push(b' ');
            }
        }

        data.into()
    }

    /// Get the resources of the page.
    pub fn resources(&self) -> Resources<'a> {
        let inherited = || resolve_dict(self.inherited.resources.as_ref()?, self.xref);
        let resources = self.inner.get::<Dict<'a>>(RESOURCES).or_else(inherited);

        Resources::new(resources.unwrap_or_default())
    }

    /// Get the media box of the page.
    pub fn media_box(&self) -> Rect {
        self.inner
            .get::<Rect>(MEDIA_BOX)
            .or(self.inherited.media_box)
            .unwrap_or(A4)
    }

    /// Get the rotation of the page.
    pub fn rotation(&self) -> Rotation {
        let degrees = self
            .inner
            .get::<i32>(ROTATE)
            .or(self.inherited.rotate)
            .unwrap_or(0);

        match degrees.rem_euclid(360) {
            90 => Rotation::Horizontal,
            180 => Rotation::Flipped,
            270 => Rotation::FlippedHorizontal,
            _ => Rotation::None,
        }
    }

    /// Get the crop box of the page.
    pub fn crop_box(&self) -> Rect {
        self.inner
            .get::<Rect>(CROP_BOX)
            .or(self.inherited.crop_box)
            .unwrap_or_else(|| self.media_box())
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

    /// Get the raw dictionary of the page.
    pub fn raw(&self) -> &Dict<'a> {
        &self.inner
    }

    /// Get the xref table (of the document the page belongs to).
    pub fn xref(&self) -> &'a XRef {
        self.xref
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

struct PageEntry {
    page: MaybeRef<OwnedObject>,
    inherited_index: usize,
}

#[derive(Default)]
struct Inherited {
    media_box: Option<Rect>,
    crop_box: Option<Rect>,
    rotate: Option<i32>,
    resources: Option<MaybeRef<OwnedObject>>,
}

fn resolve_dict<'a>(object: &'a MaybeRef<OwnedObject>, xref: &'a XRef) -> Option<Dict<'a>> {
    match object {
        MaybeRef::Ref(id) => xref.get(*id),
        MaybeRef::NotRef(object) => object.view(xref).cast(),
    }
}

#[cfg(test)]
mod tests {
    use super::PageList;
    use crate::Pdf;
    use crate::object::ObjectIdentifier;
    use hayro_test_support::PdfBuilder;

    #[test]
    fn shared_resources_are_not_copied() {
        let data = PdfBuilder::new()
            .object(2, "<< /Type /Pages /Kids [4 0 R 5 0 R] /Count 2 >>")
            .object(
                4,
                "<< /Type /Pages /Kids [6 0 R] /Count 1 /Resources 8 0 R >>",
            )
            .object(
                5,
                "<< /Type /Pages /Kids [7 0 R] /Count 1 /Resources 8 0 R >>",
            )
            .object(6, "<< /Type /Page >>")
            .object(7, "<< /Type /Page >>")
            .object(8, "<< /Font << /F1 9 0 R >> >>")
            .build();
        let pdf = Pdf::new(data).unwrap();
        let list = PageList::new(pdf.xref()).unwrap();
        let resources = list.entries.iter().map(|entry| {
            let inherited = &list.inherited[entry.inherited_index];

            inherited.resources.as_ref().unwrap().ref_id()
        });

        let shared = Some(ObjectIdentifier::new(8, 0));
        assert_eq!(resources.collect::<Vec<_>>(), [shared, shared]);
    }
}
