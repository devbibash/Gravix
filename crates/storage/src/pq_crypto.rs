//! Post-Quantum Hybrid Encryption (`X25519 + ML-KEM-768 + HKDF-SHA256 + ChaCha20-Poly1305`).
//!
//! Combines classical elliptic-curve Diffie-Hellman (`X25519`) with NIST FIPS 203
//! lattice-based key encapsulation (`ML-KEM-768`) via a transcript-bound `HKDF-SHA256`
//! combiner. Confidentiality holds as long as *either* X25519 or ML-KEM-768 remains unbroken.

use crate::error::{StorageError, StorageResult};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use fips203::ml_kem_768;
use fips203::traits::{Decaps, Encaps, KeyGen, SerDes};
use hkdf::Hkdf;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use x25519_dalek::{PublicKey as X25519Public, StaticSecret as X25519Secret};
use zeroize::Zeroizing;

pub const PQ_SUITE_LABEL: &str = "X25519 + ML-KEM-768 + ChaCha20-Poly1305";

const ENVELOPE_MAGIC: &[u8; 4] = b"GXPQ";
const FILE_MAGIC: &[u8; 4] = b"GXPF";
const FORMAT_VERSION: u8 = 1;
const MLKEM768_EK_LEN: usize = ml_kem_768::EK_LEN; // 1184
const MLKEM768_DK_LEN: usize = ml_kem_768::DK_LEN; // 2400
const MLKEM768_CT_LEN: usize = ml_kem_768::CT_LEN; // 1088
const ENVELOPE_HEADER_LEN: usize = 4 + 1 + 16 + 32 + MLKEM768_CT_LEN; // 1141 bytes
const FILE_FRAME_PLAIN_LEN: usize = 64 * 1024;

#[derive(Clone, Serialize, Deserialize)]
pub struct HybridPublicKey {
    pub x25519_pk: [u8; 32],
    pub mlkem768_ek: Vec<u8>,
}

impl HybridPublicKey {
    /// Short human-readable SHA-256 key fingerprint (e.g. `PQH-4A9F1C2B-88E012D4`).
    pub fn fingerprint(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"Gravix-PQHybrid-PubKey-v1");
        hasher.update(self.x25519_pk);
        hasher.update(&self.mlkem768_ek);
        let digest = hasher.finalize();
        let hex_str = hex::encode_upper(&digest[..8]);
        format!("PQH-{}-{}", &hex_str[0..8], &hex_str[8..16])
    }
}

#[derive(Serialize, Deserialize)]
struct StoredKeyFile {
    version: u8,
    x25519_sk: [u8; 32],
    x25519_pk: [u8; 32],
    mlkem768_dk: Vec<u8>,
    mlkem768_ek: Vec<u8>,
}

pub struct HybridKeyPair {
    x25519_sk: Zeroizing<[u8; 32]>,
    mlkem768_dk: Zeroizing<Vec<u8>>,
    pub public: HybridPublicKey,
}

impl HybridKeyPair {
    /// Generate a fresh `X25519 + ML-KEM-768` hybrid keypair using OS CSPRNG.
    pub fn generate() -> StorageResult<Self> {
        let mut x_seed = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(x_seed.as_mut());
        let x_secret = X25519Secret::from(*x_seed);
        let x_public = X25519Public::from(&x_secret);

        let (mlkem_ek, mlkem_dk) = ml_kem_768::KG::try_keygen_with_rng(&mut OsRng)
            .map_err(|e| StorageError::Crypto(format!("ML-KEM-768 keygen failed: {e}")))?;

        let ek_bytes = mlkem_ek.into_bytes().to_vec();
        let dk_bytes = Zeroizing::new(mlkem_dk.into_bytes().to_vec());

        Ok(Self {
            x25519_sk: Zeroizing::new(x_secret.to_bytes()),
            mlkem768_dk: dk_bytes,
            public: HybridPublicKey {
                x25519_pk: x_public.to_bytes(),
                mlkem768_ek: ek_bytes,
            },
        })
    }

    /// Load an existing hybrid keypair from disk or atomically generate and persist a new one.
    pub fn load_or_generate(path: impl AsRef<Path>) -> StorageResult<Self> {
        let path = path.as_ref();
        if path.exists() {
            return Self::load(path);
        }
        let kp = Self::generate()?;
        kp.save_restricted(path)?;
        Ok(kp)
    }

