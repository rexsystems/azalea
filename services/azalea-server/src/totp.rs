//! Time-based one-time passwords (RFC 6238) for two-factor sign-in, plus the
//! single-use recovery codes that stand in for a lost authenticator.
//!
//! Codes are 6 digits, HMAC-SHA1, 30-second steps: the defaults every
//! authenticator app understands. One step of clock drift either way is
//! accepted, and a step that has already been used is refused, so a code seen
//! over someone's shoulder cannot be replayed.

use data_encoding::BASE32_NOPAD;
use rand::RngCore;
use sha1::{Digest, Sha1};

pub const STEP_SECS: u64 = 30;
pub const DIGITS: u32 = 6;
/// Steps accepted on either side of now (clock drift).
const SKEW_STEPS: u64 = 1;
const SECRET_BYTES: usize = 20;
pub const RECOVERY_CODE_COUNT: usize = 10;

/// A new random secret, base32 without padding (what apps expect).
pub fn generate_secret() -> String {
    let mut bytes = [0u8; SECRET_BYTES];
    rand::thread_rng().fill_bytes(&mut bytes);
    BASE32_NOPAD.encode(&bytes)
}

fn decode_secret(secret_b32: &str) -> Option<Vec<u8>> {
    let cleaned: String = secret_b32
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '=')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    BASE32_NOPAD.decode(cleaned.as_bytes()).ok()
}

