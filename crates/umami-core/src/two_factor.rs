use std::time::{SystemTime, UNIX_EPOCH};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use data_encoding::BASE32_NOPAD;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use hmac::{Hmac, Mac};
use qrcode::{Color, QrCode};
use rand::RngCore;
use sha1::Sha1;
use std::io::Write;

type HmacSha1 = Hmac<Sha1>;

pub fn generate_totp_secret() -> String {
    let mut bytes = [0u8; 20];
    rand::thread_rng().fill_bytes(&mut bytes);
    BASE32_NOPAD.encode(&bytes)
}

pub fn generate_otpauth_uri(secret: &str, username: &str) -> String {
    let encoded_label = urlencoding_component(&format!("Umami:{username}"));
    format!(
        "otpauth://totp/{encoded_label}?secret={secret}&issuer=Umami&algorithm=SHA1&digits=6&period=30"
    )
}

fn urlencoding_component(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// Computes RFC 6238 6-digit TOTP code for a given Base32 secret and Unix timestamp (seconds).
pub fn totp_at(secret_b32: &str, unix_secs: u64) -> Option<String> {
    let normalized: String = secret_b32
        .trim()
        .trim_end_matches('=')
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let key = BASE32_NOPAD.decode(normalized.as_bytes()).ok()?;
    let counter = unix_secs / 30;
    let mut mac = <HmacSha1 as hmac::Mac>::new_from_slice(&key).ok()?;
    mac.update(&counter.to_be_bytes());
    let result = mac.finalize().into_bytes();
    let offset = (result[19] & 0x0f) as usize;
    let code = ((u32::from(result[offset]) & 0x7f) << 24)
        | (u32::from(result[offset + 1]) << 16)
        | (u32::from(result[offset + 2]) << 8)
        | u32::from(result[offset + 3]);
    Some(format!("{:06}", code % 1_000_000))
}

/// Verifies a 6-digit TOTP code against `secret_b32` with ±1 step tolerance (matches `otplib`).
pub fn verify_totp(token: &str, secret_b32: &str) -> bool {
    if token.len() != 6 || !token.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut valid = false;
    for delta in [-30_i64, 0, 30] {
        let ts = (now as i64 + delta).max(0) as u64;
        if let Some(expected) = totp_at(secret_b32, ts) {
            valid |= constant_time_eq(expected.as_bytes(), token.as_bytes());
        }
    }
    valid
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Encrypts a TOTP secret with `TWO_FACTOR_ENCRYPTION_KEY` (32 bytes).
/// Exact wire format from `src/lib/two-factor/crypto.ts`: `ciphertext:iv:authTag` (hex, 12-byte IV).
pub fn encrypt_totp_secret(plaintext: &str, key: &[u8; 32]) -> Result<String, String> {
    let mut iv = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut iv);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    let nonce = Nonce::from_slice(&iv);
    let ct_and_tag = cipher
        .encrypt(nonce, plaintext.as_bytes())
        .map_err(|_| "failed to encrypt TOTP secret".to_string())?;
    let ct_len = ct_and_tag.len() - 16;
    let (ct, tag) = ct_and_tag.split_at(ct_len);
    Ok(format!(
        "{}:{}:{}",
        hex::encode(ct),
        hex::encode(iv),
        hex::encode(tag)
    ))
}

/// Decrypts a TOTP secret stored in `ciphertext:iv:authTag` hex format.
pub fn decrypt_totp_secret(stored: &str, key: &[u8; 32]) -> Result<String, String> {
    let mut parts = stored.split(':');
    let ct_hex = parts.next().ok_or("missing ciphertext")?;
    let iv_hex = parts.next().ok_or("missing iv")?;
    let tag_hex = parts.next().ok_or("missing tag")?;
    let ct = hex::decode(ct_hex).map_err(|e| e.to_string())?;
    let iv = hex::decode(iv_hex).map_err(|e| e.to_string())?;
    let tag = hex::decode(tag_hex).map_err(|e| e.to_string())?;
    if iv.len() != 12 || tag.len() != 16 {
        return Err("invalid iv/tag length".to_string());
    }
    let mut ct_and_tag = Vec::with_capacity(ct.len() + 16);
    ct_and_tag.extend_from_slice(&ct);
    ct_and_tag.extend_from_slice(&tag);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    let nonce = Nonce::from_slice(&iv);
    let plaintext = cipher
        .decrypt(nonce, ct_and_tag.as_ref())
        .map_err(|_| "failed to decrypt TOTP secret".to_string())?;
    String::from_utf8(plaintext).map_err(|e| e.to_string())
}

/// Generates 10 random backup codes (`HEX16-HEX16`) and their bcrypt hashes.
pub fn generate_backup_codes() -> Result<(Vec<String>, Vec<String>), bcrypt::BcryptError> {
    let mut plaintext = Vec::with_capacity(10);
    let mut hashed = Vec::with_capacity(10);
    let mut rng = rand::thread_rng();
    for _ in 0..10 {
        let mut a = [0u8; 8];
        let mut b = [0u8; 8];
        rng.fill_bytes(&mut a);
        rng.fill_bytes(&mut b);
        let code = format!("{}-{}", hex::encode_upper(a), hex::encode_upper(b));
        hashed.push(bcrypt::hash(&code, 10)?);
        plaintext.push(code);
    }
    Ok((plaintext, hashed))
}

pub fn verify_backup_code(input: &str, hashes: &[String]) -> Option<usize> {
    let upper = input.to_ascii_uppercase();
    for (i, h) in hashes.iter().enumerate() {
        if bcrypt::verify(&upper, h).unwrap_or(false) {
            return Some(i);
        }
    }
    None
}

/// Renders an `otpauth://` URI as a genuine PNG Data URL (`data:image/png;base64,...`)
/// matching `qrcode.toDataURL` (`tests/api/two-factor.spec.ts` asserts PNG MIME prefix).
pub fn generate_qr_png_data_url(otpauth_uri: &str) -> Result<String, String> {
    let code = QrCode::with_error_correction_level(otpauth_uri.as_bytes(), qrcode::EcLevel::H)
        .map_err(|e| e.to_string())?;
    let modules = code.to_colors();
    let width = code.width();
    let quiet = 4usize;
    let scale = 4usize;
    let img_w = (width + quiet * 2) * scale;
    let img_h = img_w;

    // Build 8-bit grayscale PNG scanlines (filter byte 0 per row)
    let mut raw = Vec::with_capacity(img_h * (1 + img_w));
    for y in 0..img_h {
        raw.push(0u8); // PNG filter: None
        let my = y / scale;
        for x in 0..img_w {
            let mx = x / scale;
            let dark = if my >= quiet && my < quiet + width && mx >= quiet && mx < quiet + width {
                modules[(my - quiet) * width + (mx - quiet)] == Color::Dark
            } else {
                false
            };
            raw.push(if dark { 0x00 } else { 0xff });
        }
    }

    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(&raw).map_err(|e| e.to_string())?;
    let idat = enc.finish().map_err(|e| e.to_string())?;

    let mut png = Vec::with_capacity(64 + idat.len());
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(img_w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(img_h as u32).to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(0); // color type: grayscale
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &idat);
    write_png_chunk(&mut png, b"IEND", &[]);

    Ok(format!("data:image/png;base64,{}", BASE64_STD.encode(png)))
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(chunk_type);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totp_secret_encrypt_decrypt_and_qr_png() {
        let key = [0x42u8; 32];
        let secret = generate_totp_secret();
        let enc = encrypt_totp_secret(&secret, &key).unwrap();
        assert_eq!(enc.split(':').count(), 3);
        let dec = decrypt_totp_secret(&enc, &key).unwrap();
        assert_eq!(dec, secret);

        let uri = generate_otpauth_uri(&secret, "alice");
        let qr = generate_qr_png_data_url(&uri).unwrap();
        assert!(qr.starts_with("data:image/png;base64,"));

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let code = totp_at(&secret, now).unwrap();
        assert!(verify_totp(&code, &secret));
        assert!(!verify_totp("abcdef", &secret));
    }
}
