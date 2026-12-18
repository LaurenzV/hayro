use crate::error::{DecodeError, Result, bail};
use alloc::vec::Vec;

pub(crate) const ARC_COUNTER_BYTES: usize = size_of::<[usize; 2]>();

pub(crate) struct MemoryBudget {
    limit: usize,
    retained: usize,
    segment: usize,
}

impl MemoryBudget {
    pub(crate) fn new(limit: Option<usize>) -> Self {
        Self {
            limit: limit.unwrap_or(usize::MAX),
            retained: 0,
            segment: 0,
        }
    }

    pub(crate) fn charge(&mut self, bytes: usize) -> Result<()> {
        let used = self
            .retained
            .checked_add(self.segment)
            .and_then(|used| used.checked_add(bytes));

        match used {
            Some(used) if used <= self.limit => {
                self.segment += bytes;
                Ok(())
            }
            _ => bail!(DecodeError::MemoryLimitExceeded),
        }
    }

    pub(crate) fn push<T>(&mut self, vec: &mut Vec<T>, item: T) -> Result<()> {
        if vec.len() == vec.capacity() {
            let additional = vec.capacity().max(4);
            self.charge(
                additional
                    .checked_mul(size_of::<T>())
                    .ok_or(DecodeError::MemoryLimitExceeded)?,
            )?;
            vec.try_reserve_exact(additional)
                .map_err(|_| DecodeError::MemoryLimitExceeded)?;
        }
        vec.push(item);
        Ok(())
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.retained
    }

    pub(crate) fn release(&mut self, bytes: usize) {
        self.segment = self.segment.saturating_sub(bytes);
    }

    pub(crate) fn retain(&mut self, bytes: usize) {
        let bytes = bytes.min(self.segment);
        self.segment -= bytes;
        self.retained += bytes;
    }

    pub(crate) fn end_segment(&mut self, scratch_bytes: usize) {
        self.segment = scratch_bytes;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_memory_is_released() {
        let mut budget = MemoryBudget::new(Some(100));
        budget.charge(60).unwrap();
        assert!(budget.charge(60).is_err());
        budget.end_segment(0);
        budget.charge(60).unwrap();
    }

    #[test]
    fn retained_memory_is_kept() {
        let mut budget = MemoryBudget::new(Some(100));
        budget.charge(60).unwrap();
        budget.retain(60);
        budget.end_segment(0);
        assert!(budget.charge(60).is_err());
        budget.charge(40).unwrap();
    }

    #[test]
    fn released_memory_can_be_charged_again() {
        let mut budget = MemoryBudget::new(Some(100));
        budget.charge(60).unwrap();
        budget.release(60);
        budget.charge(60).unwrap();
    }

    #[test]
    fn charge_vector_capacity() {
        let limit = 64 * size_of::<u32>();
        let mut budget = MemoryBudget::new(Some(limit));
        let mut values = Vec::new();
        for value in 0..5_u32 {
            budget.push(&mut values, value).unwrap();
        }

        budget
            .charge(limit - values.capacity() * size_of::<u32>())
            .unwrap();
        assert_eq!(budget.charge(1), Err(DecodeError::MemoryLimitExceeded));
        while values.len() < values.capacity() {
            budget.push(&mut values, 0).unwrap();
        }
        let capacity = values.capacity();
        assert_eq!(
            budget.push(&mut values, 0),
            Err(DecodeError::MemoryLimitExceeded)
        );
        assert_eq!(values.capacity(), capacity);
    }
}
