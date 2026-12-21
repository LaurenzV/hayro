use crate::ExtractionContext;
use hayro_syntax::Filter;
use hayro_syntax::object;
use hayro_syntax::object::dict::keys::{
    AF, DECODE_PARMS, DP, FILTER, LAST_MODIFIED, LENGTH, METADATA, OC, OPI, PIECE_INFO, PT_DATA,
    REF, STRUCT_PARENT, STRUCT_PARENTS,
};
use hayro_syntax::object::{MaybeRef, Null, Number, Stream};
use hayro_syntax::object::{Object, array, dict};
use pdf_writer::{Chunk, Dict, Obj, Ref};
use std::ops::Deref;
use std::ops::DerefMut;

pub(crate) trait WriteDirect {
    fn write_direct(&self, obj: Obj<'_>, _: &mut ExtractionContext<'_>);
}

impl WriteDirect for object::ObjRef {
    fn write_direct(&self, obj: Obj<'_>, ctx: &mut ExtractionContext<'_>) {
        // A ref to a missing object would dangle in the output chunk, so write null instead.
        match ctx.map_ref(*self) {
            Some(mapped_ref) => obj.primitive(mapped_ref),
            None => obj.primitive(pdf_writer::Null),
        }
    }
}

impl WriteDirect for Number {
    fn write_direct(&self, obj: Obj<'_>, _: &mut ExtractionContext<'_>) {
        let float_num = self.as_f64();

        if float_num.fract() == 0.0 {
            obj.primitive(float_num as i32);
        } else {
            obj.primitive(float_num as f32);
        }
    }
}

impl WriteDirect for bool {
    fn write_direct(&self, obj: Obj<'_>, _: &mut ExtractionContext<'_>) {
        obj.primitive(self);
    }
}

impl WriteDirect for Null {
    fn write_direct(&self, obj: Obj<'_>, _: &mut ExtractionContext<'_>) {
        obj.primitive(pdf_writer::Null);
    }
}

impl WriteDirect for object::String<'_> {
    fn write_direct(&self, obj: Obj<'_>, _: &mut ExtractionContext<'_>) {
        obj.primitive(pdf_writer::Str(self.as_ref()));
    }
}

impl WriteDirect for object::Name<'_> {
    fn write_direct(&self, obj: Obj<'_>, _: &mut ExtractionContext<'_>) {
        obj.primitive(pdf_writer::Name(self.deref()));
    }
}

impl WriteDirect for object::Array<'_> {
    fn write_direct(&self, obj: Obj<'_>, ctx: &mut ExtractionContext<'_>) {
        let mut arr = obj.array();
        for item in self.raw_iter() {
            let obj = arr.push();
            item.write_direct(obj, ctx);
        }
    }
}

impl<T: WriteDirect> WriteDirect for MaybeRef<T> {
    fn write_direct(&self, obj: Obj<'_>, ctx: &mut ExtractionContext<'_>) {
        match self {
            Self::Ref(r) => r.write_direct(obj, ctx),
            Self::NotRef(o) => o.write_direct(obj, ctx),
        }
    }
}

impl WriteDirect for object::Dict<'_> {
    fn write_direct(&self, obj: Obj<'_>, ctx: &mut ExtractionContext<'_>) {
        let mut dict = obj.dict();

        write_dict(self, &mut dict, ctx, &[]);
    }
}

impl WriteDirect for Object<'_> {
    fn write_direct(&self, obj: Obj<'_>, ctx: &mut ExtractionContext<'_>) {
        match self {
            Object::Null(n) => n.write_direct(obj, ctx),
            Object::Boolean(b) => b.write_direct(obj, ctx),
            Object::Number(n) => n.write_direct(obj, ctx),
            Object::String(s) => s.write_direct(obj, ctx),
            Object::Name(n) => n.write_direct(obj, ctx),
            Object::Dict(d) => d.write_direct(obj, ctx),
            Object::Array(a) => a.write_direct(obj, ctx),
            Object::Stream(_) => unreachable!(),
        }
    }
}

pub(crate) fn write_indirect(
    object: &Object<'_>,
    chunk: &mut Chunk,
    id: Ref,
    ctx: &mut ExtractionContext<'_>,
) {
    match object {
        Object::Stream(stream) => write_stream(stream, chunk, id, ctx),
        other => other.write_direct(chunk.indirect(id), ctx),
    }
}

fn write_stream(stream: &Stream<'_>, chunk: &mut Chunk, id: Ref, ctx: &mut ExtractionContext<'_>) {
    let data = stream.raw_data();
    let mut obj = chunk.stream(id, &data);
    let dict = stream.dict();

    if stream.filters().first() != Some(&Filter::Crypt) {
        write_dict(dict, obj.deref_mut(), ctx, &[LENGTH]);
        return;
    }

    write_dict(
        dict,
        obj.deref_mut(),
        ctx,
        &[LENGTH, FILTER, DECODE_PARMS, DP],
    );

    for (key, sources) in [(FILTER, &[FILTER][..]), (DECODE_PARMS, &[DECODE_PARMS, DP])] {
        let rest: Vec<_> = sources
            .iter()
            .find_map(|source| dict.get::<array::Array<'_>>(source))
            .map(|array| array.raw_iter().skip(1).collect())
            .unwrap_or_default();

        if !rest.is_empty() {
            let mut array = obj.insert(pdf_writer::Name(key)).array();
            for item in rest {
                item.write_direct(array.push(), ctx);
            }
        }
    }
}

const IGNORE_KEYS: &[&[u8]] = &[
    METADATA,
    STRUCT_PARENT,
    OC,
    AF,
    PT_DATA,
    REF,
    LAST_MODIFIED,
    PIECE_INFO,
    STRUCT_PARENTS,
    OPI,
];

fn write_dict(
    hayro_dict: &dict::Dict<'_>,
    pdf_dict: &mut Dict<'_>,
    ctx: &mut ExtractionContext<'_>,
    skip: &[&[u8]],
) {
    for (name, val) in hayro_dict.entries() {
        if skip.contains(&name.deref()) {
            continue;
        }

        if !IGNORE_KEYS.contains(&name.deref()) {
            val.write_direct(pdf_dict.insert(pdf_writer::Name(name.deref())), ctx);
        }
    }
}
