// SPDX-License-Identifier: AGPL-3.0-only

//! Passphrase-sealed, gzip-compressed C2SP age v1 scrypt envelope for portable backups.
//!
//! Implements the public C2SP `age-encryption.org/v1` specification (`scrypt`
//! recipient stanza, `STREAM` payload encryption, and optional PEM-style 64-column
//! ASCII armor) over a gzip-compressed backup stream using `ring` and `scrypt`.

use std::io::{Read, Write};

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use ring::{
    aead, hkdf, hmac,
    rand::{SecureRandom, SystemRandom},
};
use zeroize::Zeroizing;

use crate::backup::BackupError;

/// scrypt work factor written into new envelopes (log2 of N).
const WORK_FACTOR: u8 = 17;
/// Highest work factor accepted when opening, bounding memory and CPU time.
const MAX_WORK_FACTOR: u8 = 20;
const MAX_PASSWORD_BYTES: usize = 4096;
const ARMOR_BEGIN: &[u8] = b"-----BEGIN AGE ENCRYPTED FILE-----";
const ARMOR_END: &[u8] = b"-----END AGE ENCRYPTED FILE-----";
const AGE_HEADER: &[u8] = b"age-encryption.org/v1\n";
const SCRYPT_LABEL: &[u8] = b"age-encryption.org/v1/scrypt";
const GZIP_MAGIC: &[u8] = &[0x1f, 0x8b];
const STREAM_CHUNK_PLAIN: usize = 64 * 1024;
const AEAD_TAG: usize = 16;
const STREAM_CHUNK_CIPHER: usize = STREAM_CHUNK_PLAIN + AEAD_TAG;

struct KeyLen32;
impl hkdf::KeyType for KeyLen32 {
    fn len(&self) -> usize {
        32
    }
}

/// Compress `plain` with gzip and seal it into an ASCII-armored age v1 scrypt envelope.
pub(crate) fn seal(plain: &[u8], password: &str) -> Result<Vec<u8>, BackupError> {
    validate_password(password)?;
    if plain.is_empty() {
        return Err(BackupError::Format);
    }
    let mut compressed = Zeroizing::new(Vec::new());
    let mut gzip = GzEncoder::new(&mut *compressed, Compression::default());
    gzip.write_all(plain).map_err(|_| BackupError::Encryption)?;
    gzip.finish().map_err(|_| BackupError::Encryption)?;
    seal_age(&compressed, password)
}

fn seal_age(plain: &[u8], password: &str) -> Result<Vec<u8>, BackupError> {
    let rng = SystemRandom::new();
    let mut salt = [0u8; 16];
    let mut file_key = Zeroizing::new([0u8; 16]);
    let mut payload_nonce = [0u8; 16];
    rng.fill(&mut salt).map_err(|_| BackupError::Encryption)?;
    rng.fill(file_key.as_mut())
        .map_err(|_| BackupError::Encryption)?;
    rng.fill(&mut payload_nonce)
        .map_err(|_| BackupError::Encryption)?;

    let wrap_key = derive_scrypt_key(password, &salt, WORK_FACTOR)?;
    let wrap_aead = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::CHACHA20_POLY1305, wrap_key.as_ref())
            .map_err(|_| BackupError::Encryption)?,
    );
    let mut wrapped_file_key = file_key.to_vec();
    wrap_aead
        .seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key([0u8; 12]),
            aead::Aad::empty(),
            &mut wrapped_file_key,
        )
        .map_err(|_| BackupError::Encryption)?;

    let mut header = Vec::with_capacity(192);
    header.extend_from_slice(AGE_HEADER);
    write!(
        &mut header,
        "-> scrypt {} {}\n{}\n---",
        STANDARD_NO_PAD.encode(salt),
        WORK_FACTOR,
        STANDARD_NO_PAD.encode(&wrapped_file_key),
    )
    .map_err(|_| BackupError::Encryption)?;

    let mac_key = hkdf_32(file_key.as_ref(), b"", b"header")?;
    let mac = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, mac_key.as_ref()),
        &header,
    );
    header.push(b' ');
    header.extend_from_slice(STANDARD_NO_PAD.encode(mac.as_ref()).as_bytes());
    header.push(b'\n');

    let payload_key = hkdf_32(file_key.as_ref(), &payload_nonce, b"payload")?;
    let stream_aead = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::CHACHA20_POLY1305, payload_key.as_ref())
            .map_err(|_| BackupError::Encryption)?,
    );

    let mut binary = header;
    binary.extend_from_slice(&payload_nonce);
    let chunks: Vec<&[u8]> = if plain.is_empty() {
        vec![&[]]
    } else {
        plain.chunks(STREAM_CHUNK_PLAIN).collect()
    };
    let last_idx = chunks.len() - 1;
    for (idx, chunk) in chunks.into_iter().enumerate() {
        let nonce = stream_nonce(idx as u64, idx == last_idx)?;
        let mut buf = Vec::with_capacity(chunk.len() + AEAD_TAG);
        buf.extend_from_slice(chunk);
        stream_aead
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::empty(),
                &mut buf,
            )
            .map_err(|_| BackupError::Encryption)?;
        binary.extend_from_slice(&buf);
    }

    Ok(encode_armor(&binary))
}

