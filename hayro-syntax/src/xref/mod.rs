//! Reading and querying the xref table of a PDF file.

mod object_stream;
mod scan;
mod table;

use crate::PdfData;
use crate::crypto::{DecryptionError, DecryptionTarget, Decryptor};
use crate::metadata::Metadata;
use crate::object::dict::keys::{ENCRYPT, ID, INFO, METADATA, OCPROPERTIES, PAGES, ROOT, VERSION};
use crate::object::{self, Array, Dict, FromObject, Name, Object, ObjectIdentifier, Origin, Ref};
use crate::pdf::{LoadPdfError, PdfVersion};
use crate::reader::Reader;
use crate::sync::{FxHashMap, FxHashSet, OnceLock};
use crate::xref::object_stream::ObjectStream;
use crate::xref::scan::Scan;
use crate::xref::table::{EntryType, Table, find_last_xref_pos, populate_xref_impl};
use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::fmt::{Debug, Formatter};

// The dictionary of an object stream can refer to objects in other object streams.
const MAX_OBJECT_STREAM_DEPTH: u8 = 32;

/// An xref table.
pub struct XRef {
    data: PdfData,
    table: Table,
    // Built from the objects in the file once an entry of `table` turns out to be wrong.
    repaired: OnceLock<Table>,
    decryptor: Option<Decryptor>,
    trailer_offset: Option<usize>,
    root_id: ObjectIdentifier,
}

impl XRef {
    /// Return the object with the given identifier.
    pub fn get<'a, T: FromObject<'a>>(&'a self, id: ObjectIdentifier) -> Option<T> {
        self.load(id, 0, Object::read_indirect)?.cast()
    }

