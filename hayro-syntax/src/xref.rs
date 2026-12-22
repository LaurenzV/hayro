//! Reading and querying the xref table of a PDF file.

use crate::PdfData;
use crate::crypto::{DecryptionError, DecryptionTarget, Decryptor};
use crate::data::Data;
use crate::metadata::Metadata;
use crate::object::dict::keys::{
    AUTHOR, CATALOG, CREATION_DATE, CREATOR, ENCRYPT, FIRST, ID, INDEX, INFO, KEYWORDS, LENGTH,
    METADATA, MOD_DATE, N, OBJ_STM, OCPROPERTIES, PAGES, PREV, PRODUCER, ROOT, SIZE, SUBJECT,
    TITLE, TYPE, VERSION, W, XREF_STM,
};
use crate::object::stream::skip_stream_start;
use crate::object::{
    self, Array, DateTime, Dict, FromObject, MaybeRef, Name, Object, ObjectIdentifier, Origin,
    Stream,
};
use crate::pdf::PdfVersion;
use crate::reader::Reader;
use crate::sync::{Arc, FxHashMap, RwLock, RwLockExt};
use crate::trivia::is_white_space_character;
use crate::util::{find_needle, findr_needle};
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::max;
use core::ops::{Deref, Range};

const XREF_ENTRY_LEN: usize = 20;

const MAX_XREF_CHAIN_DEPTH: usize = 256;

// The dictionary of an object stream can refer to objects in other object streams.
const MAX_OBJECT_STREAM_DEPTH: u8 = 32;

/// An xref table.
#[derive(Debug, Clone)]
pub struct XRef(Arc<Repr>);

impl XRef {
    /// Return the object with the given identifier.
    pub fn get<'a, T: FromObject<'a>>(&'a self, id: ObjectIdentifier) -> Option<T> {
        self.load(id, 0, Object::read_indirect)?.cast()
    }

    /// Return the object ID of the root dictionary.
    pub fn root_id(&self) -> ObjectIdentifier {
        self.trailer_data().root_ref
    }

    /// Whether the PDF has optional content groups.
    pub fn has_optional_content_groups(&self) -> bool {
        self.0.has_ocgs
    }

    pub(crate) fn len(&self) -> usize {
        self.0.map.get().xref_map.len()
    }

    pub(crate) fn is_repaired(&self) -> bool {
        self.0.map.get().repaired
    }

    pub(crate) fn trailer_data(&self) -> &TrailerData {
        &self.0.trailer_data
    }

    pub(crate) fn metadata(&self) -> &Metadata {
        &self.0.metadata
    }

