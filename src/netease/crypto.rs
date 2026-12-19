use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
use base64::Engine;
use num_bigint::BigUint;
use rand::Rng;

type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;

const IV: &[u8; 16] = b"0102030405060708";
const PRESET_KEY: &[u8; 16] = b"0CoJUm6Qyw8W8jud";
const STD_CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

const RSA_MODULUS_HEX: &str = "e0b509f6259df8642dbc35662901477df22677ec152b5ff68ace615bb7b725152b3ab17a876aea8a5aa76d2e417629ec4ee341f56135fccf695280104e0312ecbda92557c93870114af6c9d05c4f7f0c3685b7a46bee255932575cce10b424d813cfe4875d3e82047b97ddef52741d546b8e289dc6935b3ece0462db0a22b8e7";
const RSA_EXPONENT: u32 = 65537;

fn aes_cbc_encrypt_base64(plaintext: &[u8], key: &[u8; 16]) -> String {
    let mut buf = vec![0u8; plaintext.len() + 16];
    buf[..plaintext.len()].copy_from_slice(plaintext);
    let ct = Aes128CbcEnc::new(key.into(), IV.into())
        .encrypt_padded_mut::<Pkcs7>(&mut buf, plaintext.len())
        .expect("buffer has room for PKCS7 padding");
    base64::engine::general_purpose::STANDARD.encode(ct)
}

fn rsa_encrypt_hex(secret_key: &[u8; 16]) -> String {
    let mut padded = [0u8; 128];
    padded[128 - 16..].copy_from_slice(secret_key);
    let m = BigUint::from_bytes_be(&padded);
    let n = BigUint::parse_bytes(RSA_MODULUS_HEX.as_bytes(), 16).expect("valid hex modulus");
    let e = BigUint::from(RSA_EXPONENT);
    let c = m.modpow(&e, &n);
    let raw = c.to_bytes_be();
    let mut out = [0u8; 128];
    let start = 128usize.saturating_sub(raw.len());
    out[start..].copy_from_slice(&raw[raw.len().saturating_sub(128)..]);
    hex::encode(out)
}

/// NetEase `weapi` encryption matching `go-musicfox/netease-music/util/cryto.go`.
pub fn weapi_encrypt(json_payload: &str) -> (String, String) {
    let mut rng = rand::thread_rng();
    let mut secret_key = [0u8; 16];
    let mut rev_key = [0u8; 16];
    for i in 0..16 {
        let ch = STD_CHARS[rng.gen_range(0..STD_CHARS.len())];
        secret_key[i] = ch;
        rev_key[15 - i] = ch;
    }

    let first = aes_cbc_encrypt_base64(json_payload.as_bytes(), PRESET_KEY);
    let params = aes_cbc_encrypt_base64(first.as_bytes(), &rev_key);
    let enc_sec_key = rsa_encrypt_hex(&secret_key);
    (params, enc_sec_key)
}

pub fn generate_sdevice_id() -> String {
    const HEX: &[u8] = b"0123456789ABCDEF";
    let mut rng = rand::thread_rng();
    (0..52)
        .map(|_| HEX[rng.gen_range(0..HEX.len())] as char)
        .collect()
}

pub fn generate_chain_id(existing_sdevice_id: Option<&str>) -> String {
    let sdevice = existing_sdevice_id
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(generate_sdevice_id);
    let ts = chrono::Utc::now().timestamp_millis();
    format!("v1_{sdevice}_web_login_{ts}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_weapi_encrypt_shape() {
        let (params, enc_sec_key) = weapi_encrypt(r#"{"type":1}"#);
        assert!(!params.is_empty());
        assert_eq!(enc_sec_key.len(), 256);
        assert!(enc_sec_key.chars().all(|c| c.is_ascii_hexdigit()));
        let cid = generate_chain_id(None);
        assert!(cid.starts_with("v1_"));
        assert!(cid.contains("_web_login_"));
    }
}
