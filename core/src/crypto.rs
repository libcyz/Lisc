use aes::cipher::{block_padding::Pkcs7, BlockEncrypt, BlockEncryptMut, KeyInit, KeyIvInit};
use base64::Engine;
use num_bigint::BigUint;
use rand::Rng;

type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;

const IV: &[u8; 16] = b"0102030405060708";
const PRESET_KEY: &[u8; 16] = b"0CoJUm6Qyw8W8jud";
const EAPI_KEY: &[u8; 16] = b"e82ckenh8dichen8";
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
    // 网易云采用无填充大整数幂模，需将 16 字节随机密钥右对齐填零至 128 字节
    padded[128 - 16..].copy_from_slice(secret_key);
    let m = BigUint::from_bytes_be(&padded);
    let n = BigUint::parse_bytes(RSA_MODULUS_HEX.as_bytes(), 16).expect("valid hex modulus");
    let e = BigUint::from(RSA_EXPONENT);
    let raw = m.modpow(&e, &n).to_bytes_be();

    let mut out = [0u8; 128];
    let start = 128usize.saturating_sub(raw.len());
    out[start..].copy_from_slice(&raw[raw.len().saturating_sub(128)..]);
    hex::encode(out)
}

/// 网易云 weapi 双层 AES-128-CBC 与 RSA 参数加密。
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

/// 网易云 eapi (MD5 + AES-128-ECB) 参数加密，用于写操作接口规避 weapi 风控。
pub fn eapi_encrypt(api_path: &str, json_payload: &str) -> String {
    let digest = md5_hex(format!("nobody{api_path}use{json_payload}md5forencrypt").as_bytes());
    let plain = format!("{api_path}-36cd479b6b5-{json_payload}-36cd479b6b5-{digest}");
    let raw = plain.as_bytes();
    let pad = 16 - (raw.len() % 16);
    let mut buf = Vec::with_capacity(raw.len() + pad);
    buf.extend_from_slice(raw);
    buf.resize(raw.len() + pad, pad as u8);

    let cipher = aes::Aes128::new(EAPI_KEY.into());
    for chunk in buf.chunks_exact_mut(16) {
        cipher.encrypt_block(chunk.into());
    }
    hex::encode_upper(&buf)
}

/* RFC 1321 MD5; self-contained to avoid adding a crate solely for eapi signing. */
fn md5_hex(input: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
        0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
        0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
        0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
        0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut msg = input.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in m.iter_mut().enumerate() {
            *w = u32::from_le_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let tmp = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(tmp.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    hex::encode(out)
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
    fn test_weapi_and_eapi_encrypt() {
        let (params, enc_sec_key) = weapi_encrypt(r#"{"type":1}"#);
        assert!(!params.is_empty());
        assert_eq!(enc_sec_key.len(), 256);
        assert!(enc_sec_key.chars().all(|c| c.is_ascii_hexdigit()));
        let cid = generate_chain_id(None);
        assert!(cid.starts_with("v1_"));
        assert!(cid.contains("_web_login_"));

        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            eapi_encrypt("/api/radio/like", r#"{"trackId":"1"}"#),
            "3273A967871D4EB16CEA8896BCFA19DE70FB38457ADC41D3AEC83C0D0F0DCE15\
             E5B42C9474AD4610CEF570DF69BB92561E29FFF66A37688842020E194B85EFC5\
             1809B09D4F157599BD0E89A2FDD63C9872CBC1C3EFF91DEF3B702A9808C1029B"
        );
    }
}
