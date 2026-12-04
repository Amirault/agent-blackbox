//! `Buffer` behaviours: base64 decoding and SHA-1 digests.

use std::fmt::Write as _;

fn base64_value(c: u8) -> Option<u32> {
    match c {
        b'A'..=b'Z' => Some(u32::from(c - b'A')),
        b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// `Buffer.from(text, "base64")`: decoding stops at the first `=`, other
/// characters outside the alphabet are skipped, and a trailing partial group
/// yields its whole bytes.
pub fn base64_decode(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for &c in text.as_bytes() {
        if c == b'=' {
            break;
        }
        let Some(v) = base64_value(c) else { continue };
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            // `acc` keeps fewer than 8 pending bits past the shift: the low byte is the whole value.
            let [.., byte] = (acc >> bits).to_be_bytes();
            out.push(byte);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

/// SHA-1 message schedule of one 64-byte block.
fn message_schedule(block: &[u8]) -> [u32; 80] {
    let mut w = [0u32; 80];
    let (words, _) = block.as_chunks::<4>();
    for (slot, word) in w.iter_mut().zip(words) {
        *slot = u32::from_be_bytes(*word);
    }
    for i in 16..80 {
        let back = |distance: usize| w.get(i - distance).copied().unwrap_or(0);
        let next = (back(3) ^ back(8) ^ back(14) ^ back(16)).rotate_left(1);
        if let Some(slot) = w.get_mut(i) {
            *slot = next;
        }
    }
    w
}

/// SHA-1 digest (`crypto.createHash("sha1")`), as lowercase hex.
#[allow(clippy::many_single_char_names)] // a..e, f, k, h, w follow the FIPS 180-4 SHA-1 notation
pub fn sha1_hex(data: &[u8]) -> String {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let mut message = data.to_vec();
    let bit_len = u64::try_from(data.len()).unwrap_or(u64::MAX).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.chunks(64) {
        let w = message_schedule(chunk);
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        for (slot, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(v);
        }
    }
    h.iter().fold(String::with_capacity(40), |mut out, v| {
        let _ = write!(out, "{v:08x}");
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_like_node() {
        let hex = |b: Vec<u8>| {
            b.iter().fold(String::new(), |mut out, x| {
                let _ = write!(out, "{x:02x}");
                out
            })
        };
        assert_eq!(hex(base64_decode("QUJD")), "414243");
        assert_eq!(hex(base64_decode("QUJDRA=")), "41424344");
        assert_eq!(hex(base64_decode("QU=DREVG")), "41");
        assert_eq!(hex(base64_decode("AA==AAAA")), "00");
        assert_eq!(hex(base64_decode("========")), "");
        assert_eq!(hex(base64_decode("Q===")), "");
        assert_eq!(hex(base64_decode("QR==")), "41");
        assert_eq!(hex(base64_decode("QUI=")), "4142");
        assert_eq!(hex(base64_decode("A=AA")), "");
    }

    #[test]
    fn hashes_sha1() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }
}
