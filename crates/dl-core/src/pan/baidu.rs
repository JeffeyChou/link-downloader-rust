use super::{Entry, cloud::*, fault};
use crate::model::{Fault, Source};
use reqwest::{Method, RequestBuilder, Url};
use serde_json::{Value, json};

pub(crate) const TYPE: &str = "application/x-dl-baidu";
pub(crate) const RANGE_LIMIT: u64 = 4 << 20;
const BASE: &str = "https://pan.baidu.com";
fn request(c: &Cloud, method: Method, path: &str) -> RequestBuilder {
    c.client
        .request(method, format!("{}{path}", c.api_base(BASE)))
        .query(&[
            ("app_id", "250528"),
            ("channel", "chunlei"),
            ("clienttype", "0"),
        ])
        .header(
            "Referer",
            if c.link.personal {
                format!("{}/disk/main", c.api_base(BASE))
            } else {
                format!("{}/s/{}", c.api_base(BASE), c.link.id)
            },
        )
}
async fn checked(req: RequestBuilder) -> Result<Value, Fault> {
    let v = json(req).await?;
    match v["errno"].as_i64() {
        Some(0) => Ok(v),
        Some(-6) => Err(login("baidu")),
        Some(-9) => Err(fault(
            "PASSWORD_REQUIRED",
            "Share unavailable or incorrect passcode",
        )),
        Some(-12 | -20 | -62 | -63 | 9019) => Err(fault(
            "SITE_CHALLENGE",
            "Baidu requires verification on its official share page",
        )),
        Some(105 | 140 | 145 | 115 | 117 | -21) => {
            Err(fault("SHARE_NOT_FOUND", "Baidu share is unavailable"))
        }
        Some(n) => Err(fault(
            "PAN_API_ERROR",
            &format!("Baidu rejected the request ({n})"),
        )),
        None => Err(invalid()),
    }
}
async fn open_share(c: &Cloud<'_>) -> Result<(Value, Value), Fault> {
    let short = c.link.id.strip_prefix('1').ok_or_else(invalid)?;
    let _ = c
        .client
        .get(format!("{}/s/{}", c.api_base(BASE), c.link.id))
        .send()
        .await
        .map_err(|e| Fault::network("pan", e))?;
    let mut sekey = String::new();
    if !c.link.password.is_empty() {
        let v = checked(
            request(c, Method::POST, "/share/verify")
                .query(&[("surl", short), ("web", "1")])
                .form(&[
                    ("pwd", c.link.password.as_str()),
                    ("vcode", ""),
                    ("vcode_str", ""),
                ]),
        )
        .await?;
        let raw = string(&v["randsk"])?;
        if !raw.bytes().all(|v| v.is_ascii_graphic() && v != b';') {
            return Err(invalid());
        }
        c.baidu_jar.as_ref().ok_or_else(invalid)?.add_cookie_str(
            &format!("BDCLND={raw}; Path=/; Secure"),
            &Url::parse(BASE).unwrap(),
        );
        let mut url = Url::parse(BASE).unwrap();
        url.set_query(Some(&format!("value={raw}")));
        sekey = url.query_pairs().next().ok_or_else(invalid)?.1.into_owned();
    }
    let v = checked(root_list(c, short, 1)).await?;
    let info = json!({"sekey":sekey,"uk":number(&v["uk"])?.to_string(),"share_id":number(&v["share_id"])?.to_string()});
    Ok((v, info))
}
fn list(c: &Cloud<'_>, page: u32) -> RequestBuilder {
    request(c, Method::GET, "/share/list")
        .query(&[("num", "100"), ("showempty", "0"), ("desc", "1")])
        .query(&[("page", page)])
}
fn root_list(c: &Cloud<'_>, short: &str, page: u32) -> RequestBuilder {
    list(c, page).query(&[
        ("shorturl", short),
        ("root", "1"),
        ("view_mode", "1"),
        ("web", "5"),
        ("order", "time"),
    ])
}
pub(super) async fn personal(c: &Cloud<'_>, parent: &str) -> Result<Directory, Fault> {
    let mut items = Vec::new();
    for page in 1..=100 {
        let data = checked(
            request(c, Method::GET, "/api/list")
                .query(&[
                    ("dir", parent),
                    ("order", "name"),
                    ("num", "100"),
                    ("web", "1"),
                ])
                .query(&[("page", page)]),
        )
        .await?;
        let rows = data["list"].as_array().ok_or_else(invalid)?;
        if rows.len() > 100 {
            return Err(invalid());
        }
        for row in rows {
            let is_dir = number(&row["isdir"])? == 1;
            let id = if is_dir {
                string(&row["path"])?.into()
            } else {
                number(&row["fs_id"])?.to_string()
            };
            items.push(Item {
                entry: Entry {
                    id,
                    name: string(&row["server_filename"])?.into(),
                    is_dir,
                    size: if is_dir { 0 } else { number(&row["size"])? },
                },
                data: row.clone(),
            });
        }
        if rows.len() < 100 {
            return Ok(Directory {
                items,
                info: Value::Null,
            });
        }
    }
    Err(fault("PAN_LIST_LIMIT", "Open a smaller Baidu directory"))
}
pub(super) async fn directory(c: &Cloud<'_>, parent: &str) -> Result<Directory, Fault> {
    if parent != "0" && !parent.starts_with('/') {
        return Err(fault(
            "INVALID_ARGUMENT",
            "Baidu directory identifiers are server paths from pan list",
        ));
    }
    let (first, info) = c.baidu_root.get_or_try_init(|| open_share(c)).await?;
    let mut items = Vec::new();
    for page in 1..=101 {
        let v = if parent == "0" {
            if page == 1 {
                first.clone()
            } else {
                checked(root_list(
                    c,
                    c.link.id.strip_prefix('1').ok_or_else(invalid)?,
                    page,
                ))
                .await?
            }
        } else {
            checked(list(c, page).query(&[
                ("uk", string(&info["uk"])?),
                ("shareid", string(&info["share_id"])?),
                ("dir", parent),
                ("order", "other"),
                ("web", "1"),
            ]))
            .await?
        };
        let rows = v["list"].as_array().ok_or_else(invalid)?;
        if rows.len() > 100 || items.len() + rows.len() > 10_000 {
            return Err(fault(
                "PAN_LIST_LIMIT",
                "Provider exceeded the directory listing limit",
            ));
        }
        for row in rows {
            let is_dir = number(&row["isdir"])? == 1;
            let id = if is_dir {
                string(&row["path"])?.to_owned()
            } else {
                number(&row["fs_id"])?.to_string()
            };
            items.push(Item {
                entry: Entry {
                    id,
                    name: string(&row["server_filename"])?.into(),
                    size: number(&row["size"])?,
                    is_dir,
                },
                data: Value::Null,
            });
        }
        if rows.len() < 100 {
            return Ok(Directory {
                items,
                info: info.clone(),
            });
        }
    }
    Err(fault("PAN_LIST_LIMIT", "Directory exceeds the page limit"))
}
pub(super) async fn payload(c: &Cloud<'_>, item: &Item, info: &Value) -> Result<Payload, Fault> {
    use reqwest::cookie::CookieStore;
    let jar = c.baidu_jar.as_ref().ok_or_else(invalid)?;
    if !jar
        .cookies(&Url::parse(BASE).unwrap())
        .and_then(|v| {
            v.to_str().ok().map(|s| {
                s.split("; ")
                    .any(|pair| pair.starts_with("BDUSS=") && pair.len() > 6)
            })
        })
        .unwrap_or(false)
    {
        return Err(login("baidu"));
    }
    let ls = checked(request(c, Method::GET, "/api/loginStatus").query(&[("web", "1")])).await?;
    let token = ls["login_info"]["bdstoken"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| login("baidu"))?;
    let url = if c.link.personal {
        let ids = format!("[{}]", item.entry.id);
        let response = checked(request(c, Method::GET, "/api/filemetas").query(&[
            ("web", "1"),
            ("dlink", "1"),
            ("fsids", &ids),
            ("bdstoken", token),
        ]))
        .await?;
        https(string(&response["info"][0]["dlink"])?)?
    } else {
        let tpl = checked(request(c, Method::GET, "/share/tplconfig").query(&[
            ("surl", &c.link.id[..]),
            ("fields", "sign,timestamp"),
            ("web", "1"),
        ]))
        .await?;
        let extra = json!({"sekey":info["sekey"]}).to_string();
        let ids = format!("[{}]", item.entry.id);
        let v = checked(
            request(c, Method::POST, "/api/sharedownload")
                .query(&[
                    ("sign", string(&tpl["data"]["sign"])?),
                    ("timestamp", &number(&tpl["data"]["timestamp"])?.to_string()),
                    ("bdstoken", token),
                    ("web", "1"),
                ])
                .form(&[
                    ("encrypt", "0"),
                    ("extra", extra.as_str()),
                    ("fid_list", &ids),
                    ("primaryid", string(&info["share_id"])?),
                    ("uk", string(&info["uk"])?),
                    ("product", "share"),
                    ("type", "nolimit"),
                ]),
        )
        .await?;
        https(string(&v["list"][0]["dlink"])?)?
    };
    if url.host_str() != Some("pan.baidu.com")
        && !url.host_str().is_some_and(|h| h.ends_with(".baidupcs.com"))
    {
        return Err(invalid());
    }
    let ua = "netdisk;P2SP;3.0.20.88";
    let response = c
        .client
        .get(url.clone())
        .header("Range", "bytes=0-0")
        .header("User-Agent", ua)
        .send()
        .await
        .map_err(|e| Fault::network("pan", e))?;
    let final_url = if response.status().is_redirection() {
        let loc = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(invalid)?;
        https(url.join(loc).map_err(|_| invalid())?.as_str())?
    } else if response.status().is_success() {
        url
    } else {
        return Err(crate::http::status_error("pan", response.status()));
    };
    let mut source = Source::url(final_url.into());
    source.headers.insert("User-Agent".into(), ua.into());
    Ok(Payload {
        retained_file: None,
        source,
        mega_key: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, http, model::Options};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_util::sync::CancellationToken;
    #[tokio::test]
    async fn one_worker_resumes_at_each_baidu_request_boundary() {
        let temp = tempfile::tempdir().unwrap();
        let engine = Engine::open(temp.path().join("state")).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut source = Source::url(format!("http://{}/data", listener.local_addr().unwrap()));
        source.name = Some("piece.bin".into());
        let size = RANGE_LIMIT + 7;
        let server = tokio::spawn(async move {
            for (a, b) in [
                (0, 0),
                (0, 0),
                (0, RANGE_LIMIT - 1),
                (RANGE_LIMIT, size - 1),
            ] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let mut buf = [0; 512];
                    let n = socket.read(&mut buf).await.unwrap();
                    assert_ne!(n, 0);
                    request.extend_from_slice(&buf[..n]);
                }
                assert!(
                    String::from_utf8(request)
                        .unwrap()
                        .to_lowercase()
                        .contains(&format!("range: bytes={a}-{b}\r\n"))
                );
                socket.write_all(format!("HTTP/1.1 206 Partial Content\r\nETag: \"stable\"\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{size}\r\nConnection: close\r\n\r\n",b-a+1).as_bytes()).await.unwrap();
                socket
                    .write_all(&vec![0x6a; (b - a + 1) as usize])
                    .await
                    .unwrap();
            }
        });
        let cancel = CancellationToken::new();
        let mut probe = http::inspect(&engine.client, &source, &cancel)
            .await
            .unwrap();
        probe.content_type = TYPE.into();
        engine.store.put_probe(&probe, &source).unwrap();
        let out = engine
            .download_probe(
                &probe.id,
                Options {
                    output: temp.path().into(),
                    ..Options::default()
                },
                cancel,
            )
            .await
            .unwrap();
        assert_eq!(out.artifacts[0].size, size);
        server.await.unwrap();
    }
}
