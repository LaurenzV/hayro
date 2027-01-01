use crate::{id, load, value};
use hayro_syntax::object::{
    Array, Dict, FromBytes, MaybeRef, Name, Number, Object, Stream, String,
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
    let mut edited = dict.clone();
    edited.insert(Name::new(b"A"), Number::Integer(7));
    edited.insert(Name::new(b"D"), String::new(b"text"));
    edited.remove(b"C");

    let Some(MaybeRef::NotRef(Object::Array(array))) = edited.get_mut(b"B") else {
        panic!();
    };
    array.push(Name::new(b"X"));

    assert_eq!(dict.to_string(), "<< /A 1 /B [1 2] /C 5 0 R >>");
    assert_eq!(edited.to_string(), "<< /A 7 /B [1 2 /X] /D (text) >>");
    assert_eq!(edited.get::<Array<'_>>(b"B").unwrap().get(1), Some(2));
}

#[test]
fn dictionary_with_many_entries() {
    let mut dict = Dict::empty();

    for i in (0..40).rev() {
        dict.insert(
            Name::new(format!("K{i}").into_bytes()),
            Number::Integer(i.into()),
        );
    }

    for i in 0..40 {
        assert_eq!(dict.get::<i32>(format!("K{i}")), Some(i));
    }

    for i in (0..40).step_by(2) {
        dict.remove(format!("K{i}"));
    }

    for i in 0..40 {
        assert_eq!(dict.get::<i32>(format!("K{i}")), (i % 2 == 1).then_some(i));
    }
}

#[test]
fn array() {
    let mut array = Array::new(vec![Number::Integer(1).into()]);
    array.push(Array::default());

    assert_eq!(array.to_string(), "[1 []]");
    assert_eq!(array.pop(), Some(Array::default().into()));
    assert_eq!(array.to_string(), "[1]");

    let array = Array::from_bytes(b"[1 [2 3] /X]").unwrap();
    let mut edited = array.clone();

    let Some(MaybeRef::NotRef(Object::Array(nested))) = edited.get_mut(1) else {
        panic!();
    };
    nested.push(Number::Integer(4));

    *edited.get_mut(0).unwrap() = Dict::empty().into();

    assert!(edited.get_mut(3).is_none());
    assert_eq!(array.to_string(), "[1 [2 3] /X]");
    assert_eq!(edited.to_string(), "[<<>> [2 3 4] /X]");
}

#[test]
fn equality() {
    let array = Array::from_bytes(b"[1 [2 3]]").unwrap();
    let nested = Array::new(vec![Number::Integer(2).into(), Number::Integer(3).into()]);

    assert_eq!(array, Array::from_bytes(b"[ 1[2  3] ]").unwrap());
    assert_eq!(
        array,
        Array::new(vec![Number::Integer(1).into(), nested.into()])
    );
    assert_ne!(array, Array::from_bytes(b"[1 [2 3] 4]").unwrap());

    let dict = Dict::from_bytes(b"<< /A 1 /B 2 >>").unwrap();
    let mut edited = Dict::empty();
    edited.insert(Name::new(b"B"), Number::Integer(2));
    edited.insert(Name::new(b"A"), Number::Integer(1));

    assert_eq!(dict, edited);
    assert_ne!(dict, Dict::from_bytes(b"<< /A 1 /B 3 >>").unwrap());
}

#[test]
fn references() {
    let pdf = load(
        PdfBuilder::new()
            .object(4, "<< /V 1 >>")
            .object(5, "<< /V 3 >>")
            .build(),
    );
    let mut dict = pdf.xref().get::<Dict<'_>>(id(4)).unwrap();
    dict.insert(Name::new(b"Child"), pdf.xref().reference(id(5)));

    assert_eq!(dict.get::<Dict<'_>>(b"Child").unwrap().get(b"V"), Some(3));
}

#[test]
fn stream() {
    let pdf = load(
        PdfBuilder::new()
            .stream(4, "/Filter /ASCIIHexDecode", "4142>")
            .build(),
    );
    let stream = pdf.xref().get::<Stream<'_>>(id(4)).unwrap();
    let mut dict = stream.dict().clone();
    dict.remove(b"Filter");
    let edited = Stream::new(dict, stream.raw_data());

    assert_eq!(edited.obj_id(), None);
    assert_eq!(edited.decoded().unwrap().as_ref(), b"4142>");
    assert_eq!(stream.decoded().unwrap().as_ref(), b"AB");
}

#[test]
fn edited_objects_have_their_own_hash() {
    let pdf = load(
        PdfBuilder::new()
            .object(4, "<< /V 1 >>")
            .stream(5, "", "data")
            .build(),
    );
    let dict = pdf.xref().get::<Dict<'_>>(id(4)).unwrap();
    let mut edited = dict.clone();
    edited.insert(Name::new(b"V"), Number::Integer(2));

    assert_ne!(hash(&dict), hash(&edited));
    assert_eq!(value(&pdf, 4), Some(1));

    let stream = pdf.xref().get::<Stream<'_>>(id(5)).unwrap();
    let [first, second] = [1, 2].map(|value| {
        let mut dict = stream.dict().clone();
        dict.insert(Name::new(b"V"), Number::Integer(value));
        Stream::new(dict, stream.raw_data())
    });

    assert_ne!(hash(&stream), hash(&first));
    assert_ne!(hash(&first), hash(&second));
}

#[test]
fn encrypted_stream() {
    let pdf = load(read_pdf("encrypted_aes_128"));
    let stream = pdf.pages()[0].raw().get::<Stream<'_>>(b"Contents").unwrap();
    let copy = Stream::new(stream.dict().clone(), stream.raw_data());

    assert_eq!(copy.decoded().unwrap(), stream.decoded().unwrap());
}
