use crate::render;
use hayro_test_support::PdfBuilder;

#[test]
fn enormous_mesh() {
    let red = [255, 0, 0];
    let vertices = [[0, 0, 0], [0, 255, 0], [0, 0, 255]];
    let data = vertices.map(|vertex| [vertex, red].concat()).concat();
    let pdf = PdfBuilder::with_content(
        "/Pattern cs /P scn -1000000 -1000000 10000000 10000000 re f",
        "/Pattern << /P << /PatternType 2 /Shading 5 0 R >> >>",
    )
    .stream(
        5,
        "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerFlag 8 /BitsPerCoordinate 8 \
         /BitsPerComponent 8 /Decode [-1000000 10000000 -1000000 10000000 0 1 0 1 0 1]",
        data,
    );

    render(pdf.build());
}