    pub fn save_restricted(&self, path: impl AsRef<Path>) -> StorageResult<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        let stored = StoredKeyFile {
            version: FORMAT_VERSION,
            x25519_sk: *self.x25519_sk,
            x25519_pk: self.public.x25519_pk,
            mlkem768_dk: (*self.mlkem768_dk).clone(),
            mlkem768_ek: self.public.mlkem768_ek.clone(),
        };
        let mut raw = Zeroizing::new(serde_json::to_vec(&stored)?);

        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(".tmp");
        let tmp_path = std::path::PathBuf::from(tmp_os);

        {
            let mut f = File::create(&tmp_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
            }
            f.write_all(&raw)?;
            f.sync_all()?;
        }
        raw.as_mut_slice().fill(0);
        fs::rename(&tmp_path, path)?;
        Ok(())
    }

    pub fn load(path: impl AsRef<Path>) -> StorageResult<Self> {
        let raw = Zeroizing::new(fs::read(path)?);
        let stored: StoredKeyFile = serde_json::from_slice(&raw)?;
        if stored.version != FORMAT_VERSION {
            return Err(StorageError::Crypto(format!(
                "unsupported hybrid key version {}",
                stored.version
            )));
        }
        if stored.mlkem768_ek.len() != MLKEM768_EK_LEN
            || stored.mlkem768_dk.len() != MLKEM768_DK_LEN
        {
            return Err(StorageError::Crypto(
                "invalid ML-KEM-768 key dimensions".into(),
            ));
        }
        Ok(Self {
            x25519_sk: Zeroizing::new(stored.x25519_sk),
            mlkem768_dk: Zeroizing::new(stored.mlkem768_dk),
            public: HybridPublicKey {
                x25519_pk: stored.x25519_pk,
                mlkem768_ek: stored.mlkem768_ek,
            },
        })
    }
}

