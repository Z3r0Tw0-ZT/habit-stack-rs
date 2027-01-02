//! The encryption behind the journal's passcode.
//!
//! Every entry and photo is sealed with one random key. The passcode only seals
//! that key, so it can be changed without touching the journal itself, and a
//! backup can carry the sealed journal without anyone typing the passcode.

use age::secrecy::{ExposeSecret, SecretString};
use anyhow::{anyhow, bail};
use chacha20poly1305::aead::{Aead, Generate, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use zeroize::Zeroizing;

pub const MIN_PASSCODE_CHARS: usize = 6;

const KEY_BYTES: usize = 32;
const NONCE_BYTES: usize = 24;
const TAG_BYTES: usize = 16;
const SALT_BYTES: usize = 16;

/// scrypt cost, as a power of two: about a second on a phone, which is what
/// makes guessing a short passcode slow. The same as for backup passwords.
const WORK_FACTOR: u8 = 17;

/// A crafted backup could ask for far more memory than the device has.
const MAX_WORK_FACTOR: u8 = 18;

/// What the sealed key is bound to; see `JournalKey::seal`.
const KEY_LABEL: &str = "key";

/// Opens the journal. Wiped from memory when dropped.
#[derive(Clone)]
pub struct JournalKey(Zeroizing<[u8; KEY_BYTES]>);

impl JournalKey {
    pub fn generate() -> Self {
        Self(Zeroizing::new(Key::generate().into()))
    }

    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        let key = bytes.try_into().map_err(|_| anyhow!("bad key"))?;
        Ok(Self(Zeroizing::new(key)))
    }

    /// Only for sealing the key itself in another way, as fingerprint unlock
    /// does.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0[..]
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new(&Key::from(*self.0))
    }

    /// Encrypts `contents`. `label` says what they are and has to be the same
    /// when opening, so sealed rows cannot be swapped for one another.
    pub fn seal(&self, label: &str, contents: &[u8]) -> anyhow::Result<Vec<u8>> {
        let nonce = XNonce::generate();
        let sealed = self
            .cipher()
            .encrypt(
                &nonce,
                Payload {
                    msg: contents,
                    aad: label.as_bytes(),
                },
            )
            .map_err(|_| anyhow!("could not encrypt"))?;
        Ok([nonce.as_slice(), &sealed].concat())
    }

    pub fn open(&self, label: &str, sealed: &[u8]) -> anyhow::Result<Vec<u8>> {
        let (nonce, sealed) = sealed
            .split_first_chunk::<NONCE_BYTES>()
            .ok_or_else(|| anyhow!("could not decrypt"))?;
        self.cipher()
            .decrypt(
                &XNonce::from(*nonce),
                Payload {
                    msg: sealed,
                    aad: label.as_bytes(),
                },
            )
            .map_err(|_| anyhow!("could not decrypt"))
    }
}

/// The journal's key, sealed with the passcode. Safe to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lock {
    pub salt: Vec<u8>,
    pub work_factor: u8,
    pub sealed_key: Vec<u8>,
}

impl Lock {
    pub fn new(key: &JournalKey, passcode: &SecretString) -> anyhow::Result<Self> {
        let salt = <[u8; SALT_BYTES]>::generate();
        let sealed_key = stretch(passcode, &salt, WORK_FACTOR)?.seal(KEY_LABEL, key.as_bytes())?;
        Ok(Self {
            salt: salt.to_vec(),
            work_factor: WORK_FACTOR,
            sealed_key,
        })
    }

    /// Whether this can be a lock at all, for one read from a backup.
    pub fn check(&self) -> anyhow::Result<()> {
        if self.salt.len() != SALT_BYTES
            || self.sealed_key.len() != NONCE_BYTES + KEY_BYTES + TAG_BYTES
            || !(1..=MAX_WORK_FACTOR).contains(&self.work_factor)
        {
            bail!("bad journal lock");
        }
        Ok(())
    }

    /// Takes about a second, so not for the UI thread.
    pub fn open(&self, passcode: &SecretString) -> anyhow::Result<JournalKey> {
        self.check()?;
        let key = stretch(passcode, &self.salt, self.work_factor)?
            .open(KEY_LABEL, &self.sealed_key)
            .map_err(|_| anyhow!("wrong passcode"))?;
        JournalKey::from_bytes(&Zeroizing::new(key))
    }
}

/// Checks a new passcode before it is used. The text is ready to show.
pub fn check_passcode(passcode: &str, repeated: &str) -> anyhow::Result<SecretString> {
    if passcode.chars().count() < MIN_PASSCODE_CHARS {
        bail!("Use at least {MIN_PASSCODE_CHARS} characters.");
    }
    if passcode != repeated {
        bail!("The two passcodes are different.");
    }
    Ok(SecretString::from(passcode.to_string()))
}

/// Turns a passcode into a key, slowly on purpose.
fn stretch(passcode: &SecretString, salt: &[u8], work_factor: u8) -> anyhow::Result<JournalKey> {
    let params = scrypt::Params::new(work_factor, 8, 1)?;
    let mut key = Zeroizing::new([0; KEY_BYTES]);
    scrypt::scrypt(passcode.expose_secret().as_bytes(), salt, &params, &mut key[..])?;
    Ok(JournalKey(key))
}

#[cfg(test)]
mod tests {
    use super::{check_passcode, JournalKey, Lock};
    use age::secrecy::SecretString;

    #[test]
    fn sealed_contents_open_only_with_their_own_key_and_label() {
        let key = JournalKey::generate();
        let sealed = key.seal("entry:2026-03-04", b"Long walk").unwrap();
        assert_eq!(key.open("entry:2026-03-04", &sealed).unwrap(), b"Long walk");
        assert!(key.open("entry:2026-03-05", &sealed).is_err());
        assert!(JournalKey::generate().open("entry:2026-03-04", &sealed).is_err());
        assert!(key.open("entry:2026-03-04", &sealed[..20]).is_err());

        let again = key.seal("entry:2026-03-04", b"Long walk").unwrap();
        assert_ne!(sealed, again, "the same text never looks the same twice");
    }

    #[test]
    fn a_lock_opens_only_with_its_passcode() {
        let key = JournalKey::generate();
        let lock = Lock::new(&key, &SecretString::from("walnut".to_string())).unwrap();
        lock.check().unwrap();
        let opened = lock.open(&SecretString::from("walnut".to_string())).unwrap();
        assert_eq!(opened.as_bytes(), key.as_bytes());
        let error = lock.open(&SecretString::from("Walnut".to_string())).err().unwrap();
        assert_eq!(error.to_string(), "wrong passcode");

        let costly = Lock { work_factor: 30, ..lock };
        assert!(costly.open(&SecretString::from("walnut".to_string())).is_err());
    }

    #[test]
    fn passcodes_must_be_long_enough_and_typed_the_same_twice() {
        assert!(check_passcode("12345", "12345").is_err());
        assert!(check_passcode("123456", "123457").is_err());
        assert!(check_passcode("123456", "123456").is_ok());
    }
}
