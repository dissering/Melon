//! APK Signature Scheme v2/v3 verification: locate the signing block,
//! parse signers, verify the signed-data signature (RSA PKCS#1 v1.5 /
//! PSS via a local big-integer implementation) and the chunked content
//! digest, and return signer certificate SHA-256 fingerprints. Rust
//! port of src/update/apk_signature.cc (OpenSSL and mmap replaced by
//! sha2, DER/SPKI parsing, and in-memory file bytes).

use serde_json::json;
use sha2::{Digest, Sha256, Sha512};
use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::os::raw::c_char;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const ZIP_EOCD_SIGNATURE: u32 = 0x0605_4b50;
const V2_BLOCK_ID: u32 = 0x7109_871a;
const V3_BLOCK_ID: u32 = 0xf053_68c0;
const V31_BLOCK_ID: u32 = 0x1b93_ad61;
const CHUNK_BYTES: usize = 1024 * 1024;
const SIGNING_MAGIC: &[u8; 16] = b"APK Sig Block 42";

const O_NOFOLLOW: i32 = 0o400000;
const O_CLOEXEC: i32 = 0o2000000;

fn u32le(data: &[u8]) -> u32 {
    u32::from_le_bytes([data[0], data[1], data[2], data[3]])
}
fn u64le(data: &[u8]) -> u64 {
    u64::from_le_bytes([
        data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
    ])
}
fn put_u32(value: u32, out: &mut [u8]) {
    out[0..4].copy_from_slice(&value.to_le_bytes());
}

fn format_hex(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(data.len() * 2);
    for &byte in data {
        hex.push(HEX[(byte >> 4) as usize & 0xf] as char);
        hex.push(HEX[byte as usize & 0xf] as char);
    }
    hex
}

struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data, position: 0 }
    }
    fn remaining(&self) -> usize {
        self.data.len() - self.position
    }
    fn u32_value(&mut self) -> Option<u32> {
        if self.remaining() < 4 {
            return None;
        }
        let value = u32le(&self.data[self.position..]);
        self.position += 4;
        Some(value)
    }
    fn length_prefixed(&mut self) -> Option<&'a [u8]> {
        let size = self.u32_value()? as usize;
        if size > self.remaining() {
            return None;
        }
        let slice = &self.data[self.position..self.position + size];
        self.position += size;
        Some(slice)
    }
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(_) => {
            return Err("cannot open APK for signature verification".to_string())
        }
    };
    let meta = match file.metadata() {
        Ok(m) => m,
        Err(_) => return Err("APK is not a bounded regular file".to_string()),
    };
    if !meta.is_file() || meta.len() < 32 {
        return Err("APK is not a bounded regular file".to_string());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    match file.read_to_end(&mut bytes) {
        Ok(_) => {}
        Err(_) => {
            return Err("cannot map APK for signature verification".to_string())
        }
    }
    Ok(bytes)
}

fn find_eocd(bytes: &[u8]) -> Result<usize, String> {
    let minimum = if bytes.len() > 65557 {
        bytes.len() - 65557
    } else {
        0
    };
    let mut position = bytes.len() - 22;
    loop {
        if u32le(&bytes[position..]) == ZIP_EOCD_SIGNATURE {
            let comment =
                u16::from_le_bytes([bytes[position + 20], bytes[position + 21]]) as usize;
            if position + 22 + comment == bytes.len() {
                return Ok(position);
            }
        }
        if position == minimum {
            break;
        }
        position -= 1;
    }
    Err("APK has no valid ZIP end record".to_string())
}

#[derive(Clone, Copy, Default)]
struct SigningBlock {
    v2: Option<(usize, usize)>,
    v3: Option<(usize, usize)>,
    v31: Option<(usize, usize)>,
    begin: usize,
    central_directory: usize,
    eocd: usize,
}

fn parse_signing_block(bytes: &[u8]) -> Result<SigningBlock, String> {
    let mut block = SigningBlock::default();
    block.eocd = find_eocd(bytes)?;
    block.central_directory = u32le(&bytes[block.eocd + 16..]) as usize;
    if block.central_directory < 32
        || block.central_directory > block.eocd
        || &bytes[block.central_directory - 16..block.central_directory]
            != SIGNING_MAGIC.as_slice()
    {
        return Err("APK has no Signature Scheme v2/v3 block".to_string());
    }
    let footer_size = u64le(&bytes[block.central_directory - 24..]);
    if footer_size < 24
        || footer_size > (block.central_directory - 8) as u64
    {
        return Err("APK signing block size is invalid".to_string());
    }
    let total_size = footer_size as usize + 8;
    block.begin = block.central_directory - total_size;
    if u64le(&bytes[block.begin..]) != footer_size {
        return Err("APK signing block size headers disagree".to_string());
    }
    let mut cursor = block.begin + 8;
    let pairs_end = block.central_directory - 24;
    while cursor < pairs_end {
        if pairs_end - cursor < 12 {
            return Err("APK signing block pair is truncated".to_string());
        }
        let pair_size = u64le(&bytes[cursor..]);
        cursor += 8;
        if pair_size < 4 || pair_size > (pairs_end - cursor) as u64 {
            return Err("APK signing block pair has an invalid size".to_string());
        }
        let id = u32le(&bytes[cursor..]);
        let value = (cursor + 4, (pair_size - 4) as usize);
        let selected = if id == V2_BLOCK_ID {
            &mut block.v2
        } else if id == V3_BLOCK_ID {
            &mut block.v3
        } else if id == V31_BLOCK_ID {
            &mut block.v31
        } else {
            &mut None::<(usize, usize)>
        };
        if id == V2_BLOCK_ID || id == V3_BLOCK_ID || id == V31_BLOCK_ID {
            if selected.is_some() {
                return Err("APK contains a duplicate signature scheme block".to_string());
            }
            *selected = Some(value);
        }
        cursor += pair_size as usize;
    }
    if cursor != pairs_end || (block.v2.is_none() && block.v3.is_none() && block.v31.is_none()) {
        return Err("APK has no supported signing scheme".to_string());
    }
    Ok(block)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DigestKind {
    Sha256,
    Sha512,
}

impl DigestKind {
    fn size(&self) -> usize {
        match self {
            DigestKind::Sha256 => 32,
            DigestKind::Sha512 => 64,
        }
    }
    fn digest_parts(&self, parts: &[&[u8]]) -> Vec<u8> {
        match self {
            DigestKind::Sha256 => {
                let mut hasher = Sha256::new();
                for part in parts {
                    hasher.update(part);
                }
                hasher.finalize().to_vec()
            }
            DigestKind::Sha512 => {
                let mut hasher = Sha512::new();
                for part in parts {
                    hasher.update(part);
                }
                hasher.finalize().to_vec()
            }
        }
    }
    fn digest_info_prefix(&self) -> &'static [u8] {
        match self {
            DigestKind::Sha256 => &[
                0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03,
                0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20,
            ],
            DigestKind::Sha512 => &[
                0x30, 0x51, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03,
                0x04, 0x02, 0x03, 0x05, 0x00, 0x04, 0x40,
            ],
        }
    }
}

