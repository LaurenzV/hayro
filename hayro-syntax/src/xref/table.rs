use crate::object::dict::keys::{INDEX, PREV, SIZE, W, XREF_STM};
use crate::object::{Array, Dict, Object, ObjectIdentifier, Origin, Stream};
use crate::reader::Reader;
use crate::sync::{FxHashMap, OnceLock};
use crate::util::findr_needle;
use crate::xref::object_stream::ObjectStream;
use alloc::collections::BTreeSet;
use core::cmp::max;

const XREF_ENTRY_LEN: usize = 20;

const MAX_XREF_CHAIN_DEPTH: usize = 256;

#[derive(Default)]
pub(super) struct Table {
    pub(super) entries: FxHashMap<ObjectIdentifier, EntryType>,
    // One slot for each object stream that `entries` refers to.
    pub(super) object_streams: FxHashMap<u32, OnceLock<Option<ObjectStream>>>,
}

impl Table {
    pub(super) fn insert(&mut self, id: ObjectIdentifier, entry: EntryType) {
        if let EntryType::ObjStream(obj_stream_number, _) = entry {
            self.object_streams.entry(obj_stream_number).or_default();
        }

        self.entries.insert(id, entry);
    }

    pub(super) fn clear_object_streams(&mut self) {
        for object_stream in self.object_streams.values_mut() {
            object_stream.take();
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(super) enum EntryType {
    Normal(usize),
    ObjStream(u32, u32),
}

pub(super) fn find_last_xref_pos(data: &[u8]) -> Option<usize> {
    let needle = b"startxref";
    let pos = findr_needle(data, needle)?;
    let mut finder = Reader::new(data);
    finder.jump(pos);
    finder.forward_tag(needle)?;
    finder.skip_white_spaces_and_comments();
    finder.read_integer()
}

pub(super) fn populate_xref_impl(data: &[u8], pos: usize, table: &mut Table) -> Option<usize> {
    let mut visited = BTreeSet::new();
    populate_xref_impl_inner(data, pos, table, &mut visited)
}

fn populate_xref_impl_inner(
    data: &[u8],
    pos: usize,
    table: &mut Table,
    visited: &mut BTreeSet<usize>,
) -> Option<usize> {
    if !visited.insert(pos) {
        return None;
    }

    if visited.len() > MAX_XREF_CHAIN_DEPTH {
        return None;
    }

    let mut reader = Reader::new(data);
    reader.jump(pos);
    // In case the position points to before the object number of a xref stream.
    reader.skip_white_spaces_and_comments();

    if ObjectIdentifier::read_header(&mut reader.clone()).is_some() {
        populate_from_xref_stream(data, &mut reader, table, Some(visited))
    } else {
        populate_from_xref_table(data, &mut reader, table, visited)
    }
}

fn populate_from_xref_stream<'a>(
    data: &'a [u8],
    reader: &mut Reader<'a>,
    table: &mut Table,
    visited: Option<&mut BTreeSet<usize>>,
) -> Option<usize> {
    ObjectIdentifier::read_header(reader)?;
    reader.skip_white_spaces_and_comments();
    let trailer_offset = reader.offset();
    let stream = Object::read_indirect(reader, Origin::Detached)?.cast::<Stream<'_>>()?;

    if let Some(visited) = visited
        && let Some(prev) = stream.dict().get::<i32>(PREV)
    {
        populate_xref_impl_inner(data, prev as usize, table, visited)?;
    }

    let size = stream.dict().get::<u32>(SIZE)?;

    let [f1_len, f2_len, f3_len] = stream.dict().get::<[u8; 3]>(W)?;

    if f2_len == 0 {
        return None;
    }

    let xref_data = stream.decoded_data().ok()?;
    let mut xref_reader = Reader::new(xref_data.as_ref());

    if let Some(arr) = stream.dict().get::<Array<'_>>(INDEX) {
        let iter = arr.pairs::<u32>();

        for (start, num_elements) in iter {
            xref_stream_subsection(
                &mut xref_reader,
                start,
                num_elements,
                f1_len,
                f2_len,
                f3_len,
                table,
            )?;
        }
    } else {
        xref_stream_subsection(&mut xref_reader, 0, size, f1_len, f2_len, f3_len, table)?;
    }

    Some(trailer_offset)
}

fn xref_stream_subsection<'a>(
    xref_reader: &mut Reader<'a>,
    start: u32,
    num_elements: u32,
    f1_len: u8,
    f2_len: u8,
    f3_len: u8,
    table: &mut Table,
) -> Option<()> {
    for i in 0..num_elements {
        let f_type = if f1_len == 0 {
            1
        } else {
            let data = xref_reader.read_bytes(f1_len as usize)?;
            xref_stream_num(data)?
        };

        let obj_number = start.checked_add(i)?;

        match f_type {
            1 => {
                let offset = if f2_len > 0 {
                    let data = xref_reader.read_bytes(f2_len as usize)?;
                    xref_stream_num(data)?
                } else {
                    0
                };

                let gen_number = if f3_len > 0 {
                    let data = xref_reader.read_bytes(f3_len as usize)?;
                    xref_stream_num(data)?
                } else {
                    0
                };

                table.insert(
                    ObjectIdentifier::new(obj_number, gen_number as i32),
                    EntryType::Normal(offset as usize),
                );
            }
            2 => {
                let obj_stream_number = {
                    let data = xref_reader.read_bytes(f2_len as usize)?;
                    xref_stream_num(data)?
                };
                let gen_number = 0;
                let index = if f3_len > 0 {
                    let data = xref_reader.read_bytes(f3_len as usize)?;
                    xref_stream_num(data)?
                } else {
                    0
                };

                table.insert(
                    ObjectIdentifier::new(obj_number, gen_number),
                    EntryType::ObjStream(obj_stream_number, index),
                );
            }
            // Free entries and reserved types both mean the null object.
            _ => {
                xref_reader.skip_bytes(f2_len as usize + f3_len as usize)?;
            }
        }
    }

    Some(())
}

