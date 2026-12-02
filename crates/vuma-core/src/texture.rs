// SPDX-License-Identifier: MPL-2.0

use crate::Error;

const RGBA_BYTES: usize = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rgba8Layout {
    width: usize,
    height: usize,
    pitch: usize,
    byte_len: usize,
    bytes_per_unit: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

impl Rgba8Layout {
    pub fn new(width: usize, height: usize, pitch: usize) -> Result<Self, Error> {
        Self::with_unit(width, height, pitch, RGBA_BYTES)
    }

    fn with_unit(
        width: usize,
        height: usize,
        pitch: usize,
        bytes_per_unit: usize,
    ) -> Result<Self, Error> {
        let row_bytes = width.checked_mul(bytes_per_unit).ok_or(Error::Overflow)?;
        if width == 0 || height == 0 || pitch < row_bytes {
            return Err(Error::InvalidSize);
        }
        let byte_len = pitch.checked_mul(height).ok_or(Error::Overflow)?;
        Ok(Self {
            width,
            height,
            pitch,
            byte_len,
            bytes_per_unit,
        })
    }

    /// Describe the row layout of each level in a 2D RGBA8 mip chain.
    pub fn mips(
        width: usize,
        height: usize,
        levels: usize,
        row_alignment: usize,
    ) -> Result<Vec<Self>, Error> {
        let max_levels = (usize::BITS - width.max(height).leading_zeros()) as usize;
        if width == 0 || height == 0 || !(1..=max_levels).contains(&levels) {
            return Err(Error::InvalidSize);
        }
        if !row_alignment.is_power_of_two() {
            return Err(Error::InvalidAlignment);
        }
        (0..levels)
            .map(|level| {
                let width = (width >> level).max(1);
                let height = (height >> level).max(1);
                let pitch = width
                    .checked_mul(RGBA_BYTES)
                    .and_then(|row| row.checked_next_multiple_of(row_alignment))
                    .ok_or(Error::Overflow)?;
                Self::new(width, height, pitch)
            })
            .collect()
    }

    pub fn row_pitch(self) -> usize {
        self.pitch
    }
    pub fn width(self) -> usize {
        self.width
    }
    pub fn height(self) -> usize {
        self.height
    }
    pub fn byte_len(self) -> usize {
        self.byte_len
    }
    pub fn row_bytes(self) -> usize {
        self.width * self.bytes_per_unit
    }
    pub fn packed_len(self) -> usize {
        self.row_bytes() * self.height
    }

    pub fn check_rect(self, rect: Rect) -> Result<(), Error> {
        if rect.width == 0
            || rect.height == 0
            || rect
                .x
                .checked_add(rect.width)
                .is_none_or(|right| right > self.width)
            || rect
                .y
                .checked_add(rect.height)
                .is_none_or(|bottom| bottom > self.height)
        {
            return Err(Error::OutOfBounds);
        }
        Ok(())
    }

    /// Copy the visible texels to a tightly packed row layout.
    pub fn pack(self, image: &[u8]) -> Result<Vec<u8>, Error> {
        if image.len() != self.byte_len {
            return Err(Error::InvalidSize);
        }
        let mut packed = Vec::with_capacity(self.packed_len());
        for row in image.chunks_exact(self.pitch) {
            packed.extend_from_slice(&row[..self.row_bytes()]);
        }
        Ok(packed)
    }

    /// Replace the visible texels while retaining the caller's row padding.
    pub fn write_packed(self, image: &mut [u8], packed: &[u8]) -> Result<(), Error> {
        if image.len() != self.byte_len || packed.len() != self.packed_len() {
            return Err(Error::InvalidSize);
        }
        for (destination, source) in image
            .chunks_exact_mut(self.pitch)
            .zip(packed.chunks_exact(self.row_bytes()))
        {
            destination[..self.row_bytes()].copy_from_slice(source);
        }
        Ok(())
    }

    /// Copy a rectangle from the same coordinates of a second packed image.
    pub fn patch_packed(self, image: &mut [u8], source: &[u8], rect: Rect) -> Result<(), Error> {
        if image.len() != self.packed_len() || source.len() != self.packed_len() {
            return Err(Error::InvalidSize);
        }
        self.check_rect(rect)?;
        for row in rect.y..(rect.y + rect.height) {
            let start = row * self.row_bytes() + rect.x * self.bytes_per_unit;
            let range = start..start + rect.width * self.bytes_per_unit;
            image[range.clone()].copy_from_slice(&source[range]);
        }
        Ok(())
    }
}

/// Row layout of a BC1 image stored as whole 4×4 blocks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bc1Layout {
    width: usize,
    height: usize,
    blocks: Rgba8Layout,
}