#[derive(Clone, Copy)]
struct SignatureAlgorithm {
    id: u32,
    digest: DigestKind,
    pss: bool,
}

fn supported_algorithm(id: u32) -> Option<SignatureAlgorithm> {
    let (digest, pss) = match id {
        0x0101 => (DigestKind::Sha256, true),
        0x0102 => (DigestKind::Sha512, true),
        0x0103 => (DigestKind::Sha256, false),
        0x0104 => (DigestKind::Sha512, false),
        0x0201 => (DigestKind::Sha256, false),
        0x0202 => (DigestKind::Sha512, false),
        0x0301 => (DigestKind::Sha256, false),
        _ => return None,
    };
    Some(SignatureAlgorithm { id, digest, pss })
}

struct IdBytes<'a> {
    id: u32,
    bytes: &'a [u8],
}

fn parse_id_sequence(
    sequence: &[u8],
) -> Result<Vec<IdBytes<'_>>, String> {
    let mut records = Reader::new(sequence);
    let mut values = Vec::new();
    while records.remaining() > 0 {
        let Some(record) = records.length_prefixed() else {
            return Err("APK signer record is malformed".to_string());
        };
        let mut fields = Reader::new(record);
        let (Some(id), Some(bytes)) =
            (fields.u32_value(), fields.length_prefixed())
        else {
            return Err("APK signer algorithm record is malformed".to_string());
        };
        if fields.remaining() != 0 {
            return Err("APK signer algorithm record is malformed".to_string());
        }
        values.push(IdBytes { id, bytes });
    }
    if values.is_empty() {
        // The C++ reports failure here with no message set.
        return Err(String::new());
    }
    Ok(values)
}

fn compute_content_digest(
    bytes: &[u8],
    block: &SigningBlock,
    digest: DigestKind,
) -> Result<Vec<u8>, String> {
    let mut patched_eocd = bytes[block.eocd..].to_vec();
    if patched_eocd.len() < 20 || block.begin > 0xffff_ffff {
        return Err("APK is too large for Signature Scheme v2/v3".to_string());
    }
    put_u32(block.begin as u32, &mut patched_eocd[16..]);
    let sections: [(&[u8], usize, usize); 3] = [
        (bytes, 0, block.begin),
        (bytes, block.central_directory, block.eocd - block.central_directory),
        (&[], 0, 0), // placeholder replaced below
    ];
    let mut section_slices: Vec<&[u8]> = vec![
        &bytes[sections[0].1..sections[0].1 + sections[0].2],
        &bytes[sections[1].1..sections[1].1 + sections[1].2],
    ];
    section_slices.push(&patched_eocd);
    let mut chunk_count: usize = 0;
    for section in &section_slices {
        chunk_count += (section.len() + CHUNK_BYTES - 1) / CHUNK_BYTES;
    }
    if chunk_count == 0 || chunk_count > 0xffff_ffff {
        return Err("APK content chunk count is invalid".to_string());
    }
    let mut chunk_digests: Vec<u8> = Vec::new();
    for section in &section_slices {
        let mut offset = 0usize;
        while offset < section.len() {
            let take = CHUNK_BYTES.min(section.len() - offset);
            let mut prefix = [0u8; 5];
            prefix[0] = 0xa5;
            put_u32(take as u32, &mut prefix[1..]);
            let chunk = digest.digest_parts(&[&prefix, &section[offset..offset + take]]);
            chunk_digests.extend_from_slice(&chunk);
            offset += take;
        }
    }
    let mut prefix = [0u8; 5];
    prefix[0] = 0x5a;
    put_u32(chunk_count as u32, &mut prefix[1..]);
    Ok(digest.digest_parts(&[&prefix, &chunk_digests]))
}

// ------------------------------------------------------------------ DER --

/// Minimal strict DER TLV reader over a slice starting at a TLV:
/// returns (content, total_len).
fn der_read(data: &[u8], expected_tag: u8) -> Option<(&[u8], usize)> {
    if data.len() < 2 || data[0] != expected_tag {
        return None;
    }
    let first = data[1];
    let (len, header) = if first & 0x80 == 0 {
        (first as usize, 2usize)
    } else {
        let count = (first & 0x7f) as usize;
        if count == 0 || count > 4 || data.len() < 2 + count {
            return None;
        }
        let mut len = 0usize;
        for i in 0..count {
            len = (len << 8) | data[2 + i] as usize;
        }
        (len, 2 + count)
    };
    if data.len() < header + len {
        return None;
    }
    Some((&data[header..header + len], header + len))
}

/// Children of a constructed value as (full_tlv, content) pairs.
fn der_children(content: &[u8]) -> Option<Vec<(&[u8], &[u8])>> {
    let mut children = Vec::new();
    let mut rest = content;
    while !rest.is_empty() {
        let tag = rest[0];
        let (child, total) = der_read(rest, tag)?;
        children.push((&rest[..total], child));
        rest = &rest[total..];
    }
    Some(children)
}

#[derive(Clone, Debug)]
struct RsaPublicKey {
    modulus: Vec<u8>,   // magnitude bytes, no leading zero
    exponent: Vec<u8>,  // magnitude bytes, no leading zero
}