/// Authenticate an armored or binary age v1 scrypt envelope, then decompress at most `payload_limit` bytes.
pub(crate) fn open(
    file: &[u8],
    password: &str,
    envelope_limit: usize,
    payload_limit: usize,
) -> Result<Zeroizing<Vec<u8>>, BackupError> {
    validate_password(password)?;
    if file.is_empty() || file.len() > envelope_limit {
        return Err(BackupError::Limit);
    }
    let trimmed = file.trim_ascii_start();
    let binary_owned;
    let binary: &[u8] = if trimmed.starts_with(ARMOR_BEGIN) {
        binary_owned = decode_armor(trimmed)?;
        &binary_owned
    } else if trimmed.starts_with(AGE_HEADER) {
        trimmed
    } else {
        return Err(BackupError::Format);
    };

    let compressed = decrypt_age(binary, password, envelope_limit)?;
    if !compressed.starts_with(GZIP_MAGIC) {
        return Err(BackupError::Format);
    }
    let payload = read_bounded(
        MultiGzDecoder::new(compressed.as_slice()),
        payload_limit,
        BackupError::Limit,
    )?;
    if payload.is_empty() {
        return Err(BackupError::Format);
    }
    Ok(payload)
}

fn decrypt_age(
    binary: &[u8],
    password: &str,
    envelope_limit: usize,
) -> Result<Zeroizing<Vec<u8>>, BackupError> {
    let rest = binary
        .strip_prefix(AGE_HEADER)
        .ok_or(BackupError::Encryption)?;
    let (stanza_line, rest) = split_lf(rest).ok_or(BackupError::Encryption)?;
    let (body_line, rest) = split_lf(rest).ok_or(BackupError::Encryption)?;
    let (mac_line, payload) = split_lf(rest).ok_or(BackupError::Encryption)?;

    let stanza = std::str::from_utf8(stanza_line).map_err(|_| BackupError::Encryption)?;
    let args: Vec<&str> = stanza.split_ascii_whitespace().collect();
    if args.len() != 4 || args[0] != "->" || args[1] != "scrypt" {
        return Err(BackupError::Encryption);
    }
    let salt = decode_b64_exact::<16>(args[2])?;
    let work_factor = parse_work_factor(args[3])?;
    if !(1..=MAX_WORK_FACTOR).contains(&work_factor) {
        return Err(BackupError::Encryption);
    }
    let mut wrapped_key = decode_b64_exact::<32>(
        std::str::from_utf8(body_line).map_err(|_| BackupError::Encryption)?,
    )?;
    let mac_b64 = mac_line
        .strip_prefix(b"--- ")
        .ok_or(BackupError::Encryption)?;
    let expected_mac =
        decode_b64_exact::<32>(std::str::from_utf8(mac_b64).map_err(|_| BackupError::Encryption)?)?;

    let wrap_key = derive_scrypt_key(password, &salt, work_factor)?;
    let wrap_aead = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::CHACHA20_POLY1305, wrap_key.as_ref())
            .map_err(|_| BackupError::Encryption)?,
    );
    let plain_key = wrap_aead
        .open_in_place(
            aead::Nonce::assume_unique_for_key([0u8; 12]),
            aead::Aad::empty(),
            &mut wrapped_key,
        )
        .map_err(|_| BackupError::WrongPassword)?;
    let mut file_key = Zeroizing::new([0u8; 16]);
    file_key.copy_from_slice(plain_key);

    // MAC covers everything from `age-encryption.org/v1\n` through `---`.
    let mac_transcript_len = AGE_HEADER.len() + stanza_line.len() + 1 + body_line.len() + 1 + 3;
    let mac_key = hkdf_32(file_key.as_ref(), b"", b"header")?;
    hmac::verify(
        &hmac::Key::new(hmac::HMAC_SHA256, mac_key.as_ref()),
        &binary[..mac_transcript_len],
        &expected_mac,
    )
    .map_err(|_| BackupError::Encryption)?;

    let (payload_nonce, mut stream) = payload
        .split_at_checked(16)
        .ok_or(BackupError::Encryption)?;
    if stream.len() < AEAD_TAG {
        return Err(BackupError::Encryption);
    }
    let payload_key = hkdf_32(file_key.as_ref(), payload_nonce, b"payload")?;
    let stream_aead = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::CHACHA20_POLY1305, payload_key.as_ref())
            .map_err(|_| BackupError::Encryption)?,
    );

    let mut out = Zeroizing::new(Vec::with_capacity(stream.len()));
    let mut counter = 0u64;
    while !stream.is_empty() {
        let take = stream.len().min(STREAM_CHUNK_CIPHER);
        let (chunk, remaining) = stream.split_at(take);
        let is_last = remaining.is_empty();
        if chunk.len() < AEAD_TAG || (is_last && counter > 0 && chunk.len() == AEAD_TAG) {
            return Err(BackupError::Encryption);
        }
        let mut buf = Zeroizing::new(chunk.to_vec());
        let nonce = stream_nonce(counter, is_last)?;
        let decrypted = stream_aead
            .open_in_place(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::empty(),
                &mut buf,
            )
            .map_err(|_| BackupError::Encryption)?;
        if decrypted.len() > envelope_limit.saturating_sub(out.len()) {
            return Err(BackupError::Encryption);
        }
        out.extend_from_slice(decrypted);
        stream = remaining;
        counter = counter.checked_add(1).ok_or(BackupError::Encryption)?;
    }
    Ok(out)
}