    pub(crate) fn objects(&self) -> impl IntoIterator<Item = Object<'_>> + '_ {
        let locked = self.0.map.get();
        let mut elements = locked
            .xref_map
            .iter()
            .map(|(id, e)| {
                let offset = match e {
                    EntryType::Normal(o) => (*o, 0),
                    EntryType::ObjStream(id, index) => {
                        if let Some(EntryType::Normal(offset)) =
                            locked.xref_map.get(&ObjectIdentifier::new(*id, 0))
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
        self.0.decryptor.is_some()
    }

    #[inline]
    pub(crate) fn decrypt(
        &self,
        id: ObjectIdentifier,
        data: &[u8],
        target: DecryptionTarget<'_>,
    ) -> Option<Vec<u8>> {
        self.0.decryptor.as_ref()?.decrypt(id, data, target)
    }

    pub(crate) fn load<'a>(
        &'a self,
        id: ObjectIdentifier,
        object_stream_depth: u8,
        read: ReadObject<'a>,
    ) -> Option<Object<'a>> {
        let repr = &self.0;

        // The flag must describe the map this entry came from.
        let (entry, was_repaired, next_offset) = {
            let locked = repr.map.get();
            let entry = *locked.xref_map.get(&id)?;
            let next_offset = match entry {
                EntryType::Normal(offset) => locked.next_offset(offset),
                EntryType::ObjStream(..) => None,
            };
            (entry, locked.repaired, next_offset)
        };

        match entry {
            EntryType::Normal(offset) => {
                let origin = Origin::File {
                    xref: self,
                    id: Some(id),
                    in_object_stream: false,
                    object_stream_depth,
                };
                let data = repr.data.get();
                let next_offset =
                    next_offset.filter(|&next| next < data.len() && data.is_partial());
                let mut bytes = data.range(offset, next_offset.unwrap_or(data.len()))?;

                // The next offset might be wrong and cut the object short.
                if next_offset.is_some() && !Self::is_complete(bytes, origin, read) {
                    bytes = data.as_ref().get(offset..)?;
                }

                let mut r = Reader::new(bytes);
                // Some producers point the offset at the EOL before the object.
                r.skip_white_spaces_and_comments();

                if ObjectIdentifier::read_header(&mut r) == Some(id) {
                    r.skip_white_spaces_and_comments();

                    if let Some(object) = read(&mut r, origin) {
                        return Some(object);
                    }
                }
            }
            EntryType::ObjStream(obj_stream_number, index) => {
                let obj_stream_id = ObjectIdentifier::new(obj_stream_number, 0);

                if object_stream_depth >= MAX_OBJECT_STREAM_DEPTH
                    || !matches!(
                        repr.map.get().xref_map.get(&obj_stream_id),
                        Some(EntryType::Normal(_))
                    )
                {
                    return None;
                }

                let object_stream = repr.data.object_stream(
                    obj_stream_id,
                    self,
                    was_repaired,
                    object_stream_depth + 1,
                )?;

                if object_stream.obj_number(index) == Some(id.obj_number) {
                    let origin = Origin::File {
                        xref: self,
                        id: Some(id),
                        in_object_stream: true,
                        object_stream_depth,
                    };

                    return object_stream.get(index, origin);
                }
            }
        }

        if was_repaired {
            return None;
        }

        self.repair();
        self.load(id, object_stream_depth, read)
    }

    fn new(
        data: PdfData,
        xref_map: XrefMap,
        input: XRefInput<'_>,
        repaired: bool,
        password: &[u8],
    ) -> Result<Self, XRefError> {
        // The trailer can only be resolved once the xref exists.
        let trailer_data = TrailerData::dummy();
        let offsets = if data.is_partial() {
            sorted_offsets(&xref_map)
        } else {
            vec![]
        };

        let mut xref = Self(Arc::new(Repr {
            data: Arc::new(Data::new(data)),
            map: Arc::new(RwLock::new(MapRepr {
                xref_map,
                repaired,
                offsets,
            })),
            decryptor: None,
            has_ocgs: false,
            metadata: Arc::new(Metadata::default()),
            trailer_data,
            password: password.to_vec(),
        }));

        // Read the trailer twice so the catalog can be in an encrypted object stream.

        let mut decryptor = {
            match input {
                XRefInput::TrailerDictData(trailer_dict_data) => {
                    let mut r = Reader::new(trailer_dict_data);

                    let trailer_dict =
                        Dict::read(&mut r, Origin::file(&xref)).ok_or(XRefError::Unknown)?;

                    get_decryptor(&trailer_dict, password)?
                }
                XRefInput::RootRef(_) => None,
            }
        };

        let repr = Arc::make_mut(&mut xref.0);
        repr.decryptor = decryptor.clone().map(Arc::new);
        // Object streams loaded before decryption was set up are unusable.
        repr.data = Arc::new(Data::new(repr.data.get().clone()));

        let (trailer_data, has_ocgs, metadata) = match input {
            XRefInput::TrailerDictData(trailer_dict_data) => {
                let mut r = Reader::new(trailer_dict_data);

                let trailer_dict =
                    Dict::read(&mut r, Origin::file(&xref)).ok_or(XRefError::Unknown)?;

                let root_ref = trailer_dict.get_ref(ROOT).ok_or(XRefError::Unknown)?;
                let root = trailer_dict
                    .get::<Dict<'_>>(ROOT)
                    .ok_or(XRefError::Unknown)?;
                let metadata = trailer_dict
                    .get::<Dict<'_>>(INFO)
                    .map(|d| parse_metadata(&d))
                    .unwrap_or_default();
                let pages_ref = root.get_ref(PAGES).ok_or(XRefError::Unknown)?;
                let has_ocgs = root.get::<Dict<'_>>(OCPROPERTIES).is_some();

                if let Some(decryptor) = &mut decryptor
                    && let Some(metadata_ref) = root.get_ref(METADATA)
                {
                    decryptor.set_metadata_id(metadata_ref.into());
                }

                let version = root
                    .get::<Name<'_>>(VERSION)
                    .and_then(|v| PdfVersion::from_bytes(v.deref()));

                let td = TrailerData {
                    pages_ref: pages_ref.into(),
                    root_ref: root_ref.into(),
                    version,
                };

                (td, has_ocgs, metadata)
            }
            XRefInput::RootRef(root_ref) => {
                let root = xref.get::<Dict<'_>>(root_ref).ok_or(XRefError::Unknown)?;
                let pages_ref = root.get_ref(PAGES).ok_or(XRefError::Unknown)?;

                let td = TrailerData {
                    pages_ref: pages_ref.into(),
                    root_ref,
                    version: None,
                };

                (td, false, Metadata::default())
            }
        };

        let repr = Arc::make_mut(&mut xref.0);
        repr.trailer_data = trailer_data;
        repr.decryptor = decryptor.map(Arc::new);
        repr.has_ocgs = has_ocgs;
        repr.metadata = Arc::new(metadata);

        Ok(xref)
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

    fn repair(&self) {
        let r = &self.0;
        let mut locked = r.map.put();
        if locked.repaired {
            return;
        }

        let (xref_map, _) = fallback_xref_map(r.data.get(), &r.password);
        locked.xref_map = xref_map;
        locked.repaired = true;
    }
}

pub(crate) fn root_xref(data: PdfData, password: &[u8]) -> Result<XRef, XRefError> {
    let mut xref_map = FxHashMap::default();
    let xref_pos = last_xref_pos(&data).ok_or(XRefError::Unknown)?;
    let trailer = populate_xref_impl(&data, xref_pos, &mut xref_map).ok_or(XRefError::Unknown)?;

    XRef::new(
        data.clone(),
        xref_map,
        XRefInput::TrailerDictData(trailer),
        false,
        password,
    )
}

pub(crate) fn fallback(data: PdfData, password: &[u8]) -> Option<XRef> {
    let (xref_map, xref_input) = fallback_xref_map(&data, password);

    if let Some(xref_input) = xref_input {
        XRef::new(data.clone(), xref_map, xref_input, true, password).ok()
    } else {
        None
    }
}

#[derive(Debug, Copy, Clone)]
pub(crate) enum XRefError {
    Unknown,
    Encryption(DecryptionError),
}

#[derive(Debug, Copy, Clone)]
pub(crate) struct TrailerData {
    pub(crate) pages_ref: ObjectIdentifier,
    pub(crate) root_ref: ObjectIdentifier,
    pub(crate) version: Option<PdfVersion>,
}

impl TrailerData {
    fn dummy() -> Self {
        Self {
            pages_ref: ObjectIdentifier::new(0, 0),
            root_ref: ObjectIdentifier::new(0, 0),
            version: None,
        }
    }
}

pub(crate) struct ObjectStream {
    data: Vec<u8>,
    members: Vec<(u32, Option<Range<usize>>)>,
}

impl ObjectStream {
    pub(crate) fn new(stream: &Stream<'_>) -> Option<Self> {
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

pub(crate) type ReadObject<'a> = fn(&mut Reader<'a>, Origin<'a>) -> Option<Object<'a>>;

type XrefMap = FxHashMap<ObjectIdentifier, EntryType>;

#[derive(Debug, Copy, Clone)]
enum XRefInput<'a> {
    TrailerDictData(&'a [u8]),
    RootRef(ObjectIdentifier),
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
            || read_xref_stream(&mut reader).is_some_and(|stream| !stream.is_short())
        {
            return Some(section);
        }

        end = pos.saturating_add((end - pos).saturating_mul(8));
    }
}

fn sorted_offsets(map: &XrefMap) -> Vec<usize> {
    let mut offsets: Vec<_> = map
        .values()
        .filter_map(|e| match e {
            EntryType::Normal(offset) => Some(*offset),
            EntryType::ObjStream(..) => None,
        })
        .collect();
    offsets.sort_unstable();

    offsets
}

#[derive(Debug, Clone)]
struct Repr {
    data: Arc<Data>,
    map: Arc<RwLock<MapRepr>>,
    metadata: Arc<Metadata>,
    decryptor: Option<Arc<Decryptor>>,
    has_ocgs: bool,
    password: Vec<u8>,
    trailer_data: TrailerData,
}

#[derive(Debug)]
struct MapRepr {
    xref_map: XrefMap,
    repaired: bool,
    // Only filled for streams.
    offsets: Vec<usize>,
}

impl MapRepr {
    fn next_offset(&self, offset: usize) -> Option<usize> {
        let next = self.offsets.partition_point(|&o| o <= offset);

        self.offsets.get(next).copied()
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum EntryType {
    Normal(usize),
    ObjStream(u32, u32),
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

fn get_decryptor(trailer_dict: &Dict<'_>, password: &[u8]) -> Result<Option<Decryptor>, XRefError> {
    let Some(encryption_dict) = trailer_dict.get::<Dict<'_>>(ENCRYPT) else {
        return Ok(None);
    };

    let id = trailer_dict
        .get::<Array<'_>>(ID)
        .and_then(|a| a.iter::<object::String<'_>>().next())
        .map(|id| id.to_vec())
        .unwrap_or_default();

    Decryptor::new(&encryption_dict, &id, password)
        .map(Some)
        .map_err(XRefError::Encryption)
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

fn fallback_xref_map<'a>(data: &'a PdfData, password: &[u8]) -> (XrefMap, Option<XRefInput<'a>>) {
    fallback_xref_map_inner(data, Origin::Detached, true, password)
}

fn fallback_xref_map_inner<'a>(
    data: &'a PdfData,
    mut origin: Origin<'a>,
    recurse: bool,
    password: &[u8],
) -> (XrefMap, Option<XRefInput<'a>>) {
    let mut xref_map = FxHashMap::default();
    let mut trailer_dicts = vec![];
    let mut root_ref = None;

    let mut r = Reader::new(data.as_ref());

    let mut last_obj_num = None;
    let mut more_stream_ends = true;

    loop {
        let cur_pos = r.offset();

        let mut old_r = r.clone();

        if r.peek_byte().is_some_and(|b: u8| b.is_ascii_digit()) {
            if let Some(obj_id) = ObjectIdentifier::read_header(&mut r) {
                let mut cloned = r.clone();
                cloned.skip_white_spaces_and_comments();
                if Object::skip(&mut cloned, true).is_some() {
                    xref_map.insert(obj_id, EntryType::Normal(cur_pos));
                    last_obj_num = Some(obj_id);
                    origin = origin.with_id(obj_id);
                }
            } else {
                r.forward_while(|b| !is_white_space_character(b));
            }
        } else {
            if r.peek_tag(b"<<").is_some()
                && let Some(dict) = r.attempt(|r| Dict::read(r, origin))
            {
                let mut stream_data = r.clone();
                let followed_by_stream = skip_stream_start(&mut stream_data).is_some();

                if dict.contains_key(ROOT) {
                    trailer_dicts.push(dict.clone());
                }

                let dict_type = dict.get::<Name<'_>>(TYPE);

                if dict_type.as_deref() == Some(CATALOG) {
                    root_ref = last_obj_num;
                }

                if followed_by_stream
                    && dict_type.as_deref() == Some(OBJ_STM)
                    && let Some(stream) = Object::read_indirect(&mut old_r, origin)
                        .and_then(Object::cast::<Stream<'_>>)
                    && let Some(last_obj_num) = last_obj_num
                    && let Some(obj_stream) = ObjectStream::new(&stream)
                {
                    for (idx, (obj_num, range)) in obj_stream.members.iter().enumerate() {
                        if range.is_none() {
                            continue;
                        }

                        let id = ObjectIdentifier::new(*obj_num, 0);

                        if xref_map
                            .get(&id)
                            .is_none_or(|e| !matches!(e, &EntryType::Normal(_)))
                        {
                            xref_map.insert(
                                id,
                                EntryType::ObjStream(last_obj_num.obj_number, idx as u32),
                            );
                        }
                    }
                }

                // Stream data can contain `<<` by chance, which would be probed as a dict.
                if followed_by_stream {
                    let end = stream_end_from_length(&stream_data, &dict).or_else(|| {
                        let end = more_stream_ends.then(|| find_stream_end(&stream_data))?;
                        more_stream_ends = end.is_some();
                        end
                    });

                    if let Some(end) = end {
                        r.jump(end);
                    }
                }
            } else {
                let old_pos = r.offset;
                r.forward_while(|b| !is_white_space_character(b));
                if r.offset == old_pos {
                    r.read_byte();
                }
            }
        }

        if r.at_end() {
            break;
        }
    }

    let mut trailer_dict = None;

    for dict in trailer_dicts {
        let Some(root) = dict.get_raw(ROOT) else {
            continue;
        };

        let has_catalog = match root {
            MaybeRef::Ref(r) => match xref_map.get(&r.into()) {
                Some(EntryType::Normal(offset)) => {
                    read_indirect_at(data, *offset, origin).is_some_and(is_catalog)
                }
                Some(EntryType::ObjStream(obj_num, idx)) => {
                    if let Some(EntryType::Normal(offset)) =
                        xref_map.get(&ObjectIdentifier::new(*obj_num, 0))
                        && let Some(stream) = read_indirect_at(data, *offset, origin)
                            .and_then(Object::cast::<Stream<'_>>)
                        && let Some(object_stream) = ObjectStream::new(&stream)
                    {
                        object_stream.get(*idx, origin).is_some_and(is_catalog)
                    } else {
                        false
                    }
                }
                None => false,
            },
            MaybeRef::NotRef(object) => is_catalog(object),
        };

        if has_catalog {
            trailer_dict = Some(dict);
        }
    }

    let has_encryption = trailer_dict
        .as_ref()
        .is_some_and(|t| t.contains_key(ENCRYPT));

    if has_encryption && recurse {
        // Redo with a decrypting context to find objects in encrypted object streams.
        if let Ok(xref) = XRef::new(
            data.clone(),
            xref_map.clone(),
            XRefInput::TrailerDictData(trailer_dict.as_ref().map(|d| d.data()).unwrap()),
            true,
            password,
        ) {
            let (patched_map, _) =
                fallback_xref_map_inner(data, Origin::file(&xref), false, password);
            xref_map = patched_map;
        }
    }

    if let Some(trailer_dict_data) = trailer_dict.map(|d| d.data()) {
        (
            xref_map,
            Some(XRefInput::TrailerDictData(trailer_dict_data)),
        )
    } else if let Some(root_ref) = root_ref {
        (xref_map, Some(XRefInput::RootRef(root_ref)))
    } else {
        (xref_map, None)
    }
}

fn is_catalog(object: Object<'_>) -> bool {
    object
        .cast::<Dict<'_>>()
        .is_some_and(|dict| dict.contains_key(PAGES))
}

fn read_indirect_at<'a>(
    data: &'a PdfData,
    offset: usize,
    origin: Origin<'a>,
) -> Option<Object<'a>> {
    let mut r = Reader::new_with(data.as_ref(), offset);
    let id = ObjectIdentifier::read_header(&mut r)?;
    r.skip_white_spaces_and_comments();

    Object::read_indirect(&mut r, origin.with_id(id))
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

fn populate_xref_impl<'a>(
    data: &'a PdfData,
    pos: usize,
    xref_map: &mut XrefMap,
) -> Option<&'a [u8]> {
    let mut visited = BTreeSet::new();
    populate_xref_impl_inner(data, pos, xref_map, &mut visited)
}

fn populate_xref_impl_inner<'a>(
    data: &'a PdfData,
    pos: usize,
    xref_map: &mut XrefMap,
    visited: &mut BTreeSet<usize>,
) -> Option<&'a [u8]> {
    if !visited.insert(pos) {
        return None;
    }

    if visited.len() > MAX_XREF_CHAIN_DEPTH {
        return None;
    }

    let mut reader = Reader::new(xref_section(data, pos)?);
    // In case the position points to before the object number of a xref stream.
    reader.skip_white_spaces_and_comments();

    if ObjectIdentifier::read_header(&mut reader.clone()).is_some() {
        populate_from_xref_stream(data, &mut reader, xref_map, Some(visited))
    } else {
        populate_from_xref_table(data, &mut reader, xref_map, visited)
    }
}

fn populate_from_xref_stream<'a>(
    data: &'a PdfData,
    reader: &mut Reader<'a>,
    insert_map: &mut XrefMap,
    visited: Option<&mut BTreeSet<usize>>,
) -> Option<&'a [u8]> {
    let stream = read_xref_stream(reader)?;

    if let Some(visited) = visited
        && let Some(prev) = stream.dict().get::<i32>(PREV)
    {
        populate_xref_impl_inner(data, prev as usize, insert_map, visited)?;
    }

    let size = stream.dict().get::<u32>(SIZE)?;

    let [f1_len, f2_len, f3_len] = stream.dict().get::<[u8; 3]>(W)?;

    if f2_len == 0 || f2_len > size_of::<u64>() as u8 {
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
                insert_map,
            )?;
        }
    } else {
        xref_stream_subsection(
            &mut xref_reader,
            0,
            size,
            f1_len,
            f2_len,
            f3_len,
            insert_map,
        )?;
    }

    Some(stream.dict().data())
}