impl Bc1Layout {
    pub fn new(width: usize, height: usize, pitch: usize) -> Result<Self, Error> {
        Self::require_block_alignment([width, height])?;
        Self::with_pitch(width, height, pitch)
    }

    fn with_pitch(width: usize, height: usize, pitch: usize) -> Result<Self, Error> {
        Ok(Self {
            width,
            height,
            blocks: Rgba8Layout::with_unit(width.div_ceil(4), height.div_ceil(4), pitch, 8)?,
        })
    }

    /// Describe a BC1 chain with a block-aligned base and whole blocks at every level.
    pub fn mips(
        width: usize,
        height: usize,
        levels: usize,
        row_alignment: usize,
    ) -> Result<Vec<Self>, Error> {
        Self::require_block_alignment([width, height])?;
        let max_levels = (usize::BITS - width.max(height).leading_zeros()) as usize;
        if width == 0 || height == 0 || !(1..=max_levels).contains(&levels) {
            return Err(Error::InvalidSize);
        }
        if !row_alignment.is_power_of_two() {
            return Err(Error::InvalidAlignment);
        }
        (0..levels)
            .map(|level| {
                let width = (width >> level).max(1);
                let height = (height >> level).max(1);
                let pitch = width
                    .div_ceil(4)
                    .checked_mul(8)
                    .and_then(|row| row.checked_next_multiple_of(row_alignment))
                    .ok_or(Error::Overflow)?;
                Self::with_pitch(width, height, pitch)
            })
            .collect()
    }

    fn require_block_alignment<const N: usize>(values: [usize; N]) -> Result<(), Error> {
        if values.iter().any(|value| !value.is_multiple_of(4)) {
            return Err(Error::InvalidAlignment);
        }
        Ok(())
    }

    pub fn width(self) -> usize {
        self.width
    }

    pub fn height(self) -> usize {
        self.height
    }

    pub fn block_rows(self) -> usize {
        self.blocks.height()
    }

    pub fn row_pitch(self) -> usize {
        self.blocks.row_pitch()
    }

    pub fn byte_len(self) -> usize {
        self.blocks.byte_len()
    }

    pub fn row_bytes(self) -> usize {
        self.blocks.row_bytes()
    }

    pub fn packed_len(self) -> usize {
        self.blocks.packed_len()
    }

    pub fn pack(self, image: &[u8]) -> Result<Vec<u8>, Error> {
        self.blocks.pack(image)
    }

    pub fn write_packed(self, image: &mut [u8], packed: &[u8]) -> Result<(), Error> {
        self.blocks.write_packed(image, packed)
    }