fn derive_scrypt_key(
    password: &str,
    salt: &[u8; 16],
    work_factor: u8,
) -> Result<Zeroizing<[u8; 32]>, BackupError> {
    let mut full_salt = [0u8; SCRYPT_LABEL.len() + 16];
    full_salt[..SCRYPT_LABEL.len()].copy_from_slice(SCRYPT_LABEL);
    full_salt[SCRYPT_LABEL.len()..].copy_from_slice(salt);
    let params = scrypt::Params::new(work_factor, 8, 1).map_err(|_| BackupError::Encryption)?;
    let mut key = Zeroizing::new([0u8; 32]);
    scrypt::scrypt(password.as_bytes(), &full_salt, &params, key.as_mut())
        .map_err(|_| BackupError::Encryption)?;
    Ok(key)
}

fn hkdf_32(ikm: &[u8], salt: &[u8], info: &[u8]) -> Result<Zeroizing<[u8; 32]>, BackupError> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm);
    let info_slice = [info];
    let okm = prk
        .expand(&info_slice, KeyLen32)
        .map_err(|_| BackupError::Encryption)?;
    let mut out = Zeroizing::new([0u8; 32]);
    okm.fill(out.as_mut())
        .map_err(|_| BackupError::Encryption)?;
    Ok(out)
}

