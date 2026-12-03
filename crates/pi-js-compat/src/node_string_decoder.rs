/// Incremental Node `StringDecoder("utf8")`: preserves BOM and delays incomplete byte sequences.
#[derive(Debug, Default)]
pub struct NodeStringDecoder {
    pending: Vec<u8>,
}

impl NodeStringDecoder {
    pub const fn new() -> Self {
        Self { pending: Vec::new() }
    }

    pub fn push(&mut self, bytes: &[u8]) -> String {
        let mut pending = std::mem::take(&mut self.pending);
        let bytes = if pending.is_empty() {
            bytes
        } else {
            pending.extend_from_slice(bytes);
            &pending
        };
        let (complete, tail) = bytes.split_at(complete_utf8_prefix_len(bytes));
        self.pending.extend_from_slice(tail);
        String::from_utf8_lossy(complete).into_owned()
    }

    pub fn finish(&mut self) -> String {
        let output = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        output
    }
}

/// Bytes that Node's UTF-8 StringDecoder can emit before EOF. It waits for a lead byte's
/// indicated width even when the trailing prefix already contains an invalid sequence.
pub fn complete_utf8_prefix_len(bytes: &[u8]) -> usize {
    for (offset, &byte) in bytes.iter().rev().take(3).enumerate() {
        let width = match byte {
            0x80..=0xbf => continue,
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => break,
        };
        let suffix_len = offset + 1;
        if suffix_len < width {
            return bytes.len() - suffix_len;
        }
        break;
    }
    bytes.len()
}
