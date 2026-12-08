//! Buffer witnesses and integer-indexed view boundaries.

#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_binary::ElementType;
use jillclimb_typed_array::{Buffer, DataView, Error, Transfer, TypedArray};

/// An offset and an implicit fixed-length allocation must be aligned.
/// Explicit lengths and tracking views may leave trailing bytes unused.
#[test]
fn construct() -> Result<(), Error> {
    let fixed = Buffer::new(9, None)?;
    let variable = Buffer::new(9, Some(17))?;
    let element = ElementType::Int32;
    assert_eq!(
        TypedArray::new(element, fixed, 4, None),
        Err(Error::Misaligned)
    );
    let array = TypedArray::new(element, fixed, 4, Some(1))?;
    assert!(array.is_fixed_length(fixed));
    assert_eq!(array.bounds(fixed)?, 4..8);
    let tracking = TypedArray::new(element, variable, 4, None)?;
    assert_eq!(tracking.bounds(variable)?, 4..8);
    assert_eq!(tracking.index(variable, 1), None);
    for buffer in [fixed, variable, fixed.detached()?] {
        assert_eq!(
            TypedArray::new(element, buffer, 2, None),
            Err(Error::Misaligned)
        );
    }
    assert_eq!(
        TypedArray::new(element, variable, 12, Some(0)),
        Err(Error::InvalidOffset)
    );
    assert_eq!(DataView::new(variable, 9, None)?.bounds(variable)?, 9..9);
    Ok(())
}

/// Shrinking below the end invalidates the entire fixed view.
/// Regrowing revives the view and exposes only whole elements to tracking arrays.
#[test]
fn resize() -> Result<(), Error> {
    let original = Buffer::new(12, Some(20))?;
    let element = ElementType::Float32;
    let fixed = TypedArray::new(element, original, 4, Some(2))?;
    let tracking = TypedArray::new(element, original, 4, None)?;
    let empty = TypedArray::new(element, original, 4, Some(0))?;
    assert!(!fixed.is_fixed_length(original));
    let smaller = original.resized(11)?;
    assert_eq!(fixed.bounds(smaller), Err(Error::ViewOutOfBounds));
    assert_eq!(fixed.length(smaller), 0);
    assert_eq!(fixed.index(smaller, 0), None);
    assert_eq!(tracking.index(smaller, 0), Some(4..8));
    assert_eq!(tracking.index(smaller, 1), None);
    let boundary = smaller.resized(4)?;
    assert_eq!(tracking.bounds(boundary)?, 4..4);
    assert_eq!(empty.bounds(boundary)?, 4..4);
    let shorter = boundary.resized(3)?;
    assert_eq!(tracking.bounds(shorter), Err(Error::ViewOutOfBounds));
    assert_eq!(empty.bounds(shorter), Err(Error::ViewOutOfBounds));
    let larger = shorter.resized(19)?;
    assert_eq!(fixed.length(larger), 2);
    assert_eq!(tracking.length(larger), 3);
    assert_eq!(tracking.index(larger, 2), Some(12..16));
    assert_eq!(tracking.index(larger, 3), None);
    assert_eq!(larger.resized(21), Err(Error::InvalidLength));
    Ok(())
}

/// `DataView` permits unaligned accesses but validates the entire view
/// before testing an index, even one that would overflow.
#[test]
fn data_view_access() -> Result<(), Error> {
    let buffer = Buffer::new(16, Some(32))?;
    let fixed = DataView::new(buffer, 5, Some(8))?;
    let tracking = DataView::new(buffer, 5, None)?;
    let element = ElementType::Float64;
    assert_eq!(fixed.access(buffer, 0, element)?, 5..13);
    assert_eq!(fixed.access(buffer, 1, element), Err(Error::InvalidIndex));
    assert_eq!(tracking.access(buffer, 3, element)?, 8..16);
    let shrunk = buffer.resized(12)?;
    assert_eq!(
        fixed.access(shrunk, usize::MAX, element),
        Err(Error::ViewOutOfBounds)
    );
    assert_eq!(
        tracking.access(shrunk, 0, element),
        Err(Error::InvalidIndex)
    );
    let detached = shrunk.detached()?;
    assert_eq!(fixed.access(detached, 0, element), Err(Error::Detached));
    assert_eq!(DataView::new(detached, 0, None), Err(Error::Detached));
    Ok(())
}

