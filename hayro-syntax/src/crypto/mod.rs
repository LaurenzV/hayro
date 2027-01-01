use crate::crypto::DecryptionError::{InvalidEncryption, PasswordProtected, UnsupportedAlgorithm};
use crate::crypto::md5::md5;
use crate::crypto::rc4::rc4;
use crate::object::dict::keys::{CF, CFM, ENCRYPT_META_DATA, FILTER, LENGTH, R, STM_F, STR_F, V};
use crate::object::dict::names::{AESV2, AESV3, IDENTITY, NONE, STANDARD, V2};
use crate::object::{Dict, Name, ObjectIdentifier};
use crate::sync::HashMap;
use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::ops::Deref;

mod aes;
mod md5;
mod password;
mod rc4;
mod sha2;

/// An error that occurred during decryption.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DecryptionError {
    /// No password or a wrong one was provided.
    PasswordProtected,
    /// The PDF has invalid encryption.
    InvalidEncryption,
    /// The PDF uses an unsupported encryption algorithm.
    UnsupportedAlgorithm,
}

impl core::fmt::Display for DecryptionError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::PasswordProtected => write!(f, "missing or incorrect password"),
            Self::InvalidEncryption => write!(f, "invalid encryption"),
            Self::UnsupportedAlgorithm => write!(f, "unsupported encryption algorithm"),
        }
    }
}

impl core::error::Error for DecryptionError {}

#[derive(Debug, Clone)]
pub(crate) struct Decryptor {
    key: Vec<u8>,
    strings: Cipher,
    streams: Cipher,
    crypt_filters: HashMap<Vec<u8>, Option<Cipher>>,
    plain_metadata: bool,
    metadata_id: Option<ObjectIdentifier>,
}

impl Decryptor {
    pub(crate) fn new(
        dict: &Dict<'_>,
        id: &[u8],
        password: &[u8],
    ) -> Result<Self, DecryptionError> {
        match Self::with_password(dict, id, password) {
            Err(PasswordProtected) if !password.is_empty() => Self::with_password(dict, id, b""),
            result => result,
        }
    }

    pub(crate) fn set_metadata_id(&mut self, id: ObjectIdentifier) {
        if self.plain_metadata {
            self.metadata_id = Some(id);
        }
    }

    pub(crate) fn decrypt<'a>(
        &self,
        id: ObjectIdentifier,
        data: &'a [u8],
        target: DecryptionTarget<'_>,
    ) -> Option<Cow<'a, [u8]>> {
        let cipher = match target {
            DecryptionTarget::String => self.strings,
            DecryptionTarget::Stream if self.metadata_id == Some(id) => Cipher::Identity,
            DecryptionTarget::Stream => self.streams,
            DecryptionTarget::Named(IDENTITY) => Cipher::Identity,
            DecryptionTarget::Named(name) => (*self.crypt_filters.get(name)?)?,
        };

        let decrypted = match cipher {
            Cipher::Identity => return Some(Cow::Borrowed(data)),
            Cipher::Rc4 => {
                let key = self.object_key(id, b"");
                let key_length = (self.key.len() + 5).min(key.len());
                Some(rc4(&key[..key_length], data))
            }
            Cipher::Aes128 => {
                let key = self.object_key(id, b"sAlT");
                decrypt_aes(data, |iv, data| aes::decrypt_cbc_128(&key, iv, data))
            }
            Cipher::Aes256 => {
                let key = self.key.as_slice().try_into().ok()?;
                decrypt_aes(data, |iv, data| aes::decrypt_cbc_256(key, iv, data))
            }
        };

        decrypted.map(Cow::Owned)
    }

    fn with_password(dict: &Dict<'_>, id: &[u8], password: &[u8]) -> Result<Self, DecryptionError> {
        let filter = dict.get::<Name<'_>>(FILTER).ok_or(InvalidEncryption)?;

        if filter.deref() != STANDARD {
            return Err(UnsupportedAlgorithm);
        }

        let version = dict.get::<u8>(V).ok_or(InvalidEncryption)?;
        let revision = dict.get::<u8>(R).ok_or(InvalidEncryption)?;
        let encrypt_metadata = dict.get::<bool>(ENCRYPT_META_DATA).unwrap_or(true);
        let length_in_bytes = |default: u16| dict.get::<u16>(LENGTH).unwrap_or(default) / 8;

        let (key_length, filters) = match version {
            1 => (5, CryptFilters::rc4()),
            2 => (length_in_bytes(40), CryptFilters::rc4()),
            4 => (length_in_bytes(128), CryptFilters::from_dict(dict)?),
            5 => (32, CryptFilters::from_dict(dict)?),
            _ => return Err(UnsupportedAlgorithm),
        };

        let mut key = password::file_key(
            dict,
            id,
            password,
            revision,
            usize::from(key_length),
            encrypt_metadata,
        )?;

        // See pdf.js issue 19484.
        if version == 4 && key.len() < 16 {
            key.resize(16, 0);
        }

        Ok(Self {
            key,
            strings: filters.strings,
            streams: filters.streams,
            crypt_filters: filters.named,
            plain_metadata: version >= 4 && !encrypt_metadata,
            metadata_id: None,
        })
    }

    fn object_key(&self, id: ObjectIdentifier, salt: &[u8]) -> [u8; 16] {
        let object_number = &id.obj_number.to_le_bytes()[..3];
        let generation_number = &id.gen_number.to_le_bytes()[..2];

        md5(&[&self.key, object_number, generation_number, salt].concat())
    }
}

