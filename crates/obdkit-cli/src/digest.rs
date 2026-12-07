//! SHA-256, for saying whether two reads of a block returned the same bytes without
//! printing a byte of it, and for the lines of a write record.
//!
//! The driver has the implementation, for the digest of a plan. This is the same one.

/// The SHA-256 digest of `bytes`, as 64 lower case hex digits.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    obdkit_stn::write::Digest::of(bytes).to_string()
}

#[cfg(test)]
mod tests {
    use super::sha256_hex;

    #[test]
    fn the_record_of_the_procedure_chains_its_lines_with_the_same_digest() {
        // `obdkit-local` sits below the driver and has its own SHA-256.
        for length in 0..300 {
            let bytes: Vec<u8> = (0..length).map(|at| (at * 7 + 3) as u8).collect();
            assert_eq!(
                obdkit_local::sha256::sha256_hex(&bytes),
                sha256_hex(&bytes),
                "{length}"
            );
        }
    }

    #[test]
    fn the_digest_is_the_one_of_the_standards_examples() {
        // FIPS 180-4, the examples for SHA-256, and the empty message.
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
