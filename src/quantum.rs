//! Protect one fresh Ed25519 identity per host. Only the generated secret
//! reconstructs the ML-KEM decapsulation key. It never goes in the key file.
use crate::{sshconfig::Host, util};
use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit,
};
use base64ct::{Base64UrlUnpadded, Encoding};
use ml_kem::{ml_kem_1024::Ciphertext, Decapsulate, DecapsulationKey1024, Encapsulate};
use sha2::{Digest, Sha512};
use ssh_key::{private::Ed25519Keypair, LineEnding, PrivateKey};
use std::fs;
use std::io::{Read, Write};
use tempfile::{Builder, TempPath};
use zeroize::Zeroizing;

const MAGIC: &[u8] = b"servers-pq-v1\0";
const PREFIX: &str = "~/.servers/keys/";
const INVALID: &str = "invalid post-quantum key or damaged encrypted identity";

pub fn protected(identity: &str) -> bool {
    identity.starts_with(PREFIX) && identity.ends_with(".pq")
}

// Use a uniformly random 256-bit secret, not a human-chosen password. Expand it
// to the 64-byte ML-KEM seed (d || z) so every input byte contributes to d.
fn decapsulation_key(secret: &str) -> Result<DecapsulationKey1024, String> {
    let mut raw = Zeroizing::new([0u8; 32]);
    let bytes = Base64UrlUnpadded::decode(secret, &mut *raw).map_err(|_| INVALID)?;
    if bytes.len() != 32 {
        return Err(INVALID.into());
    }
    let seed = Zeroizing::new(Sha512::digest(bytes));
    Ok(DecapsulationKey1024::from_seed(*seed))
}

pub struct NewKey {
    pub public: String,
    pub secret: Zeroizing<String>,
    pub identity: String,
    // Automatically roll back if installation or config update fails.
    pub file: TempPath,
}

pub fn generate(endpoint: &str) -> Result<NewKey, String> {
    let mut random = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut *random).map_err(|e| e.to_string())?;
    let secret = Zeroizing::new(Base64UrlUnpadded::encode_string(&*random));
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut *seed).map_err(|e| e.to_string())?;
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
    let public = key.public_key().to_openssh().map_err(|e| e.to_string())?;
    let encrypted = seal(&secret, endpoint, &seed)?;

    let dir = util::servers_dir().join("keys");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut file = Builder::new()
        .prefix("key-")
        .rand_bytes(16)
        .suffix(".pq")
        .tempfile_in(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    file.write_all(&encrypted)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|e| format!("cannot save encrypted identity: {e}"))?;
    let identity = format!(
        "{PREFIX}{}",
        file.path().file_name().unwrap().to_string_lossy()
    );
    Ok(NewKey {
        public,
        secret,
        identity,
        file: file.into_temp_path(),
    })
}

// v1 = magic | ML-KEM-1024 ciphertext | 96-bit nonce | Ed25519 seed + GCM tag.
// Bind to the endpoint, not the local alias, so 'servers rename' still works.
fn seal(secret: &str, endpoint: &str, seed: &[u8; 32]) -> Result<Vec<u8>, String> {
    let dk = decapsulation_key(secret)?;
    let (ct, shared) = dk.encapsulation_key().encapsulate();
    let shared = Zeroizing::new(shared);
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
    let encrypted = Aes256Gcm::new(&shared)
        .encrypt(
            &nonce.into(),
            Payload {
                msg: seed,
                aad: endpoint.as_bytes(),
            },
        )
        .map_err(|_| "could not encrypt SSH key")?;
    Ok([MAGIC, ct.as_slice(), &nonce, &encrypted].concat())
}

fn open(secret: &str, endpoint: &str, data: &[u8]) -> Result<PrivateKey, String> {
    let body = data.strip_prefix(MAGIC).ok_or(INVALID)?;
    let (ct, rest) = body
        .split_at_checked(Ciphertext::default().len())
        .ok_or(INVALID)?;
    let (nonce, encrypted) = rest.split_at_checked(12).ok_or(INVALID)?;
    let dk = decapsulation_key(secret)?;
    let shared = Zeroizing::new(dk.decapsulate(ct.try_into().map_err(|_| INVALID)?));
    let seed = Zeroizing::new(
        Aes256Gcm::new(&shared)
            .decrypt(
                nonce.try_into().map_err(|_| INVALID)?,
                Payload {
                    msg: encrypted,
                    aad: endpoint.as_bytes(),
                },
            )
            .map_err(|_| INVALID)?,
    );
    Ok(PrivateKey::from(Ed25519Keypair::from_seed(
        seed.as_slice().try_into().map_err(|_| INVALID)?,
    )))
}

pub fn unlock(host: &Host, identity: &str) -> Result<Zeroizing<String>, String> {
    let path = util::expand_path(identity);
    let mut data = Vec::new();
    fs::File::open(&path)
        .and_then(|f| f.take(4096).read_to_end(&mut data))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let prompt = format!("{} — Post-quantum key: ", host.alias);
    let secret = Zeroizing::new(util::read_password(&prompt)?);
    open(&secret, &host.endpoint(), &data)?
        .to_openssh(LineEnding::LF)
        .map_err(|e| format!("SSH private key: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_reject_wrong_secret_endpoint_and_tampering() {
        let secret = Base64UrlUnpadded::encode_string(&[1; 32]);
        let other = Base64UrlUnpadded::encode_string(&[2; 32]);
        let seed = [3; 32];
        let endpoint = "user@host";
        let mut data = seal(&secret, endpoint, &seed).unwrap();
        let key = open(&secret, endpoint, &data).unwrap();
        assert_eq!(
            key.public_key(),
            PrivateKey::from(Ed25519Keypair::from_seed(&seed)).public_key()
        );
        assert!(!data.windows(32).any(|s| s == seed));
        assert!(open("", endpoint, &data).is_err());
        assert!(open(&other, endpoint, &data).is_err());
        assert!(open(&secret, "user@other", &data).is_err());
        assert!(open(&secret, endpoint, &data[..20]).is_err());
        for i in [0, MAGIC.len(), data.len() - 1] {
            data[i] ^= 1;
            assert!(open(&secret, endpoint, &data).is_err());
            data[i] ^= 1;
        }
    }
}
