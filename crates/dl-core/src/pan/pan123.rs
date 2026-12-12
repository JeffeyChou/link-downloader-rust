use super::{Entry, cloud::*, fault};
use crate::{
    Engine,
    model::{Fault, Source},
};
use base64::{Engine as _, engine::general_purpose::*};
use reqwest::{Client, Method, RequestBuilder};
use serde_json::{Value, json};

const API: &str = "https://www.123pan.cn/b/api";
const LOGIN: &str = "https://login.123pan.com/api";
pub(crate) const ACCOUNT: &str = "pan123:bearer";
fn request(client: &Client, method: Method, base: &str, path: &str) -> RequestBuilder {
    client
        .request(method, format!("{base}{path}"))
        .header("platform", "web")
        .header("App-Version", "3")
        .header("Referer", "https://www.123pan.com/")
}
fn check(v: Value) -> Result<Value, Fault> {
    match v["code"].as_i64() {
        Some(0) => Ok(v["data"].clone()),
        Some(401) => Err(login("123")),
        Some(5103) => Err(fault("PASSWORD_REQUIRED", "Supply the share passcode")),
        Some(5113) => Err(fault(
            "TRAFFIC_QUOTA",
            "The share owner has insufficient download quota",
        )),
        Some(code) => Err(fault(
            "PAN_API_ERROR",
            &format!("123 cloud rejected the request ({code})"),
        )),
        None => Err(invalid()),
    }
}
pub(super) async fn personal(c: &Cloud<'_>, parent: &str) -> Result<Directory, Fault> {
    let token = c
        .engine
        .store
        .optional_document::<String>(ACCOUNT)?
        .filter(|s| !s.is_empty())
        .ok_or_else(|| login("123"))?;
    let mut items = Vec::new();
    for page in 1..=100 {
        let req = request(&c.client, Method::GET, c.api_base(API), "/file/list/new")
            .bearer_auth(&token)
            .query(&[
                ("driveId", "0"),
                ("limit", "100"),
                ("next", "0"),
                ("orderBy", "file_id"),
                ("orderDirection", "desc"),
                ("parentFileId", parent),
                ("trashed", "false"),
                ("event", "homeListFile"),
                ("operateType", "4"),
            ])
            .query(&[("Page", page)]);
        let data = check(json(req).await?)?;
        let rows = data["InfoList"].as_array().ok_or_else(invalid)?;
        if rows.len() > 100 {
            return Err(invalid());
        }
        for row in rows {
            let is_dir = number(&row["Type"])? == 1;
            items.push(Item {
                entry: Entry {
                    id: number(&row["FileId"])?.to_string(),
                    name: string(&row["FileName"])?.into(),
                    is_dir,
                    size: if is_dir { 0 } else { number(&row["Size"])? },
                },
                data: row.clone(),
            })
        }
        if rows.is_empty()
            || matches!(data["Next"].as_str(), Some("-1" | ""))
            || (data["Next"].is_null() && rows.len() < 100)
        {
            return Ok(Directory {
                items,
                info: Value::Null,
            });
        }
    }
    Err(fault("PAN_LIST_LIMIT", "Open a smaller 123 directory"))
}
pub(super) async fn directory(c: &Cloud<'_>, parent: &str) -> Result<Directory, Fault> {
    let mut items = Vec::new();
    for page in 1..=100 {
        let data = check(
            json(
                request(&c.client, Method::GET, c.api_base(API), "/share/get")
                    .query(&[
                        ("limit", "100"),
                        ("next", "1"),
                        ("orderBy", "file_name"),
                        ("orderDirection", "asc"),
                        ("shareKey", &c.link.id),
                        ("SharePwd", &c.link.password),
                        ("ParentFileId", parent),
                        ("event", "homeListFile"),
                        ("operateType", "1"),
                    ])
                    .query(&[("Page", page)]),
            )
            .await?,
        )?;
        if data["Expired"] == true {
            return Err(fault("SHARE_NOT_FOUND", "123 cloud share expired"));
        }
        let rows = data["InfoList"].as_array().ok_or_else(invalid)?;
        if rows.len() > 100 || items.len() + rows.len() > 10_000 {
            return Err(fault(
                "PAN_LIST_LIMIT",
                "Provider exceeded the directory listing limit",
            ));
        }
        for row in rows {
            items.push(Item {
                entry: Entry {
                    id: number(&row["FileId"])?.to_string(),
                    is_dir: number(&row["Type"])? == 1,
                    name: string(&row["FileName"])?.into(),
                    size: number(&row["Size"])?,
                },
                data: row.clone(),
            });
        }
        if rows.is_empty() || matches!(data["Next"].as_str(), None | Some("" | "-1")) {
            return Ok(Directory {
                items,
                info: Value::Null,
            });
        }
    }
    Err(fault("PAN_LIST_LIMIT", "Directory exceeds 100 pages"))
}
async fn own_info(client: &Client, base: &str, token: &str, file: &Value) -> Result<Value, Fault> {
    let body = json!({"driveId":0,"etag":file["Etag"],"fileId":file["FileId"],"fileName":file["FileName"],
        "s3keyFlag":file["S3KeyFlag"],"size":file["Size"],"type":0});
    check(
        json(
            request(client, Method::POST, base, "/file/download_info")
                .bearer_auth(token)
                .json(&body),
        )
        .await?,
    )
}
async fn retain_copy(
    c: &Cloud<'_>,
    item: &Item,
    req: &super::DownloadRequest,
    token: &str,
) -> Result<Value, Fault> {
    if !crate::safety::cloud_save_allowed(req.allow_save, item.entry.size, req.options.max_bytes) {
        return Err(fault(
            "SAVE_CONSENT_REQUIRED",
            "A retained cloud copy requires consent and a sufficient budget",
        ));
    }
    let destination = req.destination.parse::<u64>().map_err(|_| {
        fault(
            "INVALID_ARGUMENT",
            "123 cloud destination must be a directory ID",
        )
    })?;
    let folder = format!("dl-{}", uuid::Uuid::new_v4());
    // An isolated new folder makes the selected copy unambiguous even if two
    // downloads have the same name. Both folder and file are retained.
    let create = json!({"driveId":0,"etag":"","fileName":folder,"parentFileId":destination,"size":0,"type":1,"duplicate":1,"NotReuse":true,"event":"newCreateFolder"});
    let result = check(
        json(
            request(
                &c.client,
                Method::POST,
                c.api_base(API),
                "/file/upload_request",
            )
            .bearer_auth(token)
            .json(&create),
        )
        .await?,
    )?;
    let folder_id = number(&result["Info"]["FileId"])?;
    let file = json!({"fileID":item.data["FileId"],"size":item.entry.size,"etag":item.data["Etag"],"type":0,"parentFileID":folder_id,"fileName":item.entry.name,"driveID":0});
    let pwd = (!c.link.password.is_empty()).then_some(&c.link.password);
    let body = json!({"fileList":[file],"shareKey":c.link.id,"sharePwd":pwd,"currentLevel":u8::from(req.share.parent!="0"),"superAdmin":null});
    let data = check(
        json(
            request(
                &c.client,
                Method::POST,
                c.api_base(API),
                "/restful/goapi/v1/file/copy/save",
            )
            .bearer_auth(token)
            .json(&body),
        )
        .await?,
    )?;
    let task = if let Some(id) = data["taskID"].as_str() {
        id.to_owned()
    } else {
        number(&data["taskID"])?.to_string()
    };
    for _ in 0..120 {
        let state = check(
            json(
                request(
                    &c.client,
                    Method::GET,
                    c.api_base(API),
                    "/restful/goapi/v1/file/copy/save/get",
                )
                .bearer_auth(token)
                .query(&[("taskID", &task)]),
            )
            .await?,
        )?;
        match state["status"].as_u64() {
            Some(0 | 1) => tokio::time::sleep(std::time::Duration::from_secs(1)).await,
            Some(2) => {
                let listing = check(
                    json(
                        request(&c.client, Method::GET, c.api_base(API), "/file/list/new")
                            .bearer_auth(token)
                            .query(&[
                                ("driveId", "0"),
                                ("limit", "100"),
                                ("next", "0"),
                                ("orderBy", "file_id"),
                                ("orderDirection", "desc"),
                                ("parentFileId", &folder_id.to_string()),
                                ("trashed", "false"),
                                ("Page", "1"),
                                ("event", "homeListFile"),
                                ("operateType", "4"),
                            ]),
                    )
                    .await?,
                )?;
                let [copy] = listing["InfoList"]
                    .as_array()
                    .ok_or_else(invalid)?
                    .as_slice()
                else {
                    return Err(invalid());
                };
                if copy["Type"] != 0
                    || copy["FileName"] != item.entry.name
                    || copy["Etag"] != item.data["Etag"]
                    || number(&copy["Size"])? != item.entry.size
                {
                    return Err(invalid());
                }
                return Ok(copy.clone());
            }
            _ => {
                return Err(fault(
                    "PAN_SAVE_FAILED",
                    "123 cloud could not complete the save",
                ));
            }
        }
    }
    Err(fault("PAN_SAVE_TIMEOUT", "123 cloud copy is still pending"))
}
pub(super) async fn payload(
    c: &Cloud<'_>,
    item: &Item,
    req: Option<&super::DownloadRequest>,
    before_save: super::BeforeSave<'_>,
) -> Result<Payload, Fault> {
    let token = c
        .engine
        .store
        .optional_document::<String>(ACCOUNT)?
        .filter(|v| !v.is_empty())
        .ok_or_else(|| login("123"))?;
    let identity = check(
        json(request(&c.client, Method::GET, c.api_base(API), "/user/info").bearer_auth(&token))
            .await?,
    )?;
    let owner = string(&item.data["S3KeyFlag"])?
        .split_once('-')
        .map(|(uid, _)| uid);
    let uid = number(&identity["UID"])
        .or_else(|_| number(&identity["uid"]))
        .ok()
        .map(|id| id.to_string());
    let info = if uid.is_some() && uid.as_deref() == owner {
        own_info(&c.client, c.api_base(API), &token, &item.data).await
    } else {
        let body = json!({"shareKey":c.link.id,"SharePwd":c.link.password,"etag":item.data["Etag"],"fileId":item.data["FileId"],"s3keyFlag":item.data["S3KeyFlag"],"size":item.entry.size});
        let req = request(
            &c.client,
            Method::POST,
            c.api_base(API),
            "/share/download/info",
        )
        .bearer_auth(&token)
        .json(&body);
        check(json(req).await?)
    };
    let mut retained_file = None;
    let v = match info {
        Err(e) if e.code == "TRAFFIC_QUOTA" => {
            let Some(req) = req.filter(|r| r.allow_save) else {
                return Err(e.cause("To retain a copy under your account and use its quota, select the file with dl pan download --allow-save"));
            };
            before_save(&item.entry.name, item.entry.size)?;
            let copy=retain_copy(c,item,req,&token).await.map_err(|e|e.cause("Inspect the destination before retrying; a retained folder or file may already exist"))?;
            retained_file = Some(copy.clone());
            own_info(&c.client, c.api_base(API), &token, &copy)
                .await
                .map_err(|e| e.cause("Your cloud copy is retained"))?
        }
        other => other?,
    };
    Ok(Payload {
        source: download_source(&c.client, v).await?,
        retained_file,
        mega_key: None,
    })
}
pub(super) async fn refresh_own(engine: &Engine, file: &Value) -> Result<Source, Fault> {
    let token = engine
        .store
        .optional_document::<String>(ACCOUNT)?
        .filter(|s| !s.is_empty())
        .ok_or_else(|| login("123"))?;
    let client = client()?;
    let info = own_info(&client, API, &token, file).await?;
    let mut source = download_source(&client, info).await?;
    source.name = Some(crate::http::safe_name(string(&file["FileName"])?)?);
    Ok(source)
}
async fn download_source(client: &Client, v: Value) -> Result<Source, Fault> {
    let raw = v
        .as_object()
        .ok_or_else(invalid)?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("downloadurl"))
        .and_then(|(_, v)| v.as_str())
        .ok_or_else(invalid)?;
    let mut url = https(raw)?;
    let params = url
        .query_pairs()
        .find(|(k, _)| k == "params")
        .map(|(_, v)| v.into_owned());
    if let Some(p) = params {
        let bytes = [STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD]
            .iter()
            .find_map(|b| b.decode(&p).ok())
            .ok_or_else(invalid)?;
        url = https(std::str::from_utf8(&bytes).map_err(|_| invalid())?)?;
    }
    let mut r = client
        .get(url.clone())
        .header("Referer", "https://www.123pan.com/")
        .send()
        .await
        .map_err(|e| Fault::network("pan", e))?;
    if r.status().is_redirection() {
        let loc = r
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(invalid)?;
        url = https(url.join(loc).map_err(|_| invalid())?.as_str())?;
    } else if !r.status().is_success() {
        return Err(crate::http::status_error("pan", r.status()));
    } else if r
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.contains("json"))
    {
        let mut bytes = Vec::new();
        while let Some(chunk) = r.chunk().await.map_err(|e| Fault::network("pan", e))? {
            if bytes.len() + chunk.len() > 65536 {
                return Err(invalid());
            }
            bytes.extend_from_slice(&chunk);
        }
        let data: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        url = https(string(&data["data"]["redirect_url"])?)?;
    }
    let mut source = Source::url(url.as_str().into());
    source.headers.insert(
        "Referer".into(),
        format!("{}/", url.origin().ascii_serialization()),
    );
    Ok(source)
}
pub struct Qr {
    client: Client,
    id: String,
    pub url: String,
}
impl Qr {
    pub async fn start() -> Result<Self, Fault> {
        let client = client()?;
        let data = check(
            json(request(
                &client,
                Method::GET,
                LOGIN,
                "/user/qr-code/generate",
            ))
            .await?,
        )?;
        let id = string(&data["uniID"])?.to_owned();
        let mut url = https(
            data["url"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("https://yun.123pan.cn/wx-app-login.html"),
        )?;
        if !url
            .host_str()
            .is_some_and(|s| s.ends_with(".123pan.cn") || s.ends_with(".123pan.com"))
        {
            return Err(invalid());
        }
        url.query_pairs_mut().extend_pairs([
            ("env", "production"),
            ("uniID", &id),
            ("source", "123pan"),
            ("type", "login"),
        ]);
        Ok(Self {
            client,
            id,
            url: url.into(),
        })
    }
    pub async fn poll(&self, engine: &Engine) -> Result<bool, Fault> {
        let v = json(
            request(&self.client, Method::GET, LOGIN, "/user/qr-code/result").query(&[
                ("uniID", &self.id[..]),
                ("remember", "true"),
                ("gray", "true"),
            ]),
        )
        .await?;
        let data = &v["data"];
        match v["code"].as_i64() {
            Some(200) => {}
            Some(0) => match data["loginStatus"].as_i64() {
                None | Some(0 | 1) => return Ok(false),
                Some(2) => return Err(fault("QR_REJECTED", "Login declined")),
                Some(4) => return Err(fault("QR_EXPIRED", "Run dl login 123 again")),
                Some(3) => {}
                _ => return Err(invalid()),
            },
            _ => return Err(invalid()),
        }
        let token = if let Some(token) = data["token"].as_str().filter(|s| !s.is_empty()) {
            token.into()
        } else if data["scanPlatform"] == 4 || data["login_type"] == 4 {
            let w = check(
                json(
                    request(&self.client, Method::POST, LOGIN, "/user/qr-code/wx_code")
                        .json(&json!({"uniID":self.id})),
                )
                .await?,
            )?;
            let r=json(request(&self.client,Method::POST,LOGIN,"/user/sign_in").json(&json!({"from":"web","wechat_code":string(&w["wxCode"])?,"type":4,"remember":true,"gray":true}))).await?;
            if r["code"] != 200 {
                return Err(invalid());
            }
            string(&r["data"]["token"])?.into()
        } else {
            return Err(invalid());
        };
        save_token(engine, &self.client, token).await?;
        Ok(true)
    }
}
pub(crate) async fn save_token(
    engine: &Engine,
    client: &Client,
    token: String,
) -> Result<(), Fault> {
    let data =
        check(json(request(client, Method::GET, API, "/user/info").bearer_auth(&token)).await?)?;
    if !data.is_object() {
        return Err(invalid());
    }
    engine.store.put_document(ACCOUNT, &token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::Options,
        pan::{DownloadRequest, ShareRequest},
    };
    use tokio_util::sync::CancellationToken;
    #[tokio::test]
    async fn quota_fallback_saves_only_with_consent_and_identifies_its_own_file() {
        let file = json!({"FileId":9,"Size":12,"Etag":"fixture","FileName":"sample","Type":0,"S3KeyFlag":"42-0"});
        let item = Item {
            entry: Entry {
                id: "9".into(),
                name: "sample".into(),
                size: 12,
                is_dir: false,
            },
            data: file.clone(),
        };
        let share = ShareRequest {
            url: "https://www.123pan.com/s/test".into(),
            password: "".into(),
            parent: "0".into(),
        };
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::open(home.path()).unwrap();
        let mut cloud = Cloud::new(&engine, Link::parse(&share).unwrap()).unwrap();
        let mut req = DownloadRequest {
            share,
            file_id: "9".into(),
            allow_save: false,
            destination: "0".into(),
            options: Options::default(),
        };
        assert_eq!(
            retain_copy(&cloud, &item, &req, "synthetic")
                .await
                .unwrap_err()
                .code,
            "SAVE_CONSENT_REQUIRED"
        );
        let mut copy = file;
        copy["FileId"] = json!(27);
        let (mock, server) = crate::pan::tests::fixture(vec![
            (
                "/file/upload_request",
                json!({"code":0,"data":{"Info":{"FileId":18}}}),
            ),
            (
                "/file/copy/save ",
                json!({"code":0,"data":{"taskID":"ticket"}}),
            ),
            (
                "/file/copy/save/get?",
                json!({"code":0,"data":{"status":2}}),
            ),
            (
                "/file/list/new?",
                json!({"code":0,"data":{"InfoList":[copy]}}),
            ),
        ])
        .await;
        cloud.test_endpoint = Some(mock.base);
        req.allow_save = true;
        assert_eq!(
            retain_copy(&cloud, &item, &req, "synthetic").await.unwrap()["FileId"],
            27
        );
        let calls = server.await.unwrap();
        assert!(calls[1].contains("\"parentFileID\":18"));
        assert!(calls[3].contains("parentFileId=18"));
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert_eq!(
            engine
                .pan_list(req.share, cancelled)
                .await
                .err()
                .unwrap()
                .code,
            "CANCELLED"
        );
    }
}
