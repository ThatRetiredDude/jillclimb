//! Process-local identities for host resources whose addresses may be reused.
#![no_std]
#![forbid(unsafe_code)]

use core::num::NonZeroU64;
use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

const STAMP_BYTES: usize = 6;

/// The host supplies a permanent issuer. Its address distinguishes even
/// independent issuers with the same counter. Zero marks exhaustion.
pub struct Issuer(AtomicU64);

impl Issuer {
    pub const fn new() -> Self {
        Self(AtomicU64::new(u64::MAX))
    }

    pub fn issue(&'static self) -> Option<Identity> {
        // Only uniqueness is needed. This counter publishes no data.
        let previous = self
            .0
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            .ok()?;
        Some(Identity {
            issuer: self,
            serial: NonZeroU64::new(previous)?,
        })
    }
}

impl Default for Issuer {
    fn default() -> Self {
        Self::new()
    }
}

/// Keep the issuer and serial together. Never serialize this authority.
#[derive(Clone, Copy)]
pub struct Identity {
    issuer: &'static Issuer,
    serial: NonZeroU64,
}

/// A compact stamp for records whose concrete host type fixes the issuer.
/// A stamp alone cannot establish identity, even against another stamp.
#[derive(Clone, Copy)]
pub struct Stamp(NonZeroU64);

impl Identity {
    pub const fn stamp(self) -> Stamp {
        Stamp(self.serial)
    }

    pub fn matches(self, issuer: &'static Issuer, stamp: Stamp) -> bool {
        self == Self {
            issuer,
            serial: stamp.0,
        }
    }

    pub fn renew(self) -> Option<Self> {
        self.issuer.issue()
    }
}

impl PartialEq for Identity {
    fn eq(&self, other: &Self) -> bool {
        ptr::eq(self.issuer, other.issuer) && self.serial == other.serial
    }
}

impl Eq for Identity {}

/// A fresh identity paired with its origin under one issuer.
#[derive(Clone, Copy)]
pub struct Handoff {
    current: Identity,
    origin: Stamp,
}

impl Handoff {
    pub fn new(origin: Identity) -> Option<Self> {
        Some(Self {
            current: origin.renew()?,
            origin: origin.stamp(),
        })
    }

    pub const fn current(self) -> Identity {
        self.current
    }

    pub const fn origin(self) -> Identity {
        Identity {
            serial: self.origin.0,
            ..self.current
        }
    }
}

/// A short ordinal only has meaning alongside its issuing source.
#[derive(Clone, Copy)]
pub struct CompactStamp([u8; STAMP_BYTES]);

/// A portable registration. Only the first 2^48 serials have this prefix.
/// Refuse all others so that the six-byte stamp never repeats.
#[derive(Clone, Copy)]
#[repr(C, packed(2))]
pub struct Registration {
    issuer: &'static Issuer,
    stamp: CompactStamp,
}

impl Registration {
    pub fn issue(issuer: &'static Issuer) -> Option<Self> {
        let id = issuer.issue()?;
        let bytes = id.serial.get().to_le_bytes();
        let (stamp, prefix) = bytes.split_first_chunk::<STAMP_BYTES>()?;
        if prefix.iter().any(|&byte| byte != u8::MAX) {
            return None;
        }
        Some(Self {
            issuer,
            stamp: CompactStamp(*stamp),
        })
    }

    pub const fn stamp(self) -> CompactStamp {
        self.stamp
    }

    pub fn matches(self, issuer: &'static Issuer, stamp: CompactStamp) -> bool {
        ptr::eq(self.issuer, issuer) && self.stamp.0 == stamp.0
    }
}

impl core::fmt::Debug for Registration {
    fn fmt(&self, out: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        out.write_str("Registration")
    }
}

impl PartialEq for Registration {
    fn eq(&self, other: &Self) -> bool {
        self.matches(other.issuer, other.stamp)
    }
}

impl Eq for Registration {}