fn xref_stream_subsection<'a>(
    xref_reader: &mut Reader<'a>,
    start: u32,
    num_elements: u32,
    f1_len: u8,
    f2_len: u8,
    f3_len: u8,
    insert_map: &mut XrefMap,
) -> Option<()> {
    for i in 0..num_elements {
        let f_type = if f1_len == 0 {
            1
        } else {
            // TODO: Support a first-field width other than 1.
            xref_reader.read_bytes(1)?[0]
        };

        let obj_number = start.checked_add(i)?;

        match f_type {
            0 => {
                xref_reader.skip_bytes(f2_len as usize + f3_len as usize)?;
            }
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

                insert_map.insert(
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

                insert_map.insert(
                    ObjectIdentifier::new(obj_number, gen_number),
                    EntryType::ObjStream(obj_stream_number, index),
                );
            }
            _ => {
                return None;
            }
        }
    }

    Some(())
}

fn xref_stream_num(data: &[u8]) -> Option<u32> {
    Some(match data.len() {
        0 => return None,
        1 => u8::from_be(data[0]) as u32,
        2 => u16::from_be_bytes(data[0..2].try_into().ok()?) as u32,
        3 => u32::from_be_bytes([0, data[0], data[1], data[2]]),
        4 => u32::from_be_bytes(data[0..4].try_into().ok()?),
        8 => {
            if let Ok(num) = u32::try_from(u64::from_be_bytes(data[0..8].try_into().ok()?)) {
                return Some(num);
            } else {
                return None;
            }
        }
        _n => {
            return None;
        }
    })
}