/// Seal `plaintext` to `recipient` using `X25519 + ML-KEM-768` hybrid KEM and `ChaCha20-Poly1305`.
pub fn seal_hybrid(
    recipient: &HybridPublicKey,
    plaintext: &[u8],
    aad: &[u8],
) -> StorageResult<Vec<u8>> {
    let ek_arr: [u8; MLKEM768_EK_LEN] = recipient
        .mlkem768_ek
        .as_slice()
        .try_into()
        .map_err(|_| StorageError::Crypto("invalid ML-KEM-768 public key length".into()))?;
    let mlkem_ek = ml_kem_768::EncapsKey::try_from_bytes(ek_arr)
        .map_err(|e| StorageError::Crypto(format!("invalid ML-KEM-768 encaps key: {e}")))?;

    // 1. Post-quantum ML-KEM-768 encapsulation
    let (mlkem_ss, mlkem_ct) = mlkem_ek
        .try_encaps_with_rng(&mut OsRng)
        .map_err(|e| StorageError::Crypto(format!("ML-KEM-768 encaps failed: {e}")))?;
    let mlkem_ss_bytes = Zeroizing::new(mlkem_ss.into_bytes());
    let mlkem_ct_bytes = mlkem_ct.into_bytes();

    // 2. Classical ephemeral X25519 ECDH
    let mut eph_seed = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(eph_seed.as_mut());
    let eph_sk = X25519Secret::from(*eph_seed);
    let eph_pk = X25519Public::from(&eph_sk);
    let rec_x_pk = X25519Public::from(recipient.x25519_pk);
    let x_ss = Zeroizing::new(eph_sk.diffie_hellman(&rec_x_pk).to_bytes());

    // 3. Random salt + transcript-bound HKDF-SHA256 combiner
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    let (aead_key, nonce_bytes) = derive_hybrid_aead_key(
        &salt,
        &mlkem_ss_bytes,
        &x_ss,
        eph_pk.as_bytes(),
        &recipient.x25519_pk,
        aad,
    )?;

    // 4. ChaCha20-Poly1305 AEAD encryption
    let cipher = ChaCha20Poly1305::new(Key::from_slice(&*aead_key));
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| StorageError::Crypto("ChaCha20-Poly1305 encryption failed".into()))?;

    let mut out = Vec::with_capacity(ENVELOPE_HEADER_LEN + ciphertext.len());
    out.extend_from_slice(ENVELOPE_MAGIC);
    out.push(FORMAT_VERSION);
    out.extend_from_slice(&salt);
    out.extend_from_slice(eph_pk.as_bytes());
    out.extend_from_slice(&mlkem_ct_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Open and authenticate a `GXPQ` hybrid-encrypted envelope.
pub fn open_hybrid(keypair: &HybridKeyPair, envelope: &[u8], aad: &[u8]) -> StorageResult<Vec<u8>> {
    if envelope.len() < ENVELOPE_HEADER_LEN + 16 {
        return Err(StorageError::Crypto("hybrid envelope truncated".into()));
    }
    if &envelope[0..4] != ENVELOPE_MAGIC {
        return Err(StorageError::Crypto("invalid hybrid envelope magic".into()));
    }
    if envelope[4] != FORMAT_VERSION {
        return Err(StorageError::Crypto(format!(
            "unsupported hybrid envelope version {}",
            envelope[4]
        )));
    }

    let salt = &envelope[5..21];
    let eph_pk_bytes: [u8; 32] = envelope[21..53].try_into().unwrap();
    let ct_start = 53;
    let ct_end = ct_start + MLKEM768_CT_LEN;
    let mlkem_ct_arr: [u8; MLKEM768_CT_LEN] = envelope[ct_start..ct_end].try_into().unwrap();
    let aead_ct = &envelope[ct_end..];

    // 1. ML-KEM-768 decapsulation
    let dk_arr: [u8; MLKEM768_DK_LEN] = keypair
        .mlkem768_dk
        .as_slice()
        .try_into()
        .map_err(|_| StorageError::Crypto("invalid ML-KEM-768 secret key length".into()))?;
    let mlkem_dk = ml_kem_768::DecapsKey::try_from_bytes(dk_arr)
        .map_err(|e| StorageError::Crypto(format!("invalid ML-KEM-768 decaps key: {e}")))?;
    let mlkem_ct = ml_kem_768::CipherText::try_from_bytes(mlkem_ct_arr)
        .map_err(|e| StorageError::Crypto(format!("invalid ML-KEM-768 ciphertext: {e}")))?;
    let mlkem_ss = mlkem_dk
        .try_decaps(&mlkem_ct)
        .map_err(|e| StorageError::Crypto(format!("ML-KEM-768 decaps failed: {e}")))?;
    let mlkem_ss_bytes = Zeroizing::new(mlkem_ss.into_bytes());

    // 2. X25519 ECDH
    let x_sk = X25519Secret::from(*keypair.x25519_sk);
    let eph_pk = X25519Public::from(eph_pk_bytes);
    let x_ss = Zeroizing::new(x_sk.diffie_hellman(&eph_pk).to_bytes());

    // 3. Derive identical AEAD key & nonce
    let (aead_key, nonce_bytes) = derive_hybrid_aead_key(
        salt,
        &mlkem_ss_bytes,
        &x_ss,
        &eph_pk_bytes,
        &keypair.public.x25519_pk,
        aad,
    )?;

    // 4. Authenticate & decrypt
    let cipher = ChaCha20Poly1305::new(Key::from_slice(&*aead_key));
    cipher
        .decrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload { msg: aead_ct, aad },
        )
        .map_err(|_| {
            StorageError::Crypto(
                "hybrid AEAD authentication failed (wrong key or tampered ciphertext)".into(),
            )
        })
}