fn stream_nonce(counter: u64, is_last: bool) -> Result<[u8; 12], BackupError> {
    let mut nonce = [0u8; 12];
    nonce[3..11].copy_from_slice(&counter.to_be_bytes());
    nonce[11] = u8::from(is_last);
    Ok(nonce)
}

fn split_lf(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let pos = input.iter().position(|&b| b == b'\n')?;
    Some((&input[..pos], &input[pos + 1..]))
}

fn parse_work_factor(raw: &str) -> Result<u8, BackupError> {
    if raw.is_empty() || raw.starts_with('0') || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(BackupError::Encryption);
    }
    raw.parse::<u8>().map_err(|_| BackupError::Encryption)
}

fn decode_b64_exact<const N: usize>(encoded: &str) -> Result<[u8; N], BackupError> {
    let decoded = STANDARD_NO_PAD
        .decode(encoded)
        .map_err(|_| BackupError::Encryption)?;
    decoded.try_into().map_err(|_| BackupError::Encryption)
}

fn encode_armor(binary: &[u8]) -> Vec<u8> {
    let b64 = STANDARD.encode(binary);
    let mut out =
        Vec::with_capacity(ARMOR_BEGIN.len() + ARMOR_END.len() + b64.len() + b64.len() / 64 + 4);
    out.extend_from_slice(ARMOR_BEGIN);
    out.push(b'\n');
    for chunk in b64.as_bytes().chunks(64) {
        out.extend_from_slice(chunk);
        out.push(b'\n');
    }
    out.extend_from_slice(ARMOR_END);
    out.push(b'\n');
    out
}

fn decode_armor(armored: &[u8]) -> Result<Vec<u8>, BackupError> {
    let trimmed = armored.trim_ascii();
    let body = trimmed
        .strip_prefix(ARMOR_BEGIN)
        .and_then(|s| s.strip_prefix(b"\r\n").or_else(|| s.strip_prefix(b"\n")))
        .and_then(|s| s.strip_suffix(ARMOR_END))
        .ok_or(BackupError::Encryption)?;
    let mut joined = Vec::with_capacity(body.len());
    let mut saw_short = false;
    for raw_line in body.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        if saw_short || line.len() > 64 {
            return Err(BackupError::Encryption);
        }
        if line.len() < 64 {
            saw_short = true;
        }
        joined.extend_from_slice(line);
    }
    STANDARD
        .decode(&joined)
        .map_err(|_| BackupError::Encryption)
}

fn validate_password(password: &str) -> Result<(), BackupError> {
    if password.is_empty() {
        return Err(BackupError::PasswordMissing);
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(BackupError::Limit);
    }
    Ok(())
}

