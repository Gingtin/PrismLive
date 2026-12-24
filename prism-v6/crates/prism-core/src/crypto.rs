//! Pure-Rust, zero-unsafe crypto and encoding helpers for live platform request signing:
//! - RFC 1321 MD5 (used by Bilibili WBI, Douyu `auth`, Huya `wsSecret`)
//! - RFC 4648 Base64 decoder (tolerating omitted `=` padding, used by Huya `fm`)
//! - JS `encodeURIComponent`-compatible percent encoding (used by Bilibili WBI)

use prism_core_types::{PrismError, PrismResult};

const MD5_SHIFTS: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

const MD5_K: [u32; 64] = [
    0xd76a_a478,
    0xe8c7_b756,
    0x2420_70db,
    0xc1bd_ceee,
    0xf57c_0faf,
    0x4787_c62a,
    0xa830_4613,
    0xfd46_9501,
    0x6980_98d8,
    0x8b44_f7af,
    0xffff_5bb1,
    0x895c_d7be,
    0x6b90_1122,
    0xfd98_7193,
    0xa679_438e,
    0x49b4_0821,
    0xf61e_2562,
    0xc040_b340,
    0x265e_5a51,
    0xe9b6_c7aa,
    0xd62f_105d,
    0x0244_1453,
    0xd8a1_e681,
    0xe7d3_fbc8,
    0x21e1_cde6,
    0xc337_07d6,
    0xf4d5_0d87,
    0x455a_14ed,
    0xa9e3_e905,
    0xfcef_a3f8,
    0x676f_02d9,
    0x8d2a_4c8a,
    0xfffa_3942,
    0x8771_f681,
    0x6d9d_6122,
    0xfde5_380c,
    0xa4be_ea44,
    0x4bde_cfa9,
    0xf6bb_4b60,
    0xbebf_bc70,
    0x289b_7ec6,
    0xeaa1_27fa,
    0xd4ef_3085,
    0x0488_1d05,
    0xd9d4_d039,
    0xe6db_99e5,
    0x1fa2_7cf8,
    0xc4ac_5665,
    0xf429_2244,
    0x432a_ff97,
    0xab94_23a7,
    0xfc93_a039,
    0x655b_59c3,
    0x8f0c_cc92,
    0xffef_f47d,
    0x8584_5dd1,
    0x6fa8_7e4f,
    0xfe2c_e6e0,
    0xa301_4314,
    0x4e08_11a1,
    0xf753_7e82,
    0xbd3a_f235,
    0x2ad7_d2bb,
    0xeb86_d391,
];

/// Computes raw 16-byte RFC 1321 MD5 digest of `data`.
pub fn md5_digest(data: &[u8]) -> [u8; 16] {
    let mut a0: u32 = 0x6745_2301;
    let mut b0: u32 = 0xefcd_ab89;
    let mut c0: u32 = 0x98ba_dcfe;
    let mut d0: u32 = 0x1032_5476;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_le_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for (slot, word) in m.iter_mut().zip(chunk.as_chunks::<4>().0) {
            *slot = u32::from_le_bytes(*word);
        }

        let mut a = a0;
        let mut b = b0;
        let mut c = c0;
        let mut d = d0;

        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let word = m.get(g).copied().unwrap_or(0);
            let k = MD5_K.get(i).copied().unwrap_or(0);
            let s = MD5_SHIFTS.get(i).copied().unwrap_or(0);
            let temp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(k).wrapping_add(word);
            b = b.wrapping_add(sum.rotate_left(s));
            a = temp;
        }

        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut digest = [0u8; 16];
    digest[0..4].copy_from_slice(&a0.to_le_bytes());
    digest[4..8].copy_from_slice(&b0.to_le_bytes());
    digest[8..12].copy_from_slice(&c0.to_le_bytes());
    digest[12..16].copy_from_slice(&d0.to_le_bytes());
    digest
}

/// Computes lowercase hex RFC 1321 MD5 digest of `data`.
pub fn md5_hex(data: &[u8]) -> String {
    let digest = md5_digest(data);
    let mut out = String::with_capacity(32);
    for byte in digest {
        let hi = (byte >> 4) & 0x0F;
        let lo = byte & 0x0F;
        out.push(hex_nibble(hi));
        out.push(hex_nibble(lo));
    }
    out
}

#[inline]
fn hex_nibble(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'a' + (n - 10)) as char,
        _ => '0',
    }
}