/// Stream-encrypt a file on disk using a hybrid-wrapped 256-bit file DEK and framed ChaCha20-Poly1305.
pub fn encrypt_file_hybrid(
    recipient: &HybridPublicKey,
    src_path: impl AsRef<Path>,
    dst_path: impl AsRef<Path>,
) -> StorageResult<()> {
    let mut dek = Zeroizing::new([0u8; 32]);
    let mut base_nonce = [0u8; 4];
    OsRng.fill_bytes(dek.as_mut());
    OsRng.fill_bytes(&mut base_nonce);

    let mut key_block = Zeroizing::new([0u8; 36]);
    key_block[..32].copy_from_slice(&*dek);
    key_block[32..36].copy_from_slice(&base_nonce);

    let wrapped_header = seal_hybrid(recipient, &*key_block, b"Gravix-PQFile-Header-v1")?;

    let mut src = File::open(src_path)?;
    let mut dst = File::create(dst_path)?;
    dst.write_all(FILE_MAGIC)?;
    dst.write_all(&[FORMAT_VERSION])?;
    dst.write_all(&(wrapped_header.len() as u32).to_le_bytes())?;
    dst.write_all(&wrapped_header)?;

    let cipher = ChaCha20Poly1305::new(Key::from_slice(&*dek));
    let mut buf = vec![0u8; FILE_FRAME_PLAIN_LEN];
    let mut frame_idx: u64 = 0;

    loop {
        let n = src.read(&mut buf)?;
        let is_final = n == 0;
        let mut nonce = [0u8; 12];
        nonce[0..4].copy_from_slice(&base_nonce);
        nonce[4..12].copy_from_slice(&frame_idx.to_le_bytes());

        let aad = if is_final {
            b"FINAL" as &[u8]
        } else {
            b"FRAME"
        };
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &buf[..n],
                    aad,
                },
            )
            .map_err(|_| StorageError::Crypto("file frame encryption failed".into()))?;

        dst.write_all(&(ct.len() as u32).to_le_bytes())?;
        dst.write_all(&ct)?;

        if is_final {
            break;
        }
        frame_idx = frame_idx
            .checked_add(1)
            .ok_or_else(|| StorageError::Crypto("file frame counter overflow".into()))?;
    }

    dst.sync_all()?;
    Ok(())
}

/// Stream-decrypt a `GXPF` quantum-hybrid encrypted file on disk.
pub fn decrypt_file_hybrid(
    keypair: &HybridKeyPair,
    src_path: impl AsRef<Path>,
    dst_path: impl AsRef<Path>,
) -> StorageResult<()> {
    let mut src = File::open(src_path)?;
    let mut magic = [0u8; 5];
    src.read_exact(&mut magic)?;
    if &magic[0..4] != FILE_MAGIC || magic[4] != FORMAT_VERSION {
        return Err(StorageError::Crypto(
            "invalid GXPF encrypted file header".into(),
        ));
    }

    let mut hdr_len_buf = [0u8; 4];
    src.read_exact(&mut hdr_len_buf)?;
    let hdr_len = u32::from_le_bytes(hdr_len_buf) as usize;
    if hdr_len > 16 * 1024 {
        return Err(StorageError::Crypto(
            "corrupt GXPF wrapped header length".into(),
        ));
    }
    let mut wrapped_header = vec![0u8; hdr_len];
    src.read_exact(&mut wrapped_header)?;

    let key_block = Zeroizing::new(open_hybrid(
        keypair,
        &wrapped_header,
        b"Gravix-PQFile-Header-v1",
    )?);
    if key_block.len() != 36 {
        return Err(StorageError::Crypto(
            "invalid unwrapped file DEK length".into(),
        ));
    }

    let cipher = ChaCha20Poly1305::new(Key::from_slice(&key_block[..32]));
    let mut base_nonce = [0u8; 4];
    base_nonce.copy_from_slice(&key_block[32..36]);

    let mut dst = File::create(dst_path)?;
    let mut frame_idx: u64 = 0;

    loop {
        let mut ct_len_buf = [0u8; 4];
        src.read_exact(&mut ct_len_buf).map_err(|_| {
            StorageError::Crypto("truncated GXPF file (missing authenticated EOF frame)".into())
        })?;
        let ct_len = u32::from_le_bytes(ct_len_buf) as usize;
        if ct_len > FILE_FRAME_PLAIN_LEN + 64 {
            return Err(StorageError::Crypto("oversized GXPF frame".into()));
        }

        let mut ct = vec![0u8; ct_len];
        src.read_exact(&mut ct)?;

        let mut nonce = [0u8; 12];
        nonce[0..4].copy_from_slice(&base_nonce);
        nonce[4..12].copy_from_slice(&frame_idx.to_le_bytes());

        // A 16-byte ciphertext corresponds to the 0-byte FINAL EOF authentication frame.
        if ct_len == 16 {
            let plain = cipher
                .decrypt(
                    Nonce::from_slice(&nonce),
                    Payload {
                        msg: &ct,
                        aad: b"FINAL",
                    },
                )
                .map_err(|_| StorageError::Crypto("EOF frame authentication failed".into()))?;
            debug_assert!(plain.is_empty());
            break;
        }

        let plain = cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &ct,
                    aad: b"FRAME",
                },
            )
            .map_err(|_| {
                StorageError::Crypto(format!("frame {frame_idx} authentication failed"))
            })?;
        dst.write_all(&plain)?;
        frame_idx += 1;
    }

    dst.sync_all()?;
    Ok(())
}

