//! Shared bounded wire helpers for danmaku protocols (pure Rust, zero unsafe):
//! - Protobuf wire encoder/decoder (depth & length bounded)
//! - MessagePack subset encoder/decoder (CC Live)
//! - Bounded gzip / zlib / raw deflate decompression (4 MiB cap)
//! - AES-128-CBC PKCS#7 encrypt/decrypt (JD Live, AcFun)
//! - RFC 1321 MD5 hex digest (Bigo challenge, Kugou dispatch)
//! - Basic HTML/XML entity decoding & non-crypto nonce/UUID generation

use std::collections::hash_map::RandomState;
use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher};
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use cbc::{Decryptor, Encryptor};
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use prism_core_types::{PrismError, PrismResult};

type Aes128CbcEnc = Encryptor<aes::Aes128>;
type Aes128CbcDec = Decryptor<aes::Aes128>;

pub const MAX_DECOMPRESSED_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_PROTO_DEPTH: usize = 16;
pub const WIRE_VARINT: u8 = 0;
pub const WIRE_FIXED64: u8 = 1;
pub const WIRE_LEN_DELIM: u8 = 2;
pub const WIRE_START_GROUP: u8 = 3;
pub const WIRE_END_GROUP: u8 = 4;
pub const WIRE_FIXED32: u8 = 5;

static NONCE_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn now_secs() -> u64 {
    now_ms() / 1000
}