fn read_bounded(
    reader: impl Read,
    limit: usize,
    over: BackupError,
) -> Result<Zeroizing<Vec<u8>>, BackupError> {
    let mut output = Zeroizing::new(Vec::new());
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut output)
        .map_err(|_| BackupError::Encryption)?;
    if output.len() > limit {
        return Err(over);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD: &str = "native-backup-test-password";
    const PAYLOAD: &[u8] = b"RUSerBox native backup fixture\0\x01\xff\x0a";
    const LIMIT: usize = 1 << 20;

    fn fixture(name: &str) -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    #[test]
    fn round_trips_and_authenticates_armored_and_binary_age() {
        let sealed = seal(PAYLOAD, PASSWORD).unwrap();
        assert!(sealed.starts_with(ARMOR_BEGIN));
        assert_eq!(&*open(&sealed, PASSWORD, LIMIT, LIMIT).unwrap(), PAYLOAD);
        assert!(matches!(
            open(&sealed, "wrong", LIMIT, LIMIT),
            Err(BackupError::WrongPassword)
        ));

        let binary = decode_armor(&sealed).unwrap();
        assert!(binary.starts_with(AGE_HEADER));
        assert_eq!(&*open(&binary, PASSWORD, LIMIT, LIMIT).unwrap(), PAYLOAD);

        let mut excessive_work = binary.clone();
        let factor = excessive_work
            .windows(4)
            .position(|window| window == b" 17\n")
            .expect("native scrypt work factor");
        excessive_work[factor + 1..factor + 3].copy_from_slice(b"21");
        assert!(matches!(
            open(&excessive_work, PASSWORD, LIMIT, LIMIT),
            Err(BackupError::Encryption)
        ));
        let mut tampered = binary;
        *tampered.last_mut().unwrap() ^= 1;
        assert!(matches!(
            open(&tampered, PASSWORD, LIMIT, LIMIT),
            Err(BackupError::Encryption)
        ));
    }

    #[test]
    fn round_trips_multi_chunk_stream_payload() {
        // Exercise multi-chunk STREAM framing (> 64 KiB compressed output).
        let mut incompressible = vec![0u8; 150_000];
        SystemRandom::new().fill(&mut incompressible).unwrap();
        let sealed = seal(&incompressible, PASSWORD).unwrap();
        let opened = open(&sealed, PASSWORD, LIMIT, LIMIT).unwrap();
        assert_eq!(&*opened, incompressible.as_slice());
    }

    #[test]
    fn opens_historical_age_fixture() {
        let file = fixture("backup-age011.age");
        assert_eq!(
            &*open(&file, "fixture-password", LIMIT, LIMIT).unwrap(),
            b"RUSerBox backup fixture: age 0.11 envelope, written before the age 0.13 upgrade.\n"
        );
        assert!(matches!(
            open(&file, "wrong", LIMIT, LIMIT),
            Err(BackupError::WrongPassword)
        ));
    }

    #[test]
    fn requires_an_age_envelope_with_a_gzip_payload() {
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(PAYLOAD).unwrap();
        let gzip = gzip.finish().unwrap();
        for input in [
            br#"{"hosts":[]}"#.as_slice(),
            gzip.as_slice(),
            b"TEtGTF9FTkNfVjA=",
        ] {
            assert!(matches!(
                open(input, PASSWORD, LIMIT, LIMIT),
                Err(BackupError::Format)
            ));
        }
        let sealed_without_gzip = seal_age(PAYLOAD, PASSWORD).unwrap();
        assert!(matches!(
            open(&sealed_without_gzip, PASSWORD, LIMIT, LIMIT),
            Err(BackupError::Format)
        ));
    }

    #[test]
    fn rejects_empty_or_oversize_passwords_and_excessive_expansion() {
        assert!(matches!(
            open(PAYLOAD, "", LIMIT, LIMIT),
            Err(BackupError::PasswordMissing)
        ));
        assert!(matches!(
            seal(PAYLOAD, ""),
            Err(BackupError::PasswordMissing)
        ));
        let oversized = "a".repeat(MAX_PASSWORD_BYTES + 1);
        assert!(matches!(
            open(PAYLOAD, &oversized, LIMIT, LIMIT),
            Err(BackupError::Limit)
        ));
        assert!(matches!(seal(PAYLOAD, &oversized), Err(BackupError::Limit)));
        let sealed = seal(&[0; 4096], PASSWORD).unwrap();
        assert!(matches!(
            open(&sealed, PASSWORD, LIMIT, 4095),
            Err(BackupError::Limit)
        ));
        assert!(matches!(
            open(&sealed, PASSWORD, sealed.len() - 1, LIMIT),
            Err(BackupError::Limit)
        ));
    }
}
