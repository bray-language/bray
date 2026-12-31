use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use bray_base::{decode_lowercase_hex, write_file_atomically};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

/// The key of a release build. A malformed value fails the build of the compiler.
const OFFICIAL_KEY: Option<ToolchainKey> = match option_env!("BRAY_TOOLCHAIN_PUBLIC_KEY") {
    Some(text) => match decode_lowercase_hex(text) {
        Some(bytes) => Some(ToolchainKey(bytes)),
        None => panic!("BRAY_TOOLCHAIN_PUBLIC_KEY must have 64 lowercase hexadecimal digits"),
    },
    None => None,
};

/// The public key that belongs to the signatures of an official standard library and runtime.
///
/// Only the manifest of a standard library and the metadata of a runtime are signed. They contain the digests that lead
/// to all other files that the compiler uses.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ToolchainKey([u8; 32]);

impl ToolchainKey {
    /// Returns the key that this compiler requires, or none when it accepts every standard library and runtime.
    ///
    /// Only a released compiler contains a key.
    pub const fn required(accepts_unofficial_toolchain: bool) -> Option<Self> {
        if accepts_unofficial_toolchain {
            None
        } else {
            OFFICIAL_KEY
        }
    }

    /// Checks the signature file beside `path` against the contents that were read from `path`.
    pub fn verify(self, path: &Path, contents: &[u8]) -> Result<(), ToolchainSignatureError> {
        let signature_path = signature_path(path);

        let signature = std::fs::read(&signature_path).map_err(|error| match error.kind() {
            ErrorKind::NotFound => ToolchainSignatureError::Missing { path: path.to_path_buf() },
            kind => ToolchainSignatureError::Read { path: signature_path, kind },
        })?;

        let key = VerifyingKey::from_bytes(&self.0).expect("the release build sets a valid Ed25519 public key");

        let is_right = Signature::from_slice(&signature)
            .is_ok_and(|signature| key.verify_strict(&signed_message(contents), &signature).is_ok());

        if !is_right {
            return Err(ToolchainSignatureError::Wrong { path: path.to_path_buf() });
        }

        Ok(())
    }
}

/// The private key that signs an official standard library and runtime.
pub struct ToolchainSigningKey(SigningKey);

impl ToolchainSigningKey {
    /// Decodes a key from 64 lowercase hexadecimal digits.
    pub fn from_hex(text: &str) -> Option<Self> {
        decode_lowercase_hex(text).map(|bytes| Self(SigningKey::from_bytes(&bytes)))
    }

    /// Returns the public key that a compiler needs to accept the signatures of this key.
    pub fn public_key(&self) -> ToolchainKey {
        ToolchainKey(self.0.verifying_key().to_bytes())
    }

    /// Returns the public key as the text that a release build of the compiler takes.
    pub fn public_key_hex(&self) -> String {
        bray_base::lowercase_hex(&self.public_key().0)
    }

    /// Writes the signature file beside a standard library manifest or runtime metadata.
    pub fn sign(&self, path: &Path) -> io::Result<()> {
        let signature = self.0.sign(&signed_message(&std::fs::read(path)?));

        write_file_atomically(&signature_path(path), &signature.to_bytes())
    }
}

/// A standard library or a runtime is not the official one of this compiler.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ToolchainSignatureError {
    /// The file has no signature.
    Missing {
        /// The file that needs a signature.
        path: PathBuf,
    },
    /// The signature belongs to other contents, another version or another key.
    Wrong {
        /// The file that has the signature.
        path: PathBuf,
    },
    /// The signature could not be read.
    Read {
        /// The signature file.
        path: PathBuf,
        /// Host I/O error category.
        kind: ErrorKind,
    },
}

fn signature_path(path: &Path) -> PathBuf {
    let mut signature = OsString::from(path);

    signature.push(".sig");

    signature.into()
}

/// Returns the signed text. The version keeps an older official file, which can have known bugs, from passing as the
/// current one.
fn signed_message(contents: &[u8]) -> Vec<u8> {
    [
        concat!("bray toolchain ", env!("CARGO_PKG_VERSION"), "\n").as_bytes(),
        contents,
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::Signer;

    use super::{ToolchainKey, ToolchainSignatureError, ToolchainSigningKey, signature_path};

    #[test]
    fn a_compiler_built_from_source_requires_no_signature() {
        // The standard library and the runtime of a checkout have no signatures.
        assert_eq!(ToolchainKey::required(false), None);
        assert_eq!(ToolchainKey::required(true), None);
    }

    #[test]
    fn a_signature_accepts_only_the_signed_contents_and_its_own_key() {
        let directory = bray_testing::temporary_directory();
        let path = directory.path().join("manifest.json");
        let key = signing_key('1');

        std::fs::write(&path, b"official").expect("the file must be written");

        assert_eq!(
            key.public_key().verify(&path, b"official"),
            Err(ToolchainSignatureError::Missing { path: path.clone() })
        );

        key.sign(&path).expect("the file must be signed");

        let wrong = Err(ToolchainSignatureError::Wrong { path: path.clone() });

        assert_eq!(key.public_key().verify(&path, b"official"), Ok(()));
        assert_eq!(key.public_key().verify(&path, b"changed"), wrong);
        assert_eq!(signing_key('2').public_key().verify(&path, b"official"), wrong);

        std::fs::write(signature_path(&path), b"short").expect("the signature must be written");

        assert_eq!(key.public_key().verify(&path, b"official"), wrong);
    }

    #[test]
    fn a_signature_of_another_version_is_wrong() {
        let directory = bray_testing::temporary_directory();
        let path = directory.path().join("manifest.json");
        let key = signing_key('1');

        let signature = key.0.sign(b"bray toolchain 0.0.0-older\nofficial");

        std::fs::write(signature_path(&path), signature.to_bytes()).expect("the signature must be written");

        assert_eq!(
            key.public_key().verify(&path, b"official"),
            Err(ToolchainSignatureError::Wrong { path })
        );
    }

    #[test]
    fn an_unreadable_signature_keeps_its_cause() {
        let directory = bray_testing::temporary_directory();
        let path = directory.path().join("manifest.json");

        std::fs::create_dir(signature_path(&path)).expect("the directory must be created");

        assert!(matches!(
            signing_key('1').public_key().verify(&path, b"official"),
            Err(ToolchainSignatureError::Read { path: unreadable, .. }) if unreadable == signature_path(&path)
        ));
    }

    #[test]
    fn accepting_an_unofficial_toolchain_requires_no_key() {
        assert_eq!(ToolchainKey::required(true), None);
    }

    fn signing_key(digit: char) -> ToolchainSigningKey {
        ToolchainSigningKey::from_hex(&digit.to_string().repeat(64)).expect("the test key must decode")
    }
}
