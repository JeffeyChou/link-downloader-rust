//! MEGA share keys stay local. Only node handles go into API calls.
use super::{Entry, cloud::*, fault};
use crate::model::{Fault, Source};
use aes::{
    Aes128,
    cipher::{BlockDecrypt, BlockEncrypt, KeyInit},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ctr::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
use serde_json::{Value, json};
use std::{
    io::Read,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};
pub(crate) const TYPE: &str = "application/x-dl-mega";
static SEQ: AtomicU64 = AtomicU64::new(1);
fn bad_key() -> Fault {
    fault(
        "PASSWORD_REQUIRED",
        "Provide a MEGA share link with its correct decryption key",
    )
}
fn decode(raw: &str) -> Result<Vec<u8>, Fault> {
    URL_SAFE_NO_PAD
        .decode(raw.trim_end_matches('='))
        .map_err(|_| bad_key())
}
fn aes_key(key: &[u8; 32]) -> [u8; 16] {
    std::array::from_fn(|i| key[i] ^ key[16 + i])
}
fn name(attr: &Value, key: &[u8]) -> Result<String, Fault> {
    let cipher = Aes128::new_from_slice(key).map_err(|_| bad_key())?;
    let mut bytes = decode(string(attr)?)?;
    if bytes.is_empty() || bytes.len() % 16 != 0 {
        return Err(bad_key());
    }
    let mut previous = [0; 16];
    for block in bytes.as_chunks_mut::<16>().0 {
        let next = *block;
        cipher.decrypt_block((&mut *block).into());
        for (b, p) in block.iter_mut().zip(previous) {
            *b ^= p
        }
        previous = next;
    }
    let raw = bytes
        .split(|b| *b == 0)
        .next()
        .unwrap_or_default()
        .strip_prefix(b"MEGA")
        .ok_or_else(bad_key)?;
    let v: Value = serde_json::from_slice(raw).map_err(|_| bad_key())?;
    string(&v["n"]).map(str::to_owned)
}
async fn call(c: &Cloud<'_>, cmd: Value) -> Result<Value, Fault> {
    let mut req = c
        .client
        .post(c.api_base("https://g.api.mega.co.nz/cs"))
        .query(&[("id", SEQ.fetch_add(1, Ordering::Relaxed))]);
    if c.link.folder {
        req = req.query(&[("n", &c.link.id)])
    }
    let v = json(req.json(&[cmd])).await?;
    let result = &v[0];
    if let Some(code) = result
        .as_i64()
        .or_else(|| v.as_i64())
        .or_else(|| result["e"].as_i64().filter(|n| *n < 0))
    {
        return Err(fault(
            match code {
                -9 | -8 => "SHARE_NOT_FOUND",
                -17 => "TRAFFIC_QUOTA",
                _ => "PAN_API_ERROR",
            },
            &format!("MEGA returned code {code}"),
        ));
    }
    if !result.is_object() {
        return Err(invalid());
    }
    Ok(result.clone())
}
pub(super) async fn directory(c: &Cloud<'_>, parent: &str) -> Result<Directory, Fault> {
    let raw = decode(c.link.password.trim_start_matches('#'))?;
    if !c.link.folder {
        let key: [u8; 32] = raw.try_into().map_err(|_| bad_key())?;
        if parent != "0" {
            return Err(invalid());
        }
        let data = call(c, json!({"a":"g","p":c.link.id,"ssm":1})).await?;
        return Ok(Directory {
            items: vec![Item {
                entry: Entry {
                    id: c.link.id.clone(),
                    name: name(&data["at"], &aes_key(&key))?,
                    size: number(&data["s"])?,
                    is_dir: false,
                },
                data: json!(key),
            }],
            info: Value::Null,
        });
    }
    let cipher = Aes128::new_from_slice(&raw).map_err(|_| bad_key())?;
    let data = c
        .mega_nodes
        .get_or_try_init(|| call(c, json!({"a":"f","c":1,"ca":1,"r":1})))
        .await?;
    let rows = data["f"].as_array().ok_or_else(invalid)?;
    let root = rows
        .iter()
        .find(|r| r["h"] == c.link.id)
        .or_else(|| rows.iter().find(|r| r.get("p").is_none() || r["p"] == ""))
        .or_else(|| {
            let ids: std::collections::HashSet<_> =
                rows.iter().filter_map(|r| r["h"].as_str()).collect();
            rows.iter()
                .find(|r| r["p"].as_str().is_some_and(|p| !ids.contains(p)))
        })
        .ok_or_else(invalid)?;
    let parent = if parent == "0" {
        c.link.sub.as_deref().unwrap_or(string(&root["h"])?)
    } else {
        parent
    };
    let selected = rows
        .iter()
        .find(|r| r["h"] == parent)
        .ok_or_else(|| fault("NOT_FOUND", "MEGA node is absent"))?;
    let mut items = Vec::new();
    for row in rows.iter().filter(|r| {
        if selected["t"] == 0 {
            r["h"] == parent
        } else {
            r["p"] == parent
        }
    }) {
        let dir = match row["t"].as_u64() {
            Some(0) => false,
            Some(1) => true,
            _ => continue,
        };
        let enc = string(&row["k"])?;
        let mut keys = enc.split('/').filter_map(|k| k.split_once(':'));
        let wrapped = keys
            .clone()
            .find(|(id, _)| Some(*id) == root["h"].as_str())
            .or_else(|| keys.clone().find(|(id, _)| id == &c.link.id))
            .or_else(|| keys.next())
            .ok_or_else(bad_key)?
            .1;
        let mut key = decode(wrapped)?;
        if key.len() != if dir { 16 } else { 32 } {
            return Err(bad_key());
        }
        for block in key.as_chunks_mut::<16>().0 {
            cipher.decrypt_block(block.into())
        }
        let attr_key = if dir {
            key[..].try_into().unwrap()
        } else {
            aes_key(key.as_slice().try_into().unwrap())
        };
        items.push(Item {
            entry: Entry {
                id: string(&row["h"])?.into(),
                name: name(&row["a"], &attr_key)?,
                size: if dir { 0 } else { number(&row["s"])? },
                is_dir: dir,
            },
            data: json!(key),
        });
    }
    Ok(Directory {
        items,
        info: Value::Null,
    })
}
pub(super) async fn payload(c: &Cloud<'_>, item: &Item) -> Result<Payload, Fault> {
    let mut cmd = json!({"a":"g","g":1,"ssl":2});
    cmd[if c.link.folder { "n" } else { "p" }] = json!(item.entry.id);
    let v = call(c, cmd).await?;
    if number(&v["s"])? != item.entry.size {
        return Err(invalid());
    }
    Ok(Payload {
        retained_file: None,
        source: Source::url(https(string(&v["g"])?)?.into()),
        mega_key: Some(serde_json::from_value(item.data.clone()).map_err(|_| bad_key())?),
    })
}
pub(crate) fn decrypt(key: &[u8; 32], offset: u64, buf: &mut [u8]) -> Result<(), Fault> {
    let mut iv = [0; 16];
    iv[..8].copy_from_slice(&key[16..24]);
    let mut cipher = ctr::Ctr64BE::<Aes128>::new(&aes_key(key).into(), &iv.into());
    cipher.try_seek(offset).map_err(|_| invalid())?;
    cipher.try_apply_keystream(buf).map_err(|_| invalid())
}
pub(crate) fn verify(path: &Path, key: [u8; 32]) -> Result<(), Fault> {
    let cipher = Aes128::new(&aes_key(&key).into());
    let mut reader = std::fs::File::open(path).map_err(|e| Fault::io("verify", e))?;
    let mut file_mac = [0u8; 16];
    let mut size = 128 * 1024;
    let mut buf = vec![0; 1024 * 1024];
    loop {
        let mut n = 0;
        while n < size {
            let read = reader
                .read(&mut buf[n..size])
                .map_err(|e| Fault::io("verify", e))?;
            if read == 0 {
                break;
            }
            n += read;
        }
        if n == 0 {
            break;
        }
        let mut mac: [u8; 16] = std::array::from_fn(|i| key[16 + i % 8]);
        for bytes in buf[..n].chunks(16) {
            for (m, b) in mac.iter_mut().zip(bytes) {
                *m ^= b
            }
            cipher.encrypt_block((&mut mac).into());
        }
        for (m, b) in file_mac.iter_mut().zip(mac) {
            *m ^= b
        }
        cipher.encrypt_block((&mut file_mac).into());
        size = (size + 128 * 1024).min(buf.len());
    }
    let tag: [u8; 8] = std::array::from_fn(|i| {
        let j = i / 4 * 8 + i % 4;
        file_mac[j] ^ file_mac[j + 4]
    });
    if tag != key[24..] {
        return Err(fault(
            "INTEGRITY_ERROR",
            "MEGA file MAC mismatch; partial file retained",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, model::Options};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_util::sync::CancellationToken;
    // Independently computed with openssl enc (CBC with zero padding, CTR and ECB).
    const KEY: [u8; 32] = [
        48, 48, 48, 48, 48, 48, 48, 48, 139, 2, 133, 98, 218, 156, 181, 154, 48, 49, 50, 51, 52,
        53, 54, 55, 131, 11, 143, 105, 214, 145, 187, 149,
    ];
    const CIPHER: [u8; 26] = [
        193, 12, 129, 195, 251, 249, 115, 213, 87, 2, 191, 94, 171, 71, 14, 42, 24, 137, 105, 37,
        154, 29, 157, 105, 188, 115,
    ];
    const PLAIN: &[u8] = b"cloud payload for the test";
    #[test]
    fn vectors_cover_attributes_partial_blocks_and_multiple_mac_chunks() {
        let attr = json!("VkgP3_CiadmYaOwCfWuRxHTrRtcB81lGH7RpD8MXG1Y");
        assert_eq!(name(&attr, &aes_key(&KEY)).unwrap(), "cloud.txt");
        for offset in 0..=CIPHER.len() {
            let mut tail = CIPHER[offset..].to_vec();
            decrypt(&KEY, offset as u64, &mut tail).unwrap();
            assert_eq!(tail, PLAIN[offset..]);
        }
        let f = tempfile::NamedTempFile::new().unwrap();
        let key = [
            48, 48, 48, 48, 48, 48, 48, 48, 244, 165, 200, 0, 191, 97, 17, 164, 48, 49, 50, 51, 52,
            53, 54, 55, 252, 172, 194, 11, 179, 108, 31, 171,
        ];
        let mut data: Vec<u8> = (0..400013).map(|n| (n % 251) as u8).collect();
        std::fs::write(f.path(), &data).unwrap();
        verify(f.path(), key).unwrap();
        data[131072] ^= 1;
        std::fs::write(f.path(), data).unwrap();
        assert_eq!(verify(f.path(), key).unwrap_err().code, "INTEGRITY_ERROR");
    }
    #[tokio::test]
    async fn persisted_mega_probe_decrypts_and_verifies_before_publish() {
        for corrupt in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let store = dir.path().join("state");
            let engine = Engine::open(&store).unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut source = Source::url(format!("http://{}/x", listener.local_addr().unwrap()));
            source.name = Some("cloud.txt".into());
            let fixture = tokio::spawn(async move {
                // Original metadata probe, download_probe revalidation, payload.
                for _ in 0..3 {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut req = Vec::new();
                    while !req.windows(4).any(|s| s == b"\r\n\r\n") {
                        let mut buf = [0; 512];
                        let n = socket.read(&mut buf).await.unwrap();
                        assert_ne!(n, 0);
                        req.extend_from_slice(&buf[..n]);
                    }
                    let mut data = CIPHER;
                    if corrupt {
                        data[2] ^= 1;
                    }
                    socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 26\r\nConnection: close\r\n\r\n",
                        )
                        .await
                        .unwrap();
                    socket.write_all(&data).await.unwrap();
                }
            });
            let mut probe =
                crate::http::inspect(&engine.client, &source, &CancellationToken::new())
                    .await
                    .unwrap();
            probe.content_type = TYPE.into();
            engine
                .store
                .put_document(&format!("mega:{}", probe.id), &KEY)
                .unwrap();
            engine.store.put_probe(&probe, &source).unwrap();
            drop(engine);
            let engine = Engine::open(store).unwrap();
            let options = Options {
                output: dir.path().into(),
                ..Options::default()
            };
            let result = engine
                .download_probe(&probe.id, options, CancellationToken::new())
                .await;
            let path = dir.path().join("cloud.txt");
            if corrupt {
                let err = result.unwrap_err();
                assert_eq!(err.code, "INTEGRITY_ERROR");
                assert!(!path.exists());
                let task = engine.task(err.task_id.as_deref().unwrap()).unwrap();
                assert!(crate::partial_path(&task).exists());
            } else {
                let task = result.unwrap();
                assert_eq!(std::fs::read(&path).unwrap(), PLAIN);
                assert!(task.artifacts[0].verification.contains("mega-mac"));
                engine
                    .resume(&task.id, CancellationToken::new())
                    .await
                    .unwrap();
            }
            fixture.await.unwrap();
        }
    }
}
