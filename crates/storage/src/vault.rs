//! Secret encryption, with the key in the system keychain.

use crate::{Error, Result};
use aws_lc_rs::aead::{AES_256_GCM, Aad, NONCE_LEN, Nonce, RandomizedNonceKey};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

const MAX_VALUE: usize = 128 * 1024;
const MASTER_KEY: &str = "master-key";
/// First byte of each encrypted value: which key opens it.
const MASTER: u8 = 0;
const SESSION: u8 = 1;
const SERVICE: &str = "aidm-storage";

/// Store for small values. Calls are blocking.
///
/// Errors are shown to the user and must not contain the secret.
pub trait SecretVault: Send + Sync {
    fn set(&self, key: &str, value: &[u8]) -> std::result::Result<(), String>;
    fn get(&self, key: &str) -> std::result::Result<Option<Vec<u8>>, String>;
}

/// Credential Manager on Windows, Keychain on macOS and Secret Service on Linux.
pub struct KeyringVault;

impl KeyringVault {
    fn entry(key: &str) -> std::result::Result<keyring::Entry, String> {
        keyring::Entry::new(SERVICE, key).map_err(|error| error.to_string())
    }
}

impl SecretVault for KeyringVault {
    fn set(&self, key: &str, value: &[u8]) -> std::result::Result<(), String> {
        Self::entry(key)?
            .set_secret(value)
            .map_err(|error| error.to_string())
    }