    /// Return a reference to the object with the given identifier.
    pub fn reference(&self, id: ObjectIdentifier) -> Ref<'_> {
        Origin::file(self).reference(id)
    }

    /// Return the object ID of the root dictionary.
    pub fn root_id(&self) -> ObjectIdentifier {
        self.root_id
    }

    /// Whether the PDF has optional content groups.
    pub fn has_optional_content_groups(&self) -> bool {
        self.root()
            .is_some_and(|root| root.get::<Dict<'_>>(OCPROPERTIES).is_some())
    }

    pub(crate) fn new(data: &PdfData, password: &[u8]) -> Result<Self, LoadPdfError> {
        match Self::read(data, password) {
            Err(LoadPdfError::Invalid) => {
                let mut xref = Self::with_table(data, Table::default());
                xref.rebuild(password)?;
                xref.check_root()?;

                Ok(xref)
            }
            result => result,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.current_table().entries.len()
    }

    pub(crate) fn root(&self) -> Option<Dict<'_>> {
        self.get(self.root_id)
    }

    pub(crate) fn version(&self) -> Option<PdfVersion> {
        PdfVersion::from_bytes(&self.root()?.get::<Name<'_>>(VERSION)?)
    }

    pub(crate) fn metadata(&self) -> Metadata {
        self.trailer()
            .and_then(|trailer| trailer.get::<Dict<'_>>(INFO))
            .map(|info| Metadata::from_info(&info))
            .unwrap_or_default()
    }

    pub(crate) fn objects(&self) -> impl IntoIterator<Item = Object<'_>> + '_ {
        let entries = &self.current_table().entries;
        let mut elements = entries
            .iter()
            .map(|(id, e)| {
                let offset = match e {
                    EntryType::Normal(o) => (*o, 0),
                    EntryType::ObjStream(id, index) => {
                        if let Some(EntryType::Normal(offset)) =
                            entries.get(&ObjectIdentifier::new(*id, 0))
                        {
                            (*offset, *index)
                        } else {
                            (usize::MAX, 0)
                        }
                    }
                };

                (*id, offset)
            })
            .collect::<Vec<_>>();

        elements.sort_by_key(|e1| e1.1);

        elements.into_iter().filter_map(|(id, _)| self.get(id))
    }

    #[inline]
    pub(crate) fn is_encrypted(&self) -> bool {
        self.decryptor.is_some()
    }

    #[inline]
    pub(crate) fn decrypt<'a>(
        &self,
        id: ObjectIdentifier,
        data: &'a [u8],
        target: DecryptionTarget<'_>,
    ) -> Option<Cow<'a, [u8]>> {
        self.decryptor.as_ref()?.decrypt(id, data, target)
    }

    pub(crate) fn load<'a>(
        &'a self,
        id: ObjectIdentifier,
        object_stream_depth: u8,
        read: ReadObject<'a>,
    ) -> Option<Object<'a>> {
        if self.repaired.get().is_none()
            && let Ok(object) = self.load_from(&self.table, id, object_stream_depth, read)
        {
            return object;
        }

        self.load_from(self.repair(), id, object_stream_depth, read)
            .ok()?
    }

    fn read(data: &PdfData, password: &[u8]) -> Result<Self, LoadPdfError> {
        let mut table = Table::default();
        let trailer_offset = find_last_xref_pos(data.as_ref())
            .and_then(|pos| populate_xref_impl(data.as_ref(), pos, &mut table))
            .ok_or(LoadPdfError::Invalid)?;

        let mut xref = Self::with_table(data, table);
        xref.trailer_offset = Some(trailer_offset);
        xref.set_up_decryption(password)?;
        xref.root_id = xref
            .trailer()
            .and_then(|trailer| trailer.get_ref(ROOT))
            .ok_or(LoadPdfError::Invalid)?;

        xref.check_root()?;

        Ok(xref)
    }

    fn rebuild(&mut self, password: &[u8]) -> Result<(), LoadPdfError> {
        let scan = Scan::new(self.data.as_ref());
        self.index(&scan);
        let mut found_root = self.find_root(&scan);

        if self.trailer_offset.is_none() {
            self.trailer_offset = scan.trailer_offsets.iter().copied().rfind(|offset| {
                self.trailer_at(*offset)
                    .is_some_and(|trailer| trailer.contains_key(ENCRYPT))
            });
        }

        if self
            .trailer()
            .is_some_and(|trailer| trailer.contains_key(ENCRYPT))
        {
            self.set_up_decryption(password)?;
            // More object streams can be read now.
            self.index(&scan);
            found_root |= self.find_root(&scan);
        }

        found_root.then_some(()).ok_or(LoadPdfError::Invalid)
    }

    fn index(&mut self, scan: &Scan) {
        self.repaired = OnceLock::from(Table {
            entries: scan.entries.clone(),
            object_streams: FxHashMap::default(),
        });

        let mut visited = FxHashSet::default();
        let object_streams = scan
            .object_streams
            .iter()
            .rev()
            .filter(|id| visited.insert(**id))
            .filter_map(|id| Some((id, ObjectStream::new(&self.get(*id)?)?.members)))
            .collect::<Vec<_>>();

        if let Some(table) = self.repaired.get_mut() {
            // Later object streams take precedence, but not over uncompressed objects.
            for (stream_id, members) in object_streams {
                for (index, (obj_number, range)) in members.iter().enumerate().rev() {
                    let id = ObjectIdentifier::new(*obj_number, 0);

                    if range.is_some() && !table.entries.contains_key(&id) {
                        let entry = EntryType::ObjStream(stream_id.obj_number, index as u32);
                        table.insert(id, entry);
                    }
                }
            }
        }
    }

    fn find_root(&mut self, scan: &Scan) -> bool {
        let mut visited = FxHashSet::default();
        let trailer = scan.trailer_offsets.iter().rev().find_map(|offset| {
            let root_id = self.trailer_at(*offset)?.get_ref(ROOT)?;

            if !visited.insert(root_id) {
                return None;
            }

            let root = self.get::<Dict<'_>>(root_id)?;

            root.contains_key(PAGES).then_some((*offset, root_id))
        });

        if let Some((trailer_offset, root_id)) = trailer {
            self.trailer_offset = Some(trailer_offset);
            self.root_id = root_id;
        } else if let Some(root_id) = scan.root_id {
            self.root_id = root_id;
        } else {
            return false;
        }

        true
    }

    fn with_table(data: &PdfData, table: Table) -> Self {
        Self {
            data: data.clone(),
            table,
            repaired: OnceLock::new(),
            decryptor: None,
            trailer_offset: None,
            root_id: ObjectIdentifier::new(0, 0),
        }
    }

    fn set_up_decryption(&mut self, password: &[u8]) -> Result<(), DecryptionError> {
        self.decryptor = match self.trailer() {
            Some(trailer) => get_decryptor(&trailer, password)?,
            None => None,
        };

        if self.decryptor.is_some() {
            // Object streams loaded before decryption was set up are unusable.
            self.table.clear_object_streams();
            self.repaired.take();
        }

        Ok(())
    }

    fn check_root(&mut self) -> Result<(), LoadPdfError> {
        let root = self.root().ok_or(LoadPdfError::Invalid)?;
        root.get_ref(PAGES).ok_or(LoadPdfError::Invalid)?;
        let metadata_ref = root.get_ref(METADATA);

        if let Some(decryptor) = &mut self.decryptor
            && let Some(metadata_ref) = metadata_ref
        {
            decryptor.set_metadata_id(metadata_ref);
        }

        Ok(())
    }

    fn trailer(&self) -> Option<Dict<'_>> {
        self.trailer_at(self.trailer_offset?)
    }

    fn trailer_at(&self, offset: usize) -> Option<Dict<'_>> {
        let mut r = Reader::new_with(self.data.as_ref(), offset);

        Dict::read(&mut r, Origin::file(self))
    }

    fn current_table(&self) -> &Table {
        self.repaired.get().unwrap_or(&self.table)
    }

    fn repair(&self) -> &Table {
        self.repaired.get_or_init(|| {
            let mut xref = Self::with_table(&self.data, Table::default());
            xref.decryptor = self.decryptor.clone();
            xref.index(&Scan::new(self.data.as_ref()));

            xref.repaired.into_inner().unwrap_or_default()
        })
    }

    fn load_from<'a>(
        &'a self,
        table: &'a Table,
        id: ObjectIdentifier,
        object_stream_depth: u8,
        read: ReadObject<'a>,
    ) -> Result<Option<Object<'a>>, WrongEntry> {
        let Some(entry) = table.entries.get(&id) else {
            return Ok(None);
        };

        let origin = Origin::File {
            xref: self,
            id: Some(id),
            in_object_stream: matches!(entry, EntryType::ObjStream(..)),
            object_stream_depth,
        };

        match *entry {
            EntryType::Normal(offset) => {
                let mut r = Reader::new_with(self.data.as_ref(), offset);
                // Some producers point the offset at the EOL before the object.
                r.skip_white_spaces_and_comments();

                if ObjectIdentifier::read_header(&mut r) != Some(id) {
                    return Err(WrongEntry);
                }

                r.skip_white_spaces_and_comments();

                Ok(read(&mut r, origin))
            }
            EntryType::ObjStream(obj_stream_number, index) => {
                let Some(object_stream) =
                    self.object_stream(table, obj_stream_number, object_stream_depth)?
                else {
                    return Ok(None);
                };

                if object_stream.obj_number(index) != Some(id.obj_number) {
                    return Err(WrongEntry);
                }

                Ok(object_stream.get(index, origin))
            }
        }
    }

    fn object_stream<'a>(
        &'a self,
        table: &'a Table,
        obj_number: u32,
        depth: u8,
    ) -> Result<Option<&'a ObjectStream>, WrongEntry> {
        let Some(cached) = table.object_streams.get(&obj_number) else {
            return Ok(None);
        };

        if cached.get().is_none() {
            let id = ObjectIdentifier::new(obj_number, 0);

            if depth >= MAX_OBJECT_STREAM_DEPTH
                || !matches!(table.entries.get(&id), Some(EntryType::Normal(_)))
            {
                return Ok(None);
            }

            // Not in `get_or_init`, because this can load the same object stream again.
            let object_stream = self
                .load_from(table, id, depth + 1, Object::read_indirect)?
                .and_then(|object| ObjectStream::new(&object.cast()?));

            let _ = cached.set(object_stream);
        }

        Ok(cached.get().and_then(Option::as_ref))
    }
}

