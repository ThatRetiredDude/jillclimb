//! Two host-chosen encodings for the same typed guest stream. Both use a
//! one-byte type tag and at most ten payload bytes per field.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::io::{Error, ErrorKind};

use jillclimb_interpreter::{Atom, SnapshotReader, SnapshotWriter};

#[derive(Clone, Copy)]
pub enum Encoding {
    Fixed,
    Varint,
}

pub struct Output {
    encoding: Encoding,
    bytes: Vec<u8>,
}

impl Output {
    pub fn new(encoding: Encoding) -> Self {
        Self {
            encoding,
            bytes: Vec::new(),
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn input(&self) -> Input<'_> {
        Input::new(self.encoding, self.bytes())
    }
}

impl SnapshotWriter for Output {
    type Error = TryReserveError;

    fn write(&mut self, atom: Atom) -> Result<(), Self::Error> {
        let (tag, mut n) = match atom {
            Atom::U8(n) => (1, u64::from(n)),
            Atom::U16(n) => (2, u64::from(n)),
            Atom::U32(n) => (4, u64::from(n)),
            Atom::U64(n) => (8, n),
        };
        self.bytes.try_reserve(11)?;
        self.bytes.push(tag);
        match self.encoding {
            Encoding::Fixed => self
                .bytes
                .extend_from_slice(&n.to_le_bytes()[..usize::from(tag)]),
            Encoding::Varint => {
                while n > 127 {
                    self.bytes.push(n.to_le_bytes()[0] | 0x80);
                    n >>= 7;
                }
                self.bytes.push(n.to_le_bytes()[0]);
            }
        }
        Ok(())
    }
}

pub struct Input<'a> {
    encoding: Encoding,
    bytes: &'a [u8],
}

impl<'a> Input<'a> {
    pub const fn new(encoding: Encoding, bytes: &'a [u8]) -> Self {
        Self { encoding, bytes }
    }

    fn varint(&mut self) -> Result<u64, Error> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = self.bytes.split_first().ok_or(ErrorKind::UnexpectedEof)?;
            self.bytes = rest;
            if (shift == 63 && b > 1) || (shift > 0 && b == 0) {
                return Err(ErrorKind::InvalidData.into());
            }
            n |= u64::from(b & 127) << shift;
            if b < 128 {
                return Ok(n);
            }
        }
        Err(ErrorKind::InvalidData.into())
    }
}

impl SnapshotReader for Input<'_> {
    type Error = Error;

    fn read(&mut self) -> Result<Option<Atom>, Error> {
        let Some((&tag, rest)) = self.bytes.split_first() else {
            return Ok(None);
        };
        self.bytes = rest;
        let n = match self.encoding {
            Encoding::Varint => self.varint()?,
            Encoding::Fixed => {
                let mut word = [0u8; 8];
                let dest = word
                    .get_mut(..usize::from(tag))
                    .ok_or(ErrorKind::InvalidData)?;
                let (data, rest) = self
                    .bytes
                    .split_at_checked(dest.len())
                    .ok_or(ErrorKind::UnexpectedEof)?;
                self.bytes = rest;
                dest.copy_from_slice(data);
                u64::from_le_bytes(word)
            }
        };
        let atom = match tag {
            1 => Atom::U8(n.try_into().map_err(|_| ErrorKind::InvalidData)?),
            2 => Atom::U16(n.try_into().map_err(|_| ErrorKind::InvalidData)?),
            4 => Atom::U32(n.try_into().map_err(|_| ErrorKind::InvalidData)?),
            8 => Atom::U64(n),
            _ => return Err(ErrorKind::InvalidData.into()),
        };
        Ok(Some(atom))
    }
}
