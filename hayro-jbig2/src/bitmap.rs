use crate::cancel::{Cancel, copy_work, row_mask};
use crate::decode::CombinationOperator;
use crate::error::{OverflowError, Result, bail};
use crate::memory::MemoryBudget;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;

pub(crate) const WORD_BITS: u32 = Word::BITS;
pub(crate) const WORD_BYTES: u32 = WORD_BITS / u8::BITS;
pub(crate) const WORD_SHIFT: u32 = WORD_BITS - 1;

const MAX_AREA: u64 = (u16::MAX as u64).pow(2);

#[derive(Debug, Clone)]
pub(crate) struct Bitmap {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) stride: u32,
    pub(crate) data: Vec<Word>,
    pub(crate) x_location: u32,
    pub(crate) y_location: u32,
}

impl Bitmap {
    pub(crate) fn new(width: u32, height: u32, budget: &mut MemoryBudget) -> Result<Self> {
        Self::new_with(width, height, 0, 0, false, budget)
    }

    pub(crate) fn new_with(
        width: u32,
        height: u32,
        x_location: u32,
        y_location: u32,
        default_pixel: bool,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        check_size(width, height)?;

        let stride = width.div_ceil(WORD_BITS);
        let len = stride as usize * height as usize;
        budget.charge(Self::memory_size_for(len))?;

        let default_word: Word = if default_pixel { !0 } else { 0 };
        let data = vec![default_word; len];
        let mut bitmap = Self {
            width,
            height,
            stride,
            data,
            x_location,
            y_location,
        };

        if default_pixel {
            bitmap.clear_padding();
        }

        Ok(bitmap)
    }

    pub(crate) fn memory_size(&self) -> usize {
        Self::memory_size_for(self.data.len())
    }

    #[inline]
    pub(crate) fn get_pixel(&self, x: u32, y: u32) -> u8 {
        if x >= self.width || y >= self.height {
            return 0;
        }

        let word_idx = (y * self.stride + x / WORD_BITS) as usize;
        let bit_pos = WORD_SHIFT - (x % WORD_BITS);
        ((self.data[word_idx] >> bit_pos) & 1) as u8
    }

    #[inline]
    pub(crate) fn set_pixel(&mut self, x: u32, y: u32, value: u8) {
        if x >= self.width || y >= self.height {
            return;
        }

        let word_idx = (y * self.stride + x / WORD_BITS) as usize;
        let bit_pos = WORD_SHIFT - (x % WORD_BITS);
        self.data[word_idx] |= (value as Word) << bit_pos;
    }

    pub(crate) fn combine(
        &mut self,
        other: &Self,
        x: i32,
        y: i32,
        operator: CombinationOperator,
        cancel: Cancel<'_>,
    ) -> Result<()> {
        let dest_x_start = x.max(0);
        let dest_x_end = x.saturating_add(other.width as i32).min(self.width as i32);

        if dest_x_start >= dest_x_end {
            return Ok(());
        }

        let src_height = i64::from(other.height);
        let src_y_start = (-i64::from(y)).clamp(0, src_height) as u32;
        let src_y_end = (i64::from(self.height) - i64::from(y)).clamp(0, src_height) as u32;

        if src_y_start >= src_y_end {
            return Ok(());
        }

        let dest_x = dest_x_start as u32..dest_x_end as u32;
        let src_y = src_y_start..src_y_end;

        match operator {
            CombinationOperator::Or => {
                self.combine_with(other, x, y, dest_x, src_y, cancel, |d, s| d | s)
            }
            CombinationOperator::And => {
                self.combine_with(other, x, y, dest_x, src_y, cancel, |d, s| d & s)
            }
            CombinationOperator::Xor => {
                self.combine_with(other, x, y, dest_x, src_y, cancel, |d, s| d ^ s)
            }
            CombinationOperator::Xnor => {
                self.combine_with(other, x, y, dest_x, src_y, cancel, |d, s| !(d ^ s))
            }
            CombinationOperator::Replace => {
                self.combine_with(other, x, y, dest_x, src_y, cancel, |_, s| s)
            }
        }
    }

