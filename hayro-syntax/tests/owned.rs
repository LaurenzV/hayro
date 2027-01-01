use crate::{id, load, value};
use hayro_syntax::content::ContentIter;
use hayro_syntax::content::ops::Instruction;
use hayro_syntax::object::{
    Array, Dict, FromBytes, MaybeRef, Number, Object, OwnedArray, OwnedDict, OwnedName,
    OwnedObject, OwnedStream, OwnedString, Stream,
};
use hayro_test_support::{PdfBuilder, read_pdf};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

fn hash(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

#[test]
fn dictionary() {
    let dict = Dict::from_bytes(b"<< /A 1 /B [1 2] /C 5 0 R /C 6 >>").unwrap();
    let owned = dict.to_owned();
    let mut edited = owned.clone();
    edited.insert(OwnedName::new(b"A"), Number::Integer(7));
    edited.insert(OwnedName::new(b"D"), OwnedString::new(b"text"));
    edited.remove(b"C");

    let Some(MaybeRef::NotRef(OwnedObject::Array(array))) = edited.get_mut(b"B") else {
        panic!();
    };
    array.push(OwnedName::new(b"X"));

    assert_eq!(owned.to_string(), "<< /A 1 /B [1 2] /C 5 0 R >>");
    assert_eq!(edited.to_string(), "<< /A 7 /B [1 2 /X] /D (text) >>");
    assert_eq!(edited.get(b"A"), Some(&Number::Integer(7).into()));
}

#[test]
fn array() {
    let mut array = OwnedArray::new(vec![Number::Integer(1).into()]);
    array.push(OwnedArray::default());

    assert_eq!(array.to_string(), "[1 []]");
    assert_eq!(array.pop(), Some(OwnedArray::default().into()));
    assert_eq!(array.to_string(), "[1]");

    let owned = Array::from_bytes(b"[1 [2 3] /X]").unwrap().to_owned();
    let mut edited = owned.clone();

    let Some(MaybeRef::NotRef(OwnedObject::Array(nested))) = edited.get_mut(1) else {
        panic!();
    };
    nested.push(Number::Integer(4));

    *edited.get_mut(0).unwrap() = OwnedDict::new().into();

    assert!(edited.get_mut(3).is_none());
    assert_eq!(owned.to_string(), "[1 [2 3] /X]");
    assert_eq!(edited.to_string(), "[<<>> [2 3 4] /X]");
}

#[test]
fn views() {
    let pdf = load(
        PdfBuilder::new()
            .object(4, "<< /V 1 >>")
            .object(5, "<< /V 3 >>")
            .build(),
    );
    let mut owned = pdf.xref().get::<Dict<'_>>(id(4)).unwrap().to_owned();
    owned.insert(OwnedName::new(b"Child"), id(5));
    owned.insert(OwnedName::new(b"Kids"), OwnedArray::new(vec![id(5).into()]));
    let view = owned.view(pdf.xref());
    let kids = view.get::<Array<'_>>(b"Kids").unwrap();

    assert_eq!(view.to_string(), "<< /Child 5 0 R /Kids [5 0 R] /V 1 >>");
    assert_eq!(view.get::<Dict<'_>>(b"Child").unwrap().get(b"V"), Some(3));
    assert_eq!(kids.get::<Dict<'_>>(0).unwrap().get(b"V"), Some(3));
    assert_eq!(value(&pdf, 4), Some(1));
}

#[test]
fn equality_of_views() {
    let pdf = load(PdfBuilder::new().build());
    let dict = Dict::from_bytes(b"<< /B [2 3] /A 1 >>").unwrap();
    let mut owned = dict.to_owned();

    assert_eq!(owned.view(pdf.xref()), dict);

    let hash_before = hash(owned.view(pdf.xref()));
    owned.insert(OwnedName::new(b"A"), Number::Integer(2));

    assert_ne!(owned.view(pdf.xref()), dict);
    assert_ne!(hash(owned.view(pdf.xref())), hash_before);
}

#[test]
fn stream() {
    let pdf = load(
        PdfBuilder::new()
            .stream(4, "/Filter /ASCIIHexDecode", "4142>")
            .build(),
    );
    let stream = pdf.xref().get::<Stream<'_>>(id(4)).unwrap();
    let mut dict = stream.dict().to_owned();
    dict.remove(b"Filter");
    let edited = OwnedStream::new(dict, stream.raw_data());
    let edited = edited.view(pdf.xref());

    assert_eq!(edited.obj_id(), None);
    assert_eq!(edited.decoded().unwrap().as_ref(), b"4142>");
    assert_eq!(stream.decoded().unwrap().as_ref(), b"AB");
}

#[test]
fn encrypted_stream() {
    let pdf = load(read_pdf("encrypted_aes_128"));
    let stream = pdf
        .page(0)
        .unwrap()
        .raw()
        .get::<Stream<'_>>(b"Contents")
        .unwrap();
    let copy = stream.to_owned();

    assert_eq!(
        copy.view(pdf.xref()).decoded().unwrap(),
        stream.decoded().unwrap()
    );
}

#[test]
fn inline_image() {
    let content = b"BI /W 1 /H 1 /CS [/I /RGB 0 <FF0000>] /F /AHx ID 00> EI".to_vec();
    let mut operations = ContentIter::new(&content);

    let Some(Instruction::InlineImage(image)) = operations.next() else {
        panic!();
    };
    let owned = image.0.to_owned();
    drop(content);

    assert_eq!(
        owned.dict().to_string(),
        "<< /ColorSpace [/I /RGB 0 <FF0000>] /Filter /AHx /Height 1 /Width 1 >>"
    );
    assert_eq!(owned.raw_data(), b"00> ");
}

#[test]
fn deeply_nested_dictionary() {
    let data = format!("{}0{}", "<< /X ".repeat(500), " >>".repeat(500)).into_bytes();
    let thread = std::thread::Builder::new().stack_size(512 * 1024);
    let thread = thread.spawn(move || {
        let object = Object::from_bytes(&data).unwrap();

        matches!(object.to_owned(), OwnedObject::Dict(_))
    });

    assert!(thread.unwrap().join().unwrap());
}
