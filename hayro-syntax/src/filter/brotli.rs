use crate::filter::predictor;
use crate::object::Dict;
use alloc::vec;
use alloc::vec::Vec;
use brotli_decompressor::{
    Allocator, BrotliDecompressStream, BrotliResult, BrotliState, SliceWrapper, SliceWrapperMut,
};

pub(crate) fn decode(data: &[u8], params: &Dict<'_>) -> Option<Vec<u8>> {
    predictor::apply(decompress(data)?, params)
}

fn decompress(data: &[u8]) -> Option<Vec<u8>> {
    let mut state = BrotliState::new(HeapAllocator, HeapAllocator, HeapAllocator);
    let mut available_in = data.len();
    let mut consumed = 0;
    let mut out = Vec::new();
    let mut written = 0;
    let initial = data.len().clamp(512, 32 * 1024);

    // TODO: Limit the size of the output, as tiny streams can decompress to gigabytes.
    loop {
        out.resize((out.len() * 2).max(initial), 0);

        let result = BrotliDecompressStream(
            &mut available_in,
            &mut consumed,
            data,
            &mut (out.len() - written),
            &mut written,
            &mut out,
            &mut 0,
            &mut state,
        );

        match result {
            BrotliResult::NeedsMoreOutput => {}
            BrotliResult::ResultSuccess => {
                out.truncate(written);

                return Some(out);
            }
            BrotliResult::NeedsMoreInput | BrotliResult::ResultFailure => return None,
        }
    }
}

struct HeapAllocator;

impl<T: Clone + Default> Allocator<T> for HeapAllocator {
    type AllocatedMemory = Buffer<T>;

    fn alloc_cell(&mut self, len: usize) -> Buffer<T> {
        Buffer(vec![T::default(); len])
    }

    fn free_cell(&mut self, _: Buffer<T>) {}
}

#[derive(Default)]
struct Buffer<T>(Vec<T>);

impl<T> SliceWrapper<T> for Buffer<T> {
    fn slice(&self) -> &[T] {
        &self.0
    }
}

impl<T> SliceWrapperMut<T> for Buffer<T> {
    fn slice_mut(&mut self) -> &mut [T] {
        &mut self.0
    }
}
