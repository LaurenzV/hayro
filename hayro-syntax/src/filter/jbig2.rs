use crate::object::dict::keys::JBIG2_GLOBALS;
use crate::object::stream::{FilterResult, ImageColorSpace, ImageData, ImageDecodeParams};
use crate::object::{Dict, Origin};
use alloc::borrow::Cow;
use alloc::vec;

pub(crate) fn decode(
    data: &[u8],
    params: &Dict<'_>,
    image_params: &ImageDecodeParams,
) -> Option<FilterResult<'static>> {
    let settings = hayro_jbig2::DecodeSettings::default();
    let globals = if let Origin::File {
        xref,
        object_stream_depth,
        ..
    } = params.origin()
        && let Some(obj_ref) = params.get_ref(JBIG2_GLOBALS)
    {
        xref.data()
            .jbig2_globals(obj_ref.into(), xref, object_stream_depth, &settings)
            .ok()?
    } else {
        None
    };
    let page = hayro_jbig2::Page::new_embedded(data, globals.as_deref(), &settings).ok()?;
    let bitmap = page.decode().ok()?;

    // Expand to 8 bpc unless indexed, for easier RGBA8 conversion.
    let (decoded, bpc) = if image_params.is_indexed {
        let row_bytes = (bitmap.width() as usize).div_ceil(8);
        let mut packed = vec![0; row_bytes * bitmap.height() as usize];
        bitmap.store_packed_into(&mut packed, row_bytes).ok()?;

        (packed, 1)
    } else {
        (bitmap.data_u8().ok()?, 8)
    };

    Some(FilterResult {
        data: Cow::Owned(decoded),
        image_data: Some(ImageData {
            alpha: None,
            color_space: Some(ImageColorSpace::Gray),
            bits_per_component: bpc,
            width: bitmap.width(),
            height: bitmap.height(),
        }),
    })
}