    /// Replace the blocks within the rectangle, expressed in texels.
    pub fn patch_packed(self, image: &mut [u8], source: &[u8], rect: Rect) -> Result<(), Error> {
        Self::require_block_alignment([rect.x, rect.y, rect.width, rect.height])?;
        if rect
            .x
            .checked_add(rect.width)
            .is_none_or(|right| right > self.width)
            || rect
                .y
                .checked_add(rect.height)
                .is_none_or(|bottom| bottom > self.height)
        {
            return Err(Error::OutOfBounds);
        }
        self.blocks.patch_packed(
            image,
            source,
            Rect {
                x: rect.x / 4,
                y: rect.y / 4,
                width: rect.width / 4,
                height: rect.height / 4,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bc1_mip_tails_keep_whole_storage_blocks() {
        let levels = Bc1Layout::mips(20, 12, 5, 16).unwrap();
        let geometry: Vec<_> = levels
            .iter()
            .map(|m| (m.width(), m.height(), m.row_pitch(), m.packed_len()))
            .collect();
        assert_eq!(
            geometry,
            [
                (20, 12, 48, 120),
                (10, 6, 32, 48),
                (5, 3, 16, 16),
                (2, 1, 16, 8),
                (1, 1, 16, 8)
            ]
        );
        assert_eq!(Bc1Layout::mips(20, 12, 6, 16), Err(Error::InvalidSize));
        assert_eq!(Bc1Layout::mips(21, 12, 5, 16), Err(Error::InvalidAlignment));
        let mut tail = [0x11; 8];
        let outside = Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        };
        assert_eq!(
            levels[4].patch_packed(&mut tail, &[0x22; 8], outside),
            Err(Error::OutOfBounds)
        );
        assert_eq!(tail, [0x11; 8]);
    }

    #[test]
    fn bc1_updates_only_aligned_blocks_and_keeps_guest_padding() {
        let layout = Bc1Layout::new(20, 12, 64).unwrap();
        let mut guest = vec![0xD5; 192];
        let mut packed = vec![0x11; 120];
        let replacement = vec![0x22; 120];
        let rect = Rect {
            x: 4,
            y: 4,
            width: 8,
            height: 8,
        };
        let misaligned = Rect { x: 3, ..rect };
        assert_eq!(
            layout.patch_packed(&mut packed, &replacement, misaligned),
            Err(Error::InvalidAlignment)
        );
        assert_eq!(packed, vec![0x11; 120]);
        layout
            .patch_packed(&mut packed, &replacement, rect)
            .unwrap();
        let changed: Vec<_> = packed
            .as_chunks::<8>()
            .0
            .iter()
            .enumerate()
            .filter_map(|(i, block)| (*block == [0x22; 8]).then_some(i))
            .collect();
        assert_eq!(changed, [6, 7, 11, 12]);
        layout.write_packed(&mut guest, &packed).unwrap();
        assert_eq!(layout.pack(&guest).unwrap(), packed);
        assert!(guest
            .as_chunks::<64>()
            .0
            .iter()
            .all(|row| row[40..] == [0xD5; 24]));
    }

    #[test]
    fn odd_dimensions_floor_by_level_and_stay_at_least_one() {
        let layouts = Rgba8Layout::mips(37, 19, 6, 16).unwrap();
        let shape: Vec<_> = layouts
            .iter()
            .map(|layout| (layout.width(), layout.height(), layout.row_pitch()))
            .collect();
        assert_eq!(
            shape,
            [
                (37, 19, 160),
                (18, 9, 80),
                (9, 4, 48),
                (4, 2, 16),
                (2, 1, 16),
                (1, 1, 16)
            ]
        );
        assert_eq!(Rgba8Layout::mips(37, 19, 7, 16), Err(Error::InvalidSize));
        assert_eq!(
            Rgba8Layout::mips(37, 19, 2, 3),
            Err(Error::InvalidAlignment)
        );
    }
    #[test]
    fn updates_only_the_selected_pixels_and_preserves_guest_padding() {
        let layout = Rgba8Layout::new(3, 2, 15).unwrap();
        let mut guest = vec![0x5a; layout.byte_len()];
        let mut packed = vec![0x44; layout.packed_len()];
        let source = vec![0x77; layout.packed_len()];
        let invalid = Rect {
            x: 2,
            y: 1,
            width: 2,
            height: 1,
        };
        assert_eq!(
            layout.patch_packed(&mut packed, &source, invalid),
            Err(Error::OutOfBounds)
        );
        assert_eq!(packed, [0x44; 24]);
        layout
            .patch_packed(
                &mut packed,
                &source,
                Rect {
                    x: 1,
                    y: 1,
                    width: 1,
                    height: 1,
                },
            )
            .unwrap();
        assert_eq!(&packed[16..20], &[0x77; 4]);
        assert_eq!(&packed[..16], &[0x44; 16]);
        assert_eq!(&packed[20..], &[0x44; 4]);
        layout.write_packed(&mut guest, &packed).unwrap();
        assert_eq!(&guest[12..15], &[0x5a; 3]);
        assert_eq!(&guest[27..30], &[0x5a; 3]);
        assert_eq!(layout.pack(&guest).unwrap(), packed);
    }
}
