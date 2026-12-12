//! Account-owned folders. A folder URL is normalized to a parent once;
//! traversing a child must never reset it to the folder in the original URL.
use super::{Entry, Listing, Quark, ShareRequest, cloud::Provider, fault};
use crate::model::Fault;
use reqwest::{Method, Url};
use std::collections::HashSet;

fn query(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}
pub(super) fn parent(url: &Url, provider: Provider) -> Option<String> {
    let path = url.path().trim_end_matches('/');
    match provider {
        Provider::Quark if matches!(path, "" | "/list") => {
            let path = url
                .fragment()
                .unwrap_or("")
                .split('?')
                .next()?
                .trim_matches('/');
            if !matches!(path, "" | "list" | "list/all") && !path.starts_with("list/all/") {
                return None;
            }
            let folder = path
                .strip_prefix("list/all/")
                .and_then(|s| s.rsplit('/').next())
                .and_then(|s| s.split('-').next());
            Some(
                query(url, "pdir_fid")
                    .or_else(|| folder.map(String::from))
                    .unwrap_or_else(super::root),
            )
        }
        Provider::Baidu if matches!(path, "/disk/main" | "/disk/home") => {
            let mut parsed = url.clone();
            if let Some(hash) = url.fragment() {
                parsed.set_query(Some(hash.split_once('?').map_or(hash, |(_, v)| v)))
            }
            Some(
                query(&parsed, "path")
                    .or_else(|| query(&parsed, "dir"))
                    .unwrap_or_else(|| "/".into()),
            )
        }
        Provider::Pan123 if matches!(path, "" | "/home" | "/drive") => Some(
            query(url, "parentFileId")
                .or_else(|| query(url, "folderId"))
                .unwrap_or_else(super::root),
        ),
        _ => None,
    }
}
impl ShareRequest {
    pub(super) fn personal_parent(&self) -> Result<Option<String>, Fault> {
        let url = crate::sites::input_url(&self.url)?;
        let Some(provider) = super::cloud::provider(url.host_str().unwrap_or_default()) else {
            return Ok(None);
        };
        let Some(root) = parent(&url, provider) else {
            return Ok(None);
        };
        if url.scheme() != "https" || url.port().is_some() {
            return Err(fault("INVALID_URL", "Use an official HTTPS drive URL"));
        }
        let id = if self.parent == "0" {
            root
        } else {
            self.parent.clone()
        };
        let valid = match provider {
            Provider::Quark => {
                !id.is_empty()
                    && id.len() <= 128
                    && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            }
            Provider::Baidu => {
                id.starts_with('/') && id.len() <= 4096 && !id.chars().any(char::is_control)
            }
            Provider::Pan123 => id.parse::<u64>().is_ok(),
            Provider::Mega => false,
        };
        if !valid {
            return Err(fault("INVALID_ARGUMENT", "Invalid drive folder identifier"));
        }
        Ok(Some(id))
    }
}
impl Quark {
    pub(super) async fn drive_list(&mut self, parent: String) -> Result<Listing, Fault> {
        if !self.cookies.contains_key("__pus") {
            return Err(super::cloud::login("quark"));
        }
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for page in 1..=100 {
            let data = self
                .call(
                    Method::GET,
                    "/file/sort",
                    &[
                        ("pdir_fid", parent.clone()),
                        ("_page", page.to_string()),
                        ("_size", "100".into()),
                        ("_sort", "file_type:asc,file_name:asc".into()),
                        ("_fetch_total", "1".into()),
                        ("_fetch_sub_dirs", "0".into()),
                    ],
                    None,
                )
                .await?;
            let rows = data["data"]["list"].as_array().ok_or_else(super::invalid)?;
            if rows.len() > 100 {
                return Err(super::invalid());
            }
            for row in rows {
                let id = super::text(&row["fid"])?;
                if !seen.insert(id.clone()) {
                    return Err(super::invalid());
                }
                let is_dir = row["dir"].as_bool().ok_or_else(super::invalid)?;
                entries.push(Entry {
                    id,
                    name: super::text(&row["file_name"])?,
                    is_dir,
                    size: if is_dir {
                        0
                    } else {
                        super::cloud::number(&row["size"])?
                    },
                });
            }
            if rows.len() < 100 || data["metadata"]["_total"].as_u64() == Some(entries.len() as u64)
            {
                return Ok(Listing {
                    provider: "quark",
                    parent,
                    entries,
                });
            }
        }
        Err(fault(
            "PAN_LIST_LIMIT",
            "Open a smaller folder in your drive",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn personal_links_and_nested_directories() {
        for (url, root) in [
            ("https://pan.quark.cn/list#/list/all/123-abc/456-xyz", "456"),
            (
                "https://pan.baidu.com/disk/main#/all?path=%2FVideos",
                "/Videos",
            ),
            ("https://www.123pan.com/home?parentFileId=57", "57"),
        ] {
            let mut s = ShareRequest {
                url: url.into(),
                parent: "0".into(),
                password: String::new(),
            };
            assert_eq!(s.personal_parent().unwrap().unwrap(), root);
            assert!(super::super::Link::parse(&s).unwrap().personal);
            if url.contains("quark") {
                s.parent = "child".into();
                assert_eq!(s.personal_parent().unwrap().unwrap(), "child")
            }
        }
    }
}
