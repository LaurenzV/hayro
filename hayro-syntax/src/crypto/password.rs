use crate::crypto::DecryptionError::{self, InvalidEncryption, PasswordProtected};
use crate::crypto::md5::md5;
use crate::crypto::rc4::rc4;
use crate::crypto::{aes, sha2};
use crate::object::dict::keys::{O, OE, P, U, UE};
use crate::object::{Dict, String};
use alloc::vec::Vec;
use core::ops::RangeInclusive;

pub(super) fn file_key(
    dict: &Dict<'_>,
    id: &[u8],
    password: &[u8],
    revision: u8,
    key_length: usize,
    encrypt_metadata: bool,
) -> Result<Vec<u8>, DecryptionError> {
    let owner_string = dict.get::<String<'_>>(O).ok_or(InvalidEncryption)?;
    let user_string = dict.get::<String<'_>>(U).ok_or(InvalidEncryption)?;
    let permissions = dict.get::<i64>(P).ok_or(InvalidEncryption)? as u32;

    if revision > 4 {
        return file_key_rev56(dict, revision, password, &owner_string, &user_string);
    }

    let handler = StandardRev234 {
        revision,
        key_length,
        owner_string: &owner_string,
        user_string: &user_string,
        permissions,
        id,
        encrypt_metadata,
    };

    handler.file_key(password)
}

struct StandardRev234<'a> {
    revision: u8,
    key_length: usize,
    owner_string: &'a [u8],
    user_string: &'a [u8],
    permissions: u32,
    id: &'a [u8],
    encrypt_metadata: bool,
}

impl StandardRev234<'_> {
    fn file_key(&self, password: &[u8]) -> Result<Vec<u8>, DecryptionError> {
        if !(2..=4).contains(&self.revision) || !(1..=16).contains(&self.key_length) {
            return Err(InvalidEncryption);
        }

        let password = pdf_doc_encode(password).ok_or(PasswordProtected)?;
        let user_key = |password: &[u8]| {
            let key = self.user_password_key(password);
            self.authenticates_user(&key).then_some(key)
        };

        user_key(&password)
            .or_else(|| user_key(&self.user_password_from_owner_password(&password)))
            .ok_or(PasswordProtected)
    }

    fn user_password_key(&self, password: &[u8]) -> Vec<u8> {
        let mut input = pad_password(password).to_vec();
        input.extend(self.owner_string);
        input.extend(self.permissions.to_le_bytes());
        input.extend(self.id);

        if self.revision >= 4 && !self.encrypt_metadata {
            input.extend([0xff; 4]);
        }

        let mut hash = md5(&input);

        if self.revision >= 3 {
            for _ in 0..50 {
                hash = md5(&hash[..self.key_length]);
            }
        }

        hash[..self.key_length].to_vec()
    }

    fn authenticates_user(&self, key: &[u8]) -> bool {
        if self.revision == 2 {
            return rc4_rounds(key, &PASSWORD_PADDING, self.rounds()) == self.user_string;
        }

        let hash = md5(&[&PASSWORD_PADDING[..], self.id].concat());

        self.user_string.get(..16) == Some(rc4_rounds(key, &hash, self.rounds()).as_slice())
    }

    fn user_password_from_owner_password(&self, owner_password: &[u8]) -> Vec<u8> {
        let mut hash = md5(&pad_password(owner_password));

        if self.revision >= 3 {
            for _ in 0..50 {
                hash = md5(&hash);
            }
        }

        let key_length = if self.revision == 2 {
            5
        } else {
            self.key_length
        };

        rc4_rounds(&hash[..key_length], self.owner_string, self.rounds().rev())
    }

    fn rounds(&self) -> RangeInclusive<u8> {
        if self.revision == 2 { 0..=0 } else { 0..=19 }
    }
}

