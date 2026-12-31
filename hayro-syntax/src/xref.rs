//! Reading and querying the xref table of a PDF file.

use crate::PdfData;
use crate::crypto::{DecryptionError, DecryptionTarget, Decryptor};
use crate::metadata::Metadata;
use crate::object::dict::keys::{
    AUTHOR, CREATION_DATE, CREATOR, ENCRYPT, FIRST, ID, INDEX, INFO, KEYWORDS, LENGTH, METADATA,
    MOD_DATE, N, OCPROPERTIES, PAGES, PREV, PRODUCER, ROOT, SIZE, SUBJECT, TITLE, TYPE, VERSION, W,
    XREF_STM,
};
use crate::object::dict::names::{CATALOG, OBJ_STM};
use crate::object::stream::skip_stream_start;
use crate::object::{
    self, Array, DateTime, Dict, FromObject, Name, Object, ObjectIdentifier, Origin, Stream,
};
use crate::pdf::{LoadPdfError, PdfVersion};
use crate::reader::Reader;
use crate::sync::{FxHashMap, FxHashSet, OnceLock};
use crate::trivia::is_white_space_character;
use crate::util::{find_needle, findr_needle};
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::max;
use core::fmt::{Debug, Formatter};
use core::ops::Range;

const XREF_ENTRY_LEN: usize = 20;

const MAX_XREF_CHAIN_DEPTH: usize = 256;

// The dictionary of an object stream can refer to objects in other object streams.
const MAX_OBJECT_STREAM_DEPTH: u8 = 32;

/// An xref table.
pub struct XRef {
    data: PdfData,
    table: Table,
    // Built from the objects in the file once an entry of `table` turns out to be wrong.
    repaired: OnceLock<Table>,
    decryptor: Option<Decryptor>,
    // The start of an xref section, and the offset of the trailer in it.
    trailer_offset: Option<(usize, usize)>,
    root_id: ObjectIdentifier,
}

impl XRef {
    /// Return the object with the given identifier.
    pub fn get<'a, T: FromObject<'a>>(&'a self, id: ObjectIdentifier) -> Option<T> {
        self.load(id, 0, Object::read_indirect)?.cast()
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

    pub(crate) fn is_repaired(&self) -> bool {
        self.repaired.get().is_some()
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
            .map(|info| parse_metadata(&info))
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
    pub(crate) fn decrypt(
        &self,
        id: ObjectIdentifier,
        data: &[u8],
        target: DecryptionTarget<'_>,
    ) -> Option<Vec<u8>> {
        self.decryptor.as_ref()?.decrypt(id, data, target)
    }

    pub(crate) fn load<'a>(
        &'a self,
        id: ObjectIdentifier,
        object_stream_depth: u8,
        read: ReadObject<'a>,
    ) -> Option<Object<'a>> {
        if !self.is_repaired()
            && let Ok(object) = self.load_from(&self.table, id, object_stream_depth, read)
        {
            return object;
        }

        self.load_from(self.repair(), id, object_stream_depth, read)
            .ok()?
    }

    fn read(data: &PdfData, password: &[u8]) -> Result<Self, LoadPdfError> {
        let mut table = Table::default();
        let trailer_offset = last_xref_pos(data)
            .and_then(|pos| populate_xref_impl(data, pos, &mut table))
            .ok_or(LoadPdfError::Invalid)?;

        if data.is_partial() {
            table.offsets = sorted_offsets(&table.entries);
        }

        let mut xref = Self::with_table(data, table);
        xref.trailer_offset = Some(trailer_offset);
        xref.set_up_decryption(password)?;

        // An encrypted file must not look unencrypted because a read failed.
        if data.is_partial()
            && xref.decryptor.is_none()
            && xref
                .trailer()
                .is_none_or(|trailer| trailer.contains_key(ENCRYPT))
        {
            return Err(LoadPdfError::Invalid);
        }

        xref.root_id = xref
            .trailer()
            .and_then(|trailer| trailer.get_ref(ROOT))
            .ok_or(LoadPdfError::Invalid)?
            .into();

        xref.check_root()?;

        Ok(xref)
    }

