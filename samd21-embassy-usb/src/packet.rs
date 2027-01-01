//! The driver's arithmetic, apart from the registers so that it runs on a PC:
//! packet sizes as the hardware encodes them, how a transfer splits into
//! packets, and the packet memory's layout.

/// The `PCKSIZE.SIZE` code for an endpoint of `max_packet_size` bytes: the
/// smallest hardware size that holds it. `None` for 0 or above 1023, which no
/// full-speed endpoint can have.
///
/// A size between two codes (a 10-byte interrupt endpoint, say) gets the next
/// one up: the driver never sends more than `max_packet_size` in a packet, and
/// the host never sends more than the descriptor says.
pub(crate) fn size_code(max_packet_size: u16) -> Option<u32> {
    Some(match max_packet_size {
        1..=8 => 0,
        9..=16 => 1,
        17..=32 => 2,
        33..=64 => 3,
        65..=128 => 4,
        129..=256 => 5,
        257..=512 => 6,
        513..=1023 => 7,
        _ => return None,
    })
}

/// Bits 0-13 of `PCKSIZE`: how many bytes the bank holds.
const BYTE_COUNT_MASK: u32 = 0x3FFF;

/// A `PCKSIZE` word: size code, byte count, no multi-packet, no automatic
/// zero-length packet - transfers are split in software.
pub(crate) fn pcksize(size_code: u32, byte_count: usize) -> u32 {
    (size_code << 28) | (byte_count as u32 & BYTE_COUNT_MASK)
}

/// The byte count of a `PCKSIZE` word.
pub(crate) fn byte_count(pcksize: u32) -> usize {
    (pcksize & BYTE_COUNT_MASK) as usize
}

/// Rounds up to the next multiple of 4: the USB DMA needs word-aligned
/// buffers.
pub(crate) const fn align4(n: usize) -> usize {
    (n + 3) & !3
}

/// The packets of one IN transfer, as `(offset, length)` pairs.
///
/// `max_packet_size` bytes each, the last one possibly shorter, then a
/// zero-length packet when the transfer ends on a packet boundary and the
/// caller asks for one. An empty transfer is one zero-length packet.
pub(crate) struct Packets {
    len: usize,
    max: usize,
    offset: usize,
    zlp_pending: bool,
    done: bool,
}

impl Packets {
    pub(crate) fn new(len: usize, max_packet_size: usize, needs_zlp: bool) -> Self {
        let max = max_packet_size.max(1);
        Packets {
            len,
            max,
            offset: 0,
            zlp_pending: len == 0 || (needs_zlp && len.is_multiple_of(max)),
            done: false,
        }
    }
}

impl Iterator for Packets {
    type Item = (usize, usize);

    fn next(&mut self) -> Option<(usize, usize)> {
        if self.done {
            return None;
        }
        if self.offset < self.len {
            let size = (self.len - self.offset).min(self.max);
            let packet = (self.offset, size);
            self.offset += size;
            if self.offset == self.len && !self.zlp_pending {
                self.done = true;
            }
            return Some(packet);
        }
        self.done = true;
        if self.zlp_pending {
            Some((self.len, 0))
        } else {
            None
        }
    }
}

/// Whether an OUT transfer is over after a packet of `received` bytes: short
/// packet, or the buffer is full.
pub(crate) fn out_transfer_done(
    received: usize,
    max_packet_size: usize,
    total: usize,
    capacity: usize,
) -> bool {
    received < max_packet_size || total == capacity
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packets(len: usize, max: usize, zlp: bool) -> Vec<(usize, usize)> {
        Packets::new(len, max, zlp).collect()
    }

    #[test]
    fn size_codes_follow_the_datasheet() {
        assert_eq!(size_code(8), Some(0));
        assert_eq!(size_code(16), Some(1));
        assert_eq!(size_code(32), Some(2));
        assert_eq!(size_code(64), Some(3));
        assert_eq!(size_code(512), Some(6));
        assert_eq!(size_code(1023), Some(7));
    }

    #[test]
    fn odd_sizes_round_up_and_impossible_ones_are_refused() {
        assert_eq!(size_code(1), Some(0));
        assert_eq!(size_code(10), Some(1));
        assert_eq!(size_code(0), None);
        assert_eq!(size_code(1024), None);
    }

    #[test]
    fn pcksize_packs_and_unpacks() {
        let w = pcksize(3, 64);
        assert_eq!(w >> 28, 3);
        assert_eq!(byte_count(w), 64);
        assert_eq!(byte_count(pcksize(3, 0)), 0);
        // Multi-packet and auto-ZLP stay off.
        assert_eq!(w & 0x8FFF_C000, 0);
    }

    #[test]
    fn buffers_are_word_aligned() {
        assert_eq!(align4(0), 0);
        assert_eq!(align4(1), 4);
        assert_eq!(align4(8), 8);
        assert_eq!(align4(10), 12);
    }

    #[test]
    fn a_transfer_splits_into_full_packets_then_the_rest() {
        assert_eq!(packets(150, 64, false), [(0, 64), (64, 64), (128, 22)]);
        assert_eq!(packets(10, 64, true), [(0, 10)], "short: no ZLP needed");
    }

    #[test]
    fn a_transfer_on_a_packet_boundary_ends_with_a_zlp_only_if_asked() {
        assert_eq!(packets(128, 64, true), [(0, 64), (64, 64), (128, 0)]);
        assert_eq!(packets(128, 64, false), [(0, 64), (64, 64)]);
    }

    #[test]
    fn an_empty_transfer_is_one_zlp() {
        assert_eq!(packets(0, 64, false), [(0, 0)]);
        assert_eq!(packets(0, 64, true), [(0, 0)]);
    }

    #[test]
    fn an_out_transfer_ends_on_a_short_packet_or_a_full_buffer() {
        assert!(!out_transfer_done(64, 64, 64, 256));
        assert!(out_transfer_done(10, 64, 74, 256));
        assert!(out_transfer_done(0, 64, 64, 256), "a ZLP ends it");
        assert!(out_transfer_done(64, 64, 256, 256));
    }
}