    #[inline(always)]
    fn combine_with(
        &mut self,
        other: &Self,
        x: i32,
        y: i32,
        dest_x: Range<u32>,
        src_y: Range<u32>,
        cancel: Cancel<'_>,
        op: impl Fn(Word, Word) -> Word,
    ) -> Result<()> {
        let first_word = (dest_x.start / WORD_BITS) as usize;
        let last_word = ((dest_x.end - 1) / WORD_BITS) as usize;
        let first_mask = Word::MAX >> (dest_x.start % WORD_BITS);
        let last_mask = !(Word::MAX.unbounded_shr(dest_x.end - last_word as u32 * WORD_BITS));
        let word_offset = x.div_euclid(WORD_BITS as i32) as isize;
        let shift = x.rem_euclid(WORD_BITS as i32) as u32;
        let dest_y_start = (i64::from(y) + i64::from(src_y.start)) as usize;
        let dest_rows =
            self.data[dest_y_start * self.stride as usize..].chunks_exact_mut(self.stride as usize);
        let src_rows = other.data[src_y.start as usize * other.stride as usize..]
            .chunks_exact(other.stride as usize);
        let apply = |d: &mut Word, s: Word, mask: Word| *d = (*d & !mask) | (op(*d, s) & mask);
        let check_mask = row_mask(copy_work(other.width));

        for (src_y, (dest_row, src_row)) in src_y.zip(dest_rows.zip(src_rows)) {
            if src_y & check_mask == check_mask {
                cancel.check()?;
            }

            let word = |i: isize| {
                if i >= 0 && (i as usize) < src_row.len() {
                    u64::from(src_row[i as usize])
                } else {
                    0
                }
            };
            let aligned = |w: usize| {
                let j = w as isize - word_offset;
                (((word(j - 1) << WORD_BITS) | word(j)) >> shift) as Word
            };

            match &mut dest_row[first_word..=last_word] {
                [d] => apply(d, aligned(first_word), first_mask & last_mask),
                [first, middle @ .., last] => {
                    apply(first, aligned(first_word), first_mask);

                    // The source words of inner destination words are all in bounds.
                    let start = (first_word as isize - word_offset) as usize;
                    let src_words = &src_row[start..][..middle.len() + 1];

                    for (d, pair) in middle.iter_mut().zip(src_words.windows(2)) {
                        let s = ((u64::from(pair[0]) << WORD_BITS) | u64::from(pair[1])) >> shift;
                        *d = op(*d, s as Word);
                    }

                    apply(last, aligned(last_word), last_mask);
                }
                [] => unreachable!(),
            }
        }

        Ok(())
    }

    #[inline]
    pub(crate) fn get_word(&self, row: u32, word_idx: u32) -> Word {
        if row >= self.height || word_idx >= self.stride {
            return 0;
        }

        self.data[(row * self.stride + word_idx) as usize]
    }

    fn memory_size_for(words: usize) -> usize {
        words * WORD_BYTES as usize + size_of::<Self>()
    }

    fn clear_padding(&mut self) {
        let trailing = self.width % WORD_BITS;
        if trailing == 0 {
            return;
        }

        let mask: Word = !0 << (WORD_BITS - trailing);
        for row in self.data.chunks_exact_mut(self.stride as usize) {
            if let Some(last) = row.last_mut() {
                *last &= mask;
            }
        }
    }
}

// Keeps pixel coordinates plus offsets within `i32`.
pub(crate) const MAX_DIMENSION: u32 = 1 << 22;

pub(crate) fn check_size(width: u32, height: u32) -> Result<()> {
    if width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_AREA
    {
        bail!(OverflowError::BitmapDimension);
    }

    Ok(())
}

pub(crate) type Word = u32;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_far_away() {
        let budget = &mut MemoryBudget::new(None);
        let mut page = Bitmap::new(8, 8, budget).unwrap();
        let region = Bitmap::new_with(8, 8, 0, 0, true, budget).unwrap();
        let cancel = Cancel(None);
        page.combine(&region, i32::MAX - 1, 0, CombinationOperator::Or, cancel)
            .unwrap();
        page.combine(&region, 0, i32::MAX - 1, CombinationOperator::Or, cancel)
            .unwrap();
        assert!(page.data.iter().all(|&w| w == 0));
    }
}
