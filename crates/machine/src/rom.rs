//! Kickstart ROM loading and validation.

use std::fmt;

pub const KICK_SIZE: usize = 512 * 1024;

#[derive(Debug)]
pub enum RomError {
    Io(std::io::Error),
    NeedsKey,
    WrongSize(usize),
    BadChecksum,
    TooOld { version: u16, revision: u16 },
}

impl fmt::Display for RomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RomError::Io(e) => write!(f, "could not read ROM: {e}"),
            RomError::NeedsKey => write!(f, "this is an encrypted Amiga Forever ROM; rom.key is required"),
            RomError::WrongSize(n) => write!(f, "Kickstart must be 512 KB, this file is {n} bytes"),
            RomError::BadChecksum => write!(f, "Kickstart checksum is invalid"),
            RomError::TooOld { version, revision } => {
                write!(f, "Kickstart {version}.{revision} found; an A1200 Kickstart 3.1 (40.x) or later is required")
            }
        }
    }
}

impl std::error::Error for RomError {}

impl From<std::io::Error> for RomError {
    fn from(e: std::io::Error) -> Self {
        RomError::Io(e)
    }
}

const CLOANTO_HEADER: &[u8] = b"AMIROMTYPE1";

/// Decrypt an Amiga Forever ROM ("AMIROMTYPE1" header, XOR with rom.key) if needed.
pub fn decrypt(data: &[u8], key: Option<&[u8]>) -> Result<Vec<u8>, RomError> {
    if !data.starts_with(CLOANTO_HEADER) {
        return Ok(data.to_vec());
    }
    let key = key.filter(|k| !k.is_empty()).ok_or(RomError::NeedsKey)?;
    Ok(data[CLOANTO_HEADER.len()..].iter().enumerate().map(|(i, b)| b ^ key[i % key.len()]).collect())
}

/// Kickstart checksum: the sum of all longwords with end-around carry must be $FFFFFFFF.
pub fn checksum_ok(rom: &[u8]) -> bool {
    let mut sum: u32 = 0;
    for chunk in rom.chunks_exact(4) {
        let v = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let (s, carry) = sum.overflowing_add(v);
        sum = s.wrapping_add(carry as u32);
    }
    sum == 0xFFFF_FFFF
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KickVersion {
    pub version: u16,
    pub revision: u16,
}

pub fn kick_version(rom: &[u8]) -> KickVersion {
    KickVersion {
        version: u16::from_be_bytes([rom[12], rom[13]]),
        revision: u16::from_be_bytes([rom[14], rom[15]]),
    }
}

/// Validate a (decrypted) Kickstart image for the fixed A1200 configuration.
pub fn validate_kickstart(rom: &[u8]) -> Result<KickVersion, RomError> {
    if rom.len() != KICK_SIZE {
        return Err(RomError::WrongSize(rom.len()));
    }
    if !checksum_ok(rom) {
        return Err(RomError::BadChecksum);
    }
    let v = kick_version(rom);
    if v.version < 40 {
        return Err(RomError::TooOld { version: v.version, revision: v.revision });
    }
    Ok(v)
}

/// Fix up the checksum longword at offset $7FFE8 (used by tests to build synthetic ROMs).
pub fn fix_checksum(rom: &mut [u8]) {
    let off = rom.len() - 24;
    rom[off..off + 4].copy_from_slice(&[0; 4]);
    let mut sum: u32 = 0;
    for chunk in rom.chunks_exact(4) {
        let v = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let (s, carry) = sum.overflowing_add(v);
        sum = s.wrapping_add(carry as u32);
    }
    rom[off..off + 4].copy_from_slice(&(!sum).to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_roundtrip() {
        let mut rom = vec![0u8; KICK_SIZE];
        rom[12..16].copy_from_slice(&[0, 40, 0, 68]);
        rom[100] = 0x55;
        rom[KICK_SIZE - 1] = 0xAA;
        fix_checksum(&mut rom);
        assert!(checksum_ok(&rom));
        assert_eq!(validate_kickstart(&rom).unwrap(), KickVersion { version: 40, revision: 68 });
        rom[200] ^= 1;
        assert!(!checksum_ok(&rom));
    }

    #[test]
    fn cloanto_decrypt() {
        let key = b"KEY";
        let plain = b"hello amiga";
        let mut enc = CLOANTO_HEADER.to_vec();
        enc.extend(plain.iter().enumerate().map(|(i, b)| b ^ key[i % 3]));
        assert_eq!(decrypt(&enc, Some(key)).unwrap(), plain);
        assert!(matches!(decrypt(&enc, None), Err(RomError::NeedsKey)));
    }
}