    fn get(&self, key: &str) -> std::result::Result<Option<Vec<u8>>, String> {
        match Self::entry(key)?.get_secret() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// Store for tests, with the same per-value limit as Windows.
#[derive(Default)]
pub struct MemoryVault(Mutex<HashMap<String, Vec<u8>>>);

impl MemoryVault {
    pub fn values(&self) -> Vec<Vec<u8>> {
        self.0.lock().unwrap().values().cloned().collect()
    }
}

impl SecretVault for MemoryVault {
    fn set(&self, key: &str, value: &[u8]) -> std::result::Result<(), String> {
        if value.len() > 2560 {
            return Err("value too large".into());
        }
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }

    fn get(&self, key: &str) -> std::result::Result<Option<Vec<u8>>, String> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
}

/// What is encrypted. Together with the id, it keeps one value from being read in place of another.
#[derive(Clone, Copy)]
pub(crate) enum Field {
    Url(i64),
    Credentials(i64),
    Rule(i64),
    Proxy,
}

impl Field {
    fn aad(self) -> Aad<String> {
        Aad::from(match self {
            Self::Url(id) => format!("url:{id}"),
            Self::Credentials(id) => format!("credentials:{id}"),
            Self::Rule(id) => format!("rule:{id}"),
            Self::Proxy => "proxy".into(),
        })
    }
}

/// AES-256-GCM keys of the values encrypted in the database.
///
/// Keychains limit the size of each entry and cookies exceed it, so only the master
/// key is kept there. Without a keychain, a key that dies with the process replaces it.
pub(crate) struct Secrets {
    vault: Arc<dyn SecretVault>,
    master: Mutex<Option<Arc<RandomizedNonceKey>>>,
    session: Arc<RandomizedNonceKey>,
}

/// Key already fetched from the keychain, to protect several values with a single lookup.
#[derive(Clone)]
pub(crate) struct Sealer {
    key: Arc<RandomizedNonceKey>,
    origin: u8,
}

impl Sealer {
    pub fn secret(&self, value: Vec<u8>) -> Result<Secret> {
        if value.len() > MAX_VALUE {
            return Err(Error::Invalid("the URL or the credentials are too large"));
        }
        Ok(Secret {
            value,
            sealer: self.clone(),
        })
    }
}

/// Value waiting for the record id to be encrypted.
pub(crate) struct Secret {
    value: Vec<u8>,
    sealer: Sealer,
}

impl Secrets {
    pub fn new(vault: Arc<dyn SecretVault>) -> Result<Self> {
        Ok(Self {
            vault,
            master: Mutex::default(),
            session: Arc::new(cipher(&random()?)?),
        })
    }

    /// Also returns the reason, if the values can only be read until the process exits.
    pub fn sealer(&self) -> (Sealer, Option<String>) {
        let (key, origin, reason) = match self.master(true) {
            Ok(key) => (key, MASTER, None),
            Err(reason) => (self.session.clone(), SESSION, Some(reason)),
        };
        (Sealer { key, origin }, reason)
    }

    pub fn open(&self, field: Field, sealed: &[u8]) -> std::result::Result<Vec<u8>, String> {
        let invalid = || "the keychain key does not open the saved data".to_owned();
        let (&origin, rest) = sealed.split_first().ok_or_else(invalid)?;
        let (nonce, data) = rest.split_at_checked(NONCE_LEN).ok_or_else(invalid)?;
        let key = match origin {
            MASTER => self.master(false)?,
            _ => self.session.clone(),
        };
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| invalid())?;
        let mut data = data.to_vec();
        let size = key
            .open_in_place(nonce, field.aad(), &mut data)
            .map_err(|_| invalid())?
            .len();
        data.truncate(size);
        Ok(data)
    }

    /// Only creates the key when the keychain says it does not exist: a read error
    /// must never replace the key of values already encrypted.
    fn master(&self, create: bool) -> std::result::Result<Arc<RandomizedNonceKey>, String> {
        let mut master = self.master.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(key) = &*master {
            return Ok(key.clone());
        }
        let bytes = match self.vault.get(MASTER_KEY)? {
            Some(bytes) => bytes,
            None if create => {
                let bytes = random().map_err(|error| error.to_string())?;
                self.vault.set(MASTER_KEY, &bytes)?;
                bytes.to_vec()
            }
            None => return Err("the key is not in the keychain".into()),
        };
        let key = cipher(&bytes).map_err(|_| "the key stored in the keychain is invalid")?;
        Ok(master.insert(Arc::new(key)).clone())
    }
}

impl Secret {
    /// Key origin, nonce and data with the authentication tag.
    pub fn seal(&self, field: Field) -> Result<Vec<u8>> {
        let mut data = self.value.clone();
        let nonce = self
            .sealer
            .key
            .seal_in_place_append_tag(field.aad(), &mut data)
            .map_err(|_| Error::Encryption)?;
        Ok([&[self.sealer.origin], nonce.as_ref().as_slice(), &data].concat())
    }
}

fn random() -> Result<[u8; 32]> {
    let mut bytes = [0; 32];
    aws_lc_rs::rand::fill(&mut bytes).map_err(|_| Error::Encryption)?;
    Ok(bytes)
}

fn cipher(bytes: &[u8]) -> Result<RandomizedNonceKey> {
    RandomizedNonceKey::new(&AES_256_GCM, bytes).map_err(|_| Error::Encryption)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_only_the_same_field_of_the_same_record() {
        let vault = Arc::new(MemoryVault::default());
        let secrets = Secrets::new(vault.clone()).unwrap();
        for size in [0, 1, 10_000, MAX_VALUE] {
            let value: Vec<u8> = (0..size).map(|i| i as u8).collect();
            let (sealer, reason) = secrets.sealer();
            let secret = sealer.secret(value.clone()).unwrap();
            assert_eq!(reason, None);
            let mut sealed = secret.seal(Field::Url(1)).unwrap();
            // Another app launch, with the key left in the keychain.
            let secrets = Secrets::new(vault.clone()).unwrap();
            assert!(secrets.open(Field::Url(1), &sealed) == Ok(value));
            assert!(secrets.open(Field::Url(2), &sealed).is_err());
            assert!(secrets.open(Field::Credentials(1), &sealed).is_err());
            *sealed.last_mut().unwrap() ^= 1;
            assert!(secrets.open(Field::Url(1), &sealed).is_err());
        }
        assert!(secrets.sealer().0.secret(vec![0; MAX_VALUE + 1]).is_err());
        assert!(secrets.open(Field::Proxy, &[]).is_err());
        assert!(secrets.open(Field::Proxy, &[MASTER; 5]).is_err());
        let values = vault.values();
        assert!(values.len() == 1 && values[0].len() == 32);
    }

    /// Fails to read while locked.
    #[derive(Default)]
    struct Locked(MemoryVault, Mutex<bool>);

    impl SecretVault for Locked {
        fn set(&self, key: &str, value: &[u8]) -> std::result::Result<(), String> {
            self.0.set(key, value)
        }
        fn get(&self, key: &str) -> std::result::Result<Option<Vec<u8>>, String> {
            if *self.1.lock().unwrap() {
                return Err("locked".into());
            }
            self.0.get(key)
        }
    }

    #[test]
    fn locked_vault_never_replaces_the_master_key() {
        let vault = Arc::new(Locked::default());
        let seal = |secrets: &Secrets| {
            let (sealer, reason) = secrets.sealer();
            let secret = sealer.secret(b"x".to_vec()).unwrap();
            (secret.seal(Field::Proxy).unwrap(), reason)
        };
        let (old, _) = seal(&Secrets::new(vault.clone()).unwrap());

        *vault.1.lock().unwrap() = true;
        let secrets = Secrets::new(vault.clone()).unwrap();
        let (temporary, reason) = seal(&secrets);
        assert_eq!(reason.as_deref(), Some("locked"));
        assert!(secrets.open(Field::Proxy, &old).is_err());

        // Goes back to the keychain as soon as it responds, without losing anything.
        *vault.1.lock().unwrap() = false;
        assert!(secrets.open(Field::Proxy, &old).is_ok());
        assert!(secrets.open(Field::Proxy, &temporary).is_ok());
        assert_eq!(seal(&secrets).1, None);
        let reopened = Secrets::new(vault).unwrap();
        assert!(reopened.open(Field::Proxy, &temporary).is_err());
    }
}