fn file_key_rev56(
    dict: &Dict<'_>,
    revision: u8,
    password: &[u8],
    owner_string: &[u8],
    user_string: &[u8],
) -> Result<Vec<u8>, DecryptionError> {
    let password = &password[..password.len().min(127)];
    let owner_string = owner_string.get(..48).ok_or(InvalidEncryption)?;
    let user_string = user_string.get(..48).ok_or(InvalidEncryption)?;

    // The user password is checked first because its hash is cheaper and usually the right one.
    let (key_salt, user_key, encrypted_key) =
        if hash_rev56(password, &user_string[32..40], &[], revision) == user_string[..32] {
            (&user_string[40..], &[][..], UE)
        } else if hash_rev56(password, &owner_string[32..40], user_string, revision)
            == owner_string[..32]
        {
            (&owner_string[40..], user_string, OE)
        } else {
            return Err(PasswordProtected);
        };

    let intermediate_key = hash_rev56(password, key_salt, user_key, revision);
    let encrypted_key = dict
        .get::<String<'_>>(encrypted_key)
        .filter(|key| key.len() == 32)
        .ok_or(InvalidEncryption)?;

    Ok(aes::decrypt_cbc_256(
        &intermediate_key,
        &[0; 16],
        &encrypted_key,
    ))
}

fn hash_rev56(password: &[u8], salt: &[u8], user_key: &[u8], revision: u8) -> [u8; 32] {
    let hash = sha2::sha256(&[password, salt, user_key].concat());

    if revision == 5 {
        return hash;
    }

    let mut k = hash.to_vec();

    let mut round = 0_u16;

    loop {
        let mut e = [password, &k, user_key].concat().repeat(64);
        let key = k[..16].try_into().unwrap();
        let iv = k[16..32].try_into().unwrap();
        aes::encrypt_cbc_128(key, iv, &mut e);

        k = match u128::from_be_bytes(e[..16].try_into().unwrap()) % 3 {
            0 => sha2::sha256(&e).to_vec(),
            1 => sha2::sha384(&e).to_vec(),
            _ => sha2::sha512(&e).to_vec(),
        };

        round += 1;

        if round >= 64 && u16::from(*e.last().unwrap()) <= round - 32 {
            break;
        }
    }

    k[..32].try_into().unwrap()
}

fn rc4_rounds(key: &[u8], data: &[u8], rounds: impl Iterator<Item = u8>) -> Vec<u8> {
    let mut data = data.to_vec();

    for round in rounds {
        let key = key.iter().map(|byte| byte ^ round).collect::<Vec<_>>();
        data = rc4(&key, &data);
    }

    data
}

const PASSWORD_PADDING: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

fn pad_password(password: &[u8]) -> [u8; 32] {
    let mut padded_password = [0_u8; 32];
    let copy_len = password.len().min(32);
    padded_password[..copy_len].copy_from_slice(&password[..copy_len]);
    padded_password[copy_len..].copy_from_slice(&PASSWORD_PADDING[..(32 - copy_len)]);

    padded_password
}

fn pdf_doc_encode(password: &[u8]) -> Option<Vec<u8>> {
    core::str::from_utf8(password)
        .ok()?
        .chars()
        .map(pdf_doc_byte)
        .collect()
}

fn pdf_doc_byte(c: char) -> Option<u8> {
    const AT_0X18: [char; 8] = [
        '\u{02D8}', '\u{02C7}', '\u{02C6}', '\u{02D9}', '\u{02DD}', '\u{02DB}', '\u{02DA}',
        '\u{02DC}',
    ];
    const AT_0X80: [char; 31] = [
        '\u{2022}', '\u{2020}', '\u{2021}', '\u{2026}', '\u{2014}', '\u{2013}', '\u{0192}',
        '\u{2044}', '\u{2039}', '\u{203A}', '\u{2212}', '\u{2030}', '\u{201E}', '\u{201C}',
        '\u{201D}', '\u{2018}', '\u{2019}', '\u{201A}', '\u{2122}', '\u{FB01}', '\u{FB02}',
        '\u{0141}', '\u{0152}', '\u{0160}', '\u{0178}', '\u{017D}', '\u{0131}', '\u{0142}',
        '\u{0153}', '\u{0161}', '\u{017E}',
    ];

    match c {
        '\t' | '\n' | '\r' | ' '..='~' | '\u{A1}'..='\u{AC}' | '\u{AE}'..='\u{FF}' => Some(c as u8),
        '\u{20AC}' => Some(0xA0),
        _ => AT_0X18
            .iter()
            .position(|&b| b == c)
            .map(|i| 0x18 + i as u8)
            .or_else(|| AT_0X80.iter().position(|&b| b == c).map(|i| 0x80 + i as u8)),
    }
}