pub fn random_bytes<const N: usize>(tag: &[u8]) -> [u8; N] {
    let mut seed = Vec::with_capacity(48);
    seed.extend_from_slice(&now_ms().to_le_bytes());
    seed.extend_from_slice(&NONCE_SEQ.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    seed.extend_from_slice(tag);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write(&seed);
    seed.extend_from_slice(&hasher.finish().to_le_bytes());

    let mut out = [0u8; N];
    let mut filled = 0usize;
    let mut round = 0u8;
    while filled < N {
        seed.push(round);
        let d = md5_digest(&seed);
        let take = (N - filled).min(16);
        out[filled..filled + take].copy_from_slice(&d[..take]);
        filled += take;
        round = round.wrapping_add(1);
    }
    out
}

pub fn random_uuid_v4() -> String {
    let mut b = random_bytes::<16>(b"uuid-v4");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = to_hex(&b);
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

pub fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

// ---------------------------------------------------------------------------
// Bounded Compression
// ---------------------------------------------------------------------------

fn read_bounded<R: Read>(mut reader: R, limit: usize, label: &str) -> PrismResult<Vec<u8>> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = reader.read(&mut chunk).map_err(|e| PrismError::Parse {
            platform: "danmaku".to_string(),
            message: format!("{label} decode error: {e}"),
        })?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > limit {
            return Err(PrismError::Parse {
                platform: "danmaku".to_string(),
                message: format!("{label} exceeded {limit} bytes"),
            });
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(out)
}

pub fn bounded_gzip_decode(data: &[u8], limit: usize) -> PrismResult<Vec<u8>> {
    read_bounded(GzDecoder::new(data), limit, "gzip")
}

pub fn bounded_zlib_decode(data: &[u8], limit: usize) -> PrismResult<Vec<u8>> {
    read_bounded(ZlibDecoder::new(data), limit, "zlib")
}

pub fn bounded_raw_deflate_decode(data: &[u8], limit: usize) -> PrismResult<Vec<u8>> {
    read_bounded(DeflateDecoder::new(data), limit, "deflate")
}

// ---------------------------------------------------------------------------
// AES-128-CBC (PKCS#7)
// ---------------------------------------------------------------------------

pub fn aes128_cbc_encrypt(plain: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> PrismResult<Vec<u8>> {
    let enc = Aes128CbcEnc::new(key.into(), iv.into());
    let mut buf = vec![0u8; plain.len() + 16];
    buf[..plain.len()].copy_from_slice(plain);
    let ct = enc
        .encrypt_padded_mut::<Pkcs7>(&mut buf, plain.len())
        .map_err(|e| PrismError::Parse {
            platform: "danmaku".to_string(),
            message: format!("aes-128-cbc encrypt failed: {e}"),
        })?;
    Ok(ct.to_vec())
}

pub fn aes128_cbc_decrypt(cipher: &[u8], key: &[u8; 16], iv: &[u8; 16]) -> PrismResult<Vec<u8>> {
    if cipher.is_empty() || !cipher.len().is_multiple_of(16) {
        return Err(PrismError::Parse {
            platform: "danmaku".to_string(),
            message: "aes-128-cbc ciphertext length must be non-zero multiple of 16".to_string(),
        });
    }
    let dec = Aes128CbcDec::new(key.into(), iv.into());
    let mut buf = cipher.to_vec();
    let plain = dec
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|e| PrismError::Parse {
            platform: "danmaku".to_string(),
            message: format!("aes-128-cbc decrypt failed: {e}"),
        })?;
    Ok(plain.to_vec())
}

// ---------------------------------------------------------------------------
// HTML / XML Entities
// ---------------------------------------------------------------------------

pub fn decode_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';').filter(|&i| i <= 10) else {
            out.push('&');
            rest = after;
            continue;
        };
        let ent = &after[..semi];
        let decoded = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            s if s.starts_with("#x") || s.starts_with("#X") => u32::from_str_radix(&s[2..], 16)
                .ok()
                .and_then(char::from_u32),
            s if s.starts_with('#') => s[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(ch) => {
                out.push(ch);
                rest = &after[semi + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------
// Minimal RFC 1321 MD5
// ---------------------------------------------------------------------------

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
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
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

pub fn md5_hex(data: &[u8]) -> String {
    to_hex(&md5_digest(data))
}

// ---------------------------------------------------------------------------
// Bounded Protobuf Wire Codec
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct ProtoWriter {
    pub buf: Vec<u8>,
}

impl ProtoWriter {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn raw_varint(&mut self, mut val: u64) {
        loop {
            let byte = (val & 0x7F) as u8;
            val >>= 7;
            if val == 0 {
                self.buf.push(byte);
                return;
            }
            self.buf.push(byte | 0x80);
        }
    }

    pub fn write_varint(&mut self, field: u32, val: u64) {
        self.raw_varint((u64::from(field) << 3) | u64::from(WIRE_VARINT));
        self.raw_varint(val);
    }

    pub fn write_bytes(&mut self, field: u32, data: &[u8]) {
        self.raw_varint((u64::from(field) << 3) | u64::from(WIRE_LEN_DELIM));
        self.raw_varint(data.len() as u64);
        self.buf.extend_from_slice(data);
    }

    pub fn write_string(&mut self, field: u32, s: &str) {
        self.write_bytes(field, s.as_bytes());
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }
}

#[derive(Debug, Clone)]
pub enum ProtoVal<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

#[derive(Debug, Clone)]
pub struct ProtoField<'a> {
    pub number: u32,
    pub val: ProtoVal<'a>,
}

#[derive(Debug, Clone, Default)]
pub struct ProtoMsg<'a> {
    pub fields: Vec<ProtoField<'a>>,
}

pub fn read_varint(data: &[u8], pos: &mut usize) -> PrismResult<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        if shift >= 70 {
            return Err(PrismError::Parse {
                platform: "protobuf".to_string(),
                message: "varint exceeds 10 bytes".to_string(),
            });
        }
        let &byte = data.get(*pos).ok_or_else(|| PrismError::Parse {
            platform: "protobuf".to_string(),
            message: "truncated varint".to_string(),
        })?;
        *pos += 1;
        result |= u64::from(byte & 0x7F) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
}

impl<'a> ProtoMsg<'a> {
    pub fn decode(data: &'a [u8]) -> PrismResult<Self> {
        Self::decode_depth(data, 0)
    }

    pub fn decode_depth(data: &'a [u8], depth: usize) -> PrismResult<Self> {
        if depth > MAX_PROTO_DEPTH {
            return Err(PrismError::Parse {
                platform: "protobuf".to_string(),
                message: "nesting depth exceeded".to_string(),
            });
        }
        let mut fields = Vec::new();
        let mut pos = 0usize;
        while pos < data.len() {
            let tag = read_varint(data, &mut pos)?;
            let number = u32::try_from(tag >> 3).unwrap_or(0);
            if number == 0 {
                return Err(PrismError::Parse {
                    platform: "protobuf".to_string(),
                    message: "invalid field number 0".to_string(),
                });
            }
            let wire_type = (tag & 0x07) as u8;
            match wire_type {
                WIRE_VARINT => {
                    let v = read_varint(data, &mut pos)?;
                    fields.push(ProtoField {
                        number,
                        val: ProtoVal::Varint(v),
                    });
                }
                WIRE_FIXED64 => {
                    if pos.saturating_add(8) > data.len() {
                        return Err(PrismError::Parse {
                            platform: "protobuf".to_string(),
                            message: "truncated fixed64".to_string(),
                        });
                    }
                    pos += 8;
                }
                WIRE_LEN_DELIM => {
                    let len = usize::try_from(read_varint(data, &mut pos)?).map_err(|_| {
                        PrismError::Parse {
                            platform: "protobuf".to_string(),
                            message: "length overflow".to_string(),
                        }
                    })?;
                    let end = pos.checked_add(len).ok_or_else(|| PrismError::Parse {
                        platform: "protobuf".to_string(),
                        message: "length overflow".to_string(),
                    })?;
                    let slice = data.get(pos..end).ok_or_else(|| PrismError::Parse {
                        platform: "protobuf".to_string(),
                        message: "truncated length-delimited field".to_string(),
                    })?;
                    pos = end;
                    fields.push(ProtoField {
                        number,
                        val: ProtoVal::Bytes(slice),
                    });
                }
                WIRE_START_GROUP | WIRE_END_GROUP => {}
                WIRE_FIXED32 => {
                    if pos.saturating_add(4) > data.len() {
                        return Err(PrismError::Parse {
                            platform: "protobuf".to_string(),
                            message: "truncated fixed32".to_string(),
                        });
                    }
                    pos += 4;
                }
                other => {
                    return Err(PrismError::Parse {
                        platform: "protobuf".to_string(),
                        message: format!("unsupported wire type {other}"),
                    });
                }
            }
        }
        Ok(Self { fields })
    }

    pub fn uint(&self, field: u32) -> Option<u64> {
        self.fields.iter().rev().find_map(|f| {
            if f.number == field {
                if let ProtoVal::Varint(v) = f.val {
                    return Some(v);
                }
            }
            None
        })
    }

    pub fn bytes(&self, field: u32) -> Option<&'a [u8]> {
        self.fields.iter().rev().find_map(|f| {
            if f.number == field {
                if let ProtoVal::Bytes(b) = f.val {
                    return Some(b);
                }
            }
            None
        })
    }

    pub fn string(&self, field: u32) -> Option<String> {
        self.bytes(field)
            .map(|b| String::from_utf8_lossy(b).into_owned())
    }

    pub fn message(&self, field: u32) -> Option<ProtoMsg<'a>> {
        self.bytes(field).and_then(|b| ProtoMsg::decode(b).ok())
    }

    pub fn all_bytes(&self, field: u32) -> Vec<&'a [u8]> {
        self.fields
            .iter()
            .filter_map(|f| {
                if f.number == field {
                    if let ProtoVal::Bytes(b) = f.val {
                        return Some(b);
                    }
                }
                None
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Bounded MessagePack Subset (CC Live)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum MsgPack {
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    Str(String),
    Bin(Vec<u8>),
    Arr(Vec<MsgPack>),
    Map(Vec<(MsgPack, MsgPack)>),
}

impl MsgPack {
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            Self::Uint(n) => i64::try_from(*n).ok(),
            Self::Str(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn to_lossy_string(&self) -> String {
        match self {
            Self::Str(s) => s.clone(),
            Self::Int(n) => n.to_string(),
            Self::Uint(n) => n.to_string(),
            _ => String::new(),
        }
    }

    pub fn get_str(&self, key: &str) -> Option<&MsgPack> {
        match self {
            Self::Map(entries) => entries.iter().find_map(|(k, v)| match k {
                Self::Str(s) if s == key => Some(v),
                _ => None,
            }),
            _ => None,
        }
    }

    pub fn get_int(&self, key: i64) -> Option<&MsgPack> {
        match self {
            Self::Map(entries) => entries.iter().find_map(|(k, v)| match k {
                Self::Int(n) if *n == key => Some(v),
                Self::Uint(n) if i64::try_from(*n).ok() == Some(key) => Some(v),
                _ => None,
            }),
            _ => None,
        }
    }

    pub fn encode(&self) -> PrismResult<Vec<u8>> {
        let mut out = Vec::new();
        self.encode_into(&mut out, 0)?;
        Ok(out)
    }

    fn encode_into(&self, out: &mut Vec<u8>, depth: usize) -> PrismResult<()> {
        if depth > 16 {
            return Err(PrismError::Parse {
                platform: "msgpack".to_string(),
                message: "nesting exceeded".to_string(),
            });
        }
        match self {
            Self::Null => out.push(0xc0),
            Self::Bool(false) => out.push(0xc2),
            Self::Bool(true) => out.push(0xc3),
            Self::Int(v) => {
                if *v >= 0 && *v < 128 {
                    out.push(*v as u8);
                } else if *v >= -32 && *v < 0 {
                    out.push((*v as i8) as u8);
                } else if *v >= 0 && *v <= 0xff {
                    out.push(0xcc);
                    out.push(*v as u8);
                } else if *v >= 0 && *v <= 0xffff {
                    out.push(0xcd);
                    out.extend_from_slice(&(*v as u16).to_be_bytes());
                } else if *v >= 0 && *v <= i64::from(u32::MAX) {
                    out.push(0xce);
                    out.extend_from_slice(&(*v as u32).to_be_bytes());
                } else {
                    out.push(0xd3);
                    out.extend_from_slice(&v.to_be_bytes());
                }
            }
            Self::Uint(v) => {
                if *v < 128 {
                    out.push(*v as u8);
                } else if *v <= 0xff {
                    out.push(0xcc);
                    out.push(*v as u8);
                } else if *v <= 0xffff {
                    out.push(0xcd);
                    out.extend_from_slice(&(*v as u16).to_be_bytes());
                } else if *v <= u64::from(u32::MAX) {
                    out.push(0xce);
                    out.extend_from_slice(&(*v as u32).to_be_bytes());
                } else {
                    out.push(0xcf);
                    out.extend_from_slice(&v.to_be_bytes());
                }
            }
            Self::Float(f) => {
                out.push(0xcb);
                out.extend_from_slice(&f.to_be_bytes());
            }
            Self::Str(s) => {
                let b = s.as_bytes();
                let n = b.len();
                if n > 65535 {
                    return Err(PrismError::Parse {
                        platform: "msgpack".to_string(),
                        message: "string too long".to_string(),
                    });
                }
                if n < 32 {
                    out.push(0xa0 | (n as u8));
                } else if n <= 255 {
                    out.push(0xd9);
                    out.push(n as u8);
                } else {
                    out.push(0xda);
                    out.extend_from_slice(&(n as u16).to_be_bytes());
                }
                out.extend_from_slice(b);
            }
            Self::Bin(b) => {
                let n = b.len();
                if n > 65535 {
                    return Err(PrismError::Parse {
                        platform: "msgpack".to_string(),
                        message: "binary too long".to_string(),
                    });
                }
                if n <= 255 {
                    out.push(0xc4);
                    out.push(n as u8);
                } else {
                    out.push(0xc5);
                    out.extend_from_slice(&(n as u16).to_be_bytes());
                }
                out.extend_from_slice(b);
            }
            Self::Arr(items) => {
                let n = items.len();
                if n < 16 {
                    out.push(0x90 | (n as u8));
                } else if n <= 4096 {
                    out.push(0xdc);
                    out.extend_from_slice(&(n as u16).to_be_bytes());
                } else {
                    return Err(PrismError::Parse {
                        platform: "msgpack".to_string(),
                        message: "array too large".to_string(),
                    });
                }
                for it in items {
                    it.encode_into(out, depth + 1)?;
                }
            }
            Self::Map(entries) => {
                let n = entries.len();
                if n < 16 {
                    out.push(0x80 | (n as u8));
                } else if n <= 4096 {
                    out.push(0xde);
                    out.extend_from_slice(&(n as u16).to_be_bytes());
                } else {
                    return Err(PrismError::Parse {
                        platform: "msgpack".to_string(),
                        message: "map too large".to_string(),
                    });
                }
                for (k, v) in entries {
                    k.encode_into(out, depth + 1)?;
                    v.encode_into(out, depth + 1)?;
                }
            }
        }
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> PrismResult<Self> {
        if bytes.len() > 1024 * 1024 {
            return Err(PrismError::Parse {
                platform: "msgpack".to_string(),
                message: "payload exceeds 1 MiB".to_string(),
            });
        }
        let mut reader = MsgPackReader {
            bytes,
            at: 0,
            nodes: 0,
        };
        let val = reader.read(0)?;
        if reader.at != bytes.len() {
            return Err(PrismError::Parse {
                platform: "msgpack".to_string(),
                message: "trailing bytes".to_string(),
            });
        }
        Ok(val)
    }

    pub fn from_btree(map: BTreeMap<&str, MsgPack>) -> Self {
        Self::Map(
            map.into_iter()
                .map(|(k, v)| (Self::Str(k.to_string()), v))
                .collect(),
        )
    }
}

struct MsgPackReader<'a> {
    bytes: &'a [u8],
    at: usize,
    nodes: usize,
}

impl<'a> MsgPackReader<'a> {
    fn take(&mut self, n: usize) -> PrismResult<&'a [u8]> {
        let end = self.at.checked_add(n).ok_or_else(|| PrismError::Parse {
            platform: "msgpack".to_string(),
            message: "length overflow".to_string(),
        })?;
        let slice = self
            .bytes
            .get(self.at..end)
            .ok_or_else(|| PrismError::Parse {
                platform: "msgpack".to_string(),
                message: "truncated".to_string(),
            })?;
        self.at = end;
        Ok(slice)
    }

    fn u8(&mut self) -> PrismResult<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> PrismResult<u16> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> PrismResult<u32> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> PrismResult<u64> {
        let b = self.take(8)?;
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_str(&mut self, n: usize) -> PrismResult<MsgPack> {
        if n > 65535 {
            return Err(PrismError::Parse {
                platform: "msgpack".to_string(),
                message: "string too large".to_string(),
            });
        }
        let s = std::str::from_utf8(self.take(n)?).map_err(|e| PrismError::Parse {
            platform: "msgpack".to_string(),
            message: format!("invalid utf-8: {e}"),
        })?;
        Ok(MsgPack::Str(s.to_string()))
    }

    fn read_bin(&mut self, n: usize) -> PrismResult<MsgPack> {
        if n > 65535 {
            return Err(PrismError::Parse {
                platform: "msgpack".to_string(),
                message: "binary too large".to_string(),
            });
        }
        Ok(MsgPack::Bin(self.take(n)?.to_vec()))
    }

    fn read_arr(&mut self, n: usize, depth: usize) -> PrismResult<MsgPack> {
        if n > 4096 {
            return Err(PrismError::Parse {
                platform: "msgpack".to_string(),
                message: "array too large".to_string(),
            });
        }
        let mut out = Vec::with_capacity(n.min(64));
        for _ in 0..n {
            out.push(self.read(depth + 1)?);
        }
        Ok(MsgPack::Arr(out))
    }

    fn read_map(&mut self, n: usize, depth: usize) -> PrismResult<MsgPack> {
        if n > 4096 {
            return Err(PrismError::Parse {
                platform: "msgpack".to_string(),
                message: "map too large".to_string(),
            });
        }
        let mut out = Vec::with_capacity(n.min(64));
        for _ in 0..n {
            let k = self.read(depth + 1)?;
            let v = self.read(depth + 1)?;
            out.push((k, v));
        }
        Ok(MsgPack::Map(out))
    }

    fn read(&mut self, depth: usize) -> PrismResult<MsgPack> {
        self.nodes += 1;
        if depth > 16 || self.nodes > 20_000 {
            return Err(PrismError::Parse {
                platform: "msgpack".to_string(),
                message: "complexity limit exceeded".to_string(),
            });
        }
        let tag = self.u8()?;
        match tag {
            0x00..=0x7f => Ok(MsgPack::Int(i64::from(tag))),
            0x80..=0x8f => self.read_map(usize::from(tag & 0x0f), depth),
            0x90..=0x9f => self.read_arr(usize::from(tag & 0x0f), depth),
            0xa0..=0xbf => self.read_str(usize::from(tag & 0x1f)),
            0xe0..=0xff => Ok(MsgPack::Int(i64::from(tag as i8))),
            0xc0 => Ok(MsgPack::Null),
            0xc2 => Ok(MsgPack::Bool(false)),
            0xc3 => Ok(MsgPack::Bool(true)),
            0xc4 => {
                let n = usize::from(self.u8()?);
                self.read_bin(n)
            }
            0xc5 => {
                let n = usize::from(self.u16()?);
                self.read_bin(n)
            }
            0xc6 => {
                let n = usize::try_from(self.u32()?).map_err(|_| PrismError::Parse {
                    platform: "msgpack".to_string(),
                    message: "bin len overflow".to_string(),
                })?;
                self.read_bin(n)
            }
            0xca => {
                let b = self.take(4)?;
                let f = f32::from_be_bytes([b[0], b[1], b[2], b[3]]);
                Ok(MsgPack::Float(f64::from(f)))
            }
            0xcb => {
                let b = self.take(8)?;
                let f = f64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
                Ok(MsgPack::Float(f))
            }
            0xcc => Ok(MsgPack::Uint(u64::from(self.u8()?))),
            0xcd => Ok(MsgPack::Uint(u64::from(self.u16()?))),
            0xce => Ok(MsgPack::Uint(u64::from(self.u32()?))),
            0xcf => Ok(MsgPack::Uint(self.u64()?)),
            0xd0 => Ok(MsgPack::Int(i64::from(self.u8()? as i8))),
            0xd1 => Ok(MsgPack::Int(i64::from(self.u16()? as i16))),
            0xd2 => Ok(MsgPack::Int(i64::from(self.u32()? as i32))),
            0xd3 => Ok(MsgPack::Int(self.u64()? as i64)),
            0xd9 => {
                let n = usize::from(self.u8()?);
                self.read_str(n)
            }
            0xda => {
                let n = usize::from(self.u16()?);
                self.read_str(n)
            }
            0xdb => {
                let n = usize::try_from(self.u32()?).map_err(|_| PrismError::Parse {
                    platform: "msgpack".to_string(),
                    message: "str len overflow".to_string(),
                })?;
                self.read_str(n)
            }
            0xdc => {
                let n = usize::from(self.u16()?);
                self.read_arr(n, depth)
            }
            0xdd => {
                let n = usize::try_from(self.u32()?).map_err(|_| PrismError::Parse {
                    platform: "msgpack".to_string(),
                    message: "arr len overflow".to_string(),
                })?;
                self.read_arr(n, depth)
            }
            0xde => {
                let n = usize::from(self.u16()?);
                self.read_map(n, depth)
            }
            0xdf => {
                let n = usize::try_from(self.u32()?).map_err(|_| PrismError::Parse {
                    platform: "msgpack".to_string(),
                    message: "map len overflow".to_string(),
                })?;
                self.read_map(n, depth)
            }
            other => Err(PrismError::Parse {
                platform: "msgpack".to_string(),
                message: format!("unsupported tag 0x{other:02x}"),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_protobuf_msgpack_and_aes() {
        let mut pw = ProtoWriter::new();
        pw.write_varint(1, 42);
        pw.write_string(2, "hello");
        let bytes = pw.into_bytes();
        let msg = ProtoMsg::decode(&bytes).unwrap();
        assert_eq!(msg.uint(1), Some(42));
        assert_eq!(msg.string(2).as_deref(), Some("hello"));

        let mp = MsgPack::Map(vec![
            (MsgPack::Str("roomId".to_string()), MsgPack::Int(12345)),
            (MsgPack::Int(4), MsgPack::Str("你好".to_string())),
        ]);
        let enc = mp.encode().unwrap();
        let dec = MsgPack::decode(&enc).unwrap();
        assert_eq!(dec.get_str("roomId").and_then(MsgPack::as_i64), Some(12345));
        assert_eq!(dec.get_int(4).and_then(MsgPack::as_str), Some("你好"));

        let key = [1u8; 16];
        let iv = [2u8; 16];
        let ct = aes128_cbc_encrypt(b"secret payload", &key, &iv).unwrap();
        assert_eq!(
            aes128_cbc_decrypt(&ct, &key, &iv).unwrap(),
            b"secret payload"
        );
        assert_eq!(decode_entities("&lt;hi&gt; &#x4e2d;"), "<hi> 中");
    }
}