#[derive(Clone, Debug)]
enum Spki {
    Rsa(RsaPublicKey),
    NonRsa,
}

const RSA_ENCRYPTION_OID: &[u8] = &[
    0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01,
];

fn integer_magnitude(content: &[u8]) -> Option<Vec<u8>> {
    if content.is_empty() {
        return None;
    }
    // DER INTEGER for RSA keys is non-negative; strip one 0x00 pad.
    let mut start = 0;
    if content.len() > 1 && content[0] == 0 && content[1] & 0x80 != 0 {
        start = 1;
    }
    let magnitude = &content[start..];
    if magnitude.is_empty() || magnitude[0] == 0 {
        // A lone 0x00 means zero; RSA keys never are, but stay permissive
        // about exactly one stripped pad.
        if !(magnitude.len() == 1 && magnitude[0] == 0) && magnitude[0] == 0 {
            return None;
        }
    }
    Some(magnitude.to_vec())
}

fn parse_spki(der: &[u8]) -> Option<Spki> {
    let (content, total) = der_read(der, 0x30)?;
    if total != der.len() {
        return None;
    }
    let parts = der_children(content)?;
    if parts.len() != 2 {
        return None;
    }
    let alg_children = der_children(parts[0].1)?;
    if alg_children.is_empty() {
        return None;
    }
    let bit_string = parts[1].1;
    // parts[1] must be a BIT STRING: its full TLV starts with 0x03.
    if parts[1].0.first() != Some(&0x03) {
        return None;
    }
    if bit_string.is_empty() || bit_string[0] != 0 {
        return None;
    }
    let oid = alg_children[0].1;
    if oid != RSA_ENCRYPTION_OID {
        return Some(Spki::NonRsa);
    }
    let key_der = &bit_string[1..];
    let (rsacontent, total) = der_read(key_der, 0x30)?;
    if total != key_der.len() {
        return None;
    }
    let ints = der_children(rsacontent)?;
    if ints.len() != 2 {
        return None;
    }
    if ints[0].0.first() != Some(&0x02) || ints[1].0.first() != Some(&0x02) {
        return None;
    }
    Some(Spki::Rsa(RsaPublicKey {
        modulus: integer_magnitude(ints[0].1)?,
        exponent: integer_magnitude(ints[1].1)?,
    }))
}

/// Extract the subjectPublicKeyInfo content's raw SPKI DER from an X.509
/// certificate, requiring exact structural consumption like d2i_X509.
fn certificate_spki(cert_der: &[u8]) -> Option<Vec<u8>> {
    let (content, total) = der_read(cert_der, 0x30)?;
    if total != cert_der.len() {
        return None;
    }
    let content_start = content.as_ptr() as usize - cert_der.as_ptr() as usize;
    // First child must be the TBSCertificate SEQUENCE.
    let (tbs_content, tbs_total) = der_read(&cert_der[content_start..], 0x30)?;
    let tbs_content_start =
        content_start + (tbs_total - tbs_content.len());
    let mut fields: Vec<(usize, usize, u8)> = Vec::new(); // (start,total,tag)
    let mut pos = tbs_content_start;
    let tbs_end = tbs_content_start + tbs_content.len();
    while pos < tbs_end {
        let tag = cert_der[pos];
        let (_, len) = der_read(&cert_der[pos..tbs_end], tag)?;
        fields.push((pos, len, tag));
        pos += len;
    }
    if pos != tbs_end {
        return None;
    }
    let mut index = 0;
    if !fields.is_empty() && fields[0].2 == 0xa0 {
        index = 1;
    }
    // serial, signature, issuer, validity, subject, spki
    if fields.len() < index + 6 {
        return None;
    }
    let (spki_start, spki_len, spki_tag) = fields[index + 5];
    if spki_tag != 0x30 {
        return None;
    }
    Some(cert_der[spki_start..spki_start + spki_len].to_vec())
}

// ------------------------------------------------------------- RSA math --
// Little-endian u32 limbs.

fn limbs_from_be(bytes: &[u8]) -> Vec<u32> {
    let mut limbs = vec![0u32; (bytes.len() + 3) / 4];
    for (i, limb) in limbs.iter_mut().enumerate() {
        let mut value = 0u32;
        for j in 0..4 {
            let pos = bytes.len().saturating_sub(1 + i * 4 + j);
            if pos < bytes.len() {
                value |= (bytes[pos] as u32) << (8 * j);
            }
        }
        *limb = value;
    }
    while limbs.len() > 1 && *limbs.last().unwrap() == 0 {
        limbs.pop();
    }
    limbs
}

fn limbs_to_be(limbs: &[u32], out_len: usize) -> Vec<u8> {
    let mut out = vec![0u8; out_len];
    for (i, limb) in limbs.iter().enumerate() {
        for j in 0..4 {
            let byte_index = i * 4 + j;
            if byte_index < out_len {
                let from_right = out_len - 1 - byte_index;
                out[from_right] = (limb >> (8 * j)) as u8;
            }
        }
    }
    out
}

