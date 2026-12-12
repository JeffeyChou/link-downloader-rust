//! Provider checksums are private verification inputs attached to the immutable probe.
use crate::{Engine, model::Fault};
use crc::{CRC_32_ISO_HDLC, CRC_64_XZ, Crc};
use md5::{Digest, Md5};
use reqwest::header::HeaderMap;
use serde::{Deserialize, Serialize};
use std::{io::Read, path::Path};

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Checksum {
    md5: Option<String>,
    crc32: Option<u32>,
    crc64: Option<u64>,
}
fn md5_hex(value: &str) -> Option<String> {
    (value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| value.to_ascii_lowercase())
}
impl Checksum {
    pub(super) fn save(
        engine: &Engine,
        id: &str,
        provider: &str,
        h: &HeaderMap,
        etag: Option<&str>,
    ) -> Result<(), Fault> {
        let header = |k: &str| h.get(k).and_then(|s| s.to_str().ok()).map(str::trim);
        let mut expected = Self::default();
        match provider {
            "quark" => expected.crc64 = header("x-oss-hash-crc64ecma").and_then(|s| s.parse().ok()),
            "123" => expected.md5 = etag.and_then(md5_hex),
            "baidu" => {
                expected.md5 = header("content-md5").and_then(md5_hex);
                expected.crc32 = header("x-bs-meta-crc32").and_then(|s| s.parse().ok());
            }
            _ => return Ok(()),
        }
        if expected.md5.is_some() || expected.crc32.is_some() || expected.crc64.is_some() {
            engine
                .store
                .put_document(&format!("cloud-checksum:{id}"), &expected)?;
        }
        Ok(())
    }
    pub(crate) fn verify(&self, path: &Path) -> Result<&'static str, Fault> {
        let mut reader = std::fs::File::open(path).map_err(|e| Fault::io("verify", e))?;
        let mut md5 = Md5::new();
        const CRC32: Crc<u32> = Crc::<u32>::new(&CRC_32_ISO_HDLC);
        const CRC64: Crc<u64> = Crc::<u64>::new(&CRC_64_XZ);
        let mut crc32 = CRC32.digest();
        let mut crc64 = CRC64.digest();
        let mut buffer = vec![0; 128 * 1024];
        loop {
            let n = reader
                .read(&mut buffer)
                .map_err(|e| Fault::io("verify", e))?;
            if n == 0 {
                break;
            }
            if self.md5.is_some() {
                md5.update(&buffer[..n])
            }
            if self.crc32.is_some() {
                crc32.update(&buffer[..n])
            }
            if self.crc64.is_some() {
                crc64.update(&buffer[..n])
            }
        }
        if self
            .md5
            .as_ref()
            .is_some_and(|m| *m == format!("{:x}", md5.finalize()))
        {
            return Ok("origin-md5; local-sha256");
        }
        // Baidu sometimes supplies a non-file MD5. The whole-file CRC32 can
        // independently confirm the file. Record the algorithm that matched.
        if self.crc32 == Some(crc32.finalize()) {
            return Ok("origin-crc32; local-sha256");
        }
        if self.crc64 == Some(crc64.finalize()) {
            return Ok("origin-crc64; local-sha256");
        }
        Err(Fault::new(
            "INTEGRITY_ERROR",
            "verify",
            "Cloud file checksum mismatch; partial file retained",
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn origin_hashes_use_the_provider_variants() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), b"123456789").unwrap();
        for (md5, crc32, crc64, label) in [
            (
                Some("25f9e794323b453885f5181f1b624d0b"),
                None,
                None,
                "origin-md5",
            ),
            (
                Some("00000000000000000000000000000000"),
                Some(0xcbf43926),
                None,
                "origin-crc32",
            ),
            (None, None, Some(0x995dc9bbdf1939fa), "origin-crc64"),
        ] {
            let c = Checksum {
                md5: md5.map(str::to_owned),
                crc32,
                crc64,
            };
            assert!(c.verify(file.path()).unwrap().starts_with(label));
        }
        assert!(
            Checksum {
                crc32: Some(1),
                ..Checksum::default()
            }
            .verify(file.path())
            .is_err()
        );
    }
}
