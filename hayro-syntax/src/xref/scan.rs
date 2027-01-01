use crate::object::dict::keys::{LENGTH, ROOT, TYPE};
use crate::object::dict::names::{CATALOG, OBJ_STM};
use crate::object::stream::skip_stream_start;
use crate::object::{Dict, Name, Object, ObjectIdentifier, Origin};
use crate::reader::Reader;
use crate::sync::FxHashMap;
use crate::trivia::is_white_space_character;
use crate::util::find_needle;
use crate::xref::table::EntryType;
use alloc::vec::Vec;

#[derive(Default)]
pub(super) struct Scan {
    pub(super) entries: FxHashMap<ObjectIdentifier, EntryType>,
    pub(super) trailer_offsets: Vec<usize>,
    pub(super) object_streams: Vec<ObjectIdentifier>,
    pub(super) root_id: Option<ObjectIdentifier>,
}

impl Scan {
    pub(super) fn new(data: &[u8]) -> Self {
        let mut scan = Self::default();
        let mut r = Reader::new(data);
        let mut last_id = None;
        let mut more_stream_ends = true;

        while let Some(first) = r.peek_byte() {
            let offset = r.offset();

            if first.is_ascii_digit()
                && let Some(id) = ObjectIdentifier::read_header(&mut r)
            {
                let mut body = r.clone();
                body.skip_white_spaces_and_comments();

                if Object::skip(&mut body, true, 0).is_some() {
                    scan.entries.insert(id, EntryType::Normal(offset));
                    last_id = Some(id);
                }
            } else if first == b'<'
                && let Some(dict) = r.attempt(|r| Dict::read(r, Origin::Detached))
            {
                if dict.contains_key(ROOT) {
                    scan.trailer_offsets.push(offset);
                }

                let dict_type = dict.get::<Name<'_>>(TYPE);

                if dict_type.as_deref() == Some(CATALOG) {
                    scan.root_id = last_id;
                }

                let mut stream_data = r.clone();

                if skip_stream_start(&mut stream_data).is_none() {
                    continue;
                }

                if dict_type.as_deref() == Some(OBJ_STM) {
                    scan.object_streams.extend(last_id);
                }

                // Stream data can contain `<<` by chance, which would be read as a dict.
                let end = stream_end_from_length(&stream_data, &dict).or_else(|| {
                    let end = more_stream_ends.then(|| find_stream_end(&stream_data))?;
                    more_stream_ends = end.is_some();
                    end
                });

                if let Some(end) = end {
                    r.jump(end);
                }
            } else {
                r.forward_while(|b| !is_white_space_character(b));

                if r.offset() == offset {
                    r.forward();
                }
            }
        }

        scan
    }
}

fn stream_end_from_length(data: &Reader<'_>, dict: &Dict<'_>) -> Option<usize> {
    let mut r = data.clone();
    r.read_bytes(dict.get::<u32>(LENGTH)? as usize)?;
    let _ = r.read_eol();
    r.peek_tag(b"endstream")?;

    Some(r.offset())
}

// Also stops at `endobj`, so that a stream without `endstream` doesn't hide the objects after it.
fn find_stream_end(data: &Reader<'_>) -> Option<usize> {
    let mut r = data.clone();

    loop {
        let offset = find_needle(r.tail()?, b"end")?;
        r.read_bytes(offset)?;

        if r.peek_tag(b"endstream").is_some() || r.peek_tag(b"endobj").is_some() {
            return Some(r.offset());
        }

        r.forward_tag(b"end")?;
    }
}

#[cfg(test)]
mod tests {
    use super::Scan;
    use crate::object::ObjectIdentifier;
    use crate::xref::table::EntryType;
    use alloc::format;

    #[test]
    fn fallback_does_not_probe_stream_data() {
        for (length, end) in [
            ("3", "endstream\nendobj"),
            ("4 0 R", "endstream\nendobj"),
            ("9999", "endstream\nendobj"),
            ("3", "endobj"),
            ("3", "endstream"),
        ] {
            let data = format!(
                "1 0 obj\n<< /Length {length} >>\nstream\n<<)\n{end}\n\
                 2 0 obj\n<< /Length 3 >>\nstream\n>>\x7f\nendstream\nendobj\n\
                 3 0 obj\nnull\nendobj\n"
            );

            let entries = Scan::new(data.as_ref()).entries;
            assert!(entries.contains_key(&ObjectIdentifier::new(2, 0)));
            assert!(entries.contains_key(&ObjectIdentifier::new(3, 0)));
        }
    }

    #[test]
    fn fallback_ignores_objects_in_stream_data() {
        let data = b"1 0 obj\n42\nendobj\n\
            2 0 obj\n<< /Length 17 >>\nstream\n1 0 obj\n43\nendobj\nendstream\nendobj\n";

        let entries = Scan::new(data).entries;
        assert_eq!(entries[&ObjectIdentifier::new(1, 0)], EntryType::Normal(0));
    }
}
