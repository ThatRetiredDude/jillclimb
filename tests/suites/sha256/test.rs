//! Digest controls independent of any interpreter or source fixture.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_sha256::Sha256;

/// The empty, short and million-byte vectors exercise initialization and compression.
#[test]
fn known_vectors() {
    for (bytes, expected) in [
        (
            vec![],
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            b"abc".to_vec(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            vec![b'a'; 1_000_000],
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
        ),
    ] {
        let mut hash = Sha256::new();
        hash.update(&bytes);
        assert_eq!(hash.finish(), expected);
    }
}

/// Splitting the input across updates must preserve padding and length.
/// Reference digests are `hashlib.sha256(bytes(range(n))).hexdigest()`.
#[test]
fn split_updates() {
    for (n, expected) in [
        (
            55,
            "463eb28e72f82e0a96c0a4cc53690c571281131f672aa229e0d45ae59b598b59",
        ),
        (
            56,
            "da2ae4d6b36748f2a318f23e7ab1dfdf45acdc9d049bd80e59de82a60895f562",
        ),
        (
            63,
            "29af2686fd53374a36b0846694cc342177e428d1647515f078784d69cdb9e488",
        ),
        (
            64,
            "fdeab9acf3710362bd2658cdc9a29e8f9c757fcf9811603a8c447cd1d9151108",
        ),
        (
            65,
            "4bfd2c8b6f1eec7a2afeb48b934ee4b2694182027e6d0fc075074f2fabb31781",
        ),
        (
            128,
            "471fb943aa23c511f6f72f8d1652d9c880cfa392ad80503120547703e56a2be5",
        ),
    ] {
        let input: Vec<_> = (0..n).collect();
        for split in 0..=input.len() {
            let mut hash = Sha256::default();
            hash.update(&input[..split]);
            hash.update(&input[split..]);
            assert_eq!(hash.finish(), expected);
        }
    }
}
