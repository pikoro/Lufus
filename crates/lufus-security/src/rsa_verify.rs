//! Pure-Rust RSA-2048 PKCS#1 v1.5 SHA-256 signature verification
//! (replaces Windows CryptoAPI `pki.c:ValidateOpensslSignature()`).

use lufus_core::{LufusError, Result};
use rsa::pkcs1v15::{Signature, VerifyingKey};
use rsa::signature::Verifier;
use rsa::{BigUint, RsaPublicKey};
use sha2::Sha256;

/// Verify an RSA PKCS#1 v1.5 SHA-256 signature using a raw big-endian public modulus and
/// exponent (typically `65537`).
pub fn verify_rsa_sha256_raw(
    modulus_be: &[u8],
    exponent: u32,
    message: &[u8],
    signature_bytes: &[u8],
) -> Result<bool> {
    let n = BigUint::from_bytes_be(modulus_be);
    let e = BigUint::from(exponent);
    let pub_key = RsaPublicKey::new(n, e)
        .map_err(|err| LufusError::InvalidArgument(format!("invalid RSA public key: {err}")))?;
    let verifying_key = VerifyingKey::<Sha256>::new(pub_key);
    let sig = Signature::try_from(signature_bytes)
        .map_err(|err| LufusError::InvalidArgument(format!("invalid RSA signature: {err}")))?;
    Ok(verifying_key.verify(message, &sig).is_ok())
}
