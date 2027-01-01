use crate::object::dict::keys::{FIRST, N};
use crate::object::{Object, Origin, Stream};
use crate::reader::Reader;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;

pub(super) struct ObjectStream {
    data: Vec<u8>,
    pub(super) members: Vec<(u32, Option<Range<usize>>)>,
}

impl ObjectStream {
    pub(super) fn new(stream: &Stream<'_>) -> Option<Self> {
        let data = stream.decoded_data().ok()?.into_owned();
        let members = Self::read_members(stream, &data).unwrap_or_default();

        Some(Self { data, members })
    }

    fn read_members(stream: &Stream<'_>, data: &[u8]) -> Option<Vec<(u32, Option<Range<usize>>)>> {
        let num_objects = stream.dict().get::<usize>(N)?;
        let first_offset = stream.dict().get::<usize>(FIRST)?;

        let mut r = Reader::new(data.get(..first_offset)?);
        let mut members = vec![];
        let mut last_start = None;

        for _ in 0..num_objects {
            r.skip_white_spaces_and_comments();
            let obj_num = r.read_integer::<u32>()?;
            r.skip_white_spaces_and_comments();
            let relative_offset = r.read_integer::<usize>()?;

            // Offsets must strictly increase, or members could overlap.
            let start = first_offset
                .checked_add(relative_offset)
                .filter(|&start| start < data.len() && last_start.is_none_or(|last| start > last));
            last_start = start.or(last_start);
            members.push((obj_num, start.map(|start| start..data.len())));
        }

        let mut end = data.len();
        for (_, member) in members.iter_mut().rev() {
            if let Some(range) = member.take() {
                let mut r = Reader::new(&data[range.start..end]);
                r.skip_white_spaces_and_comments();
                if !r.at_end() {
                    *member = Some(range.start + r.offset()..end);
                }
                end = range.start;
            }
        }

        Some(members)
    }

    pub(super) fn obj_number(&self, index: u32) -> Option<u32> {
        Some(self.members.get(index as usize)?.0)
    }

    pub(super) fn get<'a>(&'a self, index: u32, origin: Origin<'a>) -> Option<Object<'a>> {
        let range = self.members.get(index as usize)?.1.clone()?;

        Object::read(&mut Reader::new(&self.data[range]), origin)
    }
}

#[cfg(test)]
mod tests {
    use super::ObjectStream;
    use crate::object::{FromBytes, Object, Origin, Stream};
    use alloc::format;

    fn object_stream(count: usize, header: &str, body: &str) -> ObjectStream {
        let first = header.len();
        let len = first + body.len();
        let data = format!(
            "<< /N {count} /First {first} /Length {len} >> stream\n{header}{body}\nendstream"
        );
        ObjectStream::new(&Stream::from_bytes(data.as_bytes()).unwrap()).unwrap()
    }

    fn member(objects: &ObjectStream, index: u32) -> Option<Object<'_>> {
        objects.get(index, Origin::Detached)
    }

    #[test]
    fn object_stream_header_ends_at_first() {
        let objects = object_stream(2, "1 0 ", "2 4 42");
        assert!(objects.obj_number(1).is_none());
    }

    #[test]
    fn object_stream_member_ends_at_next_start() {
        let objects = object_stream(2, "1 0 2 3 ", "(a 42)");
        assert!(member(&objects, 0).is_none());
        assert_eq!(member(&objects, 1).and_then(Object::cast::<u32>), Some(42));
    }

    #[test]
    fn object_stream_duplicate_and_empty_slots() {
        let objects = object_stream(4, "1 0 2 0 3 2 4 4 ", "11  42");
        assert_eq!(member(&objects, 0).and_then(Object::cast::<u32>), Some(11));
        assert!(member(&objects, 1).is_none());
        assert!(member(&objects, 2).is_none());
        assert_eq!(member(&objects, 3).and_then(Object::cast::<u32>), Some(42));
    }
}