fn xref_stream_num(data: &[u8]) -> Option<u32> {
    data.iter().try_fold(0_u32, |num, byte| {
        num.checked_mul(256)?.checked_add(u32::from(*byte))
    })
}

fn populate_from_xref_table<'a>(
    data: &'a [u8],
    reader: &mut Reader<'a>,
    table: &mut Table,
    visited: &mut BTreeSet<usize>,
) -> Option<usize> {
    let (trailer_offset, trailer) = read_xref_table_trailer(&mut reader.clone())?;

    reader.skip_white_spaces();
    reader.forward_tag(b"xref")?;
    reader.skip_white_spaces();

    let mut max_obj = 0;

    if let Some(prev) = trailer.get::<i32>(PREV) {
        populate_xref_impl_inner(data, prev as usize, table, visited)?;
    }

    // In hybrid files, `XRefStm` entries override `Prev` ones.
    if let Some(xref_stm) = trailer.get::<i32>(XREF_STM) {
        let mut stm_reader = Reader::new_with(data, xref_stm as usize);
        stm_reader.skip_white_spaces_and_comments();
        populate_from_xref_stream(data, &mut stm_reader, table, None)?;
    }

    while let Some(header) = SubsectionHeader::read(reader) {
        reader.skip_white_spaces();

        let start = header.start;
        let end = start.checked_add(header.num_entries)?;

        for obj_number in start..end {
            max_obj = max(max_obj, obj_number);
            let bytes = reader.read_bytes(XREF_ENTRY_LEN)?;
            let entry = XRefEntry::read(bytes)?;

            // Entries beyond `Size` are not ignored.
            if entry.used {
                table.insert(
                    ObjectIdentifier::new(obj_number, entry.gen_number),
                    EntryType::Normal(entry.offset),
                );
            }
        }
    }

    Some(trailer_offset)
}

struct SubsectionHeader {
    start: u32,
    num_entries: u32,
}

impl SubsectionHeader {
    fn read(r: &mut Reader<'_>) -> Option<Self> {
        r.attempt(|r| {
            r.skip_white_spaces();
            let start = r.read_integer()?;
            r.skip_white_spaces();
            let num_entries = r.read_integer()?;
            r.skip_white_spaces();

            Some(Self { start, num_entries })
        })
    }
}