    fn rebuild(&mut self, password: &[u8]) -> Result<(), LoadPdfError> {
        let scan = Scan::new(self.data.as_ref());
        self.index(&scan);
        let mut found_root = self.find_root(&scan);

        if self.trailer_offset.is_none() {
            self.trailer_offset = scan
                .trailer_offsets
                .iter()
                .map(|offset| (*offset, 0))
                .rfind(|offset| {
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
            ..Table::default()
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
            let offset = (*offset, 0);
            let root_id = self.trailer_at(offset)?.get_ref(ROOT)?.into();

            if !visited.insert(root_id) {
                return None;
            }

            let root = self.get::<Dict<'_>>(root_id)?;

            root.contains_key(PAGES).then_some((offset, root_id))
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
            decryptor.set_metadata_id(metadata_ref.into());
        }

        Ok(())
    }

    fn trailer(&self) -> Option<Dict<'_>> {
        self.trailer_at(self.trailer_offset?)
    }

    fn trailer_at(&self, (section, offset): (usize, usize)) -> Option<Dict<'_>> {
        let bytes = xref_section(&self.data, section)?.get(offset..)?;

        Dict::read(&mut Reader::new(bytes), Origin::file(self))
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
                let next_offset = table
                    .next_offset(offset)
                    .filter(|&next| next < self.data.len() && self.data.is_partial());
                let end = next_offset.unwrap_or(self.data.len());
                let Some(mut bytes) = self.data.range(offset, end) else {
                    return Ok(None);
                };

                // The next offset might be wrong and cut the object short.
                if next_offset.is_some() && !is_complete(bytes, origin, read) {
                    let Some(all) = self.data.as_ref().get(offset..) else {
                        return Ok(None);
                    };
                    bytes = all;
                }

                let mut r = Reader::new(bytes);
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

struct ObjectStream {
    data: Vec<u8>,
    members: Vec<(u32, Option<Range<usize>>)>,
}

impl ObjectStream {
    fn new(stream: &Stream<'_>) -> Option<Self> {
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

    fn obj_number(&self, index: u32) -> Option<u32> {
        Some(self.members.get(index as usize)?.0)
    }

    fn get<'a>(&'a self, index: u32, origin: Origin<'a>) -> Option<Object<'a>> {
        let range = self.members.get(index as usize)?.1.clone()?;

        Object::read(&mut Reader::new(&self.data[range]), origin)
    }
}

#[derive(Default)]
struct Table {
    entries: FxHashMap<ObjectIdentifier, EntryType>,
    // One slot for each object stream that `entries` refers to.
    object_streams: FxHashMap<u32, OnceLock<Option<ObjectStream>>>,
    // Only filled for streams.
    offsets: Vec<usize>,
}

impl Table {
    fn insert(&mut self, id: ObjectIdentifier, entry: EntryType) {
        if let EntryType::ObjStream(obj_stream_number, _) = entry {
            self.object_streams.entry(obj_stream_number).or_default();
        }

        self.entries.insert(id, entry);
    }

    fn next_offset(&self, offset: usize) -> Option<usize> {
        let next = self.offsets.partition_point(|&o| o <= offset);

        self.offsets.get(next).copied()
    }

    fn clear_object_streams(&mut self) {
        for object_stream in self.object_streams.values_mut() {
            object_stream.take();
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum EntryType {
    Normal(usize),
    ObjStream(u32, u32),
}

#[derive(Default)]
struct Scan {
    entries: FxHashMap<ObjectIdentifier, EntryType>,
    trailer_offsets: Vec<usize>,
    object_streams: Vec<ObjectIdentifier>,
    root_id: Option<ObjectIdentifier>,
}

impl Scan {
    fn new(data: &[u8]) -> Self {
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

                if Object::skip(&mut body, true).is_some() {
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

/// Whether the bytes contain the end of the object they start with.
fn is_complete<'a>(bytes: &'a [u8], origin: Origin<'a>, read: ReadObject<'a>) -> bool {
    let mut r = Reader::new(bytes);
    r.skip_white_spaces_and_comments();

    if ObjectIdentifier::read_header(&mut r).is_none() {
        return false;
    }

    r.skip_white_spaces_and_comments();

    match read(&mut r, origin) {
        // The data itself can contain `endstream`.
        Some(Object::Stream(stream)) if stream.is_short() => return false,
        // Only the dictionary of the stream was asked for.
        Some(Object::Dict(_)) if skip_stream_start(&mut r.clone()).is_some() => return true,
        Some(_) => {}
        None => return false,
    }

    r.skip_white_spaces_and_comments();
    r.peek_tag(b"endobj").is_some()
}

fn last_xref_pos(data: &PdfData) -> Option<usize> {
    let len = data.len();
    let mut size = if data.is_partial() { 1024 } else { len };

    loop {
        size = size.min(len);

        if let Some(pos) = find_last_xref_pos(data.range(len - size, len)?) {
            return Some(pos);
        }

        if size == len {
            return None;
        }

        size = size.saturating_mul(64);
    }
}

/// The bytes from `pos` on, at least up to the end of the xref section there.
fn xref_section(data: &PdfData, pos: usize) -> Option<&[u8]> {
    let mut end = if data.is_partial() {
        pos.saturating_add(16 * 1024)
    } else {
        data.len()
    };

    loop {
        let section = data.range(pos, end)?;

        if end >= data.len() {
            return Some(section);
        }

        let mut reader = Reader::new(section);
        reader.skip_white_spaces_and_comments();

        if read_xref_table_trailer(&mut reader.clone()).is_some()
            || read_xref_stream(&mut reader).is_some_and(|(_, stream)| !stream.is_short())
        {
            return Some(section);
        }

        end = pos.saturating_add((end - pos).saturating_mul(8));
    }
}

fn sorted_offsets(entries: &FxHashMap<ObjectIdentifier, EntryType>) -> Vec<usize> {
    let mut offsets: Vec<_> = entries
        .values()
        .filter_map(|e| match e {
            EntryType::Normal(offset) => Some(*offset),
            EntryType::ObjStream(..) => None,
        })
        .collect();
    offsets.sort_unstable();

    offsets
}

fn find_last_xref_pos(data: &[u8]) -> Option<usize> {
    let needle = b"startxref";
    let pos = findr_needle(data, needle)?;
    let mut finder = Reader::new(data);
    finder.jump(pos);
    finder.forward_tag(needle)?;
    finder.skip_white_spaces_and_comments();
    finder.read_integer()
}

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

fn parse_metadata(info_dict: &Dict<'_>) -> Metadata {
    Metadata {
        creation_date: info_dict
            .get::<object::String<'_>>(CREATION_DATE)
            .and_then(|c| DateTime::from_bytes(&c)),
        modification_date: info_dict
            .get::<object::String<'_>>(MOD_DATE)
            .and_then(|c| DateTime::from_bytes(&c)),
        title: info_dict
            .get::<object::String<'_>>(TITLE)
            .map(|t| Box::from(t.as_bytes())),
        author: info_dict
            .get::<object::String<'_>>(AUTHOR)
            .map(|t| Box::from(t.as_bytes())),
        subject: info_dict
            .get::<object::String<'_>>(SUBJECT)
            .map(|t| Box::from(t.as_bytes())),
        keywords: info_dict
            .get::<object::String<'_>>(KEYWORDS)
            .map(|t| Box::from(t.as_bytes())),
        creator: info_dict
            .get::<object::String<'_>>(CREATOR)
            .map(|t| Box::from(t.as_bytes())),
        producer: info_dict
            .get::<object::String<'_>>(PRODUCER)
            .map(|t| Box::from(t.as_bytes())),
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

fn populate_xref_impl(data: &PdfData, pos: usize, table: &mut Table) -> Option<(usize, usize)> {
    let mut visited = BTreeSet::new();
    populate_xref_impl_inner(data, pos, table, &mut visited)
}

fn populate_xref_impl_inner(
    data: &PdfData,
    pos: usize,
    table: &mut Table,
    visited: &mut BTreeSet<usize>,
) -> Option<(usize, usize)> {
    if !visited.insert(pos) {
        return None;
    }

    if visited.len() > MAX_XREF_CHAIN_DEPTH {
        return None;
    }

    let mut reader = Reader::new(xref_section(data, pos)?);
    // In case the position points to before the object number of a xref stream.
    reader.skip_white_spaces_and_comments();

    let trailer_offset = if ObjectIdentifier::read_header(&mut reader.clone()).is_some() {
        populate_from_xref_stream(data, &mut reader, table, Some(visited))
    } else {
        populate_from_xref_table(data, &mut reader, table, visited)
    }?;

    Some((pos, trailer_offset))
}

fn populate_from_xref_stream<'a>(
    data: &'a PdfData,
    reader: &mut Reader<'a>,
    table: &mut Table,
    visited: Option<&mut BTreeSet<usize>>,
) -> Option<usize> {
    let (trailer_offset, stream) = read_xref_stream(reader)?;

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
    data: &'a PdfData,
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
        let mut stm_reader = Reader::new(xref_section(data, xref_stm as usize)?);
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

fn read_xref_stream<'a>(reader: &mut Reader<'a>) -> Option<(usize, Stream<'a>)> {
    ObjectIdentifier::read_header(reader)?;
    reader.skip_white_spaces_and_comments();
    let trailer_offset = reader.offset();

    Some((
        trailer_offset,
        Object::read_indirect(reader, Origin::Detached)?.cast()?,
    ))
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
    use crate::object::FromBytes;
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
        assert!(populate_xref_impl(&pdf.into(), xref_pos, &mut table).is_none());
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
        assert!(populate_xref_impl(&data.into(), pos, &mut table).is_some());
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
        assert!(populate_xref_impl(&data.into(), pos, &mut table).is_some());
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
        let data = b"1 0 obj\n<< /Type /XRef /Size 2147483647 /W [0 0 0] /Length 0 >>\n\
            stream\n\nendstream\nendobj\n";

        populate_xref_impl(&data.to_vec().into(), 0, &mut Table::default());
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
