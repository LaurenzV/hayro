//! Dictionaries.

use crate::object::{
    FromObject, MaybeRef, Name, Object, ObjectIdentifier, Origin, OwnedName, OwnedObject,
};
use crate::reader::Reader;
use crate::sync::Arc;
use crate::xref::XRef;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;
use core::fmt::{Debug, Display, Formatter};
use core::hash::{Hash, Hasher};

const MAX_UNSORTED_LEN: usize = 16;

/// A PDF dictionary.
#[derive(Clone)]
pub struct Dict<'a>(Arc<Repr<'a>>);

impl<'a> Dict<'a> {
    /// Create a new empty dictionary.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Returns the number of entries in the dictionary.
    pub fn len(&self) -> usize {
        match &self.0.source {
            Source::Borrowed { offsets, .. } => offsets.len(),
            Source::Owned(dict) => dict.len(),
        }
    }

    /// Return whether the dictionary is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Checks whether the dictionary contains an entry with a specific key.
    pub fn contains_key(&self, key: impl AsRef<[u8]>) -> bool {
        match &self.0.source {
            Source::Borrowed { offsets, .. } => find(offsets, key.as_ref()).is_some(),
            Source::Owned(dict) => dict.contains_key(key),
        }
    }

    /// Return the value of a key, resolving references.
    #[inline]
    pub fn get<T: FromObject<'a>>(&self, key: impl AsRef<[u8]>) -> Option<T> {
        self.get_raw(key)?.resolve(self.0.origin)
    }

    /// Return the identifier of the object that the value of a key refers to.
    pub fn get_ref(&self, key: impl AsRef<[u8]>) -> Option<ObjectIdentifier> {
        self.get_raw(key)?.ref_id()
    }

    /// Return the unresolved value of a key.
    pub fn get_raw(&self, key: impl AsRef<[u8]>) -> Option<MaybeRef<Object<'a>>> {
        match &self.0.source {
            Source::Borrowed { data, offsets } => {
                let offset = find(offsets, key.as_ref())?;

                MaybeRef::read(&mut Reader::new(&data[offset..]), self.0.origin)
            }
            Source::Owned(dict) => Some(dict.get(key)?.view_with(self.0.origin)),
        }
    }

    /// Returns an iterator over all keys in the dictionary, in no particular order.
    pub fn keys(&self) -> impl Iterator<Item = Name<'a>> {
        let (offsets, dict) = match &self.0.source {
            Source::Borrowed { offsets, .. } => (Some(offsets), None),
            Source::Owned(dict) => (None, Some(dict)),
        };

        let borrowed = offsets.into_iter().flatten().map(|(key, _)| key.clone());
        let owned = dict.into_iter().flat_map(|dict| {
            dict.iter()
                .map(|(key, _)| Name::new(key.as_bytes().to_vec()))
        });

        borrowed.chain(owned)
    }

    /// An iterator over all entries in the dictionary, sorted by key.
    pub fn entries(&self) -> impl Iterator<Item = (Name<'a>, MaybeRef<Object<'a>>)> {
        let mut keys = self.keys().collect::<Vec<_>>();
        keys.sort();
        keys.dedup();

        keys.into_iter().filter_map(|key| {
            let value = self.get_raw(&key)?;

            Some((key, value))
        })
    }

    /// Return an owned copy of the dictionary.
    pub fn to_owned(&self) -> OwnedDict {
        if let Source::Owned(dict) = &self.0.source {
            return dict.clone();
        }

        let mut dict = OwnedDict::new();

        for (key, value) in self.entries() {
            dict.insert(key.to_owned(), value.to_owned());
        }

        dict
    }

    pub(crate) fn read(r: &mut Reader<'a>, origin: Origin<'a>) -> Option<Self> {
        let start = r.offset();
        r.forward_tag(b"<<")?;
        let offsets = Self::read_offsets(r, origin, start, b">>")?;

        Some(Self::new(r.range(start..r.offset())?, offsets, origin))
    }

    pub(crate) fn read_inline(r: &mut Reader<'a>) -> Option<Self> {
        let start = r.offset();
        let mut offsets = Self::read_offsets(r, Origin::Content, start, b"ID")?;

        // Abbreviated keys take precedence over full ones.
        offsets.sort_by_key(|(name, _)| expand_key(name).is_none());

        for (name, _) in &mut offsets {
            if let Some(key) = expand_key(name) {
                *name = Name::new(key);
            }
        }

        Some(Self::new(
            r.range(start..r.offset())?,
            offsets,
            Origin::Content,
        ))
    }

    pub(super) fn from_owned(dict: OwnedDict, origin: Origin<'a>) -> Self {
        Self(Arc::new(Repr {
            source: Source::Owned(dict),
            origin,
        }))
    }

    fn new(data: &'a [u8], mut offsets: Vec<(Name<'a>, usize)>, origin: Origin<'a>) -> Self {
        if offsets.len() > MAX_UNSORTED_LEN {
            offsets.sort_by(|(a, _), (b, _)| a.as_ref().cmp(b.as_ref()));
            offsets.dedup_by(|(a, _), (b, _)| a.as_ref() == b.as_ref());
        }

        Self(Arc::new(Repr {
            source: Source::Borrowed { data, offsets },
            origin,
        }))
    }

    fn read_offsets(
        r: &mut Reader<'a>,
        origin: Origin<'a>,
        start: usize,
        end_tag: &[u8],
    ) -> Option<Vec<(Name<'a>, usize)>> {
        let refs = origin.has_refs();
        let mut offsets = Vec::with_capacity(8);

        loop {
            r.skip_white_spaces_and_comments();

            if r.forward_tag(end_tag).is_some() {
                break;
            }

            let Some(name) = r.attempt(Name::read) else {
                if end_tag != b">>" {
                    return None;
                }

                // Lenient: skip garbage between entries (not in inline dicts).
                Object::skip(r, refs, 1)?;
                continue;
            };

            r.skip_white_spaces_and_comments();

            // Lenient: ignore a key without a value.
            if r.peek_tag(end_tag).is_some() {
                continue;
            }

            offsets.push((name, r.offset() - start));
            Object::skip(r, refs, 1)?;
        }

        Some(offsets)
    }
}

impl PartialEq for Dict<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.entries().eq(other.entries())
    }
}

// Equal dictionaries can have different hashes, since only the hash depends on the exact bytes. This
// rules out implementing `Eq`.
impl Hash for Dict<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match &self.0.source {
            Source::Borrowed { data, .. } => data.hash(state),
            Source::Owned(dict) => dict.hash(state),
        }
    }
}

impl Debug for Dict<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        let mut debug_struct = f.debug_struct("Dict");

        for (key, value) in self.entries() {
            debug_struct.field(&format!("{key:?}"), &value);
        }

        debug_struct.finish()
    }
}

impl Display for Dict<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.write_str("<<")?;

        for (key, value) in self.entries() {
            write!(f, " {key} {value}")?;
        }

        if !self.is_empty() {
            f.write_str(" ")?;
        }

        f.write_str(">>")
    }
}

impl Default for Dict<'_> {
    fn default() -> Self {
        Self::new(&[], Vec::new(), Origin::Detached)
    }
}

/// An owned PDF dictionary.
#[derive(Clone, Debug, Default, PartialEq, Hash)]
pub struct OwnedDict(Arc<BTreeMap<OwnedName, MaybeRef<OwnedObject>>>);

impl OwnedDict {
    /// Create a new empty dictionary.
    pub fn new() -> Self {
        Self::default()
    }

    /// Return a read-only view of the dictionary.
    pub fn view<'a>(&self, xref: &'a XRef) -> Dict<'a> {
        Dict::from_owned(self.clone(), Origin::file(xref))
    }

    /// Returns the number of entries in the dictionary.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Return whether the dictionary is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Checks whether the dictionary contains an entry with a specific key.
    pub fn contains_key(&self, key: impl AsRef<[u8]>) -> bool {
        self.0.contains_key(key.as_ref())
    }

    /// Return the value of a key.
    pub fn get(&self, key: impl AsRef<[u8]>) -> Option<&MaybeRef<OwnedObject>> {
        self.0.get(key.as_ref())
    }

    /// Return a mutable reference to the value of a key.
    pub fn get_mut(&mut self, key: impl AsRef<[u8]>) -> Option<&mut MaybeRef<OwnedObject>> {
        Arc::make_mut(&mut self.0).get_mut(key.as_ref())
    }

    /// Set the value of a key and return the previous one.
    pub fn insert(
        &mut self,
        key: OwnedName,
        value: impl Into<MaybeRef<OwnedObject>>,
    ) -> Option<MaybeRef<OwnedObject>> {
        Arc::make_mut(&mut self.0).insert(key, value.into())
    }

    /// Remove a key and return its value.
    pub fn remove(&mut self, key: impl AsRef<[u8]>) -> Option<MaybeRef<OwnedObject>> {
        Arc::make_mut(&mut self.0).remove(key.as_ref())
    }

    /// Returns an iterator over the entries in the dictionary, sorted by key.
    pub fn iter(&self) -> impl Iterator<Item = (&OwnedName, &MaybeRef<OwnedObject>)> {
        self.0.iter()
    }
}

impl Display for OwnedDict {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        Display::fmt(&Dict::from_owned(self.clone(), Origin::Detached), f)
    }
}

struct Repr<'a> {
    source: Source<'a>,
    origin: Origin<'a>,
}

enum Source<'a> {
    Borrowed {
        data: &'a [u8],
        offsets: Vec<(Name<'a>, usize)>,
    },
    Owned(OwnedDict),
}

