//! Ed25519 signing over `anvilpack-v1\n` + the exact manifest bytes, fingerprints and key storage.
use std::path::PathBuf;
use std::sync::Mutex;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use rand_core::OsRng;
use sha2::{Digest, Sha256};

use super::{PackError, PackResult};

/// Domain separation prefix: a signature over the bare manifest never verifies.
pub const DOMAIN: &[u8] = b"anvilpack-v1\n";

fn message(manifest: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(DOMAIN.len() + manifest.len());
    m.extend_from_slice(DOMAIN);
    m.extend_from_slice(manifest);
    m
}

/// Base64 of the 64-byte signature, ready for `pack.sig`.
pub fn sign_manifest(key: &SigningKey, manifest: &[u8]) -> String {
    B64.encode(key.sign(&message(manifest)).to_bytes())
}

/// Lowercase hex SHA-256 of the 32-byte public key.
pub fn fingerprint(key: &VerifyingKey) -> String {
    hex(&Sha256::digest(key.as_bytes()))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `ed25519:<base64 public key>`, the form used in `pack.toml` and the trust API.
pub fn signer_string(key: &VerifyingKey) -> String {
    format!("ed25519:{}", B64.encode(key.as_bytes()))
}

pub fn parse_signer(signer: &str) -> PackResult<VerifyingKey> {
    let b64 = signer
        .strip_prefix("ed25519:")
        .ok_or_else(|| PackError::Invalid("signer must start with 'ed25519:'".into()))?;
    let raw = B64
        .decode(b64)
        .map_err(|_| PackError::Invalid("signer is not valid base64".into()))?;
    let arr: [u8; 32] = raw
        .try_into()
        .map_err(|_| PackError::Invalid("signer is not a 32-byte key".into()))?;
    VerifyingKey::from_bytes(&arr)
        .map_err(|_| PackError::Invalid("signer is not a valid key".into()))
}

pub(crate) fn check_signature(
    key: &VerifyingKey,
    manifest: &[u8],
    sig_b64: &[u8],
) -> PackResult<()> {
    let text = std::str::from_utf8(sig_b64).map_err(|_| PackError::BadSignature)?;
    let raw = B64
        .decode(text.trim())
        .map_err(|_| PackError::BadSignature)?;
    let sig = ed25519_dalek::Signature::from_slice(&raw).map_err(|_| PackError::BadSignature)?;
    key.verify_strict(&message(manifest), &sig)
        .map_err(|_| PackError::BadSignature)
}

/// Where the pack signing key lives.
pub trait KeyStore {
    fn load(&self) -> PackResult<Option<SigningKey>>;
    /// Creates a new key. Fails with a conflict when one exists; never overwrites.
    fn create(&self) -> PackResult<SigningKey>;
}

/// `<data_dir>/keys/pack-signing.key`: base64 of the 32-byte seed, mode `0600`.
pub struct FileKeyStore {
    path: PathBuf,
}

impl FileKeyStore {
    pub fn new(data_dir: &std::path::Path) -> Self {
        Self {
            path: data_dir.join("keys").join("pack-signing.key"),
        }
    }
}

impl KeyStore for FileKeyStore {
    fn load(&self) -> PackResult<Option<SigningKey>> {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let seed = B64
            .decode(raw.trim())
            .map_err(|_| PackError::Internal("signing key file is corrupt".into()))?;
        let arr: [u8; 32] = seed
            .try_into()
            .map_err(|_| PackError::Internal("signing key file is corrupt".into()))?;
        Ok(Some(SigningKey::from_bytes(&arr)))
    }

    fn create(&self) -> PackResult<SigningKey> {
        use std::io::Write;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let key = SigningKey::generate(&mut OsRng);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&self.path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                PackError::Conflict("a signing key already exists".into())
            } else {
                e.into()
            }
        })?;
        f.write_all(B64.encode(key.to_bytes()).as_bytes())?;
        Ok(key)
    }
}

/// In-memory key store for tests.
#[derive(Default)]
pub struct MemoryKeyStore {
    key: Mutex<Option<SigningKey>>,
}

impl KeyStore for MemoryKeyStore {
    fn load(&self) -> PackResult<Option<SigningKey>> {
        Ok(self.key.lock().expect("key store").clone())
    }

    fn create(&self) -> PackResult<SigningKey> {
        let mut slot = self.key.lock().expect("key store");
        if slot.is_some() {
            return Err(PackError::Conflict("a signing key already exists".into()));
        }
        let key = SigningKey::generate(&mut OsRng);
        *slot = Some(key.clone());
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    #[test]
    fn round_trip_and_domain_separation() {
        let key = fixed();
        let sig = sign_manifest(&key, b"manifest");
        assert!(check_signature(&key.verifying_key(), b"manifest", sig.as_bytes()).is_ok());
        let bare = B64.encode(key.sign(b"manifest").to_bytes());
        assert_eq!(
            check_signature(&key.verifying_key(), b"manifest", bare.as_bytes()),
            Err(PackError::BadSignature)
        );
    }

    #[test]
    fn flipped_bytes_and_wrong_key_fail() {
        let key = fixed();
        let sig = sign_manifest(&key, b"manifest");
        assert_eq!(
            check_signature(&key.verifying_key(), b"manifesT", sig.as_bytes()),
            Err(PackError::BadSignature)
        );
        let mut raw = B64.decode(&sig).unwrap();
        raw[3] ^= 1;
        assert_eq!(
            check_signature(
                &key.verifying_key(),
                b"manifest",
                B64.encode(raw).as_bytes()
            ),
            Err(PackError::BadSignature)
        );
        let other = SigningKey::from_bytes(&[8u8; 32]);
        assert_eq!(
            check_signature(&other.verifying_key(), b"manifest", sig.as_bytes()),
            Err(PackError::BadSignature)
        );
        assert_eq!(
            check_signature(&key.verifying_key(), b"manifest", b"!!not base64"),
            Err(PackError::BadSignature)
        );
    }

    #[test]
    fn fingerprint_is_stable() {
        let fp = fingerprint(&fixed().verifying_key());
        assert_eq!(fp.len(), 64);
        assert_eq!(fp, KNOWN_FINGERPRINT);
        assert_eq!(
            parse_signer(&signer_string(&fixed().verifying_key())).unwrap(),
            fixed().verifying_key()
        );
    }

    const KNOWN_FINGERPRINT: &str =
        "fe812c12f3ab4ce6ac5db69ac352f906cb1b11ef43fb33e252ef7ff552263889";

    #[test]
    fn signer_strings_are_validated() {
        assert!(parse_signer("rsa:AAAA").is_err());
        assert!(parse_signer("ed25519:!!").is_err());
        assert!(parse_signer("ed25519:AAAA").is_err());
    }

    #[test]
    fn file_key_store_creates_once_with_owner_only_mode() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileKeyStore::new(dir.path());
        assert!(store.load().unwrap().is_none());
        let key = store.create().unwrap();
        assert_eq!(store.load().unwrap().unwrap().to_bytes(), key.to_bytes());
        assert!(matches!(store.create(), Err(PackError::Conflict(_))));
        assert_eq!(store.load().unwrap().unwrap().to_bytes(), key.to_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("keys/pack-signing.key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn generated_keys_differ() {
        let a = MemoryKeyStore::default().create().unwrap();
        let b = MemoryKeyStore::default().create().unwrap();
        assert_ne!(a.to_bytes(), b.to_bytes());
        let mem = MemoryKeyStore::default();
        mem.create().unwrap();
        assert!(mem.create().is_err());
    }
}