#[inline]
fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// Decodes standard or URL-safe RFC 4648 Base64, accepting omitted `=` padding.
pub fn base64_decode(input: &str) -> PrismResult<Vec<u8>> {
    let stripped: Vec<u8> = input
        .bytes()
        .filter(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        .collect();
    let without_pad = match stripped.iter().position(|&b| b == b'=') {
        Some(pos) => {
            if !stripped[pos..].iter().all(|&b| b == b'=') {
                return Err(PrismError::InvalidArgument(
                    "invalid base64 padding position".to_string(),
                ));
            }
            &stripped[..pos]
        }
        None => stripped.as_slice(),
    };

    if without_pad.len() % 4 == 1 {
        return Err(PrismError::InvalidArgument(
            "invalid base64 length".to_string(),
        ));
    }

    let mut out = Vec::with_capacity((without_pad.len() * 3) / 4);
    let (chunks, rem) = without_pad.as_chunks::<4>();
    for chunk in chunks {
        let a = b64_val(chunk[0])
            .ok_or_else(|| PrismError::InvalidArgument("invalid base64 character".to_string()))?;
        let b = b64_val(chunk[1])
            .ok_or_else(|| PrismError::InvalidArgument("invalid base64 character".to_string()))?;
        let c = b64_val(chunk[2])
            .ok_or_else(|| PrismError::InvalidArgument("invalid base64 character".to_string()))?;
        let d = b64_val(chunk[3])
            .ok_or_else(|| PrismError::InvalidArgument("invalid base64 character".to_string()))?;
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (c >> 2));
        out.push((c << 6) | d);
    }

    match rem.len() {
        0 => {}
        2 => {
            let a = b64_val(rem.first().copied().unwrap_or(0)).ok_or_else(|| {
                PrismError::InvalidArgument("invalid base64 character".to_string())
            })?;
            let b = b64_val(rem.get(1).copied().unwrap_or(0)).ok_or_else(|| {
                PrismError::InvalidArgument("invalid base64 character".to_string())
            })?;
            out.push((a << 2) | (b >> 4));
        }
        3 => {
            let a = b64_val(rem.first().copied().unwrap_or(0)).ok_or_else(|| {
                PrismError::InvalidArgument("invalid base64 character".to_string())
            })?;
            let b = b64_val(rem.get(1).copied().unwrap_or(0)).ok_or_else(|| {
                PrismError::InvalidArgument("invalid base64 character".to_string())
            })?;
            let c = b64_val(rem.get(2).copied().unwrap_or(0)).ok_or_else(|| {
                PrismError::InvalidArgument("invalid base64 character".to_string())
            })?;
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        }
        _ => {
            return Err(PrismError::InvalidArgument(
                "invalid base64 tail".to_string(),
            ));
        }
    }

    Ok(out)
}

/// Percent-encodes a URI component matching JS `encodeURIComponent` / Dart `Uri.encodeComponent`
/// (unreserved: `A-Z a-z 0-9 - _ . ~`).
pub fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            let hi = (byte >> 4) & 0x0F;
            let lo = byte & 0x0F;
            out.push(upper_hex_nibble(hi));
            out.push(upper_hex_nibble(lo));
        }
    }
    out
}

#[inline]
fn upper_hex_nibble(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'A' + (n - 10)) as char,
        _ => '0',
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_rfc1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            md5_hex(b"abcdefghijklmnopqrstuvwxyz"),
            "c3fcd3d76192e4007dfb496cca67e13b"
        );
    }

    #[test]
    fn base64_decodes_padded_unpadded_and_rejects_invalid() {
        assert_eq!(base64_decode("").unwrap(), b"");
        assert_eq!(base64_decode("Zg==").unwrap(), b"f");
        assert_eq!(base64_decode("Zg").unwrap(), b"f");
        assert_eq!(base64_decode("Zm8=").unwrap(), b"fo");
        assert_eq!(base64_decode("Zm8").unwrap(), b"fo");
        assert_eq!(base64_decode("Zm9vYmFy").unwrap(), b"foobar");
        assert!(base64_decode("abcde").is_err());
        assert!(base64_decode("ab!d").is_err());
        assert!(base64_decode("a=bc").is_err());
    }

    #[test]
    fn percent_encode_matches_uri_component_rules() {
        assert_eq!(percent_encode_component("abc-_.~123"), "abc-_.~123");
        assert_eq!(percent_encode_component("a b/c?d=e"), "a%20b%2Fc%3Fd%3De");
        assert_eq!(percent_encode_component("中"), "%E4%B8%AD");
    }
}