fn cmp_limbs(a: &[u32], b: &[u32]) -> std::cmp::Ordering {
    let max = a.len().max(b.len());
    for i in (0..max).rev() {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        match av.cmp(&bv) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    std::cmp::Ordering::Equal
}

fn sub_limbs(a: &mut [u32], b: &[u32]) {
    let mut borrow: i64 = 0;
    for i in 0..a.len() {
        let bv = b.get(i).copied().unwrap_or(0) as i64;
        let diff = a[i] as i64 - bv - borrow;
        if diff < 0 {
            a[i] = (diff + (1i64 << 32)) as u32;
            borrow = 1;
        } else {
            a[i] = diff as u32;
            borrow = 0;
        }
    }
}

fn mul_limbs(a: &[u32], b: &[u32]) -> Vec<u32> {
    if a.iter().all(|x| *x == 0) || b.iter().all(|x| *x == 0) {
        return vec![0];
    }
    let mut out = vec![0u32; a.len() + b.len() + 1];
    for (i, av) in a.iter().enumerate() {
        let mut carry: u64 = 0;
        for (j, bv) in b.iter().enumerate() {
            let current = out[i + j] as u64 + (*av as u64) * (*bv as u64) + carry;
            out[i + j] = current as u32;
            carry = current >> 32;
        }
        let mut k = i + b.len();
        while carry > 0 {
            let current = out[k] as u64 + carry;
            out[k] = current as u32;
            carry = current >> 32;
            k += 1;
        }
    }
    while out.len() > 1 && *out.last().unwrap() == 0 {
        out.pop();
    }
    out
}

/// Modular reduction by bitwise long division (operands are at most a
/// few thousand bits and exponents are small in practice).
fn mod_reduce(mut value: Vec<u32>, modulus: &[u32]) -> Vec<u32> {
    let top_bit = |limbs: &[u32]| -> i64 {
        for i in (0..limbs.len()).rev() {
            if limbs[i] != 0 {
                return (i as i64) * 32 + (31 - limbs[i].leading_zeros() as i64);
            }
        }
        -1
    };
    let mod_bits = top_bit(modulus);
    let mut remainder = vec![0u32; modulus.len() + 1];
    let value_bits = top_bit(&value);
    for bit in (0..=value_bits).rev() {
        // remainder <<= 1
        let mut carry = 0u32;
        for limb in remainder.iter_mut() {
            let new_carry = *limb >> 31;
            *limb = (*limb << 1) | carry;
            carry = new_carry;
        }
        // bring in the next bit of value
        let limb_index = (bit / 32) as usize;
        let bit_value = if limb_index < value.len() {
            (value[limb_index] >> (bit % 32)) & 1
        } else {
            0
        };
        remainder[0] |= bit_value;
        if cmp_limbs(&remainder, modulus) != std::cmp::Ordering::Less {
            sub_limbs(&mut remainder, modulus);
        }
        let _ = &mut value;
        let _ = mod_bits;
    }
    while remainder.len() > 1 && *remainder.last().unwrap() == 0 {
        remainder.pop();
    }
    remainder
}

fn modmul(a: &[u32], b: &[u32], modulus: &[u32]) -> Vec<u32> {
    mod_reduce(mul_limbs(a, b), modulus)
}

fn modpow(base_bytes: &[u8], exponent: &[u8], modulus_bytes: &[u8]) -> Vec<u8> {
    let modulus = limbs_from_be(modulus_bytes);
    let base_full = limbs_from_be(base_bytes);
    let base = mod_reduce(base_full, &modulus);
    let mut result: Vec<u32> = vec![1];
    // Square-and-multiply over exponent bits, MSB first.
    let exp_bits = exponent.len() * 8;
    for i in 0..exp_bits {
        let byte = exponent[i / 8];
        let bit = (byte >> (7 - (i % 8))) & 1;
        result = modmul(&result, &result, &modulus);
        if bit == 1 {
            result = modmul(&result, &base, &modulus);
        }
    }
    limbs_to_be(&result, modulus_bytes.len())
}

fn mgf1(seed: &[u8], length: usize, digest: DigestKind) -> Vec<u8> {
    let mut out = Vec::with_capacity(length);
    let mut counter: u32 = 0;
    while out.len() < length {
        let mut hasher_input = seed.to_vec();
        hasher_input.extend_from_slice(&counter.to_be_bytes());
        out.extend_from_slice(&digest.digest_parts(&[&hasher_input]));
        counter += 1;
    }
    out.truncate(length);
    out
}

fn rsa_verify(
    key: &RsaPublicKey,
    algorithm: &SignatureAlgorithm,
    signed_data: &[u8],
    signature: &[u8],
) -> bool {
    let modulus = &key.modulus;
    let k = modulus.len();
    if signature.len() != k || k == 0 {
        return false;
    }
    // Signature representative must be < modulus.
    if signature > modulus.as_slice() {
        return false;
    }
    let em = modpow(signature, &key.exponent, modulus);
    let hash = algorithm.digest.digest_parts(&[signed_data]);
    if algorithm.pss {
        // EMSA-PSS with salt length fixed to the digest size.
        let hlen = algorithm.digest.size();
        let salt_len = hlen;
        let mod_bits = (k - 1) * 8 + (8 - modulus[0].leading_zeros() as usize);
        let em_bits = mod_bits - 1;
        let em_len = (em_bits + 7) / 8;
        if em_len != k || em_len < hlen + salt_len + 2 {
            return false;
        }
        if em[em_len - 1] != 0xbc {
            return false;
        }
        let db_len = em_len - hlen - 1;
        let masked_db = &em[..db_len];
        let h = &em[db_len..db_len + hlen];
        let zero_bits = 8 * em_len - em_bits;
        if zero_bits > 0 && masked_db[0] >> (8 - zero_bits) != 0 {
            return false;
        }
        let mask = mgf1(h, db_len, algorithm.digest);
        let mut db: Vec<u8> = masked_db
            .iter()
            .zip(mask.iter())
            .map(|(a, b)| a ^ b)
            .collect();
        if zero_bits > 0 {
            db[0] &= 0xff >> zero_bits;
        }
        let mut index = 0;
        while index < db.len() && db[index] == 0 {
            index += 1;
        }
        if index >= db.len() || db[index] != 0x01 {
            return false;
        }
        let salt = &db[index + 1..];
        if salt.len() != salt_len {
            return false;
        }
        let mut m_prime: Vec<u8> = vec![0u8; 8];
        m_prime.extend_from_slice(&hash);
        m_prime.extend_from_slice(salt);
        let h_prime = algorithm.digest.digest_parts(&[&m_prime]);
        h_prime == h
    } else {
        // PKCS#1 v1.5 encoded message comparison.
        let prefix = algorithm.digest.digest_info_prefix();
        let t_len = prefix.len() + hash.len();
        if k < t_len + 11 {
            return false;
        }
        let mut expected: Vec<u8> = Vec::with_capacity(k);
        expected.push(0x00);
        expected.push(0x01);
        expected.extend(std::iter::repeat(0xff).take(k - t_len - 3));
        expected.push(0x00);
        expected.extend_from_slice(prefix);
        expected.extend_from_slice(&hash);
        em == expected
    }
}

fn verify_signed_data(
    signed_data: &[u8],
    signature: &[u8],
    algorithm: &SignatureAlgorithm,
    spki: &Spki,
) -> Result<(), String> {
    let Spki::Rsa(key) = spki else {
        return Err("APK signer signature verification failed".to_string());
    };
    if rsa_verify(key, algorithm, signed_data, signature) {
        Ok(())
    } else {
        Err("APK signer signature verification failed".to_string())
    }
}

// ---------------------------------------------------------------- verify --

fn verify_signer(
    bytes: &[u8],
    block: &SigningBlock,
    signer: &[u8],
    v3: bool,
    certificates: &mut Vec<String>,
) -> Result<(), String> {
    let mut signer_reader = Reader::new(signer);
    let Some(signed_data) = signer_reader.length_prefixed() else {
        return Err("APK signer has no signed data".to_string());
    };
    let mut minimum_sdk: u32 = 0;
    let mut maximum_sdk: u32 = 0;
    if v3 {
        match (signer_reader.u32_value(), signer_reader.u32_value()) {
            (Some(min), Some(max)) => {
                minimum_sdk = min;
                maximum_sdk = max;
            }
            _ => return Err("APK v3 signer SDK range is invalid".to_string()),
        }
        if minimum_sdk > maximum_sdk {
            return Err("APK v3 signer SDK range is invalid".to_string());
        }
    }
    let signatures = signer_reader.length_prefixed();
    let public_key_bytes = signer_reader.length_prefixed();
    if signatures.is_none() || public_key_bytes.is_none() || signer_reader.remaining() != 0 {
        return Err(format!(
            "APK signer fields are malformed (signer={}, signed={}, remaining={})",
            signer.len(),
            signed_data.len(),
            signer_reader.remaining()
        ));
    }
    let signatures = signatures.unwrap();
    let public_key_bytes = public_key_bytes.unwrap();

    let mut signed_reader = Reader::new(signed_data);
    let Some(digests) = signed_reader.length_prefixed() else {
        return Err("APK signed-data digest list is malformed".to_string());
    };
    let Some(certificate_sequence) = signed_reader.length_prefixed() else {
        return Err("APK signed-data certificate list is malformed".to_string());
    };
    let mut signed_minimum_sdk: u32 = 0;
    let mut signed_maximum_sdk: u32 = 0;
    if v3 {
        match (signed_reader.u32_value(), signed_reader.u32_value()) {
            (Some(min), Some(max)) => {
                signed_minimum_sdk = min;
                signed_maximum_sdk = max;
            }
            _ => return Err("APK v3 signed-data SDK range is malformed".to_string()),
        }
    }
    let Some(_attributes) = signed_reader.length_prefixed() else {
        return Err("APK signed-data attributes are malformed".to_string());
    };
    if !v3 && signed_reader.remaining() != 0 {
        // Current AOSP apksig appends one reserved empty length-prefixed
        // field to v2 signed-data; accept only that exact representation.
        match signed_reader.length_prefixed() {
            Some(reserved) if reserved.is_empty() => {}
            _ => {
                return Err(
                    "APK v2 signed-data reserved field is malformed".to_string()
                )
            }
        }
    }
    if signed_reader.remaining() != 0 {
        return Err(format!(
            "APK signed-data has trailing fields: {}",
            signed_reader.remaining()
        ));
    }
    if v3 && (minimum_sdk != signed_minimum_sdk || maximum_sdk != signed_maximum_sdk) {
        return Err("APK signed-data has a mismatched SDK range".to_string());
    }

    let digest_records = parse_id_sequence(digests)?;
    let signature_records = parse_id_sequence(signatures)?;
    if digest_records.len() != signature_records.len()
        || digest_records
            .iter()
            .zip(signature_records.iter())
            .any(|(d, s)| d.id != s.id)
    {
        return Err(
            "APK signer digest and signature algorithms disagree".to_string()
        );
    }
    let mut selected: Option<SignatureAlgorithm> = None;
    let mut selected_signature: &[u8] = &[];
    let mut selected_digest: &[u8] = &[];
    for signature_record in &signature_records {
        let Some(algorithm) = supported_algorithm(signature_record.id) else {
            continue;
        };
        let Some(digest_record) = digest_records
            .iter()
            .find(|r| r.id == algorithm.id)
        else {
            continue;
        };
        selected = Some(algorithm);
        selected_signature = signature_record.bytes;
        selected_digest = digest_record.bytes;
        break;
    }
    let Some(selected) = selected else {
        return Err(
            "APK signer has no supported matching signature and digest".to_string()
        );
    };

    let Some(public_key) = parse_spki(public_key_bytes) else {
        return Err("APK signer public key is malformed".to_string());
    };
    verify_signed_data(signed_data, selected_signature, &selected, &public_key)?;

    let calculated = compute_content_digest(bytes, block, selected.digest)?;
    if selected_digest.len() != calculated.len() || selected_digest != calculated.as_slice() {
        return Err("APK content digest verification failed".to_string());
    }

    let mut certificate_reader = Reader::new(certificate_sequence);
    let mut first = true;
    while certificate_reader.remaining() > 0 {
        let Some(encoded) = certificate_reader.length_prefixed() else {
            return Err("APK signer certificate sequence is malformed".to_string());
        };
        if encoded.is_empty() {
            return Err("APK signer certificate sequence is malformed".to_string());
        }
        let Some(spki_der) = certificate_spki(encoded) else {
            return Err("APK signer certificate is malformed".to_string());
        };
        let leaf = first;
        if leaf {
            // EVP_PKEY_eq on RSA keys is modulus/exponent equality.
            let keys_match = match (&public_key, parse_spki(&spki_der)) {
                (Spki::Rsa(a), Some(Spki::Rsa(b))) => {
                    a.modulus == b.modulus && a.exponent == b.exponent
                }
                _ => false,
            };
            if !keys_match {
                return Err(
                    "APK signer public key does not match its certificate".to_string()
                );
            }
            first = false;
        }
        let digest = Sha256::digest(encoded);
        if digest.len() != 32 {
            return Err("cannot hash APK signing certificate".to_string());
        }
        if leaf {
            certificates.push(format_hex(&digest));
        }
    }
    if first {
        return Err("APK signer has no certificate".to_string());
    }
    Ok(())
}

fn verify_scheme(
    bytes: &[u8],
    block: &SigningBlock,
    scheme: &[u8],
    v3: bool,
    certificates: &mut Vec<String>,
) -> Result<bool, String> {
    let mut scheme_reader = Reader::new(scheme);
    let Some(signer_sequence) = scheme_reader.length_prefixed() else {
        return Err("APK signature scheme signer container is malformed".to_string());
    };
    if scheme_reader.remaining() != 0 {
        return Err("APK signature scheme signer container is malformed".to_string());
    }
    let mut signers = Reader::new(signer_sequence);
    let mut signer_count = 0usize;
    while signers.remaining() > 0 {
        let signer = signers.length_prefixed();
        let failure = match signer {
            Some(s) if !s.is_empty() => {
                match verify_signer(bytes, block, s, v3, certificates) {
                    Ok(()) => None,
                    Err(e) => Some(e),
                }
            }
            _ => Some(String::new()),
        };
        if let Some(error) = failure {
            if error.is_empty() {
                return Err("APK signer sequence is malformed".to_string());
            }
            return Err(error);
        }
        signer_count += 1;
        if signer_count > 16 {
            return Err("APK contains too many signers".to_string());
        }
    }
    Ok(signer_count > 0)
}

#[derive(Clone, Debug, Default)]
pub struct ApkSignatureOutcome {
    pub certificates: Vec<String>,
    pub error: String,
}

pub fn verify_apk_signature(apk_path: &Path) -> ApkSignatureOutcome {
    let mut result = ApkSignatureOutcome::default();
    let bytes = match read_file(apk_path) {
        Ok(b) => b,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    let block = match parse_signing_block(&bytes) {
        Ok(b) => b,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    // V2 is preferred because Roblox targets Android versions below 28 and
    // its APKs must carry this scheme. V3 is accepted for future profiles.
    let (scheme_range, v3) = if let Some(v2) = block.v2 {
        (v2, false)
    } else if let Some(v31) = block.v31 {
        (v31, true)
    } else {
        (block.v3.unwrap(), true)
    };
    let scheme = &bytes[scheme_range.0..scheme_range.0 + scheme_range.1];
    match verify_scheme(&bytes, &block, scheme, v3, &mut result.certificates) {
        Ok(_) => {}
        Err(e) => {
            result.certificates.clear();
            result.error = e;
            return result;
        }
    }
    result.certificates.sort();
    result.certificates.dedup();
    result
}

// ------------------------------------------------------------------- FFI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

#[no_mangle]
pub extern "C" fn melon_aps_verify(path: *const c_char) -> *mut c_char {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let outcome = verify_apk_signature(Path::new(&cstr(path)));
    let doc = json!({
        "error": outcome.error,
        "certificates": outcome.certificates,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_aps_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe {
            let _ = CString::from_raw(p);
        }
    }
}

// Keep Write imported for the FFI-adjacent helpers on all cfgs.
#[allow(dead_code)]
fn _unused(_: &dyn Write) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn b64decode(text: &str) -> Vec<u8> {
        fn val(b: u8) -> u32 {
            match b {
                b'A'..=b'Z' => (b - b'A') as u32,
                b'a'..=b'z' => (b - b'a' + 26) as u32,
                b'0'..=b'9' => (b - b'0' + 52) as u32,
                b'+' => 62,
                b'/' => 63,
                b'=' => 0,
                _ => panic!("bad base64"),
            }
        }
        let bytes: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        let mut out = Vec::new();
        for chunk in bytes.chunks(4) {
            let mut n: u32 = 0;
            for &b in chunk {
                n = (n << 6) | val(b);
            }
            let padding = chunk.iter().filter(|&&b| b == b'=').count();
            out.push((n >> 16) as u8);
            out.push((n >> 8) as u8);
            out.push(n as u8);
            for _ in 0..padding {
                out.pop();
            }
        }
        out
    }

    fn write_fixture(name: &str, b64: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("melon-aps-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, b64decode(b64)).unwrap();
        path
    }

    const FIXTURE_PKCS1: &str = concat!(
        "UEsDBBQAAAAAAIwgmV3QmdKTRAAAAEQAAAATAAAAQW5kcm9pZE1hbmlmZXN0LnhtbAMACABtYW5pZmVzdC1maXh0dXJlbWFuaWZl",
        "c3QtZml4dHVyZW1hbmlmZXN0LWZpeHR1cmVtYW5pZmVzdC1maXh0dXJlUEsDBBQAAAAAAIwgmV06uph2SAAAAEgAAAALAAAAY2xh",
        "c3Nlcy5kZXhkZXgKMDM1AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "AAAAAACmBQAAAAAAAIYFAAAAAAAAGocJcX4FAAB6BQAAPAMAACwAAAAoAAAAAwEAACAAAAAj7TkGCfUM8Q+AemGhrOp66plqhuDU",
        "rq4vFQa4mteElgADAAD8AgAAMIIC+DCCAeCgAwIBAgIUKUlHXwGSCUSYuAPdAAXBNQ+O/wIwDQYJKoZIhvcNAQELBQAwHDEaMBgG",
        "A1UEAwwRTWVsb24gVGVzdCBTaWduZXIwHhcNMjYxMjI1MDkwNDI1WhcNMzYxMjIyMDkwNDI1WjAcMRowGAYDVQQDDBFNZWxvbiBU",
        "ZXN0IFNpZ25lcjCCASIwDQYJKoZIhvcNAQEBBQADggEPADCCAQoCggEBALUbSzpsMk+r/2CXJY53z9K0p4nEnu5ROQKN7lO/eVyU",
        "MQhdl5O9+xZKzRxTlCbycpLIYY+xwTm1gOosJtbMss1n7zjhY4FUnq7St4YSyILpIgVrWWAGcoBIS3Bm/ehohrFFAZldHamILqXY",
        "fR7dWt8Ji4MmeXtCrsShqZKucCs/Qx5p3YvIh39JEbL3lvcWFxqhnKNC3CbsbXVYFhFgzKEHhc3QoIxCRJ9YZWzv/gYof+Nl9/K7",
        "VJNh6tv1H4gBRCo/g9jaMw4WAy5V5lpmBe6eZo792JlUR08ZrHmSUwO6NWqUB+2vtvv0Xi66oHYtp7PhvFscdgF0iGPlFb16o8cC",
        "AwEAAaMyMDAwHQYDVR0OBBYEFED9cRc690HQa5mCth0HIhE390V0MA8GA1UdEwEB/wQFMAMBAf8wDQYJKoZIhvcNAQELBQADggEB",
        "AFRDmax4NDTb5VI/JXdx+2hztX7UusEsVBSMgkAVERkAIIHxVRx7H6h/YiJ84nSniXH7iL3eYigC1osX+w7guqT67tzczp/6+cgG",
        "xaC5ImUI/stuVLUUC/aaJobHBgkhJ2AIikl65KdHpJLtjSuC2lQsZAJupUSoilZej/9II/LyjWINuLU15/VjBHywFRHSHbdwT/07",
        "07L2jnaUDcwpvzEIBK05UVxTMhTgg0tmt31ZfLScgwJqYD4e4MjoeoC1cmjtqRKbNMS8+SyTp/VHzcYPE4J9LdQlXhAn9t7vm1pb",
        "WpTGmC52E+9EjY6OVl18RuJWaYqO3+JZYuxldmsiuQEAAAAAAAAAAAwBAAAIAQAAAwEAAAABAAB7m901LlCFGNt6yGymlHJQ3SXR",
        "mVUzwJNqg8c4s/XylJYrlpc8SptzppkztRcsK8TT8r4duWANQip4AJYoF+9Hwl2FQPNAo1rPos2266xtwBO9hwX0NGzvrzp1s3cI",
        "9Q1hj5WLY0kSb27W3ohdnF3YmMttj4cmRGd6jcP+HnB1fgH8zLmC9WZdZT44a89k6kBv8ZYU9fnftAuC17S598CqexWM+75vkb29",
        "ftJwC+h8gAV5z0zEb606Miyb09wv/Ku9ouQx36uYaHaYVVhaUVgupMt34ZHdbdUqWj6hXG4IOX46bF05RBPXpk6MmiaEHVnQLrhf",
        "QvJ6zv64JRFSUb9gJgEAADCCASIwDQYJKoZIhvcNAQEBBQADggEPADCCAQoCggEBALUbSzpsMk+r/2CXJY53z9K0p4nEnu5ROQKN",
        "7lO/eVyUMQhdl5O9+xZKzRxTlCbycpLIYY+xwTm1gOosJtbMss1n7zjhY4FUnq7St4YSyILpIgVrWWAGcoBIS3Bm/ehohrFFAZld",
        "HamILqXYfR7dWt8Ji4MmeXtCrsShqZKucCs/Qx5p3YvIh39JEbL3lvcWFxqhnKNC3CbsbXVYFhFgzKEHhc3QoIxCRJ9YZWzv/gYo",
        "f+Nl9/K7VJNh6tv1H4gBRCo/g9jaMw4WAy5V5lpmBe6eZo792JlUR08ZrHmSUwO6NWqUB+2vtvv0Xi66oHYtp7PhvFscdgF0iGPl",
        "Fb16o8cCAwEAAaYFAAAAAAAAQVBLIFNpZyBCbG9jayA0MlBLAQIUAxQAAAAAAIwgmV3QmdKTRAAAAEQAAAATAAAAAAAAAAAAAACA",
        "AQAAAABBbmRyb2lkTWFuaWZlc3QueG1sUEsBAhQDFAAAAAAAjCCZXTq6mHZIAAAASAAAAAsAAAAAAAAAAAAAAIABdQAAAGNsYXNz",
        "ZXMuZGV4UEsFBgAAAAACAAIAegAAAJQGAAAAAA=="
    );
    const FIXTURE_PSS: &str = concat!(
        "UEsDBBQAAAAAAIwgmV3QmdKTRAAAAEQAAAATAAAAQW5kcm9pZE1hbmlmZXN0LnhtbAMACABtYW5pZmVzdC1maXh0dXJlbWFuaWZl",
        "c3QtZml4dHVyZW1hbmlmZXN0LWZpeHR1cmVtYW5pZmVzdC1maXh0dXJlUEsDBBQAAAAAAIwgmV06uph2SAAAAEgAAAALAAAAY2xh",
        "c3Nlcy5kZXhkZXgKMDM1AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "AAAAAACmBQAAAAAAAIYFAAAAAAAAGocJcX4FAAB6BQAAPAMAACwAAAAoAAAAAQEAACAAAAAj7TkGCfUM8Q+AemGhrOp66plqhuDU",
        "rq4vFQa4mteElgADAAD8AgAAMIIC+DCCAeCgAwIBAgIUKUlHXwGSCUSYuAPdAAXBNQ+O/wIwDQYJKoZIhvcNAQELBQAwHDEaMBgG",
        "A1UEAwwRTWVsb24gVGVzdCBTaWduZXIwHhcNMjYxMjI1MDkwNDI1WhcNMzYxMjIyMDkwNDI1WjAcMRowGAYDVQQDDBFNZWxvbiBU",
        "ZXN0IFNpZ25lcjCCASIwDQYJKoZIhvcNAQEBBQADggEPADCCAQoCggEBALUbSzpsMk+r/2CXJY53z9K0p4nEnu5ROQKN7lO/eVyU",
        "MQhdl5O9+xZKzRxTlCbycpLIYY+xwTm1gOosJtbMss1n7zjhY4FUnq7St4YSyILpIgVrWWAGcoBIS3Bm/ehohrFFAZldHamILqXY",
        "fR7dWt8Ji4MmeXtCrsShqZKucCs/Qx5p3YvIh39JEbL3lvcWFxqhnKNC3CbsbXVYFhFgzKEHhc3QoIxCRJ9YZWzv/gYof+Nl9/K7",
        "VJNh6tv1H4gBRCo/g9jaMw4WAy5V5lpmBe6eZo792JlUR08ZrHmSUwO6NWqUB+2vtvv0Xi66oHYtp7PhvFscdgF0iGPlFb16o8cC",
        "AwEAAaMyMDAwHQYDVR0OBBYEFED9cRc690HQa5mCth0HIhE390V0MA8GA1UdEwEB/wQFMAMBAf8wDQYJKoZIhvcNAQELBQADggEB",
        "AFRDmax4NDTb5VI/JXdx+2hztX7UusEsVBSMgkAVERkAIIHxVRx7H6h/YiJ84nSniXH7iL3eYigC1osX+w7guqT67tzczp/6+cgG",
        "xaC5ImUI/stuVLUUC/aaJobHBgkhJ2AIikl65KdHpJLtjSuC2lQsZAJupUSoilZej/9II/LyjWINuLU15/VjBHywFRHSHbdwT/07",
        "07L2jnaUDcwpvzEIBK05UVxTMhTgg0tmt31ZfLScgwJqYD4e4MjoeoC1cmjtqRKbNMS8+SyTp/VHzcYPE4J9LdQlXhAn9t7vm1pb",
        "WpTGmC52E+9EjY6OVl18RuJWaYqO3+JZYuxldmsiuQEAAAAAAAAAAAwBAAAIAQAAAQEAAAABAACGi50YZwLQAGtguU7u+C2qcyUu",
        "7mNRjoNKI5osML2MOWwVbtuT3IjATuoYUxWfqs2cjRWwcDxu4w7hT/ZN3xQkE1zcL+Khj/6GrEFfz+T1pVnMrWkCzPWiiDH6n1rL",
        "/m2xYhROIgob3h8FsXVbqCvxGOJ2ZBkErGwZvSADiH9yHBCLyRPIucRZpMBU9P8NCYTDz0dZ+7WtzJ0WUBMDckRPayjr+ycBa1XW",
        "kq+0TitFjahZAoTOWBXY5Sw+FYqHqqquw19CPD8wFGYtg0xDdBK0soZsuS7+RDldCF44bPvzps1H3h+XqmBLq9Tc5N3Rfa7iZpMy",
        "b6O+EdvSzupA9CZaJgEAADCCASIwDQYJKoZIhvcNAQEBBQADggEPADCCAQoCggEBALUbSzpsMk+r/2CXJY53z9K0p4nEnu5ROQKN",
        "7lO/eVyUMQhdl5O9+xZKzRxTlCbycpLIYY+xwTm1gOosJtbMss1n7zjhY4FUnq7St4YSyILpIgVrWWAGcoBIS3Bm/ehohrFFAZld",
        "HamILqXYfR7dWt8Ji4MmeXtCrsShqZKucCs/Qx5p3YvIh39JEbL3lvcWFxqhnKNC3CbsbXVYFhFgzKEHhc3QoIxCRJ9YZWzv/gYo",
        "f+Nl9/K7VJNh6tv1H4gBRCo/g9jaMw4WAy5V5lpmBe6eZo792JlUR08ZrHmSUwO6NWqUB+2vtvv0Xi66oHYtp7PhvFscdgF0iGPl",
        "Fb16o8cCAwEAAaYFAAAAAAAAQVBLIFNpZyBCbG9jayA0MlBLAQIUAxQAAAAAAIwgmV3QmdKTRAAAAEQAAAATAAAAAAAAAAAAAACA",
        "AQAAAABBbmRyb2lkTWFuaWZlc3QueG1sUEsBAhQDFAAAAAAAjCCZXTq6mHZIAAAASAAAAAsAAAAAAAAAAAAAAIABdQAAAGNsYXNz",
        "ZXMuZGV4UEsFBgAAAAACAAIAegAAAJQGAAAAAA=="
    );
    const FIXTURE_UNSIGNED: &str = concat!(
        "UEsDBBQAAAAAAIwgmV3QmdKTRAAAAEQAAAATAAAAQW5kcm9pZE1hbmlmZXN0LnhtbAMACABtYW5pZmVzdC1maXh0dXJlbWFuaWZl",
        "c3QtZml4dHVyZW1hbmlmZXN0LWZpeHR1cmVtYW5pZmVzdC1maXh0dXJlUEsDBBQAAAAAAIwgmV06uph2SAAAAEgAAAALAAAAY2xh",
        "c3Nlcy5kZXhkZXgKMDM1AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "AAAAAABQSwECFAMUAAAAAACMIJld0JnSk0QAAABEAAAAEwAAAAAAAAAAAAAAgAEAAAAAQW5kcm9pZE1hbmlmZXN0LnhtbFBLAQIU",
        "AxQAAAAAAIwgmV06uph2SAAAAEgAAAALAAAAAAAAAAAAAACAAXUAAABjbGFzc2VzLmRleFBLBQYAAAAAAgACAHoAAADmAAAAAAA="
    );

    const EXPECTED_CERT: &str = "fe5023d65c71b0394424b99c358009ab26316b968777bc084e53a3cf605c28a4";

    #[test]
    fn verifies_pkcs1_and_pss_fixtures() {
        for (name, fixture) in [("pkcs1.apk", FIXTURE_PKCS1), ("pss.apk", FIXTURE_PSS)] {
            let path = write_fixture(name, fixture);
            let outcome = verify_apk_signature(&path);
            assert!(outcome.error.is_empty(), "{}: {}", name, outcome.error);
            assert_eq!(outcome.certificates, vec![EXPECTED_CERT.to_string()]);
        }
    }

    #[test]
    fn rejects_unsigned_and_tampered() {
        let path = write_fixture("unsigned.apk", FIXTURE_UNSIGNED);
        let outcome = verify_apk_signature(&path);
        assert_eq!(outcome.error, "APK has no Signature Scheme v2/v3 block");
        assert!(outcome.certificates.is_empty());

        let mut bytes = b64decode(FIXTURE_PKCS1);
        bytes[120] ^= 0xff;
        let dir = std::env::temp_dir()
            .join(format!("melon-aps-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tampered = dir.join("tampered.apk");
        std::fs::write(&tampered, &bytes).unwrap();
        let outcome = verify_apk_signature(&tampered);
        assert_eq!(outcome.error, "APK content digest verification failed");

        let missing = verify_apk_signature(Path::new("/nonexistent/nope.apk"));
        assert_eq!(
            missing.error,
            "cannot open APK for signature verification"
        );
    }
}
