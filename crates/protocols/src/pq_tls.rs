//! Post-Quantum Hybrid TLS 1.3 Key Exchange (`X25519MLKEM768`, IANA `0x11ec`).
//!
//! Implements `X25519MLKEM768` from `draft-ietf-tls-ecdhe-mlkem` on top of
//! `rustls::crypto::ring::default_provider()` (ring ships no ML-KEM). The X25519 half is also
//! offered as its own key share, so non-PQ servers finish without a HelloRetryRequest.

use fips203::ml_kem_768;
use fips203::traits::{Decaps, KeyGen, SerDes};
use rand_core::{OsRng, RngCore};
use rustls::crypto::{ActiveKeyExchange, CryptoProvider, SharedSecret, SupportedKxGroup};
use rustls::{Error as TlsError, NamedGroup, PeerMisbehaved, ProtocolVersion};
use std::sync::Arc;
use x25519_dalek::{PublicKey as X25519Public, StaticSecret as X25519Secret};
use zeroize::Zeroizing;

/// IANA TLS NamedGroup codepoint for `X25519MLKEM768` (`0x11ec`).
pub const X25519_MLKEM768_CODEPOINT: u16 = 0x11ec;

const CLIENT_SHARE_LEN: usize = ml_kem_768::EK_LEN + 32; // 1184 + 32 = 1216
const SERVER_SHARE_LEN: usize = ml_kem_768::CT_LEN + 32; // 1088 + 32 = 1120

pub fn pq_hybrid_named_group() -> NamedGroup {
    NamedGroup::from(X25519_MLKEM768_CODEPOINT)
}

pub fn is_pq_hybrid_group(group: NamedGroup) -> bool {
    u16::from(group) == X25519_MLKEM768_CODEPOINT
}

/// Build a `rustls` `CryptoProvider` with `X25519MLKEM768` as the top-priority
/// key exchange group, backed by `ring` for classical suites and signatures.
#[allow(deprecated)]
pub fn pq_hybrid_crypto_provider() -> Arc<CryptoProvider> {
    let mut provider = rustls::crypto::ring::default_provider();
    provider.kx_groups.insert(0, &X25519MlKem768Group);
    Arc::new(provider)
}

/// Build a classical-only `CryptoProvider` (used if the user explicitly disables PQ-TLS).
#[allow(deprecated)]
pub fn classical_crypto_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

#[derive(Debug)]
pub struct X25519MlKem768Group;

impl SupportedKxGroup for X25519MlKem768Group {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, TlsError> {
        let (mlkem_ek, mlkem_dk) = ml_kem_768::KG::try_keygen_with_rng(&mut OsRng)
            .map_err(|_| TlsError::General("ML-KEM-768 keygen failed".into()))?;

        let mut x_seed = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(x_seed.as_mut());
        let x_sk = X25519Secret::from(*x_seed);
        let x_pk = X25519Public::from(&x_sk);

        // Per draft-ietf-tls-ecdhe-mlkem:
        // client KeyShareEntry = mlkem768_ek (1184) || x25519_pk (32)
        let mut combined_pub = Vec::with_capacity(CLIENT_SHARE_LEN);
        combined_pub.extend_from_slice(&mlkem_ek.into_bytes());
        combined_pub.extend_from_slice(x_pk.as_bytes());

        Ok(Box::new(ActiveHybridKx {
            x25519_sk: Zeroizing::new(x_sk.to_bytes()),
            mlkem_dk_bytes: Zeroizing::new(mlkem_dk.into_bytes().to_vec()),
            combined_pub,
        }))
    }

    fn name(&self) -> NamedGroup {
        pq_hybrid_named_group()
    }

    // Hybrid groups exist only in TLS 1.3; never advertise them in a TLS 1.2 handshake.
    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }
}

struct ActiveHybridKx {
    x25519_sk: Zeroizing<[u8; 32]>,
    mlkem_dk_bytes: Zeroizing<Vec<u8>>,
    combined_pub: Vec<u8>,
}

impl ActiveKeyExchange for ActiveHybridKx {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, TlsError> {
        if peer_pub_key.len() != SERVER_SHARE_LEN {
            return Err(TlsError::from(PeerMisbehaved::InvalidKeyShare));
        }

        let ct_arr: [u8; ml_kem_768::CT_LEN] = peer_pub_key[..ml_kem_768::CT_LEN]
            .try_into()
            .map_err(|_| TlsError::from(PeerMisbehaved::InvalidKeyShare))?;
        let peer_x_bytes: [u8; 32] = peer_pub_key[ml_kem_768::CT_LEN..]
            .try_into()
            .map_err(|_| TlsError::from(PeerMisbehaved::InvalidKeyShare))?;

        let dk_arr: [u8; ml_kem_768::DK_LEN] = self
            .mlkem_dk_bytes
            .as_slice()
            .try_into()
            .map_err(|_| TlsError::General("corrupt ML-KEM-768 dk".into()))?;
        let mlkem_dk = ml_kem_768::DecapsKey::try_from_bytes(dk_arr)
            .map_err(|_| TlsError::General("invalid ML-KEM-768 dk".into()))?;
        let mlkem_ct = ml_kem_768::CipherText::try_from_bytes(ct_arr)
            .map_err(|_| TlsError::from(PeerMisbehaved::InvalidKeyShare))?;