fn find(offsets: &[(Name<'_>, usize)], key: &[u8]) -> Option<usize> {
    if offsets.len() <= MAX_UNSORTED_LEN {
        offsets
            .iter()
            .find(|(name, _)| name.as_ref() == key)
            .map(|(_, offset)| *offset)
    } else {
        let idx = offsets
            .binary_search_by(|(name, _)| name.as_ref().cmp(key))
            .ok()?;

        Some(offsets[idx].1)
    }
}

fn expand_key(key: &[u8]) -> Option<&'static [u8]> {
    match key {
        keys::BPC => Some(keys::BITS_PER_COMPONENT),
        keys::CS => Some(keys::COLORSPACE),
        keys::D => Some(keys::DECODE),
        keys::DP => Some(keys::DECODE_PARMS),
        keys::F => Some(keys::FILTER),
        keys::H => Some(keys::HEIGHT),
        keys::IM => Some(keys::IMAGE_MASK),
        keys::I => Some(keys::INTERPOLATE),
        keys::L => Some(keys::LENGTH),
        keys::W => Some(keys::WIDTH),
        _ => None,
    }
}

/// The dictionary keys defined by the PDF specifications.
#[allow(missing_docs)]
pub mod keys {
    pub const A: &[u8] = b"A";
    pub const A1: &[u8] = b"A1";
    pub const A2: &[u8] = b"A2";
    pub const A3: &[u8] = b"A3";
    pub const A4: &[u8] = b"A4";
    pub const AA: &[u8] = b"AA";
    pub const AC: &[u8] = b"AC";
    pub const ACCURATE_SCREENS: &[u8] = b"AccurateScreens";
    pub const ACRO_FORM: &[u8] = b"AcroForm";
    pub const ACTION: &[u8] = b"Action";
    pub const ACTIVATION: &[u8] = b"Activation";
    pub const ACTUAL_TEXT: &[u8] = b"ActualText";
    pub const ADBE: &[u8] = b"ADBE";
    pub const ADD_REV_INFO: &[u8] = b"AddRevInfo";
    pub const AF: &[u8] = b"AF";
    pub const AFTER: &[u8] = b"After";
    pub const AFTER_PERMS_READY: &[u8] = b"AfterPermsReady";
    pub const AF_RELATIONSHIP: &[u8] = b"AFRelationship";
    pub const AIS: &[u8] = b"AIS";
    pub const ALPHABETIC: &[u8] = b"Alphabetic";
    pub const ALPHA_NUM: &[u8] = b"AlphaNum";
    pub const ALT: &[u8] = b"Alt";
    pub const ALTERNATE: &[u8] = b"Alternate";
    pub const ALTERNATES: &[u8] = b"Alternates";
    pub const ALTERNATE_IMAGES: &[u8] = b"AlternateImages";
    pub const ALTERNATE_PRESENTATIONS: &[u8] = b"AlternatePresentations";
    pub const AN: &[u8] = b"AN";
    pub const ANGLE: &[u8] = b"Angle";
    pub const ANIMATION: &[u8] = b"Animation";
    pub const ANNOT: &[u8] = b"Annot";
    pub const ANNOTATION: &[u8] = b"Annotation";
    pub const ANNOTATIONS: &[u8] = b"Annotations";
    pub const ANNOTS: &[u8] = b"Annots";
    pub const ANNOT_STATES: &[u8] = b"AnnotStates";
    pub const ANTI_ALIAS: &[u8] = b"AntiAlias";
    pub const AP: &[u8] = b"AP";
    pub const APPEARANCE_FILTER: &[u8] = b"AppearanceFilter";
    pub const AP_REF: &[u8] = b"APRef";
    pub const ART_BOX: &[u8] = b"ArtBox";
    pub const AS: &[u8] = b"AS";
    pub const ASCENT: &[u8] = b"Ascent";
    pub const ASPECT: &[u8] = b"Aspect";
    pub const ASSET: &[u8] = b"Asset";
    pub const ASSETS: &[u8] = b"Assets";
    pub const ATTACHED: &[u8] = b"Attached";
    pub const ATTESTATION: &[u8] = b"Attestation";
    pub const AU: &[u8] = b"AU";
    pub const AUTHOR: &[u8] = b"Author";
    pub const AUTH_EVENT: &[u8] = b"AuthEvent";
    pub const AVG_WIDTH: &[u8] = b"AvgWidth";
    pub const B: &[u8] = b"B";
    pub const BACKGROUND: &[u8] = b"Background";
    pub const BACKGROUND_COLOR: &[u8] = b"BackgroundColor";
    pub const BASE: &[u8] = b"Base";
    pub const BASELINE_SHIFT: &[u8] = b"BaselineShift";
    pub const BASE_ENCODING: &[u8] = b"BaseEncoding";
    pub const BASE_FONT: &[u8] = b"BaseFont";
    pub const BASE_STATE: &[u8] = b"BaseState";
    pub const BASE_VERSION: &[u8] = b"BaseVersion";
    pub const BBOX: &[u8] = b"BBox";
    pub const BC: &[u8] = b"BC";
    pub const BE: &[u8] = b"BE";
    pub const BEFORE: &[u8] = b"Before";
    pub const BG: &[u8] = b"BG";
    pub const BG2: &[u8] = b"BG2";
    pub const BITS_PER_COMPONENT: &[u8] = b"BitsPerComponent";
    pub const BITS_PER_COORDINATE: &[u8] = b"BitsPerCoordinate";
    pub const BITS_PER_FLAG: &[u8] = b"BitsPerFlag";
    pub const BITS_PER_SAMPLE: &[u8] = b"BitsPerSample";
    pub const BL: &[u8] = b"Bl";
    pub const BLACK_IS_1: &[u8] = b"BlackIs1";
    pub const BLACK_POINT: &[u8] = b"BlackPoint";
    pub const BLEED_BOX: &[u8] = b"BleedBox";
    pub const BLOCK_ALIGN: &[u8] = b"BlockAlign";
    pub const BM: &[u8] = b"BM";
    pub const BORDER: &[u8] = b"Border";
    pub const BORDER_COLOR: &[u8] = b"BorderColor";
    pub const BORDER_STYLE: &[u8] = b"BorderStyle";
    pub const BORDER_THICKNESS: &[u8] = b"BorderThickness";
    pub const BOUNDS: &[u8] = b"Bounds";
    pub const BOX_COLOR_INFO: &[u8] = b"BoxColorInfo";
    pub const BPC: &[u8] = b"BPC";
    pub const BS: &[u8] = b"BS";
    pub const BU: &[u8] = b"BU";
    pub const BYTERANGE: &[u8] = b"ByteRange";
    pub const C: &[u8] = b"C";
    pub const C0: &[u8] = b"C0";
    pub const C1: &[u8] = b"C1";
    pub const C2W: &[u8] = b"C2W";
    pub const CA: &[u8] = b"CA";
    pub const CAP: &[u8] = b"Cap";
    pub const CAP_HEIGHT: &[u8] = b"CapHeight";
    pub const CARD_BACKGROUND: &[u8] = b"CardBackground";
    pub const CARD_BORDER: &[u8] = b"CardBorder";
    pub const CATEGORY: &[u8] = b"Category";
    pub const CA_NS: &[u8] = b"ca";
    pub const CENTER_WINDOW: &[u8] = b"CenterWindow";
    pub const CERT: &[u8] = b"Cert";
    pub const CERTS: &[u8] = b"Certs";
    pub const CF: &[u8] = b"CF";
    pub const CFM: &[u8] = b"CFM";
    pub const CHANGES: &[u8] = b"Changes";
    pub const CHAR_PROCS: &[u8] = b"CharProcs";
    pub const CHAR_SET: &[u8] = b"CharSet";
    pub const CHECKED: &[u8] = b"Checked";
    pub const CHECKED_LOWER: &[u8] = b"checked";
    pub const CHECK_SUM: &[u8] = b"CheckSum";
    pub const CHILD: &[u8] = b"Child";
    pub const CI: &[u8] = b"CI";
    pub const CIDSYSTEMINFO: &[u8] = b"CIDSystemInfo";
    pub const CID_SET: &[u8] = b"CIDSet";
    pub const CID_TO_GID_MAP: &[u8] = b"CIDToGIDMap";
    pub const CL: &[u8] = b"CL";
    pub const CLASS_MAP: &[u8] = b"ClassMap";
    pub const CLR_F: &[u8] = b"ClrF";
    pub const CLR_FF: &[u8] = b"ClrFf";
    pub const CMAPNAME: &[u8] = b"CMapName";
    pub const CMD: &[u8] = b"CMD";
    pub const CO: &[u8] = b"CO";
    pub const COLLECTION: &[u8] = b"Collection";
    pub const COLOR: &[u8] = b"Color";
    pub const COLORANTS: &[u8] = b"Colorants";
    pub const COLORANT_TABLE: &[u8] = b"ColorantTable";
    pub const COLORS: &[u8] = b"Colors";
    pub const COLORSPACE: &[u8] = b"ColorSpace";
    pub const COLOR_TRANSFORM: &[u8] = b"ColorTransform";
    pub const COLOR_TYPE: &[u8] = b"ColorType";
    pub const COLUMNS: &[u8] = b"Columns";
    pub const COLUMN_COUNT: &[u8] = b"ColumnCount";
    pub const COLUMN_GAP: &[u8] = b"ColumnGap";
    pub const COLUMN_WIDTHS: &[u8] = b"ColumnWidths";
    pub const COL_SPAN: &[u8] = b"ColSpan";
    pub const COMMENTS: &[u8] = b"Comments";
    pub const COMPONENTS: &[u8] = b"Components";
    pub const CONDITION: &[u8] = b"Condition";
    pub const CONFIGS: &[u8] = b"Configs";
    pub const CONFIGURATION: &[u8] = b"Configuration";
    pub const CONFIGURATIONS: &[u8] = b"Configurations";
    pub const CONTACT_INFO: &[u8] = b"ContactInfo";
    pub const CONTENTS: &[u8] = b"Contents";
    pub const CONTINUED_FROM: &[u8] = b"ContinuedFrom";
    pub const CONTINUED_LIST: &[u8] = b"ContinuedList";
    pub const COORDS: &[u8] = b"Coords";
    pub const COUNT: &[u8] = b"Count";
    pub const CP: &[u8] = b"CP";
    pub const CREATION_DATE: &[u8] = b"CreationDate";
    pub const CREATOR: &[u8] = b"Creator";
    pub const CREATOR_INFO: &[u8] = b"CreatorInfo";
    pub const CRL: &[u8] = b"CRL";
    pub const CRLS: &[u8] = b"CRLs";
    pub const CROP_BOX: &[u8] = b"CropBox";
    pub const CROP_FIXED: &[u8] = b"CropFixed";
    pub const CROP_RECT: &[u8] = b"CropRect";
    pub const CS: &[u8] = b"CS";
    pub const CT: &[u8] = b"CT";
    pub const CV: &[u8] = b"CV";
    pub const CYX: &[u8] = b"CYX";
    pub const D: &[u8] = b"D";
    pub const D1: &[u8] = b"D1";
    pub const D2: &[u8] = b"D2";
    pub const DA: &[u8] = b"DA";
    pub const DAMAGED_ROWS_BEFORE_ERROR: &[u8] = b"DamagedRowsBeforeError";
    pub const DATA: &[u8] = b"Data";
    pub const DC: &[u8] = b"DC";
    pub const DCS: &[u8] = b"DCS";
    pub const DEACTIVATION: &[u8] = b"Deactivation";
    pub const DECODE: &[u8] = b"Decode";
    pub const DECODE_PARMS: &[u8] = b"DecodeParms";
    pub const DEFAULT: &[u8] = b"Default";
    pub const DEFAULT_CMYK: &[u8] = b"DefaultCMYK";
    pub const DEFAULT_CRYPT_FILTER: &[u8] = b"DefaultCryptFilter";
    pub const DEFAULT_FOR_PRINTING: &[u8] = b"DefaultForPrinting";
    pub const DEFAULT_GRAY: &[u8] = b"DefaultGray";
    pub const DEFAULT_RGB: &[u8] = b"DefaultRGB";
    pub const DEF_EMBEDDED_FILE: &[u8] = b"DefEmbeddedFile";
    pub const DESC: &[u8] = b"Desc";
    pub const DESCENDANT_FONTS: &[u8] = b"DescendantFonts";
    pub const DESCENT: &[u8] = b"Descent";
    pub const DEST: &[u8] = b"Dest";
    pub const DESTS: &[u8] = b"Dests";
    pub const DEST_OUTPUT_PROFILE: &[u8] = b"DestOutputProfile";
    pub const DEST_OUTPUT_PROFILE_REF: &[u8] = b"DestOutputProfileRef";
    pub const DEVICE_COLORANT: &[u8] = b"DeviceColorant";
    pub const DEV_DEP_GS_BG: &[u8] = b"DevDepGS_BG";
    pub const DEV_DEP_GS_FL: &[u8] = b"DevDepGS_FL";
    pub const DEV_DEP_GS_HT: &[u8] = b"DevDepGS_HT";
    pub const DEV_DEP_GS_OP: &[u8] = b"DevDepGS_OP";
    pub const DEV_DEP_GS_TR: &[u8] = b"DevDepGS_TR";
    pub const DEV_DEP_GS_UCR: &[u8] = b"DevDepGS_UCR";
    pub const DI: &[u8] = b"Di";
    pub const DIFFERENCES: &[u8] = b"Differences";
    pub const DIGEST_METHOD: &[u8] = b"DigestMethod";
    pub const DIG_SIG: &[u8] = b"DigSig";
    pub const DINGBATS: &[u8] = b"Dingbats";
    pub const DINGBATS_ROT: &[u8] = b"DingbatsRot";
    pub const DIRECTION: &[u8] = b"Direction";
    pub const DIS: &[u8] = b"DIS";
    pub const DISPLAY_DOC_TITLE: &[u8] = b"DisplayDocTitle";
    pub const DL: &[u8] = b"DL";
    pub const DM: &[u8] = b"Dm";
    pub const DOC: &[u8] = b"Doc";
    pub const DOCMDP: &[u8] = b"DocMDP";
    pub const DOCUMENT: &[u8] = b"Document";
    pub const DOMAIN: &[u8] = b"Domain";
    pub const DOS: &[u8] = b"DOS";
    pub const DOT_GAIN: &[u8] = b"DotGain";
    pub const DP: &[u8] = b"DP";
    pub const DPART: &[u8] = b"DPart";
    pub const DPARTS: &[u8] = b"DParts";
    pub const DPART_ROOT: &[u8] = b"DPartRoot";
    pub const DPART_ROOT_NODE: &[u8] = b"DPartRootNode";
    pub const DPM: &[u8] = b"DPM";
    pub const DP_DESTINATION: &[u8] = b"Dp";
    pub const DR: &[u8] = b"DR";
    pub const DS: &[u8] = b"DS";
    pub const DSM: &[u8] = b"DSm";
    pub const DSN: &[u8] = b"DSn";
    pub const DSS: &[u8] = b"DSS";
    pub const DU: &[u8] = b"DU";
    pub const DUPLEX: &[u8] = b"Duplex";
    pub const DUR: &[u8] = b"Dur";
    pub const DURATION: &[u8] = b"Duration";
    pub const DV: &[u8] = b"DV";
    pub const DW: &[u8] = b"DW";
    pub const DW2: &[u8] = b"DW2";
    pub const E: &[u8] = b"E";
    pub const EA: &[u8] = b"EA";
    pub const EARLY_CHANGE: &[u8] = b"EarlyChange";
    pub const EF: &[u8] = b"EF";
    pub const EFF: &[u8] = b"EFF";
    pub const EL: &[u8] = b"EL";
    pub const EMBEDDED_FDFS: &[u8] = b"EmbeddedFDFs";
    pub const EMBEDDED_FILES: &[u8] = b"EmbeddedFiles";
    pub const ENCODE: &[u8] = b"Encode";
    pub const ENCODED_BYTE_ALIGN: &[u8] = b"EncodedByteAlign";
    pub const ENCODING: &[u8] = b"Encoding";
    pub const ENCRYPT: &[u8] = b"Encrypt";
    pub const ENCRYPTION_REVISION: &[u8] = b"EncryptionRevision";
    pub const ENCRYPT_META_DATA: &[u8] = b"EncryptMetadata";
    pub const END: &[u8] = b"End";
    pub const END_INDENT: &[u8] = b"EndIndent";
    pub const END_OF_BLOCK: &[u8] = b"EndOfBlock";
    pub const END_OF_LINE: &[u8] = b"EndOfLine";
    pub const ENFORCE: &[u8] = b"Enforce";
    pub const EP: &[u8] = b"EP";
    pub const EPSG: &[u8] = b"EPSG";
    pub const EVENT: &[u8] = b"Event";
    pub const EXPORT: &[u8] = b"Export";
    pub const EXPORT_STATE: &[u8] = b"ExportState";
    pub const EXTEND: &[u8] = b"Extend";
    pub const EXTENDS: &[u8] = b"Extends";
    pub const EXTENSIONS: &[u8] = b"Extensions";
    pub const EXTENSION_LEVEL: &[u8] = b"ExtensionLevel";
    pub const EXTENSION_REVISION: &[u8] = b"ExtensionRevision";
    pub const EXTERNAL_OPI_DICTS: &[u8] = b"ExternalOPIdicts";
    pub const EXTERNAL_REF_XOBJECTS: &[u8] = b"ExternalRefXobjects";
    pub const EXTERNAL_STREAMS: &[u8] = b"ExternalStreams";
    pub const EXT_G_STATE: &[u8] = b"ExtGState";
    pub const EX_DATA: &[u8] = b"ExData";
    pub const F: &[u8] = b"F";
    pub const FB: &[u8] = b"FB";
    pub const FC: &[u8] = b"FC";
    pub const FD: &[u8] = b"FD";
    pub const FDF: &[u8] = b"FDF";
    pub const FF: &[u8] = b"Ff";
    pub const FIELDS: &[u8] = b"Fields";
    pub const FILTER: &[u8] = b"Filter";
    pub const FIRST: &[u8] = b"First";
    pub const FIRST_CHAR: &[u8] = b"FirstChar";
    pub const FIT_WINDOW: &[u8] = b"FitWindow";
    pub const FIXED_PRINT: &[u8] = b"FixedPrint";
    pub const FL: &[u8] = b"FL";
    pub const FLAGS: &[u8] = b"Flags";
    pub const FO: &[u8] = b"Fo";
    pub const FOLDERS: &[u8] = b"Folders";
    pub const FONT: &[u8] = b"Font";
    pub const FONT_BBOX: &[u8] = b"FontBBox";
    pub const FONT_DESC: &[u8] = b"FontDescriptor";
    pub const FONT_FAMILY: &[u8] = b"FontFamily";
    pub const FONT_FAUXING: &[u8] = b"FontFauxing";
    pub const FONT_FILE: &[u8] = b"FontFile";
    pub const FONT_FILE2: &[u8] = b"FontFile2";
    pub const FONT_FILE3: &[u8] = b"FontFile3";
    pub const FONT_MATRIX: &[u8] = b"FontMatrix";
    pub const FONT_NAME: &[u8] = b"FontName";
    pub const FONT_STRETCH: &[u8] = b"FontStretch";
    pub const FONT_WEIGHT: &[u8] = b"FontWeight";
    pub const FORM: &[u8] = b"Form";
    pub const FORMTYPE: &[u8] = b"FormType";
    pub const FOV: &[u8] = b"FOV";
    pub const FREE: &[u8] = b"Free";
    pub const FREQUENCY: &[u8] = b"Frequency";
    pub const FS: &[u8] = b"FS";
    pub const FT: &[u8] = b"FT";
    pub const FUNCTION: &[u8] = b"Function";
    pub const FUNCTIONS: &[u8] = b"Functions";
    pub const FUNCTION_TYPE: &[u8] = b"FunctionType";
    pub const FW_POSITION: &[u8] = b"FWPosition";
    pub const FW_SCALE: &[u8] = b"FWScale";
    pub const F_DECODE_PARMS: &[u8] = b"FDecodeParms";
    pub const F_FILTER: &[u8] = b"FFilter";
    pub const G: &[u8] = b"G";
    pub const GAMMA: &[u8] = b"Gamma";
    pub const GCS: &[u8] = b"GCS";
    pub const GENERIC: &[u8] = b"Generic";
    pub const GENERIC_ROT: &[u8] = b"GenericRot";
    pub const GEO: &[u8] = b"GEO";
    pub const GLYPH_ORIENTATION_VERTICAL: &[u8] = b"GlyphOrientationVertical";
    pub const GO_TO_REMOTE_ACTIONS: &[u8] = b"GoToRemoteActions";
    pub const GPTS: &[u8] = b"GPTS";
    pub const GRAY_MAP: &[u8] = b"GrayMap";
    pub const GROUP: &[u8] = b"Group";
    pub const GTS_PDFX_CONFORMANCE: &[u8] = b"GTS_PDFXConformance";
    pub const GTS_PDFX_VERSION: &[u8] = b"GTS_PDFXVersion";
    pub const H: &[u8] = b"H";
    pub const HALFTONE_NAME: &[u8] = b"HalftoneName";
    pub const HALFTONE_TYPE: &[u8] = b"HalftoneType";
    pub const HANGUL: &[u8] = b"Hangul";
    pub const HANJA: &[u8] = b"Hanja";
    pub const HANZI: &[u8] = b"Hanzi";
    pub const HEADERS: &[u8] = b"Headers";
    pub const HEIGHT: &[u8] = b"Height";
    pub const HEIGHT2: &[u8] = b"Height2";
    pub const HI: &[u8] = b"HI";
    pub const HIDE_ANNOTATION_ACTIONS: &[u8] = b"HideAnnotationActions";
    pub const HIDE_MENUBAR: &[u8] = b"HideMenubar";
    pub const HIDE_TOOLBAR: &[u8] = b"HideToolbar";
    pub const HIDE_WINDOWUI: &[u8] = b"HideWindowUI";
    pub const HOJO_KANJI: &[u8] = b"HojoKanji";
    pub const HT: &[u8] = b"HT";
    pub const HTO: &[u8] = b"HTO";
    pub const H_ALIGN: &[u8] = b"HAlign";
    pub const H_KANA: &[u8] = b"HKana";
    pub const H_KANA_ROT: &[u8] = b"HKanaRot";
    pub const H_OFFSET: &[u8] = b"HOffset";
    pub const H_ROMAN: &[u8] = b"HRoman";
    pub const H_ROMAN_ROT: &[u8] = b"HRomanRot";
    pub const I: &[u8] = b"I";
    pub const IC: &[u8] = b"IC";
    pub const ICC_VERSION: &[u8] = b"ICCVersion";
    pub const ID: &[u8] = b"ID";
    pub const IDS: &[u8] = b"IDS";
    pub const ID_TREE: &[u8] = b"IDTree";
    pub const IF: &[u8] = b"IF";
    pub const IM: &[u8] = b"IM";
    pub const IMAGE: &[u8] = b"Image";
    pub const IMAGE_MASK: &[u8] = b"ImageMask";
    pub const IMAGE_TYPE: &[u8] = b"ImageType";
    pub const IN: &[u8] = b"IN";
    pub const INCLUDED_IMAGE_DIMENSIONS: &[u8] = b"IncludedImageDimensions";
    pub const INCLUDED_IMAGE_QUALITY: &[u8] = b"IncludedImageQuality";
    pub const INDEX: &[u8] = b"Index";
    pub const INFO: &[u8] = b"Info";
    pub const INKLIST: &[u8] = b"InkList";
    pub const INKS: &[u8] = b"Inks";
    pub const INLINE_ALIGN: &[u8] = b"InlineAlign";
    pub const INSTANCE: &[u8] = b"Instance";
    pub const INSTANCES: &[u8] = b"Instances";
    pub const INTENT: &[u8] = b"Intent";
    pub const INTERPOLATE: &[u8] = b"Interpolate";
    pub const IRT: &[u8] = b"IRT";
    pub const ISO_PDFE_VERSION: &[u8] = b"ISO_PDFEVersion";
    pub const ISSUER: &[u8] = b"Issuer";
    pub const IS_MAP: &[u8] = b"IsMap";
    pub const IT: &[u8] = b"IT";
    pub const ITALIC_ANGLE: &[u8] = b"ItalicAngle";
    pub const IV: &[u8] = b"IV";
    pub const IX: &[u8] = b"IX";
    pub const JAVA_SCRIPT: &[u8] = b"JavaScript";
    pub const JAVA_SCRIPT_ACTIONS: &[u8] = b"JavaScriptActions";
    pub const JBIG2_GLOBALS: &[u8] = b"JBIG2Globals";
    pub const JS: &[u8] = b"JS";
    pub const K: &[u8] = b"K";
    pub const KANA: &[u8] = b"Kana";
    pub const KANJI: &[u8] = b"Kanji";
    pub const KEYWORDS: &[u8] = b"Keywords";
    pub const KEY_USAGE: &[u8] = b"KeyUsage";
    pub const KIDS: &[u8] = b"Kids";
    pub const L: &[u8] = b"L";
    pub const LANG: &[u8] = b"Lang";
    pub const LANGUAGE: &[u8] = b"Language";
    pub const LAST: &[u8] = b"Last";
    pub const LAST_CHAR: &[u8] = b"LastChar";
    pub const LAST_MODIFIED: &[u8] = b"LastModified";
    pub const LAUNCH_ACTIONS: &[u8] = b"LaunchActions";
    pub const LAYOUT: &[u8] = b"Layout";
    pub const LC: &[u8] = b"LC";
    pub const LE: &[u8] = b"LE";
    pub const LEADING: &[u8] = b"Leading";
    pub const LEGAL: &[u8] = b"Legal";
    pub const LEGAL_ATTESTATION: &[u8] = b"LegalAttestation";
    pub const LENGTH: &[u8] = b"Length";
    pub const LENGTH1: &[u8] = b"Length1";
    pub const LENGTH2: &[u8] = b"Length2";
    pub const LENGTH3: &[u8] = b"Length3";
    pub const LEVEL1: &[u8] = b"Level1";
    pub const LI: &[u8] = b"LI";
    pub const LIMITS: &[u8] = b"Limits";
    pub const LINEARIZED: &[u8] = b"Linearized";
    pub const LINE_HEIGHT: &[u8] = b"LineHeight";
    pub const LIST_MODE: &[u8] = b"ListMode";
    pub const LIST_NUMBERING: &[u8] = b"ListNumbering";
    pub const LJ: &[u8] = b"LJ";
    pub const LL: &[u8] = b"LL";
    pub const LLE: &[u8] = b"LLE";
    pub const LLO: &[u8] = b"LLO";
    pub const LOCATION: &[u8] = b"Location";
    pub const LOCK: &[u8] = b"Lock";
    pub const LOCKED: &[u8] = b"Locked";
    pub const LOCK_DOCUMENT: &[u8] = b"LockDocument";
    pub const LPTS: &[u8] = b"LPTS";
    pub const LS: &[u8] = b"LS";
    pub const LW: &[u8] = b"LW";
    pub const M: &[u8] = b"M";
    pub const M3DREF: &[u8] = b"M3DREF";
    pub const MA: &[u8] = b"MA";
    pub const MAC: &[u8] = b"Mac";
    pub const MAIN_IMAGE: &[u8] = b"MainImage";
    pub const MARKED: &[u8] = b"Marked";
    pub const MARK_INFO: &[u8] = b"MarkInfo";
    pub const MARK_STYLE: &[u8] = b"MarkStyle";
    pub const MASK: &[u8] = b"Mask";
    pub const MATRIX: &[u8] = b"Matrix";
    pub const MATTE: &[u8] = b"Matte";
    pub const MAX_LEN: &[u8] = b"MaxLen";
    pub const MAX_LOWER: &[u8] = b"max";
    pub const MAX_WIDTH: &[u8] = b"MaxWidth";
    pub const MCAF: &[u8] = b"MCAF";
    pub const MCID: &[u8] = b"MCID";
    pub const MD5: &[u8] = b"MD5";
    pub const MDP: &[u8] = b"MDP";
    pub const MEASURE: &[u8] = b"Measure";
    pub const MEDIA_BOX: &[u8] = b"MediaBox";
    pub const METADATA: &[u8] = b"Metadata";
    pub const MH: &[u8] = b"MH";
    pub const MIN_LOWER: &[u8] = b"min";
    pub const MISSING_WIDTH: &[u8] = b"MissingWidth";
    pub const MIX: &[u8] = b"Mix";
    pub const MIXING_HINTS: &[u8] = b"MixingHints";
    pub const MK: &[u8] = b"MK";
    pub const ML: &[u8] = b"ML";
    pub const MN: &[u8] = b"MN";
    pub const MODE: &[u8] = b"Mode";
    pub const MOD_DATE: &[u8] = b"ModDate";
    pub const MOVIE: &[u8] = b"Movie";
    pub const MOVIE_ACTIONS: &[u8] = b"MovieActions";
    pub const MS: &[u8] = b"MS";
    pub const MSG: &[u8] = b"Msg";
    pub const MU: &[u8] = b"MU";
    pub const N: &[u8] = b"N";
    pub const N1: &[u8] = b"N1";
    pub const N2: &[u8] = b"N2";
    pub const NA: &[u8] = b"NA";
    pub const NAME: &[u8] = b"Name";
    pub const NAMES: &[u8] = b"Names";
    pub const NAMESPACES: &[u8] = b"Namespaces";
    pub const NAVIGATION_PANE: &[u8] = b"NavigationPane";
    pub const NAVIGATOR: &[u8] = b"Navigator";
    pub const NEEDS_RENDERING: &[u8] = b"NeedsRendering";
    pub const NEED_APPEARANCES: &[u8] = b"NeedAppearances";
    pub const NEW_WINDOW: &[u8] = b"NewWindow";
    pub const NEXT: &[u8] = b"Next";
    pub const NM: &[u8] = b"NM";
    pub const NODE_NAME_LIST: &[u8] = b"NodeNameList";
    pub const NON_EMBEDDED_FONTS: &[u8] = b"NonEmbeddedFonts";
    pub const NON_FULL_SCREEN_PAGE_MODE: &[u8] = b"NonFullScreenPageMode";
    pub const NOTE_TYPE: &[u8] = b"NoteType";
    pub const NP: &[u8] = b"NP";
    pub const NR: &[u8] = b"NR";
    pub const NS: &[u8] = b"NS";
    pub const NU: &[u8] = b"NU";
    pub const NUMS: &[u8] = b"Nums";
    pub const NUM_COPIES: &[u8] = b"NumCopies";
    pub const O: &[u8] = b"O";
    pub const OB: &[u8] = b"OB";
    pub const OBJ: &[u8] = b"Obj";
    pub const OC: &[u8] = b"OC";
    pub const OCGS: &[u8] = b"OCGs";
    pub const OCPROPERTIES: &[u8] = b"OCProperties";
    pub const OCSP: &[u8] = b"OCSP";
    pub const OCSPS: &[u8] = b"OCSPs";
    pub const OE: &[u8] = b"OE";
    pub const OFF: &[u8] = b"OFF";
    pub const OID: &[u8] = b"OID";
    pub const ON: &[u8] = b"ON";
    pub const ON_INSTANTIATE: &[u8] = b"OnInstantiate";
    pub const OP: &[u8] = b"OP";
    pub const OPEN: &[u8] = b"Open";
    pub const OPEN_ACTION: &[u8] = b"OpenAction";
    pub const OPERATION: &[u8] = b"Operation";
    pub const OPI: &[u8] = b"OPI";
    pub const OPM: &[u8] = b"OPM";
    pub const OPT: &[u8] = b"Opt";
    pub const OPTIONAL_CONTENT: &[u8] = b"OptionalContent";
    pub const OP_NS: &[u8] = b"op";
    pub const ORDER: &[u8] = b"Order";
    pub const ORDERING: &[u8] = b"Ordering";
    pub const OS: &[u8] = b"OS";
    pub const OUTLINES: &[u8] = b"Outlines";
    pub const OUTPUT_CONDITION: &[u8] = b"OutputCondition";
    pub const OUTPUT_CONDITION_IDENTIFIER: &[u8] = b"OutputConditionIdentifier";
    pub const OUTPUT_INTENTS: &[u8] = b"OutputIntents";
    pub const OVERLAY_TEXT: &[u8] = b"OverlayText";
    pub const OVERPRINT: &[u8] = b"Overprint";
    pub const P: &[u8] = b"P";
    pub const PA: &[u8] = b"PA";
    pub const PADDING: &[u8] = b"Padding";
    pub const PAGE: &[u8] = b"Page";
    pub const PAGES: &[u8] = b"Pages";
    pub const PAGE_ELEMENT: &[u8] = b"PageElement";
    pub const PAGE_LABELS: &[u8] = b"PageLabels";
    pub const PAGE_LAYOUT: &[u8] = b"PageLayout";
    pub const PAGE_MODE: &[u8] = b"PageMode";
    pub const PAINT_TYPE: &[u8] = b"PaintType";
    pub const PANOSE: &[u8] = b"Panose";
    pub const PARAMS: &[u8] = b"Params";
    pub const PARENT: &[u8] = b"Parent";
    pub const PARENT_TREE: &[u8] = b"ParentTree";
    pub const PARENT_TREE_NEXT_KEY: &[u8] = b"ParentTreeNextKey";
    pub const PASS_CONTEXT_CLICK: &[u8] = b"PassContextClick";
    pub const PATH: &[u8] = b"Path";
    pub const PATTERN: &[u8] = b"Pattern";
    pub const PATTERN_TYPE: &[u8] = b"PatternType";
    pub const PC: &[u8] = b"PC";
    pub const PCM: &[u8] = b"PCM";
    pub const PCSM: &[u8] = b"PCSM";
    pub const PDU: &[u8] = b"PDU";
    pub const PENALTY: &[u8] = b"Penalty";
    pub const PERMS: &[u8] = b"Perms";
    pub const PG: &[u8] = b"Pg";
    pub const PHONEME: &[u8] = b"Phoneme";
    pub const PHONETIC_ALPHABET: &[u8] = b"PhoneticAlphabet";
    pub const PI: &[u8] = b"PI";
    pub const PICK_TRAY_BY_PDF_SIZE: &[u8] = b"PickTrayByPDFSize";
    pub const PID: &[u8] = b"PID";
    pub const PIECE_INFO: &[u8] = b"PieceInfo";
    pub const PL: &[u8] = b"PL";
    pub const PLACEMENT: &[u8] = b"Placement";
    pub const PLAY_COUNT: &[u8] = b"PlayCount";
    pub const PO: &[u8] = b"PO";
    pub const POPUP: &[u8] = b"Popup";
    pub const POSITION: &[u8] = b"Position";
    pub const POSTER: &[u8] = b"Poster";
    pub const PREDICTOR: &[u8] = b"Predictor";
    pub const PREFERRED: &[u8] = b"Preferred";
    pub const PRESENTATION: &[u8] = b"Presentation";
    pub const PRESERVE_RB: &[u8] = b"PreserveRB";
    pub const PRES_STEPS: &[u8] = b"PresSteps";
    pub const PREV: &[u8] = b"Prev";
    pub const PRIMARY_TEXT: &[u8] = b"PrimaryText";
    pub const PRINT: &[u8] = b"Print";
    pub const PRINTING_ORDER: &[u8] = b"PrintingOrder";
    pub const PRINT_AREA: &[u8] = b"PrintArea";
    pub const PRINT_CLIP: &[u8] = b"PrintClip";
    pub const PRINT_PAGE_RANGE: &[u8] = b"PrintPageRange";
    pub const PRINT_SCALING: &[u8] = b"PrintScaling";
    pub const PRINT_STATE: &[u8] = b"PrintState";
    pub const PRIVATE: &[u8] = b"Private";
    pub const PROCESS: &[u8] = b"Process";
    pub const PROC_SET: &[u8] = b"ProcSet";
    pub const PRODUCER: &[u8] = b"Producer";
    pub const PROFILE_CS: &[u8] = b"ProfileCS";
    pub const PROFILE_NAME: &[u8] = b"ProfileName";
    pub const PROFILE_URLS: &[u8] = b"URLs";
    pub const PRONUNCIATION_LEXICON: &[u8] = b"PronunciationLexicon";
    pub const PROPERTIES: &[u8] = b"Properties";
    pub const PROPORTIONAL: &[u8] = b"Proportional";
    pub const PROPORTIONAL_ROT: &[u8] = b"ProportionalRot";
    pub const PROP_AUTH_TIME: &[u8] = b"Prop_AuthTime";
    pub const PROP_AUTH_TYPE: &[u8] = b"Prop_AuthType";
    pub const PROP_BUILD: &[u8] = b"Prop_Build";
    pub const PS: &[u8] = b"PS";
    pub const PT_DATA: &[u8] = b"PtData";
    pub const PV: &[u8] = b"PV";
    pub const PZ: &[u8] = b"PZ";
    pub const Q: &[u8] = b"Q";
    pub const QUADPOINTS: &[u8] = b"QuadPoints";
    pub const R: &[u8] = b"R";
    pub const RANGE: &[u8] = b"Range";
    pub const RATE: &[u8] = b"Rate";
    pub const RB_GROUPS: &[u8] = b"RBGroups";
    pub const RC: &[u8] = b"RC";
    pub const RD: &[u8] = b"RD";
    pub const REASON: &[u8] = b"Reason";
    pub const REASONS: &[u8] = b"Reasons";
    pub const RECIPIENTS: &[u8] = b"Recipients";
    pub const RECORD_LEVEL: &[u8] = b"RecordLevel";
    pub const RECT: &[u8] = b"Rect";
    pub const REF: &[u8] = b"Ref";
    pub const REFERENCE: &[u8] = b"Reference";
    pub const REGISTRY: &[u8] = b"Registry";
    pub const REGISTRY_NAME: &[u8] = b"RegistryName";
    pub const RENAME: &[u8] = b"Rename";
    pub const RENDITIONS: &[u8] = b"Renditions";
    pub const REPEAT: &[u8] = b"Repeat";
    pub const REQUIREMENTS: &[u8] = b"Requirements";
    pub const RESOLUTION: &[u8] = b"Resolution";
    pub const RESOURCES: &[u8] = b"Resources";
    pub const RES_FORK: &[u8] = b"ResFork";
    pub const RF: &[u8] = b"RF";
    pub const RH: &[u8] = b"RH";
    pub const RI: &[u8] = b"RI";
    pub const RICH_MEDIA_CONTENT: &[u8] = b"RichMediaContent";
    pub const RICH_MEDIA_SETTINGS: &[u8] = b"RichMediaSettings";
    pub const RM: &[u8] = b"RM";
    pub const RO: &[u8] = b"RO";
    pub const ROLE: &[u8] = b"Role";
    pub const ROLE_MAP: &[u8] = b"RoleMap";
    pub const ROLE_MAP_NS: &[u8] = b"RoleMapNS";
    pub const ROOT: &[u8] = b"Root";
    pub const ROTATE: &[u8] = b"Rotate";
    pub const ROWS: &[u8] = b"Rows";
    pub const ROW_SPAN: &[u8] = b"RowSpan";
    pub const RT: &[u8] = b"RT";
    pub const RUBY: &[u8] = b"Ruby";
    pub const RUBY_ALIGN: &[u8] = b"RubyAlign";
    pub const RUBY_POSITION: &[u8] = b"RubyPosition";
    pub const RV: &[u8] = b"RV";
    pub const S: &[u8] = b"S";
    pub const SA: &[u8] = b"SA";
    pub const SC: &[u8] = b"SC";
    pub const SCHEMA: &[u8] = b"Schema";
    pub const SCOPE: &[u8] = b"Scope";
    pub const SCRIPT: &[u8] = b"Script";
    pub const SCRIPTS: &[u8] = b"Scripts";
    pub const SD: &[u8] = b"SD";
    pub const SE: &[u8] = b"SE";
    pub const SECONDARY_TEXT: &[u8] = b"SecondaryText";
    pub const SEPARATION_COLOR_NAMES: &[u8] = b"SeparationColorNames";
    pub const SEPARATION_INFO: &[u8] = b"SeparationInfo";
    pub const SET_F: &[u8] = b"SetF";
    pub const SET_FF: &[u8] = b"SetFf";
    pub const SHADING: &[u8] = b"Shading";
    pub const SHADING_TYPE: &[u8] = b"ShadingType";
    pub const SHORT: &[u8] = b"Short";
    pub const SHOW_CONTROLS: &[u8] = b"ShowControls";
    pub const SHOW_TRANSPARENT: &[u8] = b"ST";
    pub const SI: &[u8] = b"SI";
    pub const SIGNATURE: &[u8] = b"Signature";
    pub const SIGNATURE_POLICY_COMMITMENT_TYPE: &[u8] = b"SignaturePolicyCommitmentType";
    pub const SIGNATURE_POLICY_HASH_ALGORITHM: &[u8] = b"SignaturePolicyHashAlgorithm";
    pub const SIGNATURE_POLICY_HASH_VALUE: &[u8] = b"SignaturePolicyHashValue";
    pub const SIGNATURE_POLICY_OID: &[u8] = b"SignaturePolicyOID";
    pub const SIG_FLAGS: &[u8] = b"SigFlags";
    pub const SIZE: &[u8] = b"Size";
    pub const SM: &[u8] = b"SM";
    pub const SMASK: &[u8] = b"SMask";
    pub const SMASK_IN_DATA: &[u8] = b"SMaskInData";
    pub const SNAPSHOT: &[u8] = b"Snapshot";
    pub const SOLIDITIES: &[u8] = b"Solidities";
    pub const SORT: &[u8] = b"Sort";
    pub const SOUND: &[u8] = b"Sound";
    pub const SOUND_ACTIONS: &[u8] = b"SoundActions";
    pub const SP: &[u8] = b"SP";
    pub const SPACE_AFTER: &[u8] = b"SpaceAfter";
    pub const SPACE_BEFORE: &[u8] = b"SpaceBefore";
    pub const SPECTRAL_DATA: &[u8] = b"SpectralData";
    pub const SPEED: &[u8] = b"Speed";
    pub const SPIDER_INFO: &[u8] = b"SpiderInfo";
    pub const SPLIT: &[u8] = b"Split";
    pub const SPOT_FUNCTION: &[u8] = b"SpotFunction";
    pub const SS: &[u8] = b"SS";
    pub const ST: &[u8] = b"St";
    pub const START: &[u8] = b"Start";
    pub const START_INDENT: &[u8] = b"StartIndent";
    pub const START_RESOURCE: &[u8] = b"StartResource";
    pub const STATE: &[u8] = b"State";
    pub const STATE_MODEL: &[u8] = b"StateModel";
    pub const STATUS: &[u8] = b"Status";
    pub const STD_CF: &[u8] = b"StdCF";
    pub const STEM_H: &[u8] = b"StemH";
    pub const STEM_V: &[u8] = b"StemV";
    pub const STM: &[u8] = b"Stm";
    pub const STM_F: &[u8] = b"StmF";
    pub const STM_OWN: &[u8] = b"StmOwn";
    pub const STRUCT_PARENT: &[u8] = b"StructParent";
    pub const STRUCT_PARENTS: &[u8] = b"StructParents";
    pub const STRUCT_TREE_ROOT: &[u8] = b"StructTreeRoot";
    pub const STR_F: &[u8] = b"StrF";
    pub const STYLE: &[u8] = b"Style";
    pub const SUBJ: &[u8] = b"Subj";
    pub const SUBJECT: &[u8] = b"Subject";
    pub const SUBJECT_DN: &[u8] = b"SubjectDN";
    pub const SUBTYPE: &[u8] = b"Subtype";
    pub const SUBTYPE2: &[u8] = b"Subtype2";
    pub const SUB_FILTER: &[u8] = b"SubFilter";
    pub const SUMMARY: &[u8] = b"Summary";
    pub const SUPPLEMENT: &[u8] = b"Supplement";
    pub const SUSPECTS: &[u8] = b"Suspects";
    pub const SV: &[u8] = b"SV";
    pub const SW: &[u8] = b"SW";
    pub const SY: &[u8] = b"Sy";
    pub const SYNCHRONOUS: &[u8] = b"Synchronous";
    pub const T: &[u8] = b"T";
    pub const TA: &[u8] = b"TA";
    pub const TABS: &[u8] = b"Tabs";
    pub const TAGS: &[u8] = b"Tags";
    pub const TARGET: &[u8] = b"Target";
    pub const TB: &[u8] = b"TB";
    pub const TEMPLATES: &[u8] = b"Templates";
    pub const TEMPLATE_INSTANTIATED: &[u8] = b"TemplateInstantiated";
    pub const TEXT_ALIGN: &[u8] = b"TextAlign";
    pub const TEXT_DECORATION_COLOR: &[u8] = b"TextDecorationColor";
    pub const TEXT_DECORATION_THICKNESS: &[u8] = b"TextDecorationThickness";
    pub const TEXT_DECORATION_TYPE: &[u8] = b"TextDecorationType";
    pub const TEXT_INDENT: &[u8] = b"TextIndent";
    pub const TEXT_POSITION: &[u8] = b"TextPosition";
    pub const TF: &[u8] = b"TF";
    pub const THREADS: &[u8] = b"Threads";
    pub const THREE_DA: &[u8] = b"3DA";
    pub const THREE_DB: &[u8] = b"3DB";
    pub const THREE_DD: &[u8] = b"3DD";
    pub const THREE_DI: &[u8] = b"3DI";
    pub const THREE_DU: &[u8] = b"3DU";
    pub const THREE_DV: &[u8] = b"3DV";
    pub const THUMB: &[u8] = b"Thumb";
    pub const TI: &[u8] = b"TI";
    pub const TID: &[u8] = b"TID";
    pub const TILING_TYPE: &[u8] = b"TilingType";
    pub const TIME_STAMP: &[u8] = b"TimeStamp";
    pub const TINT: &[u8] = b"Tint";
    pub const TITLE: &[u8] = b"Title";
    pub const TK: &[u8] = b"TK";
    pub const TM: &[u8] = b"TM";
    pub const TOOLBAR: &[u8] = b"Toolbar";
    pub const TO_UNICODE: &[u8] = b"ToUnicode";
    pub const TP: &[u8] = b"TP";
    pub const TR: &[u8] = b"TR";
    pub const TR2: &[u8] = b"TR2";
    pub const TRANS: &[u8] = b"Trans";
    pub const TRANSFER_FUNCTION: &[u8] = b"TransferFunction";
    pub const TRANSFORM_METHOD: &[u8] = b"TransformMethod";
    pub const TRANSFORM_PARAMS: &[u8] = b"TransformParams";
    pub const TRANSPARENCY: &[u8] = b"Transparency";
    pub const TRANSPARENT: &[u8] = b"Transparent";
    pub const TRAPPED: &[u8] = b"Trapped";
    pub const TRAP_REGIONS: &[u8] = b"TrapRegions";
    pub const TRAP_STYLES: &[u8] = b"TrapStyles";
    pub const TREF: &[u8] = b"TRef";
    pub const TRIM_BOX: &[u8] = b"TrimBox";
    pub const TRL: &[u8] = b"TRL";
    pub const TRUE_TYPE_FONTS: &[u8] = b"TrueTypeFonts";
    pub const TS: &[u8] = b"TS";
    pub const TSM: &[u8] = b"TSm";
    pub const TSN: &[u8] = b"TSn";
    pub const TT: &[u8] = b"TT";
    pub const TU: &[u8] = b"TU";
    pub const TX: &[u8] = b"TX";
    pub const TY: &[u8] = b"TY";
    pub const TYPE: &[u8] = b"Type";
    pub const T_BORDER_STYLE: &[u8] = b"TBorderStyle";
    pub const T_PADDING: &[u8] = b"TPadding";
    pub const U: &[u8] = b"U";
    pub const U3D_PATH: &[u8] = b"U3DPath";
    pub const UC: &[u8] = b"UC";
    pub const UCR: &[u8] = b"UCR";
    pub const UCR2: &[u8] = b"UCR2";
    pub const UE: &[u8] = b"UE";
    pub const UF: &[u8] = b"UF";
    pub const UNIX: &[u8] = b"Unix";
    pub const UR3: &[u8] = b"UR3";
    pub const URI: &[u8] = b"URI";
    pub const URI_ACTIONS: &[u8] = b"URIActions";
    pub const URL: &[u8] = b"URL";
    pub const URLS: &[u8] = b"URLS";
    pub const URL_TYPE: &[u8] = b"URLType";
    pub const USAGE: &[u8] = b"Usage";
    pub const USER: &[u8] = b"User";
    pub const USER_PROPERTIES: &[u8] = b"UserProperties";
    pub const USER_UNIT: &[u8] = b"UserUnit";
    pub const USE_BLACK_PT_COMP: &[u8] = b"UseBlackPtComp";
    pub const USE_CMAP: &[u8] = b"UseCMap";
    pub const USM: &[u8] = b"USm";
    pub const USN: &[u8] = b"USn";
    pub const UT: &[u8] = b"UT";
    pub const UU: &[u8] = b"UU";
    pub const V: &[u8] = b"V";
    pub const VA: &[u8] = b"VA";
    pub const VE: &[u8] = b"VE";
    pub const VERSION: &[u8] = b"Version";
    pub const VERTICES: &[u8] = b"Vertices";
    pub const VERTICES_PER_ROW: &[u8] = b"VerticesPerRow";
    pub const VIEW: &[u8] = b"View";
    pub const VIEWER_PREFERENCES: &[u8] = b"ViewerPreferences";
    pub const VIEWS: &[u8] = b"Views";
    pub const VIEW_AREA: &[u8] = b"ViewArea";
    pub const VIEW_CLIP: &[u8] = b"ViewClip";
    pub const VIEW_STATE: &[u8] = b"ViewState";
    pub const VOLUME: &[u8] = b"Volume";
    pub const VP: &[u8] = b"VP";
    pub const VRI: &[u8] = b"VRI";
    pub const V_ALIGN: &[u8] = b"VAlign";
    pub const V_OFFSET: &[u8] = b"VOffset";
    pub const W: &[u8] = b"W";
    pub const W2: &[u8] = b"W2";
    pub const WC: &[u8] = b"WC";
    pub const WHITE_POINT: &[u8] = b"WhitePoint";
    pub const WIDTH: &[u8] = b"Width";
    pub const WIDTH2: &[u8] = b"Width2";
    pub const WIDTHS: &[u8] = b"Widths";
    pub const WIN: &[u8] = b"Win";
    pub const WINDOW: &[u8] = b"Window";
    pub const WKT: &[u8] = b"WKT";
    pub const WMODE: &[u8] = b"WMode";
    pub const WP: &[u8] = b"WP";
    pub const WRITING_MODE: &[u8] = b"WritingMode";
    pub const WS: &[u8] = b"WS";
    pub const X: &[u8] = b"X";
    pub const XFA: &[u8] = b"XFA";
    pub const XFA_RESOURCES: &[u8] = b"XFAResources";
    pub const XHEIGHT: &[u8] = b"XHeight";
    pub const XN: &[u8] = b"XN";
    pub const XOBJECT: &[u8] = b"XObject";
    pub const XPTS: &[u8] = b"XPTS";
    pub const XREF_STM: &[u8] = b"XRefStm";
    pub const XSQUARE: &[u8] = b"Xsquare";
    pub const X_STEP: &[u8] = b"XStep";
    pub const Y: &[u8] = b"Y";
    pub const YSQUARE: &[u8] = b"Ysquare";
    pub const Y_STEP: &[u8] = b"YStep";
    pub const Z: &[u8] = b"Z";
    pub const ZOOM: &[u8] = b"Zoom";
}

/// The names defined as values by the PDF specifications.
#[allow(missing_docs)]
pub mod names {
    pub use super::keys::{
        A, ACTION, AFTER, ANNOT, ART_BOX, B, BACKGROUND, BEFORE, BG, BLEED_BOX, BORDER, C,
        COLLECTION, COLOR, CREATION_DATE, CROP_BOX, D, DATA, DEF_EMBEDDED_FILE, DEFAULT,
        DEFAULT_CRYPT_FILTER, DESC, DIG_SIG, DOCMDP, DOCUMENT, DPART, DPART_ROOT, DSS, ENCODING,
        END, EX_DATA, EXPORT, EXT_G_STATE, EXTENSIONS, F, FIXED_PRINT, FONT, FONT_DESC, FORM, FT,
        G, GEO, GROUP, H, I, IMAGE, INDEX, JAVA_SCRIPT, JS, L, LAYOUT, LI, M, MASK, MD5, MEASURE,
        MEDIA_BOX, METADATA, MOD_DATE, MOVIE, N, NAVIGATOR, NM, O, OC, OFF, ON, OPEN, OPI,
        OUTLINES, P, PAGE, PAGES, PATTERN, PC, PI, PO, POPUP, PRINT, PRINT_SCALING, PRIVATE,
        PROCESS, PROPORTIONAL, PS, PT_DATA, PV, R, REFERENCE, REPEAT, RICH_MEDIA_CONTENT,
        RICH_MEDIA_SETTINGS, RT, RUBY, S, SC, SCHEMA, SIZE, SOUND, SPLIT, START, STD_CF,
        STRUCT_TREE_ROOT, SUPPLEMENT, SV, T, TITLE, TR, TRANS, TRANSFORM_PARAMS, TRANSPARENCY,
        TRANSPARENT, TRIM_BOX, U, UR3, URI, URL, USER_PROPERTIES, V, VERTICES, VIEW, VRI, W, WP,
        XOBJECT,
    };

    pub const ABSOLUTE: &[u8] = b"Absolute";
    pub const ABSOLUTE_COLORIMETRIC: &[u8] = b"AbsoluteColorimetric";
    pub const ACRO_FORM_INTERACT: &[u8] = b"AcroFormInteract";
    pub const AD3: &[u8] = b"AD3";
    pub const ADBE_PKCS7_DETACHED: &[u8] = b"adbe.pkcs7.detached";
    pub const ADBE_PKCS7_S3: &[u8] = b"adbe.pkcs7.s3";
    pub const ADBE_PKCS7_S4: &[u8] = b"adbe.pkcs7.s4";
    pub const ADBE_PKCS7_S5: &[u8] = b"adbe.pkcs7.s5";
    pub const ADBE_PKCS7_SHA1: &[u8] = b"adbe.pkcs7.sha1";
    pub const ADBE_X509_RSA_SHA1: &[u8] = b"adbe.x509.rsa_sha1";
    pub const ADD: &[u8] = b"Add";
    pub const ADOBE_PPKLITE: &[u8] = b"Adobe.PPKLite";
    pub const ADOBE_PUB_SEC: &[u8] = b"Adobe.PubSec";
    pub const AESV2: &[u8] = b"AESV2";
    pub const AESV3: &[u8] = b"AESV3";
    pub const ALL: &[u8] = b"All";
    pub const ALL_OFF: &[u8] = b"AllOff";
    pub const ALL_ON: &[u8] = b"AllOn";
    pub const ALL_PAGES: &[u8] = b"AllPages";
    pub const ALPHA: &[u8] = b"Alpha";
    pub const ALTERNATIVE: &[u8] = b"Alternative";
    pub const ALTITUDE: &[u8] = b"ALT";
    pub const ANAMORPHIC: &[u8] = b"Anamorphic";
    pub const AND: &[u8] = b"And";
    pub const ANF: &[u8] = b"ANF";
    pub const ANY_OFF: &[u8] = b"AnyOff";
    pub const ANY_ON: &[u8] = b"AnyOn";
    pub const APPROVED: &[u8] = b"Approved";
    pub const APP_DEFAULT: &[u8] = b"AppDefault";
    pub const ARIA_1_1: &[u8] = b"ARIA-1.1";
    pub const ART: &[u8] = b"Art";
    pub const ARTIFACT: &[u8] = b"Artifact";
    pub const ARTWORK: &[u8] = b"Artwork";
    pub const ASCII85_DECODE: &[u8] = b"ASCII85Decode";
    pub const ASCII85_DECODE_ABBREVIATION: &[u8] = b"A85";
    pub const ASCII_HEX_DECODE: &[u8] = b"ASCIIHexDecode";
    pub const ASCII_HEX_DECODE_ABBREVIATION: &[u8] = b"AHx";
    pub const ASIDE: &[u8] = b"Aside";
    pub const AS_IS: &[u8] = b"AsIs";
    pub const ATTACHMENT: &[u8] = b"Attachment";
    pub const ATTACHMENT_EDITING: &[u8] = b"AttachmentEditing";
    pub const AUTO: &[u8] = b"Auto";
    pub const AUTO_LOWER: &[u8] = b"auto";
    pub const A_LAW: &[u8] = b"ALaw";
    pub const A_LOWER: &[u8] = b"a";
    pub const BARCODE_PLAINTEXT: &[u8] = b"BarcodePlaintext";
    pub const BATES: &[u8] = b"Bates";
    pub const BEAD: &[u8] = b"Bead";
    pub const BIB_ENTRY: &[u8] = b"BibEntry";
    pub const BIG_FIVE: &[u8] = b"BigFive";
    pub const BLACK: &[u8] = b"Black";
    pub const BLINDS: &[u8] = b"Blinds";
    pub const BLOCK: &[u8] = b"Block";
    pub const BLOCK_QUOTE: &[u8] = b"BlockQuote";
    pub const BLUE: &[u8] = b"Blue";
    pub const BOTH: &[u8] = b"Both";
    pub const BOTTOM: &[u8] = b"Bottom";
    pub const BOUNDING_BOX: &[u8] = b"BoundingBox";
    pub const BOX: &[u8] = b"Box";
    pub const BROTLI_DECODE: &[u8] = b"BrotliDecode";
    pub const BROWSER: &[u8] = b"Browser";
    pub const BTN: &[u8] = b"Btn";
    pub const BT_LR: &[u8] = b"BtLr";
    pub const BT_RL: &[u8] = b"BtRl";
    pub const BUTT: &[u8] = b"Butt";
    pub const CAD: &[u8] = b"CAD";
    pub const CALCMYK: &[u8] = b"CalCMYK";
    pub const CALGRAY: &[u8] = b"CalGray";
    pub const CALRGB: &[u8] = b"CalRGB";
    pub const CAPTION: &[u8] = b"Caption";
    pub const CARET: &[u8] = b"Caret";
    pub const CATALOG: &[u8] = b"Catalog";
    pub const CB_LOWER: &[u8] = b"cb";
    pub const CCITTFAX_DECODE: &[u8] = b"CCITTFaxDecode";
    pub const CCITTFAX_DECODE_ABBREVIATION: &[u8] = b"CCF";
    pub const CENTER: &[u8] = b"Center";
    pub const CH: &[u8] = b"Ch";
    pub const CICI_SIGNIT: &[u8] = b"CICI.SignIt";
    pub const CID_FONT_TYPE0: &[u8] = b"CIDFontType0";
    pub const CID_FONT_TYPE0C: &[u8] = b"CIDFontType0C";
    pub const CID_FONT_TYPE2: &[u8] = b"CIDFontType2";
    pub const CIRCLE: &[u8] = b"Circle";
    pub const CLIP: &[u8] = b"Clip";
    pub const CLOSED_ARROW: &[u8] = b"ClosedArrow";
    pub const CLOUD: &[u8] = b"Cloud";
    pub const CMAP: &[u8] = b"CMap";
    pub const CMYK: &[u8] = b"CMYK";
    pub const CODE: &[u8] = b"Code";
    pub const COLLECTION_COLORS: &[u8] = b"CollectionColors";
    pub const COLLECTION_EDITING: &[u8] = b"CollectionEditing";
    pub const COLLECTION_FIELD: &[u8] = b"CollectionField";
    pub const COLLECTION_ITEM: &[u8] = b"CollectionItem";
    pub const COLLECTION_SCHEMA: &[u8] = b"CollectionSchema";
    pub const COLLECTION_SORT: &[u8] = b"CollectionSort";
    pub const COLLECTION_SPLIT: &[u8] = b"CollectionSplit";
    pub const COLLECTION_SUBITEM: &[u8] = b"CollectionSubitem";
    pub const COLOR_BAR: &[u8] = b"ColorBar";
    pub const COLOR_BURN: &[u8] = b"ColorBurn";
    pub const COLOR_DODGE: &[u8] = b"ColorDodge";
    pub const COLUMN: &[u8] = b"Column";
    pub const COMMENT: &[u8] = b"Comment";
    pub const COMPATIBLE: &[u8] = b"Compatible";
    pub const COMPRESSED_SIZE: &[u8] = b"CompressedSize";
    pub const CONDENSED: &[u8] = b"Condensed";
    pub const CONFIDENTIAL: &[u8] = b"Confidential";
    pub const COPY: &[u8] = b"Copy";
    pub const COSINE_DOT: &[u8] = b"CosineDot";
    pub const COVER: &[u8] = b"Cover";
    pub const CREATE: &[u8] = b"Create";
    pub const CROSS: &[u8] = b"Cross";
    pub const CRYPT: &[u8] = b"Crypt";
    pub const CRYPT_FILTER: &[u8] = b"CryptFilter";
    pub const CRYPT_FILTER_DECODE_PARMS: &[u8] = b"CryptFilterDecodeParms";
    pub const CSS_1: &[u8] = b"CSS-1";
    pub const CSS_1_00: &[u8] = b"CSS-1.00";
    pub const CSS_2: &[u8] = b"CSS-2";
    pub const CSS_2_00: &[u8] = b"CSS-2.00";
    pub const CSS_3: &[u8] = b"CSS-3";
    pub const CUBE: &[u8] = b"Cube";
    pub const CYAN: &[u8] = b"Cyan";
    pub const DARKEN: &[u8] = b"Darken";
    pub const DASHED: &[u8] = b"Dashed";
    pub const DAY: &[u8] = b"Day";
    pub const DCT_DECODE: &[u8] = b"DCTDecode";
    pub const DCT_DECODE_ABBREVIATION: &[u8] = b"DCT";
    pub const DECIMAL: &[u8] = b"Decimal";
    pub const DEG: &[u8] = b"DEG";
    pub const DELETE: &[u8] = b"Delete";
    pub const DEPARTMENTAL: &[u8] = b"Departmental";
    pub const DESCRIPTION: &[u8] = b"Description";
    pub const DESIGN: &[u8] = b"Design";
    pub const DEVELOPER_EXTENSIONS: &[u8] = b"DeveloperExtensions";
    pub const DEVICE_CMY: &[u8] = b"DeviceCMY";
    pub const DEVICE_CMYK: &[u8] = b"DeviceCMYK";
    pub const DEVICE_GRAY: &[u8] = b"DeviceGray";
    pub const DEVICE_N: &[u8] = b"DeviceN";
    pub const DEVICE_RGB: &[u8] = b"DeviceRGB";
    pub const DEVICE_RGBK: &[u8] = b"DeviceRGBK";
    pub const DIAMOND: &[u8] = b"Diamond";
    pub const DIFFERENCE: &[u8] = b"Difference";
    pub const DIGEST_RIPEMD160: &[u8] = b"RIPEMD160";
    pub const DIGEST_SHA1: &[u8] = b"SHA1";
    pub const DIGEST_SHA256: &[u8] = b"SHA256";
    pub const DIGEST_SHA384: &[u8] = b"SHA384";
    pub const DIGEST_SHA512: &[u8] = b"SHA512";
    pub const DIG_SIG_MDP: &[u8] = b"DigSigMDP";
    pub const DIG_SIG_VALIDATION: &[u8] = b"DigSigValidation";
    pub const DISC: &[u8] = b"Disc";
    pub const DISSOLVE: &[u8] = b"Dissolve";
    pub const DISTRIBUTE: &[u8] = b"Distribute";
    pub const DIV: &[u8] = b"Div";
    pub const DOCUMENT_FRAGMENT: &[u8] = b"DocumentFragment";
    pub const DOC_OPEN: &[u8] = b"DocOpen";
    pub const DOC_TIME_STAMP: &[u8] = b"DocTimeStamp";
    pub const DOTTED: &[u8] = b"Dotted";
    pub const DOUBLE: &[u8] = b"Double";
    pub const DOUBLE_DOT: &[u8] = b"DoubleDot";
    pub const DPART_INTERACT: &[u8] = b"DPartInteract";
    pub const DRAFT: &[u8] = b"Draft";
    pub const DUPLEX_FLIP_LONG_EDGE: &[u8] = b"DuplexFlipLongEdge";
    pub const DUPLEX_FLIP_SHORT_EDGE: &[u8] = b"DuplexFlipShortEdge";
    pub const EF_OPEN: &[u8] = b"EFOpen";
    pub const ELLIPSE: &[u8] = b"Ellipse";
    pub const ELLIPSE_A: &[u8] = b"EllipseA";
    pub const ELLIPSE_B: &[u8] = b"EllipseB";
    pub const ELLIPSE_C: &[u8] = b"EllipseC";
    pub const EM: &[u8] = b"Em";
    pub const EMBEDDED: &[u8] = b"Embedded";
    pub const EMBEDDED_FILE: &[u8] = b"EmbeddedFile";
    pub const ENABLE_JAVA_SCRIPTS: &[u8] = b"EnableJavaScripts";
    pub const ENCRYPTED_PAYLOAD: &[u8] = b"EncryptedPayload";
    pub const ENCRYPTION: &[u8] = b"Encryption";
    pub const ENDNOTE: &[u8] = b"Endnote";
    pub const ENTRUST_PPKEF: &[u8] = b"Entrust.PPKEF";
    pub const ETSI_CADES_DETACHED: &[u8] = b"ETSI.CAdES.detached";
    pub const ETSI_RFC3161: &[u8] = b"ETSI.RFC3161";
    pub const EXCLUDE: &[u8] = b"Exclude";
    pub const EXCLUSION: &[u8] = b"Exclusion";
    pub const EXPANDED: &[u8] = b"Expanded";
    pub const EXPERIMENTAL: &[u8] = b"Experimental";
    pub const EXPIRED: &[u8] = b"Expired";
    pub const EXTRA_CONDENSED: &[u8] = b"ExtraCondensed";
    pub const EXTRA_EXPANDED: &[u8] = b"ExtraExpanded";
    pub const FADE: &[u8] = b"Fade";
    pub const FALSE: &[u8] = b"False";
    pub const FALSE_LOWER: &[u8] = b"false";
    pub const FAR: &[u8] = b"Far";
    pub const FE_NOTE: &[u8] = b"FENote";
    pub const FG: &[u8] = b"FG";
    pub const FIELD_MDP: &[u8] = b"FieldMDP";
    pub const FIGURE: &[u8] = b"Figure";
    pub const FILESPEC: &[u8] = b"Filespec";
    pub const FILE_ATTACHMENT: &[u8] = b"FileAttachment";
    pub const FILL_IN: &[u8] = b"FillIn";
    pub const FILM_STRIP: &[u8] = b"FilmStrip";
    pub const FINAL: &[u8] = b"Final";
    pub const FINGERPRINT: &[u8] = b"Fingerprint";
    pub const FIRST_PAGE: &[u8] = b"FirstPage";
    pub const FIT: &[u8] = b"Fit";
    pub const FIT_B: &[u8] = b"FitB";
    pub const FIT_BH: &[u8] = b"FitBH";
    pub const FIT_BV: &[u8] = b"FitBV";
    pub const FIT_H: &[u8] = b"FitH";
    pub const FIT_R: &[u8] = b"FitR";
    pub const FIT_V: &[u8] = b"FitV";
    pub const FLATE_DECODE: &[u8] = b"FlateDecode";
    pub const FLATE_DECODE_ABBREVIATION: &[u8] = b"Fl";
    pub const FLY: &[u8] = b"Fly";
    pub const FOLDER: &[u8] = b"Folder";
    pub const FOOTER: &[u8] = b"Footer";
    pub const FOOTNOTE: &[u8] = b"Footnote";
    pub const FORMULA: &[u8] = b"Formula";
    pub const FORM_DATA: &[u8] = b"FormData";
    pub const FOR_COMMENT: &[u8] = b"ForComment";
    pub const FOR_PUBLIC_RELEASE: &[u8] = b"ForPublicRelease";
    pub const FREE_FORM: &[u8] = b"FreeForm";
    pub const FREE_TEXT: &[u8] = b"FreeText";
    pub const FREE_TEXT_CALLOUT: &[u8] = b"FreeTextCallout";
    pub const FREE_TEXT_TYPE_WRITER: &[u8] = b"FreeTextTypeWriter";
    pub const FULL_SAVE: &[u8] = b"FullSave";
    pub const FULL_SCREEN: &[u8] = b"FullScreen";
    pub const FW_PARAMS: &[u8] = b"FWParams";
    pub const GBK: &[u8] = b"GBK";
    pub const GEOGCS: &[u8] = b"GEOGCS";
    pub const GEOSPATIAL_2D: &[u8] = b"Geospatial2D";
    pub const GEOSPATIAL_3D: &[u8] = b"Geospatial3D";
    pub const GLITTER: &[u8] = b"Glitter";
    pub const GO_TO: &[u8] = b"GoTo";
    pub const GO_TO_3D_VIEW: &[u8] = b"GoTo3DView";
    pub const GO_TO_DP: &[u8] = b"GoToDp";
    pub const GO_TO_E: &[u8] = b"GoToE";
    pub const GO_TO_R: &[u8] = b"GoToR";
    pub const GRAPH: &[u8] = b"Graph";
    pub const GRD: &[u8] = b"GRD";
    pub const GROOVE: &[u8] = b"Groove";
    pub const GTS_PDFA1: &[u8] = b"GTS_PDFA1";
    pub const GTS_PDFX: &[u8] = b"GTS_PDFX";
    pub const H1: &[u8] = b"H1";
    pub const H2: &[u8] = b"H2";
    pub const H3: &[u8] = b"H3";
    pub const H4: &[u8] = b"H4";
    pub const H5: &[u8] = b"H5";
    pub const H6: &[u8] = b"H6";
    pub const HA: &[u8] = b"HA";
    pub const HALFTONE: &[u8] = b"Halftone";
    pub const HARD: &[u8] = b"Hard";
    pub const HARD_LIGHT: &[u8] = b"HardLight";
    pub const HEADER: &[u8] = b"Header";
    pub const HEADLAMP: &[u8] = b"Headlamp";
    pub const HELP: &[u8] = b"Help";
    pub const HF: &[u8] = b"HF";
    pub const HIDDEN: &[u8] = b"Hidden";
    pub const HIDDEN_WIREFRAME: &[u8] = b"HiddenWireframe";
    pub const HIDE: &[u8] = b"Hide";
    pub const HIGHLIGHT: &[u8] = b"Highlight";
    pub const HTML_3_20: &[u8] = b"HTML-3.20";
    pub const HTML_4_01: &[u8] = b"HTML-4.01";
    pub const HTML_5_00: &[u8] = b"HTML-5.00";
    pub const HUE: &[u8] = b"Hue";
    pub const ICC_BASED: &[u8] = b"ICCBased";
    pub const IDENTITY: &[u8] = b"Identity";
    pub const IDENTITY_H: &[u8] = b"Identity-H";
    pub const IDENTITY_V: &[u8] = b"Identity-V";
    pub const ILLUSTRATION: &[u8] = b"Illustration";
    pub const IMAGE_B: &[u8] = b"ImageB";
    pub const IMAGE_C: &[u8] = b"ImageC";
    pub const IMAGE_I: &[u8] = b"ImageI";
    pub const IMPORT: &[u8] = b"Import";
    pub const IMPORT_DATA: &[u8] = b"ImportData";
    pub const INCLUDE: &[u8] = b"Include";
    pub const IND: &[u8] = b"Ind";
    pub const INDEXED: &[u8] = b"Indexed";
    pub const INK: &[u8] = b"Ink";
    pub const INLINE: &[u8] = b"Inline";
    pub const INSERT: &[u8] = b"Insert";
    pub const INSET: &[u8] = b"Inset";
    pub const INVERTED_DOUBLE: &[u8] = b"InvertedDouble";
    pub const INVERTED_DOUBLE_DOT: &[u8] = b"InvertedDoubleDot";
    pub const INVERTED_ELLIPSE_A: &[u8] = b"InvertedEllipseA";
    pub const INVERTED_ELLIPSE_C: &[u8] = b"InvertedEllipseC";
    pub const INVERTED_SIMPLE_DOT: &[u8] = b"InvertedSimpleDot";
    pub const IPA: &[u8] = b"ipa";
    pub const ISO_PDFE1: &[u8] = b"ISO_PDFE1";
    pub const JBIG2_DECODE: &[u8] = b"JBIG2Decode";
    pub const JPX_DECODE: &[u8] = b"JPXDecode";
    pub const JUSTIFY: &[u8] = b"Justify";
    pub const KEY: &[u8] = b"Key";
    pub const KM: &[u8] = b"KM";
    pub const L2R: &[u8] = b"L2R";
    pub const LAB: &[u8] = b"Lab";
    pub const LAST_PAGE: &[u8] = b"LastPage";
    pub const LAT: &[u8] = b"LAT";
    pub const LAUNCH: &[u8] = b"Launch";
    pub const LBL: &[u8] = b"Lbl";
    pub const LB_LOWER: &[u8] = b"lb";
    pub const LD3: &[u8] = b"LD3";
    pub const LEFT: &[u8] = b"Left";
    pub const LIGHTEN: &[u8] = b"Lighten";
    pub const LINE: &[u8] = b"Line";
    pub const LINEAR: &[u8] = b"Linear";
    pub const LINE_ARROW: &[u8] = b"LineArrow";
    pub const LINE_DIMENSION: &[u8] = b"LineDimension";
    pub const LINE_NUM: &[u8] = b"LineNum";
    pub const LINE_THROUGH: &[u8] = b"LineThrough";
    pub const LINE_X: &[u8] = b"LineX";
    pub const LINE_Y: &[u8] = b"LineY";
    pub const LINK: &[u8] = b"Link";
    pub const LIST: &[u8] = b"List";
    pub const LON: &[u8] = b"LON";
    pub const LOWER_ALPHA: &[u8] = b"LowerAlpha";
    pub const LOWER_ROMAN: &[u8] = b"LowerRoman";
    pub const LR_BT: &[u8] = b"LrBt";
    pub const LR_TB: &[u8] = b"LrTb";
    pub const LUMINOSITY: &[u8] = b"Luminosity";
    pub const LZW_DECODE: &[u8] = b"LZWDecode";
    pub const LZW_DECODE_ABBREVIATION: &[u8] = b"LZW";
    pub const L_BODY: &[u8] = b"LBody";
    pub const MAC_EXPERT_ENCODING: &[u8] = b"MacExpertEncoding";
    pub const MAC_ROMAN_ENCODING: &[u8] = b"MacRomanEncoding";
    pub const MAGENTA: &[u8] = b"Magenta";
    pub const MARKUP: &[u8] = b"Markup";
    pub const MARKUP_3D: &[u8] = b"Markup3D";
    pub const MARKUP_GEO: &[u8] = b"MarkupGeo";
    pub const MAX: &[u8] = b"Max";
    pub const MCD: &[u8] = b"MCD";
    pub const MCR: &[u8] = b"MCR";
    pub const MCS: &[u8] = b"MCS";
    pub const MEDIA_CLIP: &[u8] = b"MediaClip";
    pub const MEDIA_CRITERIA: &[u8] = b"MediaCriteria";
    pub const MEDIA_DURATION: &[u8] = b"MediaDuration";
    pub const MEDIA_OFFSET: &[u8] = b"MediaOffset";
    pub const MEDIA_PERMISSIONS: &[u8] = b"MediaPermissions";
    pub const MEDIA_PLAYERS: &[u8] = b"MediaPlayers";
    pub const MEDIA_PLAYER_INFO: &[u8] = b"MediaPlayerInfo";
    pub const MEDIA_PLAY_PARAMS: &[u8] = b"MediaPlayParams";
    pub const MEDIA_SCREEN_PARAMS: &[u8] = b"MediaScreenParams";
    pub const MI: &[u8] = b"MI";
    pub const MIC: &[u8] = b"Mic";
    pub const MIDDLE: &[u8] = b"Middle";
    pub const MIN: &[u8] = b"Min";
    pub const MIN_BIT_DEPTH: &[u8] = b"MinBitDepth";
    pub const MIN_SCREEN_SIZE: &[u8] = b"MinScreenSize";
    pub const MM_TYPE1: &[u8] = b"MMType1";
    pub const MODIFY: &[u8] = b"Modify";
    pub const MR: &[u8] = b"MR";
    pub const MULTIMEDIA: &[u8] = b"Multimedia";
    pub const MULTIPLY: &[u8] = b"Multiply";
    pub const MU_LAW: &[u8] = b"muLaw";
    pub const NAMED: &[u8] = b"Named";
    pub const NAMESPACE: &[u8] = b"Namespace";
    pub const NAVIGATION: &[u8] = b"Navigation";
    pub const NAV_NODE: &[u8] = b"NavNode";
    pub const NEAR: &[u8] = b"Near";
    pub const NEUTRAL: &[u8] = b"neutral";
    pub const NEW_PARAGRAPH: &[u8] = b"NewParagraph";
    pub const NEXT_PAGE: &[u8] = b"NextPage";
    pub const NIGHT: &[u8] = b"Night";
    pub const NONE: &[u8] = b"None";
    pub const NON_STRUCT: &[u8] = b"NonStruct";
    pub const NORMAL: &[u8] = b"Normal";
    pub const NOT: &[u8] = b"Not";
    pub const NOTE: &[u8] = b"Note";
    pub const NOT_APPROVED: &[u8] = b"NotApproved";
    pub const NOT_FOR_PUBLIC_RELEASE: &[u8] = b"NotForPublicRelease";
    pub const NO_OP: &[u8] = b"NoOp";
    pub const NSO: &[u8] = b"NSO";
    pub const NUMBER_FORMAT: &[u8] = b"NumberFormat";
    pub const N_CHANNEL: &[u8] = b"NChannel";
    pub const OBJR: &[u8] = b"OBJR";
    pub const OBJ_STM: &[u8] = b"ObjStm";
    pub const OCG: &[u8] = b"OCG";
    pub const OCMD: &[u8] = b"OCMD";
    pub const OC_AUTO_STATES: &[u8] = b"OCAutoStates";
    pub const OC_INTERACT: &[u8] = b"OCInteract";
    pub const OEB_1_00: &[u8] = b"OEB-1.00";
    pub const OFF_LOWER: &[u8] = b"off";
    pub const OFF_STATE: &[u8] = b"Off";
    pub const ONCE: &[u8] = b"Once";
    pub const ONE_COLUMN: &[u8] = b"OneColumn";
    pub const ONLINE: &[u8] = b"Online";
    pub const ON_LOWER: &[u8] = b"on";
    pub const OPEN_ARROW: &[u8] = b"OpenArrow";
    pub const OPEN_TYPE: &[u8] = b"OpenType";
    pub const OR: &[u8] = b"Or";
    pub const ORDERED: &[u8] = b"Ordered";
    pub const ORG: &[u8] = b"Org";
    pub const OSCILLATING: &[u8] = b"Oscillating";
    pub const OUTPUT_INTENT: &[u8] = b"OutputIntent";
    pub const OUTSET: &[u8] = b"Outset";
    pub const OVERLAY: &[u8] = b"Overlay";
    pub const OVERLINE: &[u8] = b"Overline";
    pub const PAGE_LABEL: &[u8] = b"PageLabel";
    pub const PAGE_NUM: &[u8] = b"PageNum";
    pub const PAGINATION: &[u8] = b"Pagination";
    pub const PALINDROME: &[u8] = b"Palindrome";
    pub const PAPERCLIP: &[u8] = b"Paperclip";
    pub const PARAGRAPH: &[u8] = b"Paragraph";
    pub const PART: &[u8] = b"Part";
    pub const PASSWORD: &[u8] = b"Password";
    pub const PAUSE: &[u8] = b"Pause";
    pub const PB_LOWER: &[u8] = b"pb";
    pub const PD3: &[u8] = b"PD3";
    pub const PDF: &[u8] = b"PDF";
    pub const PDF_DOC_ENCODING: &[u8] = b"PDFDocEncoding";
    pub const PERCEPTUAL: &[u8] = b"Perceptual";
    pub const PIN: &[u8] = b"PIN";
    pub const PLAY: &[u8] = b"Play";
    pub const POLYGON: &[u8] = b"Polygon";
    pub const POLYGON_CLOUD: &[u8] = b"PolygonCloud";
    pub const POLYGON_DIMENSION: &[u8] = b"PolygonDimension";
    pub const POLY_LINE: &[u8] = b"PolyLine";
    pub const POLY_LINE_DIMENSION: &[u8] = b"PolyLineDimension";
    pub const PRC: &[u8] = b"PRC";
    pub const PREV_PAGE: &[u8] = b"PrevPage";
    pub const PRIMARY: &[u8] = b"Primary";
    pub const PRINTERS_MARKS: &[u8] = b"PrintersMarks";
    pub const PRINTER_MARK: &[u8] = b"PrinterMark";
    pub const PRINT_FIELD: &[u8] = b"PrintField";
    pub const PROJCS: &[u8] = b"PROJCS";
    pub const PROJECTION: &[u8] = b"Projection";
    pub const PUSH: &[u8] = b"Push";
    pub const PUSH_PIN: &[u8] = b"PushPin";
    pub const QUOTE: &[u8] = b"Quote";
    pub const R2L: &[u8] = b"R2L";
    pub const RAW: &[u8] = b"Raw";
    pub const RB: &[u8] = b"RB";
    pub const RB_LOWER: &[u8] = b"rb";
    pub const RD3: &[u8] = b"RD3";
    pub const RDFA_1_10: &[u8] = b"RDFa-1.10";
    pub const RED: &[u8] = b"Red";
    pub const REDACT: &[u8] = b"Redact";
    pub const REDACTION: &[u8] = b"Redaction";
    pub const REGISTRATION_TARGET: &[u8] = b"RegistrationTarget";
    pub const RELATIVE_COLORIMETRIC: &[u8] = b"RelativeColorimetric";
    pub const RENDER: &[u8] = b"Render";
    pub const RENDITION: &[u8] = b"Rendition";
    pub const REQUIREMENT: &[u8] = b"Requirement";
    pub const REQ_HANDLER: &[u8] = b"ReqHandler";
    pub const RESET_FORM: &[u8] = b"ResetForm";
    pub const RESUME: &[u8] = b"Resume";
    pub const REVERSED_CHARS: &[u8] = b"ReversedChars";
    pub const RGB: &[u8] = b"RGB";
    pub const RHOMBOID: &[u8] = b"Rhomboid";
    pub const RICH_MEDIA: &[u8] = b"RichMedia";
    pub const RICH_MEDIA_ACTIVATION: &[u8] = b"RichMediaActivation";
    pub const RICH_MEDIA_ANIMATION: &[u8] = b"RichMediaAnimation";
    pub const RICH_MEDIA_COMMAND: &[u8] = b"RichMediaCommand";
    pub const RICH_MEDIA_CONFIGURATION: &[u8] = b"RichMediaConfiguration";
    pub const RICH_MEDIA_DEACTIVATION: &[u8] = b"RichMediaDeactivation";
    pub const RICH_MEDIA_EXECUTE: &[u8] = b"RichMediaExecute";
    pub const RICH_MEDIA_INSTANCE: &[u8] = b"RichMediaInstance";
    pub const RICH_MEDIA_POSITION: &[u8] = b"RichMediaPosition";
    pub const RICH_MEDIA_PRESENTATION: &[u8] = b"RichMediaPresentation";
    pub const RICH_MEDIA_WINDOW: &[u8] = b"RichMediaWindow";
    pub const RIDGE: &[u8] = b"Ridge";
    pub const RIGHT: &[u8] = b"Right";
    pub const RL_BT: &[u8] = b"RlBt";
    pub const RL_TB: &[u8] = b"RlTb";
    pub const ROUND: &[u8] = b"Round";
    pub const ROW: &[u8] = b"Row";
    pub const RP: &[u8] = b"RP";
    pub const RTF_1_05: &[u8] = b"RTF-1.05";
    pub const RUN_LENGTH_DECODE: &[u8] = b"RunLengthDecode";
    pub const RUN_LENGTH_DECODE_ABBREVIATION: &[u8] = b"RL";
    pub const R_CLOSED_ARROW: &[u8] = b"RClosedArrow";
    pub const R_LOWER: &[u8] = b"r";
    pub const R_OPEN_ARROW: &[u8] = b"ROpenArrow";
    pub const SATURATION: &[u8] = b"Saturation";
    pub const SCREEN: &[u8] = b"Screen";
    pub const SECT: &[u8] = b"Sect";
    pub const SEMI_CONDENSED: &[u8] = b"SemiCondensed";
    pub const SEMI_EXPANDED: &[u8] = b"SemiExpanded";
    pub const SEPARATION: &[u8] = b"Separation";
    pub const SEPARATION_SIMULATION: &[u8] = b"SeparationSimulation";
    pub const SET_OCG_STATE: &[u8] = b"SetOCGState";
    pub const SHADED_ILLUSTRATION: &[u8] = b"ShadedIllustration";
    pub const SHADED_VERTICES: &[u8] = b"ShadedVertices";
    pub const SHADED_WIREFRAME: &[u8] = b"ShadedWireframe";
    pub const SHIFT_JIS: &[u8] = b"Shift_JIS";
    pub const SIG: &[u8] = b"Sig";
    pub const SIGNED: &[u8] = b"Signed";
    pub const SIG_FIELD_LOCK: &[u8] = b"SigFieldLock";
    pub const SIG_REF: &[u8] = b"SigRef";
    pub const SIMPLEX: &[u8] = b"Simplex";
    pub const SIMPLE_DOT: &[u8] = b"SimpleDot";
    pub const SINGLE_PAGE: &[u8] = b"SinglePage";
    pub const SIS: &[u8] = b"SIS";
    pub const SLASH: &[u8] = b"Slash";
    pub const SLIDE_SHOW: &[u8] = b"SlideShow";
    pub const SOFTWARE_IDENTIFIER: &[u8] = b"SoftwareIdentifier";
    pub const SOFT_LIGHT: &[u8] = b"SoftLight";
    pub const SOLD: &[u8] = b"Sold";
    pub const SOLID: &[u8] = b"Solid";
    pub const SOLID_OUTLINE: &[u8] = b"SolidOutline";
    pub const SOLID_WIREFRAME: &[u8] = b"SolidWireframe";
    pub const SOURCE: &[u8] = b"Source";
    pub const SPAN: &[u8] = b"Span";
    pub const SPAWN_TEMPLATE: &[u8] = b"SpawnTemplate";
    pub const SPEAKER: &[u8] = b"Speaker";
    pub const SPIDER_CONTENT_SET: &[u8] = b"SpiderContentSet";
    pub const SPOT: &[u8] = b"Spot";
    pub const SPS: &[u8] = b"SPS";
    pub const SQFT: &[u8] = b"SQFT";
    pub const SQKM: &[u8] = b"SQKM";
    pub const SQM: &[u8] = b"SQM";
    pub const SQMI: &[u8] = b"SQMI";
    pub const SQUARE: &[u8] = b"Square";
    pub const SQUIGGLY: &[u8] = b"Squiggly";
    pub const SR: &[u8] = b"SR";
    pub const STAMP: &[u8] = b"Stamp";
    pub const STAMP_IMAGE: &[u8] = b"StampImage";
    pub const STAMP_SNAPSHOT: &[u8] = b"StampSnapshot";
    pub const STANDARD: &[u8] = b"Standard";
    pub const STANDARD_ENCODING: &[u8] = b"StandardEncoding";
    pub const STOP: &[u8] = b"Stop";
    pub const STRIKE_OUT: &[u8] = b"StrikeOut";
    pub const STRONG: &[u8] = b"Strong";
    pub const STRUCT_ELEM: &[u8] = b"StructElem";
    pub const SUB: &[u8] = b"Sub";
    pub const SUBMIT_FORM: &[u8] = b"SubmitForm";
    pub const SUBMIT_STANDALONE: &[u8] = b"SubmitStandalone";
    pub const SUMMARY_VIEW: &[u8] = b"SummaryView";
    pub const SUP: &[u8] = b"Sup";
    pub const SV_CERT: &[u8] = b"SVCert";
    pub const TABLE: &[u8] = b"Table";
    pub const TAG: &[u8] = b"Tag";
    pub const TAG_SUSPECT: &[u8] = b"TagSuspect";
    pub const TB_LR: &[u8] = b"TbLr";
    pub const TB_RL: &[u8] = b"TbRl";
    pub const TD: &[u8] = b"TD";
    pub const TECHNICAL: &[u8] = b"Technical";
    pub const TEMPLATE: &[u8] = b"Template";
    pub const TEXT: &[u8] = b"Text";
    pub const TH: &[u8] = b"TH";
    pub const THREAD: &[u8] = b"Thread";
    pub const THREE_D: &[u8] = b"3D";
    pub const THREE_DC: &[u8] = b"3DC";
    pub const THREE_DM: &[u8] = b"3DM";
    pub const THREE_D_ANIMATION_STYLE: &[u8] = b"3DAnimationStyle";
    pub const THREE_D_BG: &[u8] = b"3DBG";
    pub const THREE_D_CROSS_SECTION: &[u8] = b"3DCrossSection";
    pub const THREE_D_LIGHTING_SCHEME: &[u8] = b"3DLightingScheme";
    pub const THREE_D_MARKUP: &[u8] = b"3DMarkup";
    pub const THREE_D_MEASURE: &[u8] = b"3DMeasure";
    pub const THREE_D_NODE: &[u8] = b"3DNode";
    pub const THREE_D_REF: &[u8] = b"3DRef";
    pub const THREE_D_RENDER_MODE: &[u8] = b"3DRenderMode";
    pub const THREE_D_VIEW: &[u8] = b"3DView";
    pub const TIMESPAN: &[u8] = b"Timespan";
    pub const TOC: &[u8] = b"TOC";
    pub const TOCI: &[u8] = b"TOCI";
    pub const TOGGLE: &[u8] = b"Toggle";
    pub const TOP: &[u8] = b"Top";
    pub const TOP_SECRET: &[u8] = b"TopSecret";
    pub const TRANSITIONS: &[u8] = b"Transitions";
    pub const TRANSPARENT_BOUNDING_BOX: &[u8] = b"TransparentBoundingBox";
    pub const TRANSPARENT_BOUNDING_BOX_OUTLINE: &[u8] = b"TransparentBoundingBoxOutline";
    pub const TRANSPARENT_WIREFRAME: &[u8] = b"TransparentWireframe";
    pub const TRAPPING: &[u8] = b"Trapping";
    pub const TRAP_NET: &[u8] = b"TrapNet";
    pub const TREE: &[u8] = b"Tree";
    pub const TRUE: &[u8] = b"True";
    pub const TRUE_LOWER: &[u8] = b"true";
    pub const TRUE_TYPE: &[u8] = b"TrueType";
    pub const TTL: &[u8] = b"Ttl";
    pub const TV_LOWER: &[u8] = b"tv";
    pub const TWO_COLUMN_LEFT: &[u8] = b"TwoColumnLeft";
    pub const TWO_COLUMN_RIGHT: &[u8] = b"TwoColumnRight";
    pub const TWO_PAGE_LEFT: &[u8] = b"TwoPageLeft";
    pub const TWO_PAGE_RIGHT: &[u8] = b"TwoPageRight";
    pub const TX: &[u8] = b"Tx";
    pub const TYPE0: &[u8] = b"Type0";
    pub const TYPE1: &[u8] = b"Type1";
    pub const TYPE1C: &[u8] = b"Type1C";
    pub const TYPE3: &[u8] = b"Type3";
    pub const T_BODY: &[u8] = b"TBody";
    pub const T_FOOT: &[u8] = b"TFoot";
    pub const T_HEAD: &[u8] = b"THead";
    pub const U3D: &[u8] = b"U3D";
    pub const UHC: &[u8] = b"UHC";
    pub const ULTRA_CONDENSED: &[u8] = b"UltraCondensed";
    pub const ULTRA_EXPANDED: &[u8] = b"UltraExpanded";
    pub const UNCHANGED: &[u8] = b"Unchanged";
    pub const UNCOVER: &[u8] = b"Uncover";
    pub const UNDERLINE: &[u8] = b"Underline";
    pub const UNKNOWN: &[u8] = b"Unknown";
    pub const UNORDERED: &[u8] = b"Unordered";
    pub const UNSPECIFIED: &[u8] = b"Unspecified";
    pub const UPPER_ALPHA: &[u8] = b"UpperAlpha";
    pub const UPPER_ROMAN: &[u8] = b"UpperRoman";
    pub const UR: &[u8] = b"UR";
    pub const USE_ATTACHMENTS: &[u8] = b"UseAttachments";
    pub const USE_NONE: &[u8] = b"UseNone";
    pub const USE_OC: &[u8] = b"UseOC";
    pub const USE_OUTLINES: &[u8] = b"UseOutlines";
    pub const USE_THUMBS: &[u8] = b"UseThumbs";
    pub const USFT: &[u8] = b"USFT";
    pub const UTF_16: &[u8] = b"utf_16";
    pub const UTF_8: &[u8] = b"utf_8";
    pub const V2: &[u8] = b"V2";
    pub const VERISIGN_PPKVS: &[u8] = b"VeriSign.PPKVS";
    pub const VIDEO: &[u8] = b"Video";
    pub const VIEWPORT: &[u8] = b"Viewport";
    pub const VISIBLE_PAGES: &[u8] = b"VisiblePages";
    pub const WARICHU: &[u8] = b"Warichu";
    pub const WATERMARK: &[u8] = b"Watermark";
    pub const WHITE: &[u8] = b"White";
    pub const WIDGET: &[u8] = b"Widget";
    pub const WINDOWED: &[u8] = b"Windowed";
    pub const WIN_ANSI_ENCODING: &[u8] = b"WinAnsiEncoding";
    pub const WIPE: &[u8] = b"Wipe";
    pub const WIREFRAME: &[u8] = b"Wireframe";
    pub const WT: &[u8] = b"WT";
    pub const XA: &[u8] = b"XA";
    pub const XD: &[u8] = b"XD";
    pub const XML: &[u8] = b"XML";
    pub const XML_1_00: &[u8] = b"XML-1.00";
    pub const XNF: &[u8] = b"XNF";
    pub const XREF: &[u8] = b"XRef";
    pub const XYZ: &[u8] = b"XYZ";
    pub const X_SAMPA: &[u8] = b"x-sampa";
    pub const YELLOW: &[u8] = b"Yellow";
    pub const YES: &[u8] = b"Yes";
    pub const ZH_LATN_PINYIN: &[u8] = b"zh-Latn-pinyin";
    pub const ZH_LATN_WADEGILE: &[u8] = b"zh-Latn-wadegile";
}

#[cfg(test)]
mod tests {
    use crate::object::dict::Dict;
    use crate::object::dict::keys::{
        COLORSPACE, EXT_G_STATE, FONT, HEIGHT, PROC_SET, SUBTYPE, TYPE, VERSION, W, WIDTH,
    };
    use crate::object::string;
    use crate::object::{FromBytes, Number};
    use crate::object::{Name, ObjectIdentifier};
    use crate::reader::Reader;

    fn dict_impl(data: &[u8]) -> Option<Dict<'_>> {
        Dict::from_bytes(data)
    }

    #[test]
    fn empty_dict_1() {
        let dict_data = b"<<>>";
        let dict = dict_impl(dict_data).unwrap();

        assert_eq!(dict.len(), 0);
    }

    #[test]
    fn empty_dict_2() {
        let dict_data = b"<<   \n >>";
        let dict = dict_impl(dict_data).unwrap();

        assert_eq!(dict.len(), 0);
    }

    #[test]
    fn dict_1() {
        let dict_data = b"<<  /Hi 34.0 >>";
        let dict = dict_impl(dict_data).unwrap();

        assert_eq!(dict.len(), 1);
        assert!(dict.get::<Number>(Name::new(b"Hi")).is_some());
    }

    #[test]
    fn dict_2() {
        let dict_data = b"<<  /Hi \n 34.0 /Second true >>";
        let dict = dict_impl(dict_data).unwrap();

        assert_eq!(dict.len(), 2);
        assert!(dict.get::<Number>(Name::new(b"Hi")).is_some());
        assert!(dict.get::<bool>(Name::new(b"Second")).is_some());
    }

    #[test]
    fn dict_complex() {
        let data = "<< /Type /Example
/Subtype /DictionaryExample
/Version 0.01
/IntegerItem 12
/StringItem ( a string )
/Subdictionary << /Item1 0.4
                /Item2 true
                /LastItem ( not ! )
                /VeryLastItem ( OK )
                >>
>>";

        let dict = Dict::from_bytes(data.as_bytes()).unwrap();
        assert_eq!(dict.len(), 6);
        assert!(dict.get::<Name<'_>>(TYPE).is_some());
        assert!(dict.get::<Name<'_>>(SUBTYPE).is_some());
        assert!(dict.get::<Number>(VERSION).is_some());
        assert!(dict.get::<i32>(Name::new(b"IntegerItem")).is_some());
        assert!(
            dict.get::<string::String<'_>>(Name::new(b"StringItem"))
                .is_some()
        );
        assert!(dict.get::<Dict<'_>>(Name::new(b"Subdictionary")).is_some());
    }

    #[test]
    fn dict_with_trailing() {
        let dict_data = b"<<  /Hi 67.0  >>trailing data";
        let dict = dict_impl(dict_data).unwrap();

        assert_eq!(dict.len(), 1);
    }

    #[test]
    fn dict_with_comment() {
        let dict_data = b"<<  /Hi % A comment \n 67.0 % Another comment \n >>";
        let dict = dict_impl(dict_data).unwrap();

        assert_eq!(dict.len(), 1);
    }

    #[test]
    fn inline_dict() {
        let dict_data = b"/W 17 /H 17 /CS /RGB /BPC 8 /F [ /A85 /LZW ] ID ";

        let dict = Dict::read_inline(&mut Reader::new(dict_data)).unwrap();

        assert_eq!(dict.len(), 5);
        assert_eq!(dict.get::<u32>(WIDTH), Some(17));
        assert!(!dict.contains_key(W));
    }

    #[test]
    fn inline_dict_prefers_abbreviated_keys() {
        for padding in ["", &"/A 1 ".repeat(20)] {
            let data = format!("{padding}/Width 1 /W 2 /H 3 /Height 4 ID");
            let dict = Dict::read_inline(&mut Reader::new(data.as_bytes())).unwrap();

            assert_eq!(dict.get::<u32>(WIDTH), Some(2));
            assert_eq!(dict.get::<u32>(HEIGHT), Some(3));
        }
    }

    #[test]
    fn dict_with_escaped_name() {
        let dict_data = b"<< /PANTONE#20104#20C 234 >>";
        let dict = dict_impl(dict_data).unwrap();

        assert!(dict.contains_key("PANTONE 104 C"));
    }

    #[test]
    fn garbage_in_between() {
        let dict_data = b"<< 
/ProcSet [ /PDF /Text ] 
/Font << /F4 31 0 R /F6 23 0 R >> 
/ExtGState << /GS2 14 0 R
2000
 /GS3 15 0 R >> 
/ColorSpace << /Cs5 13 0 R >> 
>> ";
        let dict = dict_impl(dict_data).unwrap();

        assert!(dict.contains_key(PROC_SET));
        assert!(dict.contains_key(FONT));
        assert!(dict.contains_key(EXT_G_STATE));
        assert!(dict.contains_key(COLORSPACE));

        let Some(dict) = dict.get::<Dict<'_>>(EXT_G_STATE) else {
            panic!("failed to parse ext g state");
        };

        assert_eq!(dict.get_ref("GS2"), Some(ObjectIdentifier::new(14, 0)));
        assert_eq!(dict.get_ref("GS3"), Some(ObjectIdentifier::new(15, 0)));
    }

    #[test]
    fn stray_delimiters_in_between() {
        let dict = dict_impl(b"<< /A 1 ) /B 2 ] } { > /C 3 R >>").unwrap();

        assert_eq!(dict.get::<i32>("A"), Some(1));
        assert_eq!(dict.get::<i32>("B"), Some(2));
        assert_eq!(dict.get::<i32>("C"), Some(3));
    }

    #[test]
    fn dict_repr() {
        let dict = Dict::from_bytes(b"<< /Hi 34 >>").unwrap();

        assert_eq!(format!("{dict:?}"), "Dict { \"Hi\": Number(Integer(34)) }");
    }

    #[test]
    fn display() {
        let dict = Dict::from_bytes(b"<< /B [1   2] % comment\n /A << /X   true >> >>").unwrap();

        assert_eq!(format!("{dict}"), "<< /A << /X true >> /B [1 2] >>");
        assert_eq!(format!("{}", Dict::empty()), "<<>>");
    }

    #[test]
    fn dict_with_unreadable_value() {
        let dict = Dict::from_bytes(b"<< /A <<>>stream /B true >>").unwrap();
        let _ = dict.entries().count();
        let _ = format!("{dict:?}");
    }

    #[test]
    fn many_keys_with_the_same_fx_hash() {
        let mut data = b"<<".to_vec();

        for i in 0..60_000 {
            data.extend(b"/\xd3\x08\xa3\x85\x88j?$");
            data.extend(format!("{i:08x} {i} ").into_bytes());
        }

        data.extend(b">>");
        dict_impl(&data).unwrap();
    }
}