/// A preserving transfer respects the original maximum. A fixed transfer
/// can exceed it. Detachment keeps the original resizability observable.
#[test]
fn transfer() -> Result<(), Error> {
    let original = Buffer::new(2, Some(8))?;
    assert_eq!(original.transferred(None, Transfer::Preserve)?, original);
    assert_eq!(
        original.transferred(Some(9), Transfer::Preserve),
        Err(Error::InvalidLength)
    );
    let fixed = original.transferred(Some(9), Transfer::Fixed)?;
    assert!(fixed.is_fixed_length());
    assert_eq!(fixed.max_byte_length(), 9);
    assert_eq!(fixed.resized(9), Err(Error::FixedLength));
    let detached = original.detached()?;
    assert!(detached.is_detached());
    assert!(!detached.is_fixed_length());
    assert_eq!(detached.byte_length(), 0);
    assert_eq!(detached.max_byte_length(), 0);
    assert_eq!(detached.resized(0), Err(Error::Detached));
    assert_eq!(
        detached.transferred(None, Transfer::Fixed),
        Err(Error::Detached)
    );
    Ok(())
}

/// Growable shared buffers cannot shrink or detach.
/// An explicit-length view over one stays fixed across growth.
#[test]
fn shared_growth() -> Result<(), Error> {
    let buffer = Buffer::shared(1, Some(8))?;
    assert_eq!(buffer.grown(0), Err(Error::InvalidLength));
    assert_eq!(buffer.grown(9), Err(Error::InvalidLength));
    assert_eq!(buffer.resized(2), Err(Error::WrongKind));
    assert_eq!(buffer.detached(), Err(Error::WrongKind));
    assert_eq!(
        buffer.transferred(None, Transfer::Fixed),
        Err(Error::WrongKind)
    );
    let fixed = TypedArray::new(ElementType::Uint8, buffer, 0, Some(1))?;
    let tracking = TypedArray::new(ElementType::Uint8, buffer, 0, None)?;
    assert!(fixed.is_fixed_length(buffer));
    assert!(!tracking.is_fixed_length(buffer));
    let grown = buffer.grown(8)?;
    assert_eq!(fixed.length(grown), 1);
    assert_eq!(tracking.length(grown), 8);
    Ok(())
}

/// Safe-integer limits and overflowing index arithmetic never wrap
/// into an otherwise valid byte range.
#[test]
fn arithmetic_limits() -> Result<(), Error> {
    let maximum = 9_007_199_254_740_991;
    let largest = Buffer::new(maximum, None)?;
    let view = DataView::new(largest, maximum - 1, Some(1))?;
    assert_eq!(
        view.access(largest, 0, ElementType::Uint8)?,
        maximum - 1..maximum
    );
    assert_eq!(Buffer::new(maximum + 1, None), Err(Error::InvalidLength));
    assert_eq!(Buffer::new(0, Some(usize::MAX)), Err(Error::InvalidLength));
    let buffer = Buffer::new(16, None)?;
    let element = ElementType::BigUint64;
    assert_eq!(
        TypedArray::new(element, buffer, 0, Some(usize::MAX)),
        Err(Error::InvalidLength)
    );
    assert_eq!(
        DataView::new(buffer, 1, Some(usize::MAX)),
        Err(Error::InvalidLength)
    );
    let array = TypedArray::new(element, buffer, 0, None)?;
    assert_eq!(array.index(buffer, usize::MAX), None);
    let bytes = DataView::new(buffer, 0, None)?;
    assert_eq!(
        bytes.access(buffer, usize::MAX, element),
        Err(Error::InvalidIndex)
    );
    Ok(())
}

/// Each invalid witness or index has a distinct, operand-free diagnostic.
/// A shared fixed buffer and a private resizable one reject growth differently.
#[test]
fn witness_diagnostics() -> Result<(), Error> {
    let buffer = Buffer::new(8, Some(16))?;
    let fixed = Buffer::shared(8, None)?;
    let view = DataView::new(buffer, 1, Some(7))?;
    for (observed, expected, message) in [
        (
            fixed.grown(8).unwrap_err(),
            Error::FixedLength,
            "buffer has a fixed length",
        ),
        (
            buffer.grown(8).unwrap_err(),
            Error::WrongKind,
            "incompatible buffer kind",
        ),
        (
            buffer.resized(17).unwrap_err(),
            Error::InvalidLength,
            "invalid buffer or view length",
        ),
        (
            view.bounds(buffer.detached()?).unwrap_err(),
            Error::Detached,
            "detached ArrayBuffer",
        ),
        (
            view.bounds(buffer.resized(7)?).unwrap_err(),
            Error::ViewOutOfBounds,
            "view exceeds the current buffer",
        ),
        (
            view.access(buffer, usize::MAX, ElementType::Uint8)
                .unwrap_err(),
            Error::InvalidIndex,
            "index exceeds the view",
        ),
        (
            DataView::new(buffer, 9, None).unwrap_err(),
            Error::InvalidOffset,
            "invalid view offset",
        ),
        (
            TypedArray::new(ElementType::Uint16, buffer, 1, None).unwrap_err(),
            Error::Misaligned,
            "misaligned typed array",
        ),
    ] {
        assert_eq!(observed, expected);
        assert_eq!(observed.to_string(), message);
        assert!(std::error::Error::source(&observed).is_none());
    }
    Ok(())
}
