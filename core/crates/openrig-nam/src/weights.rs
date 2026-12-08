//! Sequential reader over a model's flat weight list.

use crate::error::{NamError, Result};

/// Hands out the flat `weights` array in order, the way each layer's loader expects.
pub(crate) struct WeightReader<'a> {
    data: &'a [f32],
    pos: usize,
}

impl<'a> WeightReader<'a> {
    pub fn new(data: &'a [f32]) -> Self {
        WeightReader { data, pos: 0 }
    }

    /// The next `n` weights.
    pub fn take(&mut self, n: usize) -> Result<&'a [f32]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.data.len()).ok_or_else(|| {
            NamError::WeightCount(format!(
                "the configuration needs more than the {} weights in the file",
                self.data.len()
            ))
        })?;
        let s = &self.data[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    pub fn next(&mut self) -> Result<f32> {
        Ok(self.take(1)?[0])
    }

    /// Fails if any weights are left over.
    pub fn finish(self) -> Result<()> {
        if self.pos != self.data.len() {
            return Err(NamError::WeightCount(format!(
                "the configuration uses {} weights but the file has {}",
                self.pos,
                self.data.len()
            )));
        }
        Ok(())
    }
}
