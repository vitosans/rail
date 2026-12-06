//! How far an event file is read: never more than a byte past what a request can carry, however
//! long the source.

use std::io::{self, Read};

use rail_core::daemon::MAX_FRAME_BYTES;

use crate::cmd::calendar::write_review::read_capped;

/// A source of `left` bytes, then its end, that counts the bytes it hands out.
struct Counted {
    left: usize,
    handed: usize,
}

impl Read for Counted {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = buf.len().min(self.left);
        buf[..count].fill(b'a');
        (self.left, self.handed) = (self.left - count, self.handed + count);
        Ok(count)
    }
}

/// A source far longer than the limit, though not endless, comes to nothing, and is read no
/// further than a byte past the limit.
#[test]
fn a_source_far_past_the_limit_is_read_no_further_than_a_byte_past_it() {
    let mut source = Counted {
        left: 4 * MAX_FRAME_BYTES,
        handed: 0,
    };

    let text = read_capped(&mut source).unwrap();

    assert!(text.is_none(), "a source past the limit was read as text");
    let handed = source.handed;
    assert!(handed <= MAX_FRAME_BYTES + 1, "{handed} bytes were read");
}
