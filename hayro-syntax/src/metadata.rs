//! Reading document metadata.

use crate::object::dict::keys::{
    AUTHOR, CREATION_DATE, CREATOR, KEYWORDS, MOD_DATE, PRODUCER, SUBJECT, TITLE,
};
use crate::object::{DateTime, Dict, String};
use alloc::boxed::Box;

#[derive(Clone, Default, Debug, PartialEq, Eq)]
/// The metadata of a PDF document.
pub struct Metadata {
    /// The creation date of the document.
    pub creation_date: Option<DateTime>,
    /// The modification date of the document.
    pub modification_date: Option<DateTime>,
    /// The title of the document.
    pub title: Option<Box<[u8]>>,
    /// The author of the document.
    pub author: Option<Box<[u8]>>,
    /// The subject of the document.
    pub subject: Option<Box<[u8]>>,
    /// The keywords of the document.
    pub keywords: Option<Box<[u8]>>,
    /// The creator of the document.
    pub creator: Option<Box<[u8]>>,
    /// The producer of the document.
    pub producer: Option<Box<[u8]>>,
}

impl Metadata {
    pub(crate) fn from_info(info: &Dict<'_>) -> Self {
        let date = |key| DateTime::from_bytes(&info.get::<String<'_>>(key)?);
        let text = |key| Some(Box::from(info.get::<String<'_>>(key)?.as_bytes()));

        Self {
            creation_date: date(CREATION_DATE),
            modification_date: date(MOD_DATE),
            title: text(TITLE),
            author: text(AUTHOR),
            subject: text(SUBJECT),
            keywords: text(KEYWORDS),
            creator: text(CREATOR),
            producer: text(PRODUCER),
        }
    }
}
