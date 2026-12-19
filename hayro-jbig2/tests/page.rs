use crate::{check, check_progressive, check_size, load_reference, read_stream, unpack};
use hayro_jbig2::{DecodeError, DecodeOptions, DecodeSettings, File, FormatError, Page};

#[test]
fn striped() {
    check("page_striped", "truchet");
}

#[test]
fn striped_unknown_height() {
    check("page_striped_unknown_height", "truchet");
}

#[test]
fn striped_last_stripe_implicit() {
    check("page_striped_last_stripe_implicit", "truchet");
}

#[test]
fn striped_single_stripe() {
    check("page_striped_single_stripe", "truchet");
}

#[test]
fn striped_no_end_of_stripe() {
    check("page_striped_no_end_of_stripe", "truchet");
}

#[test]
fn size_override_clips() {
    check_size("page_striped", "truchet", (81, 54));
}

#[test]
fn size_override_pads() {
    check_size("page_striped", "truchet", (179, 125));
}

#[test]
fn size_override_clips_and_pads() {
    check_size("page_striped", "truchet", (179, 54));
}

#[test]
fn size_override_empty() {
    let data = read_stream("page_striped");
    let file = File::new(&data, &DecodeSettings::default()).unwrap();
    let page = file.page(0).unwrap();

    assert_eq!(
        page.decode_with(&DecodeOptions::new().with_size(0, 109))
            .err(),
        Some(DecodeError::Format(FormatError::EmptyPage))
    );
}

#[test]
fn packed_output() {
    let data = read_stream("page_striped");
    let reference = load_reference("truchet");
    let file = File::new(&data, &DecodeSettings::default()).unwrap();
    let bitmap = file.page(0).unwrap().decode().unwrap();

    let pitch = (bitmap.width() as usize).div_ceil(8) + 3;
    let mut buf = vec![0; pitch * bitmap.height() as usize];
    bitmap.store_packed_into(&mut buf, pitch).unwrap();

    for (row, expected) in buf.chunks_exact(pitch).zip(&reference) {
        for (x, &black) in expected.iter().enumerate() {
            assert_eq!(row[x / 8] & (0x80 >> (x % 8)) == 0, black);
        }
    }
}

#[test]
fn progressive() {
    assert!(check_progressive("page_striped", "truchet") > 1);
}

#[test]
fn progressive_with_globals() {
    check_progressive("halftone_global", "maze");
}

#[test]
fn progressive_finish() {
    let data = read_stream("page_striped");
    let file = File::new(&data, &DecodeSettings::default()).unwrap();
    let page = file.page(0).unwrap();
    let expected = page.decode().unwrap();
    let actual = page
        .decode_progressive(&DecodeOptions::new())
        .unwrap()
        .finish()
        .unwrap();

    assert!(actual.rows().eq(expected.rows()));
}

#[test]
fn progressive_size_override() {
    let data = read_stream("page_striped");
    let file = File::new(&data, &DecodeSettings::default()).unwrap();
    let page = file.page(0).unwrap();
    let options = DecodeOptions::new().with_size(179, 54);
    let expected = page.decode_with(&options).unwrap();
    let actual = page.decode_progressive(&options).unwrap().finish().unwrap();

    assert_eq!((actual.width(), actual.height()), (179, 54));
    assert!(actual.rows().eq(expected.rows()));
}

#[test]
fn progressive_embedded() {
    let data = read_stream("page_striped");
    let settings = DecodeSettings::default();
    let expected = File::new(&data, &settings)
        .unwrap()
        .page(0)
        .unwrap()
        .decode()
        .unwrap();

    let embedded = without_file_header(&data);
    let page = Page::new_embedded(embedded, None, &settings).unwrap();
    let actual = page
        .decode_progressive(&DecodeOptions::new())
        .unwrap()
        .finish()
        .unwrap();

    assert!(actual.rows().eq(expected.rows()));
}

fn without_file_header(data: &[u8]) -> &[u8] {
    let flags = data[8];
    assert_eq!(flags & 1, 1, "not a sequential file");
    let page_count_len = if flags & 2 == 0 { 4 } else { 0 };

    &data[9 + page_count_len..]
}

#[test]
fn progressive_bitmap() {
    let data = read_stream("page_striped");
    let reference = load_reference("truchet");
    let file = File::new(&data, &DecodeSettings::default()).unwrap();
    let mut decoder = file
        .page(0)
        .unwrap()
        .decode_progressive(&DecodeOptions::new())
        .unwrap();

    let mut snapshots = vec![unpack(decoder.bitmap())];
    while decoder.step().unwrap() {
        snapshots.push(unpack(decoder.bitmap()));
    }
    snapshots.push(unpack(decoder.bitmap()));

    assert!(snapshots[0].iter().flatten().all(|&black| !black));
    assert!(
        snapshots
            .iter()
            .any(|snapshot| snapshot != &snapshots[0] && snapshot != &reference)
    );
    assert_eq!(snapshots.last(), Some(&reference));
    assert_eq!(unpack(&decoder.finish().unwrap()), reference);
}