fn populate_from_xref_table<'a>(
    data: &'a PdfData,
    reader: &mut Reader<'a>,
    insert_map: &mut XrefMap,
    visited: &mut BTreeSet<usize>,
) -> Option<&'a [u8]> {
    let trailer = read_xref_table_trailer(&mut reader.clone())?;

    reader.skip_white_spaces();
    reader.forward_tag(b"xref")?;
    reader.skip_white_spaces();

    let mut max_obj = 0;

    if let Some(prev) = trailer.get::<i32>(PREV) {
        populate_xref_impl_inner(data, prev as usize, insert_map, visited)?;
    }

    // In hybrid files, `XRefStm` entries override `Prev` ones.
    if let Some(xref_stm) = trailer.get::<i32>(XREF_STM) {
        let mut stm_reader = Reader::new(xref_section(data, xref_stm as usize)?);
        stm_reader.skip_white_spaces_and_comments();
        populate_from_xref_stream(data, &mut stm_reader, insert_map, None)?;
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
                insert_map.insert(
                    ObjectIdentifier::new(obj_number, entry.gen_number),
                    EntryType::Normal(entry.offset),
                );
            }
        }
    }

    Some(trailer.data())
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

fn read_xref_stream<'a>(reader: &mut Reader<'a>) -> Option<Stream<'a>> {
    ObjectIdentifier::read_header(reader)?;
    reader.skip_white_spaces_and_comments();

    Object::read_indirect(reader, Origin::Detached)?.cast()
}

