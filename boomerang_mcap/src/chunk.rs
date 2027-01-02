//! MCAP chunk codecs. The native index always points into the decoded bytes.
use anyhow::{ensure, Result};

/// Lossless compression for independently navigable MCAP chunks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Compression {
    /// Store records directly.
    #[default]
    None,
    /// Try Zstandard level 3. Keep raw data when it is smaller.
    Zstd,
}

impl Compression {
    pub(crate) fn name(self) -> &'static [u8] {
        match self {
            Self::None => b"",
            Self::Zstd => b"zstd",
        }
    }

    pub(crate) fn parse(name: &[u8]) -> Result<Self> {
        match name {
            b"" => Ok(Self::None),
            b"zstd" => Ok(Self::Zstd),
            _ => anyhow::bail!("unsupported chunk compression"),
        }
    }

    pub(crate) fn decode(self, bytes: &[u8], size: usize, crc: u32) -> Result<Vec<u8>> {
        ensure!(size <= 128 << 20, "MCAP chunk exceeds decoded size limit");
        let data = match self {
            Self::None => {
                ensure!(bytes.len() == size, "invalid raw chunk size");
                bytes.to_vec()
            }
            Self::Zstd => {
                ensure!(
                    zstd::zstd_safe::find_frame_compressed_size(bytes) == Ok(bytes.len()),
                    "invalid Zstandard frame length"
                );
                // Bulk decoding ignores WindowLogMax. RFC 8878 section 3.1.1.1
                // encodes a monotonic window descriptor after the frame header.
                // Single-segment frames use their content size as the window.
                ensure!(
                    bytes.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) && bytes.len() >= 6,
                    "invalid Zstandard frame header"
                );
                if bytes[4] & 0x20 == 0 {
                    ensure!(bytes[5] <= (27 - 10) << 3, "excessive Zstandard window");
                }
                if let Ok(Some(declared)) = zstd::zstd_safe::get_frame_content_size(bytes) {
                    ensure!(declared == size as u64, "invalid Zstandard content size");
                }
                zstd::bulk::decompress(bytes, size)?
            }
        };
        ensure!(
            data.len() == size && crc32fast::hash(&data) == crc,
            "corrupt chunk"
        );
        Ok(data)
    }
}

#[test]
fn rejects_excessive_window_even_for_a_single_byte() {
    // Non-single-segment frame, 256 MiB window, one final raw block.
    let frame = [0x28, 0xb5, 0x2f, 0xfd, 0, 18 << 3, 9, 0, 0, 42];
    let crc = crc32fast::hash(&[42]);
    assert!(Compression::Zstd.decode(&frame, 1, crc).is_err());
}
