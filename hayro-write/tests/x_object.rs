use crate::extract;
use hayro_test_support::PdfBuilder;
use hayro_write::ExtractionQuery;
use hayro_write::hayro_syntax::object::dict::keys::GROUP;
use hayro_write::hayro_syntax::object::{Object, Stream};

fn group_of_x_object(page_entries: &str) -> Option<String> {
    let data = PdfBuilder::new()
        .page(&format!("/MediaBox [0 0 100 100] {page_entries}"))
        .build();

    let (pdf, x_objects) = extract(data, &[ExtractionQuery::XObject(0)]);
    let x_object = pdf.xref().get::<Stream<'_>>(x_objects[0]).unwrap();
    let group = x_object.dict().get::<Object<'_>>(GROUP)?;

    Some(group.to_string())
}

#[test]
fn page_without_group() {
    assert_eq!(group_of_x_object(""), None);
}

#[test]
fn page_with_group() {
    assert_eq!(
        group_of_x_object("/Group << /Type /Group /S /Transparency /I true /CS /DeviceRGB >>"),
        Some("<< /CS /DeviceRGB /I true /S /Transparency /Type /Group >>".to_string())
    );
}