fn derive_hybrid_aead_key(
    salt: &[u8],
    mlkem_ss: &[u8; 32],
    x25519_ss: &[u8; 32],
    eph_x25519_pk: &[u8; 32],
    rec_x25519_pk: &[u8; 32],
    aad: &[u8],
) -> StorageResult<(Zeroizing<[u8; 32]>, [u8; 12])> {
    let mut ikm = Zeroizing::new([0u8; 64]);
    ikm[..32].copy_from_slice(mlkem_ss);
    ikm[32..].copy_from_slice(x25519_ss);

    let aad_hash = Sha256::digest(aad);
    let mut info = Vec::with_capacity(18 + 32 + 32 + 32);
    info.extend_from_slice(b"Gravix-PQHybrid-v1");
    info.extend_from_slice(eph_x25519_pk);
    info.extend_from_slice(rec_x25519_pk);
    info.extend_from_slice(&aad_hash);

    let hk = Hkdf::<Sha256>::new(Some(salt), &*ikm);
    let mut okm = Zeroizing::new([0u8; 44]);
    hk.expand(&info, okm.as_mut())
        .map_err(|_| StorageError::Crypto("HKDF expansion failed".into()))?;

    let mut key = Zeroizing::new([0u8; 32]);
    let mut nonce = [0u8; 12];
    key.copy_from_slice(&okm[..32]);
    nonce.copy_from_slice(&okm[32..44]);
    Ok((key, nonce))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn hybrid_seal_open_and_tamper_detection() {
        let kp = HybridKeyPair::generate().unwrap();
        assert!(kp.public.fingerprint().starts_with("PQH-"));

        let secret_msg = b"Bearer super-secret-session-token-12345";
        let aad = b"download:auth_header";
        let env = seal_hybrid(&kp.public, secret_msg, aad).unwrap();

        let opened = open_hybrid(&kp, &env, aad).unwrap();
        assert_eq!(opened, secret_msg);

        // Wrong AAD must fail authentication
        assert!(open_hybrid(&kp, &env, b"wrong-context").is_err());

        // Flipped bit in ML-KEM ciphertext or AEAD tag must fail authentication
        let mut tampered = env.clone();
        tampered[100] ^= 0x01;
        assert!(open_hybrid(&kp, &tampered, aad).is_err());
    }

    #[test]
    fn keypair_persistence_and_streaming_file_encryption() {
        let dir = tempdir().unwrap();
        let key_path = dir.path().join("vault.gxkey");
        let plain_path = dir.path().join("payload.bin");
        let enc_path = dir.path().join("payload.bin.gxenc");
        let dec_path = dir.path().join("payload.dec.bin");

        let kp = HybridKeyPair::load_or_generate(&key_path).unwrap();
        let kp_reloaded = HybridKeyPair::load_or_generate(&key_path).unwrap();
        assert_eq!(kp.public.fingerprint(), kp_reloaded.public.fingerprint());

        // 150 KiB multi-frame test payload
        let mut original = vec![0u8; 150 * 1024];
        for (i, b) in original.iter_mut().enumerate() {
            *b = ((i * 97 + 13) & 0xFF) as u8;
        }
        fs::write(&plain_path, &original).unwrap();

        encrypt_file_hybrid(&kp.public, &plain_path, &enc_path).unwrap();
        assert_ne!(fs::read(&enc_path).unwrap(), original);

        decrypt_file_hybrid(&kp_reloaded, &enc_path, &dec_path).unwrap();
        assert_eq!(fs::read(&dec_path).unwrap(), original);
    }
}