impl Debug for XRef {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "XRef {{ ... }}")
    }
}

pub(crate) type ReadObject<'a> = fn(&mut Reader<'a>, Origin<'a>) -> Option<Object<'a>>;

struct WrongEntry;

fn get_decryptor(
    trailer_dict: &Dict<'_>,
    password: &[u8],
) -> Result<Option<Decryptor>, DecryptionError> {
    let Some(encryption_dict) = trailer_dict.get::<Dict<'_>>(ENCRYPT) else {
        return Ok(None);
    };

    let id = trailer_dict
        .get::<Array<'_>>(ID)
        .and_then(|a| a.iter::<object::String<'_>>().next())
        .map(|id| id.to_vec())
        .unwrap_or_default();

    Decryptor::new(&encryption_dict, &id, password).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::vec;

    fn xref_from_objects(objects: &[(u32, &str)], compressed: &[(u32, u32, u32)]) -> XRef {
        let mut data = vec![];
        let mut table = Table::default();

        for (number, body) in objects {
            let offset = EntryType::Normal(data.len());
            table.insert(ObjectIdentifier::new(*number, 0), offset);
            data.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
        }

        for (number, stream, index) in compressed {
            let entry = EntryType::ObjStream(*stream, *index);
            table.insert(ObjectIdentifier::new(*number, 0), entry);
        }

        XRef::with_table(&data.into(), table)
    }

    #[test]
    fn object_stream_chain() {
        let len = MAX_OBJECT_STREAM_DEPTH as u32;
        let streams = (0..len)
            .map(|i| {
                let count = if i + 1 == len {
                    "1".into()
                } else {
                    format!("{} 0 R", 101 + i)
                };
                let member = format!("{} 0 1", 100 + i);

                (
                    200 + i,
                    format!(
                        "<< /N {count} /First 6 /Length {} >>\nstream\n{member}\nendstream",
                        member.len()
                    ),
                )
            })
            .collect::<Vec<_>>();
        let mut objects = vec![(1, "<< /Pages 2 0 R >>")];
        objects.extend(streams.iter().map(|(number, body)| (*number, &**body)));
        let compressed = (0..len).map(|i| (100 + i, 200 + i, 0)).collect::<Vec<_>>();

        let xref = xref_from_objects(&objects, &compressed);
        assert_eq!(xref.get::<u32>(ObjectIdentifier::new(100, 0)), Some(1));
    }

    #[test]
    fn object_stream_depending_on_itself() {
        let xref = xref_from_objects(
            &[
                (1, "<< /Pages 2 0 R >>"),
                (
                    3,
                    "<< /Filter 4 0 R /DecodeParms 4 0 R /N 4 0 R /First 4 0 R /Length 4 0 R >>\n\
                     stream\n4 0 1\nendstream",
                ),
            ],
            &[(4, 3, 0)],
        );
        assert_eq!(xref.get::<u32>(ObjectIdentifier::new(4, 0)), None);
    }

    #[test]
    fn object_stream_with_wrong_offset() {
        let mut xref = xref_from_objects(
            &[
                (1, "<< /Pages 2 0 R >>"),
                (
                    3,
                    "<< /Type /ObjStm /N 1 /First 4 /Length 6 >>\nstream\n4 0 42\nendstream",
                ),
                (4, "43"),
            ],
            &[(4, 3, 0)],
        );
        xref.table
            .insert(ObjectIdentifier::new(3, 0), EntryType::Normal(0));

        for _ in 0..2 {
            assert_eq!(xref.get::<u32>(ObjectIdentifier::new(4, 0)), Some(43));
        }
    }
}