fn read_xref_table_trailer<'a>(reader: &mut Reader<'a>) -> Option<Dict<'a>> {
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

    Dict::read(reader, Origin::Detached)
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
        let mut map = XrefMap::default();

        for (number, body) in objects {
            let offset = EntryType::Normal(data.len());
            map.insert(ObjectIdentifier::new(*number, 0), offset);
            data.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
        }

        for (number, stream, index) in compressed {
            let entry = EntryType::ObjStream(*stream, *index);
            map.insert(ObjectIdentifier::new(*number, 0), entry);
        }

        let root = XRefInput::RootRef(ObjectIdentifier::new(1, 0));
        XRef::new(data.into(), map, root, true, b"").unwrap()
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

        let mut xref_map = FxHashMap::default();
        let xref_pos = find_last_xref_pos(pdf.as_ref()).unwrap();
        assert!(populate_xref_impl(&pdf.into(), xref_pos, &mut xref_map).is_none());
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
        let table = data.len();
        data.extend_from_slice(
            format!(
                "xref\n3 1\n0000000033 00000 n \ntrailer\n\
                 << /Size 5 /Prev {prev} /XRefStm {stm} >>\n"
            )
            .as_bytes(),
        );

        let mut map = XrefMap::default();
        assert!(populate_xref_impl(&data.into(), table, &mut map).is_some());
        assert_eq!(map[&ObjectIdentifier::new(1, 0)], EntryType::Normal(11));
        assert_eq!(map[&ObjectIdentifier::new(2, 0)], EntryType::Normal(22));
        assert_eq!(map[&ObjectIdentifier::new(3, 0)], EntryType::Normal(33));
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
        let table = data.len();
        data.extend_from_slice(
            format!(
                "xref\n4 1\n0000000034 00000 n \ntrailer\n\
                 << /Size 5 /Prev {prev} /XRefStm 0 >>\n"
            )
            .as_bytes(),
        );

        let mut map = XrefMap::default();
        assert!(populate_xref_impl(&data.into(), table, &mut map).is_some());
        assert_eq!(map[&ObjectIdentifier::new(1, 0)], EntryType::Normal(21));
        assert_eq!(map[&ObjectIdentifier::new(2, 0)], EntryType::Normal(12));
        assert_eq!(map[&ObjectIdentifier::new(4, 0)], EntryType::Normal(34));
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
            let data = PdfData::from(
                format!(
                    "1 0 obj\n<< /Length {length} >>\nstream\n<<)\n{end}\n\
                     2 0 obj\n<< /Length 3 >>\nstream\n>>\x7f\nendstream\nendobj\n\
                     3 0 obj\nnull\nendobj\n"
                )
                .into_bytes(),
            );

            let (xref_map, _) = fallback_xref_map(&data, b"");
            assert!(xref_map.contains_key(&ObjectIdentifier::new(2, 0)));
            assert!(xref_map.contains_key(&ObjectIdentifier::new(3, 0)));
        }
    }

    #[test]
    fn fallback_ignores_objects_in_stream_data() {
        let data = PdfData::from(
            b"1 0 obj\n42\nendobj\n\
              2 0 obj\n<< /Length 17 >>\nstream\n1 0 obj\n43\nendobj\nendstream\nendobj\n"
                .to_vec(),
        );

        let (xref_map, _) = fallback_xref_map(&data, b"");
        assert_eq!(xref_map[&ObjectIdentifier::new(1, 0)], EntryType::Normal(0));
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
    fn xref_offset_before_object_header() {
        let mut pdf = b"%PDF-1.4\n1 0 obj\n<< /Pages 2 0 R >>\nendobj\n".to_vec();
        let offset = pdf.len() - 1;
        pdf.extend_from_slice(b"2 0 obj\n1\nendobj\n2 0 obj\n2\nendobj\n");
        let xref_pos = pdf.len();
        pdf.extend_from_slice(
            format!(
                "xref\n0 3\n0000000000 65535 f \n0000000008 00000 n \n{offset:010} 00000 n \n\
                 trailer\n<< /Size 3 /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF"
            )
            .as_bytes(),
        );

        let xref = root_xref(pdf.into(), b"").unwrap();
        assert_eq!(xref.get::<i32>(ObjectIdentifier::new(2, 0)), Some(1));
    }

    #[test]
    fn xref_stream_subsection_rejects_overflowing_object_number() {
        let data = [1, 0, 1, 0];
        let mut xref_map = FxHashMap::default();
        let result =
            xref_stream_subsection(&mut Reader::new(&data), u32::MAX, 2, 1, 1, 0, &mut xref_map);
        assert!(result.is_none());
        assert!(xref_map.contains_key(&ObjectIdentifier::new(u32::MAX, 0)));
    }
}
