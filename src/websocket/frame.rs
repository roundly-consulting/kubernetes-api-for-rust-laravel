//! The RFC 6455 frame subset the exec channel needs: text, binary, continuation, close,
//! ping and pong; client-side masking; 7, 16 and 64-bit lengths.

/// A continuation frame.
pub const OPCODE_CONTINUATION: u8 = 0x0;
/// A text frame.
pub const OPCODE_TEXT: u8 = 0x1;
/// A binary frame.
pub const OPCODE_BINARY: u8 = 0x2;
/// A close frame.
pub const OPCODE_CLOSE: u8 = 0x8;
/// A ping.
pub const OPCODE_PING: u8 = 0x9;
/// A pong.
pub const OPCODE_PONG: u8 = 0xA;

/// One decoded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// The FIN bit.
    pub fin: bool,
    /// The opcode.
    pub opcode: u8,
    /// The payload, unmasked.
    pub payload: Vec<u8>,
    /// How many buffer bytes the frame took.
    pub consumed: usize,
}

/// Encodes a client frame, masked as RFC 6455 requires.
pub fn encode(payload: &[u8], opcode: u8) -> Vec<u8> {
    encode_with_mask(payload, opcode, rand::random::<[u8; 4]>())
}

/// Encodes a client frame with the given mask.
pub fn encode_with_mask(payload: &[u8], opcode: u8, mask: [u8; 4]) -> Vec<u8> {
    let length = payload.len();
    let mut frame = Vec::with_capacity(length + 14);
    frame.push(0x80 | (opcode & 0x0F));
    if length <= 125 {
        frame.push(0x80 | u8::try_from(length).unwrap_or(125));
    } else if let Ok(short) = u16::try_from(length) {
        frame.push(0x80 | 0x7E);
        frame.extend_from_slice(&short.to_be_bytes());
    } else {
        frame.push(0x80 | 0x7F);
        frame.extend_from_slice(&(length as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    frame.extend(payload.iter().zip(mask.iter().cycle()).map(|(byte, key)| byte ^ key));
    frame
}

/// The outcome of decoding the start of a buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decoded {
    /// A complete frame.
    Frame(Frame),
    /// More bytes are needed.
    Incomplete,
    /// The frame announces a payload longer than `limit`.
    TooLarge,
}

/// Decodes the first frame in `buffer` (`None` while it is incomplete).
pub fn decode(buffer: &[u8]) -> Option<Frame> {
    match decode_bounded(buffer, usize::MAX) {
        Decoded::Frame(frame) => Some(frame),
        Decoded::Incomplete | Decoded::TooLarge => None,
    }
}

/// Decodes the first frame in `buffer`, refusing a payload over `limit` bytes.
pub fn decode_bounded(buffer: &[u8], limit: usize) -> Decoded {
    let (Some(&first), Some(&second)) = (buffer.first(), buffer.get(1)) else {
        return Decoded::Incomplete;
    };
    let fin = first & 0x80 != 0;
    let opcode = first & 0x0F;
    let masked = second & 0x80 != 0;
    let mut length = u64::from(second & 0x7F);
    let mut offset = 2_usize;
    if length == 126 {
        let Some(bytes) = buffer.get(2..4) else {
            return Decoded::Incomplete;
        };
        length = u64::from(u16::from_be_bytes([bytes[0], bytes[1]]));
        offset = 4;
    } else if length == 127 {
        let Some(bytes) = buffer.get(2..10) else {
            return Decoded::Incomplete;
        };
        let mut array = [0_u8; 8];
        array.copy_from_slice(bytes);
        length = u64::from_be_bytes(array);
        offset = 10;
    }
    let Ok(length) = usize::try_from(length) else {
        return Decoded::TooLarge;
    };
    if length > limit {
        return Decoded::TooLarge;
    }
    let mut mask = None;
    if masked {
        let Some(bytes) = buffer.get(offset..offset + 4) else {
            return Decoded::Incomplete;
        };
        mask = Some([bytes[0], bytes[1], bytes[2], bytes[3]]);
        offset += 4;
    }
    let Some(end) = offset.checked_add(length) else {
        return Decoded::TooLarge;
    };
    let Some(payload) = buffer.get(offset..end) else {
        return Decoded::Incomplete;
    };
    let payload = match mask {
        Some(mask) => payload
            .iter()
            .zip(mask.iter().cycle())
            .map(|(byte, key)| byte ^ key)
            .collect(),
        None => payload.to_vec(),
    };
    Decoded::Frame(Frame {
        fin,
        opcode,
        payload,
        consumed: end,
    })
}