#[derive(Debug, Copy, Clone)]
pub(crate) enum DecryptionTarget<'a> {
    String,
    Stream,
    Named(&'a [u8]),
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Cipher {
    Identity,
    Rc4,
    Aes128,
    Aes256,
}

impl Cipher {
    fn from_crypt_filter(dict: &Dict<'_>) -> Option<Self> {
        match dict.get::<Name<'_>>(CFM).as_deref() {
            None | Some(NONE) => Some(Self::Identity),
            Some(V2) => Some(Self::Rc4),
            Some(AESV2) => Some(Self::Aes128),
            Some(AESV3) => Some(Self::Aes256),
            Some(_) => None,
        }
    }
}

struct CryptFilters {
    strings: Cipher,
    streams: Cipher,
    named: HashMap<Vec<u8>, Option<Cipher>>,
}

impl CryptFilters {
    fn rc4() -> Self {
        Self {
            strings: Cipher::Rc4,
            streams: Cipher::Rc4,
            named: HashMap::new(),
        }
    }

    fn from_dict(dict: &Dict<'_>) -> Result<Self, DecryptionError> {
        let mut named = HashMap::new();

        if let Some(filters) = dict.get::<Dict<'_>>(CF) {
            for name in filters.keys() {
                if name.as_ref() != IDENTITY
                    && let Some(filter) = filters.get::<Dict<'_>>(name.as_ref())
                {
                    named.insert(name.to_vec(), Cipher::from_crypt_filter(&filter));
                }
            }
        }

        let default = |key| match dict.get::<Name<'_>>(key) {
            Some(name) => match named.get(name.deref()) {
                Some(Some(cipher)) => Ok(*cipher),
                Some(None) => Err(UnsupportedAlgorithm),
                None => Ok(Cipher::Identity),
            },
            None => Ok(Cipher::Identity),
        };

        Ok(Self {
            strings: default(STR_F)?,
            streams: default(STM_F)?,
            named,
        })
    }
}

fn decrypt_aes(data: &[u8], decrypt: impl FnOnce(&[u8; 16], &[u8]) -> Vec<u8>) -> Option<Vec<u8>> {
    let (iv, data) = data.split_first_chunk()?;
    let mut decrypted = decrypt(iv, data);

    if let Some(&padding) = decrypted.last()
        && (1..=16).contains(&padding)
    {
        let length = decrypted.len() - usize::from(padding);

        if decrypted[length..].iter().all(|byte| *byte == padding) {
            decrypted.truncate(length);
        }
    }

    Some(decrypted)
}

#[cfg(test)]
mod tests {
    use super::aes::decrypt_cbc_128;
    use super::decrypt_aes;
    use aes::Aes128;
    use cbc::Encryptor;
    use cbc::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};

    const KEY: [u8; 16] = [1; 16];
    const IV: [u8; 16] = [2; 16];

    #[test]
    fn aes_padding() {
        for length in 0..=33 {
            let plaintext = vec![b'a'; length];
            let mut buffer = [0; 48];
            buffer[..length].copy_from_slice(&plaintext);

            let encrypted = Encryptor::<Aes128>::new(&KEY.into(), &IV.into())
                .encrypt_padded::<Pkcs7>(&mut buffer, length)
                .unwrap();

            let data = [&IV, encrypted].concat();
            let decrypted = decrypt_aes(&data, |iv, data| decrypt_cbc_128(&KEY, iv, data));

            assert_eq!(decrypted.unwrap(), plaintext);
        }
    }

    #[test]
    fn truncated_aes_data() {
        for length in 0..64 {
            decrypt_aes(&vec![0; length], |iv, data| decrypt_cbc_128(&KEY, iv, data));
        }
    }
}
