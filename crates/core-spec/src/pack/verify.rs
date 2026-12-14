//! Signature verification. [`VerifiedPack`] can only be built here, so install code cannot skip it.
use super::archive::PackArchive;
use super::manifest::PackManifest;
use super::sign::{check_signature, fingerprint, parse_signer, signer_string};
use super::{PackError, PackResult};

/// An archive whose manifest parsed and whose Ed25519 signature checked out. File hashes and the
/// trust decision are still open at this point.
#[derive(Debug)]
pub struct VerifiedPack {
    pub(crate) archive: PackArchive,
    pub manifest: PackManifest,
    pub manifest_bytes: Vec<u8>,
    pub fingerprint: String,
    pub public_key: String,
}

impl VerifiedPack {
    pub fn archive(&self) -> &PackArchive {
        &self.archive
    }
}

/// Import steps 3 and 4: both parts present, manifest valid, signature valid for the signer.
pub fn verify_archive(archive: PackArchive) -> PackResult<VerifiedPack> {
    let (Some(manifest_bytes), Some(sig)) = (archive.manifest.clone(), archive.signature.clone())
    else {
        return Err(PackError::Unsigned);
    };
    let manifest = PackManifest::parse(&manifest_bytes)?;
    let key = parse_signer(&manifest.signer)?;
    check_signature(&key, &manifest_bytes, &sig)?;
    Ok(VerifiedPack {
        fingerprint: fingerprint(&key),
        public_key: signer_string(&key),
        archive,
        manifest,
        manifest_bytes,
    })
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::SigningKey;

    use super::*;
    use crate::pack::sign::{sign_manifest, signer_string};

    fn manifest_for(key: &SigningKey) -> Vec<u8> {
        format!(
            "format = 1\nname = \"demo\"\nversion = \"1.0.0\"\ncreated_at = \"2026-01-01T00:00:00Z\"\nsigner = \"{}\"\n",
            signer_string(&key.verifying_key())
        )
        .into_bytes()
    }

    fn archive(manifest: Vec<u8>, sig: Option<String>) -> PackArchive {
        PackArchive {
            manifest: Some(manifest),
            signature: sig.map(String::into_bytes),
            files: Default::default(),
        }
    }

    #[test]
    fn valid_and_broken_signatures_give_distinct_errors() {
        let key = SigningKey::from_bytes(&[1u8; 32]);
        let m = manifest_for(&key);
        let sig = sign_manifest(&key, &m);
        let ok = verify_archive(archive(m.clone(), Some(sig.clone()))).unwrap();
        assert_eq!(ok.fingerprint.len(), 64);

        let mut flipped = m.clone();
        flipped[10] ^= 1;
        assert!(verify_archive(archive(flipped, Some(sig.clone()))).is_err());

        let mut bad_sig = sig.clone().into_bytes();
        bad_sig[0] = if bad_sig[0] == b'A' { b'B' } else { b'A' };
        let r = verify_archive(archive(
            m.clone(),
            Some(String::from_utf8(bad_sig).unwrap()),
        ));
        assert_eq!(r.unwrap_err(), PackError::BadSignature);

        let other = SigningKey::from_bytes(&[2u8; 32]);
        let wrong = sign_manifest(&other, &m);
        assert_eq!(
            verify_archive(archive(m.clone(), Some(wrong))).unwrap_err(),
            PackError::BadSignature
        );

        assert_eq!(
            verify_archive(archive(m.clone(), None)).unwrap_err(),
            PackError::Unsigned
        );
        let none = PackArchive::default();
        assert_eq!(verify_archive(none).unwrap_err(), PackError::Unsigned);
    }
}