fn hmac_sha1(key: &[u8], message: &[u8]) -> [u8; 20] {
    const BLOCK: usize = 64;
    let mut block_key = [0u8; BLOCK];
    if key.len() > BLOCK {
        block_key[..20].copy_from_slice(&Sha1::digest(key));
    } else {
        block_key[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= block_key[i];
        opad[i] ^= block_key[i];
    }
    let inner = Sha1::new()
        .chain_update(ipad)
        .chain_update(message)
        .finalize();
    let outer = Sha1::new()
        .chain_update(opad)
        .chain_update(inner)
        .finalize();
    outer.into()
}

/// The code for one 30-second step (RFC 4226 dynamic truncation).
pub fn code_at(secret: &[u8], step: u64) -> u32 {
    let mac = hmac_sha1(secret, &step.to_be_bytes());
    let offset = (mac[19] & 0x0f) as usize;
    let bin = ((u32::from(mac[offset]) & 0x7f) << 24)
        | (u32::from(mac[offset + 1]) << 16)
        | (u32::from(mac[offset + 2]) << 8)
        | u32::from(mac[offset + 3]);
    bin % 10u32.pow(DIGITS)
}

pub fn step_for(unix_secs: u64) -> u64 {
    unix_secs / STEP_SECS
}

/// Checks `code` against the steps around `now`, skipping any step at or
/// before `last_used_step`. Returns the step that matched, which the caller
/// stores as the new `last_used_step`.
pub fn verify(secret_b32: &str, code: &str, unix_secs: u64, last_used_step: u64) -> Option<u64> {
    let secret = decode_secret(secret_b32)?;
    let code = normalize_code(code);
    if code.len() != DIGITS as usize || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let wanted: u32 = code.parse().ok()?;
    let now = step_for(unix_secs);
    let mut matched = None;
    for step in now.saturating_sub(SKEW_STEPS)..=now + SKEW_STEPS {
        // Compare every candidate so timing does not say which step matched.
        let ok = constant_time_eq(code_at(&secret, step), wanted);
        if ok && step > last_used_step && matched.is_none() {
            matched = Some(step);
        }
    }
    matched
}

fn constant_time_eq(a: u32, b: u32) -> bool {
    (a ^ b) == 0
}

/// Removes the spaces and dashes people type or paste with codes.
pub fn normalize_code(code: &str) -> String {
    code.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect::<String>()
        .to_ascii_lowercase()
}

/// True when the text looks like a 6-digit app code rather than a recovery code.
pub fn looks_like_app_code(code: &str) -> bool {
    let c = normalize_code(code);
    c.len() == DIGITS as usize && c.bytes().all(|b| b.is_ascii_digit())
}

/// `otpauth://` link for authenticator apps (also what the QR code holds).
pub fn otpauth_uri(issuer: &str, account: &str, secret_b32: &str) -> String {
    let issuer_enc = percent_encode(issuer);
    format!(
        "otpauth://totp/{issuer_enc}:{}?secret={secret_b32}&issuer={issuer_enc}&algorithm=SHA1&digits={DIGITS}&period={STEP_SECS}",
        percent_encode(account),
    )
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'@') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The `otpauth://` link as an SVG QR code, for the setup screen.
pub fn qr_svg(uri: &str) -> Option<String> {
    use qrcode::render::svg;
    let code = qrcode::QrCode::with_error_correction_level(uri, qrcode::EcLevel::M).ok()?;
    Some(
        code.render::<svg::Color<'_>>()
            .min_dimensions(200, 200)
            .quiet_zone(true)
            .dark_color(svg::Color("#000000"))
            .light_color(svg::Color("#ffffff"))
            .build(),
    )
}

/// Ten fresh recovery codes, `xxxxx-xxxxx` from an alphabet without look-alikes.
pub fn generate_recovery_codes() -> Vec<String> {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut rng = rand::thread_rng();
    (0..RECOVERY_CODE_COUNT)
        .map(|_| {
            let mut s = String::with_capacity(11);
            for i in 0..10 {
                if i == 5 {
                    s.push('-');
                }
                let idx = (rng.next_u32() as usize) % ALPHABET.len();
                s.push(ALPHABET[idx] as char);
            }
            s
        })
        .collect()
}

/// Recovery codes are stored hashed, in the normalized form, so the dash and
/// letter case do not matter when one is typed in.
pub fn hash_recovery_code(code: &str) -> String {
    crate::auth::hash_token(&format!("recovery:{}", normalize_code(code)))
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 6238 appendix B, SHA1 secret "12345678901234567890"; the RFC uses 8
    // digits, these are the same values mod 10^6.
    #[test]
    fn rfc6238_vectors() {
        let secret = b"12345678901234567890";
        for (time, expected) in [
            (59u64, 94287082u32),
            (1111111109, 7081804),
            (1111111111, 14050471),
            (1234567890, 89005924),
            (2000000000, 69279037),
            (20000000000, 65353130),
        ] {
            assert_eq!(
                code_at(secret, step_for(time)),
                expected % 1_000_000,
                "t={time}"
            );
        }
    }

    #[test]
    fn hmac_matches_rfc2202() {
        let mac = hmac_sha1(&[0x0b; 20], b"Hi There");
        assert_eq!(hex::encode(mac), "b617318655057264e28bc0b6fb378c8ef146be00");
        // Key longer than the block size.
        let mac = hmac_sha1(
            &[0xaa; 80],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(hex::encode(mac), "aa4ae5e15272d00e95705637ce8a3b55ed402112");
    }

    #[test]
    fn verify_accepts_drift_and_refuses_replay() {
        let secret = generate_secret();
        let raw = decode_secret(&secret).unwrap();
        let now = 1_700_000_000u64;
        let step = step_for(now);
        let code = format!("{:06}", code_at(&raw, step));
        assert_eq!(verify(&secret, &code, now, 0), Some(step));
        // Same code again after it was used: refused.
        assert_eq!(verify(&secret, &code, now, step), None);
        // Previous step still accepted once (drift).
        let prev = format!("{:06}", code_at(&raw, step - 1));
        assert_eq!(verify(&secret, &prev, now, 0), Some(step - 1));
        // Two steps away: refused.
        let old = format!("{:06}", code_at(&raw, step - 2));
        assert_eq!(verify(&secret, &old, now, 0), None);
        // Spaces are fine, letters are not.
        let spaced = format!("{} {}", &code[..3], &code[3..]);
        assert_eq!(verify(&secret, &spaced, now, 0), Some(step));
        assert_eq!(verify(&secret, "12a456", now, 0), None);
    }

    #[test]
    fn recovery_codes_are_unique_and_normalize() {
        let codes = generate_recovery_codes();
        assert_eq!(codes.len(), RECOVERY_CODE_COUNT);
        let set: std::collections::HashSet<_> = codes.iter().collect();
        assert_eq!(set.len(), codes.len());
        let c = &codes[0];
        assert_eq!(
            hash_recovery_code(c),
            hash_recovery_code(&c.to_uppercase().replace('-', " "))
        );
        assert!(!looks_like_app_code(c));
        assert!(looks_like_app_code("123 456"));
    }

    #[test]
    fn uri_and_qr() {
        let uri = otpauth_uri("My Azalea", "a+b@example.com", "ABC");
        assert!(uri.starts_with(
            "otpauth://totp/My%20Azalea:a%2Bb@example.com?secret=ABC&issuer=My%20Azalea"
        ));
        assert!(qr_svg(&uri).unwrap().starts_with("<?xml"));
    }
}