        let mlkem_ss = mlkem_dk
            .try_decaps(&mlkem_ct)
            .map_err(|_| TlsError::from(PeerMisbehaved::InvalidKeyShare))?;
        let mlkem_ss_bytes = Zeroizing::new(mlkem_ss.into_bytes());

        let x_ss = x25519_shared(&self.x25519_sk, peer_x_bytes)?;

        // Combined shared secret = mlkem768_ss (32) || x25519_ss (32)
        let mut combined_ss = Zeroizing::new([0u8; 64]);
        combined_ss[..32].copy_from_slice(&*mlkem_ss_bytes);
        combined_ss[32..].copy_from_slice(&*x_ss);

        Ok(SharedSecret::from(&combined_ss[..]))
    }

    fn hybrid_component(&self) -> Option<(NamedGroup, &[u8])> {
        Some((NamedGroup::X25519, &self.combined_pub[ml_kem_768::EK_LEN..]))
    }

    fn complete_hybrid_component(
        self: Box<Self>,
        peer_pub_key: &[u8],
    ) -> Result<SharedSecret, TlsError> {
        let peer: [u8; 32] = peer_pub_key
            .try_into()
            .map_err(|_| TlsError::from(PeerMisbehaved::InvalidKeyShare))?;
        let x_ss = x25519_shared(&self.x25519_sk, peer)?;
        Ok(SharedSecret::from(&x_ss[..]))
    }

    fn pub_key(&self) -> &[u8] {
        &self.combined_pub
    }

    fn group(&self) -> NamedGroup {
        pq_hybrid_named_group()
    }
}

fn x25519_shared(sk: &[u8; 32], peer: [u8; 32]) -> Result<Zeroizing<[u8; 32]>, TlsError> {
    let x_ss = Zeroizing::new(
        X25519Secret::from(*sk)
            .diffie_hellman(&X25519Public::from(peer))
            .to_bytes(),
    );
    // Reject all-zero X25519 shared secret per RFC 8446 Section 7.4.2
    if x_ss.iter().all(|&b| b == 0) {
        return Err(TlsError::from(PeerMisbehaved::InvalidKeyShare));
    }
    Ok(x_ss)
}

/// Simulate server-side encapsulation for unit-testing `X25519MlKem768Group`.
#[cfg(test)]
fn server_encapsulate(client_share: &[u8]) -> (Vec<u8>, [u8; 64]) {
    use fips203::traits::Encaps;
    assert_eq!(client_share.len(), CLIENT_SHARE_LEN);
    let ek_arr: [u8; ml_kem_768::EK_LEN] = client_share[..ml_kem_768::EK_LEN].try_into().unwrap();
    let client_x_arr: [u8; 32] = client_share[ml_kem_768::EK_LEN..].try_into().unwrap();

    let ek = ml_kem_768::EncapsKey::try_from_bytes(ek_arr).unwrap();
    let (mlkem_ss, mlkem_ct) = ek.try_encaps_with_rng(&mut OsRng).unwrap();

    let mut srv_seed = [0u8; 32];
    OsRng.fill_bytes(&mut srv_seed);
    let srv_sk = X25519Secret::from(srv_seed);
    let srv_pk = X25519Public::from(&srv_sk);
    let x_ss = srv_sk.diffie_hellman(&X25519Public::from(client_x_arr));

    let mut server_share = Vec::with_capacity(SERVER_SHARE_LEN);
    server_share.extend_from_slice(&mlkem_ct.into_bytes());
    server_share.extend_from_slice(srv_pk.as_bytes());

    let mut combined_ss = [0u8; 64];
    combined_ss[..32].copy_from_slice(&mlkem_ss.into_bytes());
    combined_ss[32..].copy_from_slice(x_ss.as_bytes());
    (server_share, combined_ss)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x25519_mlkem768_tls_kx_roundtrip_and_invalid_share_rejection() {
        let kx = X25519MlKem768Group.start().unwrap();
        assert_eq!(kx.pub_key().len(), CLIENT_SHARE_LEN);
        assert!(is_pq_hybrid_group(kx.group()));

        let (server_share, expected_secret) = server_encapsulate(kx.pub_key());
        let client_secret = kx.complete(&server_share).unwrap();
        assert_eq!(client_secret.secret_bytes(), &expected_secret[..]);

        // Reject malformed server share length
        let kx2 = X25519MlKem768Group.start().unwrap();
        assert!(kx2.complete(&[0u8; 64]).is_err());

        // Classical X25519 share is offered separately and completes on its own
        let kx3 = X25519MlKem768Group.start().unwrap();
        let (group, x_pub) = kx3.hybrid_component().unwrap();
        assert_eq!(group, NamedGroup::X25519);
        let srv_sk = X25519Secret::from([7u8; 32]);
        let x_pub: [u8; 32] = x_pub.try_into().unwrap();
        let expected = srv_sk.diffie_hellman(&X25519Public::from(x_pub));
        let srv_pk = X25519Public::from(&srv_sk);
        let got = kx3.complete_hybrid_component(srv_pk.as_bytes()).unwrap();
        assert_eq!(got.secret_bytes(), expected.as_bytes());

        // All-zero (small-order) peer key is rejected; group is TLS 1.3 only
        let kx4 = X25519MlKem768Group.start().unwrap();
        assert!(kx4.complete_hybrid_component(&[0u8; 32]).is_err());
        assert!(!X25519MlKem768Group.usable_for_version(ProtocolVersion::TLSv1_2));
    }
}
