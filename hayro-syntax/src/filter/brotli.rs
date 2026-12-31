use crate::filter::predictor;
use crate::object::Dict;
use alloc::vec::Vec;
use brotli_decompressor::{BrotliDecompressStream, BrotliResult, BrotliState};

pub(crate) fn decode(data: &[u8], params: &Dict<'_>, limit: usize) -> Option<Vec<u8>> {
    let decoded = decompress(data, limit.saturating_add(1))?;

    if decoded.len() > limit {
        return Some(decoded);
    }

    predictor::apply(decoded, params)
}

fn decompress(data: &[u8], max_len: usize) -> Option<Vec<u8>> {
    #[cfg(feature = "std")]
    let alloc = brotli_decompressor::StandardAlloc::default();
    #[cfg(not(feature = "std"))]
    let alloc = heap::HeapAllocator;

    let mut state = BrotliState::new(alloc, alloc, alloc);
    let mut available_in = data.len();
    let mut consumed = 0;
    let mut out = Vec::new();
    let mut written = 0;
    let initial = data.len().clamp(512, 32 * 1024);

    loop {
        if written == max_len {
            return Some(out);
        }

        out.resize((out.len() * 2).max(initial).min(max_len), 0);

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

#[cfg(not(feature = "std"))]
mod heap {
    use alloc::vec;
    use alloc::vec::Vec;
    use brotli_decompressor::{Allocator, SliceWrapper, SliceWrapperMut};

    #[derive(Clone, Copy)]
    pub(super) struct HeapAllocator;

    impl<T: Clone + Default> Allocator<T> for HeapAllocator {
        type AllocatedMemory = Buffer<T>;

        fn alloc_cell(&mut self, len: usize) -> Buffer<T> {
            Buffer(vec![T::default(); len])
        }

        fn free_cell(&mut self, _: Buffer<T>) {}
    }

    #[derive(Default)]
    pub(super) struct Buffer<T>(Vec<T>);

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
}