#[derive(Debug)]
struct XRefEntry {
    offset: usize,
    gen_number: i32,
    used: bool,
}

impl XRefEntry {
    fn read(data: &[u8]) -> Option<Self> {
        #[inline(always)]
        fn parse_u32(data: &[u8]) -> Option<u32> {
            let mut accum = 0_u32;

            for byte in data {
                accum = accum.checked_mul(10)?;

                match *byte {
                    b'0'..=b'9' => accum = accum.checked_add((*byte - b'0') as u32)?,
                    _ => return None,
                }
            }

            Some(accum)
        }

        let offset = parse_u32(&data[0..10])? as usize;
        let gen_number = i32::try_from(parse_u32(&data[11..16])?).ok()?;

        let used = data[17] == b'n';

        Some(Self {
            offset,
            gen_number,
            used,
        })
    }
}

fn read_xref_table_trailer<'a>(reader: &mut Reader<'a>) -> Option<(usize, Dict<'a>)> {
    reader.skip_white_spaces();
    reader.forward_tag(b"xref")?;
    reader.skip_white_spaces();

    while let Some(header) = SubsectionHeader::read(reader) {
        let len = XREF_ENTRY_LEN.checked_mul(header.num_entries as usize)?;
        reader.jump(reader.offset().checked_add(len)?);
    }

    reader.skip_white_spaces();
    reader.forward_tag(b"trailer")?;
    reader.skip_white_spaces();

    Some((reader.offset(), Dict::read(reader, Origin::Detached)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::vec;
    use hayro_test_support::check_peak_memory;

    #[test]
    fn circular_prev_chain() {
        let mut pdf = b"%PDF-1.0\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_vec();
        let expected_xref_pos = pdf.len();
        pdf.extend_from_slice(
            format!(
                "xref\n\
                 0 1\n\
                 0000000000 65535 f \r\n\
                 trailer\n<< /Size 1 /Root 1 0 R /Prev {expected_xref_pos} >>\n\
                 startxref\n{expected_xref_pos}\n%%EOF"
            )
            .as_bytes(),
        );

        let mut table = Table::default();
        let xref_pos = find_last_xref_pos(pdf.as_ref()).unwrap();
        assert!(populate_xref_impl(pdf.as_ref(), xref_pos, &mut table).is_none());
    }

    #[test]
    fn hybrid_xref_ignores_prev_of_supplement() {
        let prev = 0;
        let mut data = b"xref\n1 3\n0000000011 00000 n \n0000000012 00000 n \n\
            0000000013 00000 n \ntrailer\n<< /Size 4 >>\n"
            .to_vec();
        let stm = data.len();
        data.extend_from_slice(
            format!(
                "4 0 obj\n<< /Type /XRef /Size 5 /W [1 1 0] /Index [2 2] /Prev {prev} /Length 4 >>\n\
                 stream\n\x01\x16\x01\x17\nendstream\nendobj\n"
            )
            .as_bytes(),
        );
        let pos = data.len();
        data.extend_from_slice(
            format!(
                "xref\n3 1\n0000000033 00000 n \ntrailer\n\
                 << /Size 5 /Prev {prev} /XRefStm {stm} >>\n"
            )
            .as_bytes(),
        );

        let mut table = Table::default();
        assert!(populate_xref_impl(&data, pos, &mut table).is_some());
        assert_eq!(
            table.entries[&ObjectIdentifier::new(1, 0)],
            EntryType::Normal(11)
        );
        assert_eq!(
            table.entries[&ObjectIdentifier::new(2, 0)],
            EntryType::Normal(22)
        );
        assert_eq!(
            table.entries[&ObjectIdentifier::new(3, 0)],
            EntryType::Normal(33)
        );
    }

    #[test]
    fn hybrid_xref_supplement_shared_by_two_sections() {
        let mut data = b"3 0 obj\n<< /Type /XRef /Size 4 /W [1 1 0] /Index [1 1] /Length 2 >>\n\
            stream\n\x01\x15\nendstream\nendobj\n"
            .to_vec();
        let prev = data.len();
        data.extend_from_slice(
            b"xref\n2 1\n0000000012 00000 n \ntrailer\n<< /Size 4 /XRefStm 0 >>\n",
        );
        let pos = data.len();
        data.extend_from_slice(
            format!(
                "xref\n4 1\n0000000034 00000 n \ntrailer\n\
                 << /Size 5 /Prev {prev} /XRefStm 0 >>\n"
            )
            .as_bytes(),
        );

        let mut table = Table::default();
        assert!(populate_xref_impl(&data, pos, &mut table).is_some());
        assert_eq!(
            table.entries[&ObjectIdentifier::new(1, 0)],
            EntryType::Normal(21)
        );
        assert_eq!(
            table.entries[&ObjectIdentifier::new(2, 0)],
            EntryType::Normal(12)
        );
        assert_eq!(
            table.entries[&ObjectIdentifier::new(4, 0)],
            EntryType::Normal(34)
        );
    }

    #[test]
    fn find_last_xref_uses_last_startxref() {
        let pdf = b"%PDF-1.0\nstartxref\n5\n%%EOF\nstartxref\n42\n%%EOF";
        assert_eq!(find_last_xref_pos(pdf), Some(42));
    }

    #[test]
    fn xref_table_trailer_rejects_overflowing_entry_skip() {
        let data = b"xref\n0 999999999999999999999\ntrailer\n<<>>";
        let mut reader = Reader::new(data);
        assert!(read_xref_table_trailer(&mut reader).is_none());
    }

    #[test]
    fn xref_stream_entries_without_offset() {
        let data = b"1 0 obj\n<< /Type /XRef /Size 1000000 /W [0 0 0] /Length 0 >>\n\
            stream\n\nendstream\nendobj\n";

        check_peak_memory(100_000, || {
            populate_xref_impl(data, 0, &mut Table::default());
        });
    }

    #[test]
    fn xref_stream_wide_type_field() {
        let data = [0, 1, 0, 10, 0, 0, 1, 0, 20, 0];
        let mut table = Table::default();
        let result = xref_stream_subsection(&mut Reader::new(&data), 0, 2, 2, 2, 1, &mut table);
        assert!(result.is_some());
        assert!(matches!(
            table.entries.get(&ObjectIdentifier::new(0, 0)),
            Some(EntryType::Normal(10))
        ));
        assert!(matches!(
            table.entries.get(&ObjectIdentifier::new(1, 0)),
            Some(EntryType::Normal(20))
        ));
    }

    #[test]
    fn xref_stream_unknown_type_is_null() {
        let data = [3, 0, 10, 0, 1, 0, 20, 0];
        let mut table = Table::default();
        let result = xref_stream_subsection(&mut Reader::new(&data), 0, 2, 1, 2, 1, &mut table);
        assert!(result.is_some());
        assert!(!table.entries.contains_key(&ObjectIdentifier::new(0, 0)));
        assert!(matches!(
            table.entries.get(&ObjectIdentifier::new(1, 0)),
            Some(EntryType::Normal(20))
        ));
    }

    #[test]
    fn xref_stream_subsection_rejects_overflowing_object_number() {
        let data = [1, 0, 1, 0];
        let mut table = Table::default();
        let result =
            xref_stream_subsection(&mut Reader::new(&data), u32::MAX, 2, 1, 1, 0, &mut table);
        assert!(result.is_none());
        assert!(
            table
                .entries
                .contains_key(&ObjectIdentifier::new(u32::MAX, 0))
        );
    }

    #[test]
    fn xref_stream_subsection_reads_all_offset_widths() {
        for width in 2..=12 {
            let mut data = vec![0; width + 1];
            data[0] = 1;
            data[width - 1..].copy_from_slice(&[0x12, 0x34]);

            let mut table = Table::default();
            let mut reader = Reader::new(&data);
            xref_stream_subsection(&mut reader, 7, 1, 1, width as u8, 0, &mut table).unwrap();

            assert!(matches!(
                table.entries.get(&ObjectIdentifier::new(7, 0)),
                Some(EntryType::Normal(0x1234))
            ));
        }
    }
}
