use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};

/// 兼容 go-musicfox 使用的 persistent-cookiejar JSON 条目结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PersistentCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub http_only: bool,
    #[serde(default = "default_true")]
    pub persistent: bool,
    #[serde(default)]
    pub host_only: bool,
    pub expires: String,
    pub creation: String,
    pub last_access: String,
    pub updated: String,
    pub canonical_host: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone)]
pub struct CookieStore {
    path: PathBuf,
    entries: Vec<PersistentCookie>,
}

impl CookieStore {
    pub fn load_or_empty(path: PathBuf) -> Self {
        let entries = match fs::read_to_string(&path) {
            Ok(text) if !text.trim().is_empty() => {
                serde_json::from_str::<Vec<PersistentCookie>>(&text).unwrap_or_default()
            }
            _ => Vec::new(),
        };
        Self { path, entries }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn reload(&mut self) {
        if let Ok(text) = fs::read_to_string(&self.path) {
            if !text.trim().is_empty() {
                if let Ok(parsed) = serde_json::from_str::<Vec<PersistentCookie>>(&text) {
                    self.entries = parsed;
                }
            }
        }
    }

    pub fn get(&self, name: &str) -> Option<String> {
        // Prefer root path "/" when duplicate cookie names exist across subpaths.
        let mut fallback = None;
        for c in &self.entries {
            if c.name == name && !c.value.is_empty() {
                if c.path == "/" {
                    return Some(c.value.clone());
                }
                fallback = Some(c.value.clone());
            }
        }
        fallback
    }

    pub fn has_login_cookie(&self) -> bool {
        self.get("MUSIC_U").is_some()
    }

    /// 构造发送给 music.163.com 的去重 Cookie 请求头。
    pub fn cookie_header_for_music163(&self, extra: &[(&str, &str)]) -> String {
        let mut map: BTreeMap<String, String> = BTreeMap::new();
        for c in &self.entries {
            let domain = c.domain.trim_start_matches('.');
            if !domain.is_empty() && !domain.ends_with("163.com") {
                continue;
            }
            // Prefer "/" path entries over narrower subpaths
            if c.path == "/" || !map.contains_key(&c.name) {
                map.insert(c.name.clone(), c.value.clone());
            }
        }
        for (k, v) in extra {
            map.insert((*k).to_string(), (*v).to_string());
        }
        map.into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Merge raw `Set-Cookie` header values returned by `music.163.com`.
    pub fn merge_set_cookie_headers<'a, I>(&mut self, headers: I) -> bool
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut changed = false;
        for raw in headers {
            if let Some((name, value, path, domain, http_only, secure)) = parse_set_cookie(raw) {
                self.upsert(name, value, domain, path, http_only, secure);
                changed = true;
            }
        }
        changed
    }

    /// Merge raw `"MUSIC_U=...; __csrf=..."` cookie string.
    pub fn merge_cookie_string(&mut self, cookie_str: &str) -> usize {
        let mut count = 0;
        for part in cookie_str.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if let Some((k, v)) = part.split_once('=') {
                let k = k.trim();
                let v = v.trim();
                if !k.is_empty() {
                    self.upsert(
                        k.to_string(),
                        v.to_string(),
                        "music.163.com".to_string(),
                        "/".to_string(),
                        false,
                        false,
                    );
                    count += 1;
                }
            }
        }
        count
    }

    pub fn upsert(
        &mut self,
        name: String,
        value: String,
        domain: String,
        path: String,
        http_only: bool,
        secure: bool,
    ) {
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let expires_s = (now + Duration::days(365)).to_rfc3339();
        let norm_domain = domain.trim_start_matches('.').to_string();
        let canonical_host = if norm_domain.is_empty() {
            "music.163.com".to_string()
        } else {
            norm_domain.clone()
        };

        if let Some(existing) = self.entries.iter_mut().find(|c| {
            c.name == name
                && c.path == path
                && c.domain.trim_start_matches('.') == canonical_host
        }) {
            existing.value = value;
            existing.expires = expires_s;
            existing.last_access = now_s.clone();
            existing.updated = now_s;
            existing.http_only = http_only;
            existing.secure = secure;
            return;
        }

        self.entries.push(PersistentCookie {
            name,
            value,
            domain: canonical_host.clone(),
            path,
            secure,
            http_only,
            persistent: true,
            host_only: false,
            expires: expires_s,
            creation: now_s.clone(),
            last_access: now_s.clone(),
            updated: now_s,
            canonical_host,
        });
    }

    /// 以兼容 go-musicfox 的 JSON 格式原子落盘，Unix 下设为 0600 权限。
    pub fn save(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create cookie dir {}", parent.display()))?;
        }
        let json = serde_json::to_string(&self.entries)?;
        let tmp_path = self.path.with_extension("tmp");
        fs::write(&tmp_path, json.as_bytes())
            .with_context(|| format!("failed to write temp cookie file {}", tmp_path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp_path, &self.path)
            .with_context(|| format!("failed to save cookie file {}", self.path.display()))?;
        Ok(())
    }
}

fn parse_set_cookie(raw: &str) -> Option<(String, String, String, String, bool, bool)> {
    let mut parts = raw.split(';');
    let first = parts.next()?.trim();
    let (name, value) = first.split_once('=')?;
    let name = name.trim().to_string();
    let value = value.trim().to_string();
    if name.is_empty() {
        return None;
    }

    let mut path = "/".to_string();
    let mut domain = "music.163.com".to_string();
    let mut http_only = false;
    let mut secure = false;

    for attr in parts {
        let attr = attr.trim();
        if attr.eq_ignore_ascii_case("httponly") {
            http_only = true;
        } else if attr.eq_ignore_ascii_case("secure") {
            secure = true;
        } else if let Some((k, v)) = attr.split_once('=') {
            if k.trim().eq_ignore_ascii_case("path") {
                path = v.trim().to_string();
            } else if k.trim().eq_ignore_ascii_case("domain") {
                domain = v.trim().trim_start_matches('.').to_string();
            }
        }
    }

    Some((name, value, path, domain, http_only, secure))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_juju_cookiejar_roundtrip_and_set_cookie_merge() {
        let tmp = std::env::temp_dir().join(format!(
            "lisc-cookie-test-{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp);

        let mut store = CookieStore::load_or_empty(tmp.clone());
        assert!(!store.has_login_cookie());

        store.merge_set_cookie_headers([
            "MUSIC_U=abc123; Path=/; Domain=.music.163.com; HttpOnly",
            "__csrf=xyz789; Path=/; Domain=music.163.com",
        ]);
        assert!(store.has_login_cookie());
        assert_eq!(store.get("MUSIC_U").as_deref(), Some("abc123"));
        assert_eq!(store.get("__csrf").as_deref(), Some("xyz789"));

        store.save().expect("save cookie file");

        let reloaded = CookieStore::load_or_empty(tmp.clone());
        assert_eq!(reloaded.get("MUSIC_U").as_deref(), Some("abc123"));
        assert_eq!(reloaded.get("__csrf").as_deref(), Some("xyz789"));
        let hdr = reloaded.cookie_header_for_music163(&[("os", "pc")]);
        assert!(hdr.contains("MUSIC_U=abc123"));
        assert!(hdr.contains("os=pc"));

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn test_cookie_import_overwrite_and_bad_file_resilience() {
        let tmp = std::env::temp_dir().join(format!(
            "lisc-cookie-edge-{}.json",
            std::process::id()
        ));
        // 损坏的 JSON 文件不应导致崩溃，应回退为空 CookieStore
        fs::write(&tmp, "not-valid-json{{{").unwrap();
        let mut store = CookieStore::load_or_empty(tmp.clone());
        assert!(store.get("MUSIC_U").is_none());
        assert!(!store.has_login_cookie());
        assert_eq!(store.cookie_header_for_music163(&[]), "");

        // 导入非法与混合格式字符串，仅保留有效键值并支持 Set-Cookie 覆盖
        assert_eq!(store.merge_cookie_string("   ; = ; bad "), 0);
        assert_eq!(store.merge_cookie_string("MUSIC_U=old_tok; __csrf=abc; os=pc"), 3);
        assert!(store.has_login_cookie());
        assert_eq!(store.get("MUSIC_U").as_deref(), Some("old_tok"));

        let changed = store.merge_set_cookie_headers(["MUSIC_U=new_tok; Path=/; HttpOnly"]);
        assert!(changed);
        assert_eq!(store.get("MUSIC_U").as_deref(), Some("new_tok"));
        let hdr = store.cookie_header_for_music163(&[("appver", "8.0")]);
        assert!(hdr.contains("MUSIC_U=new_tok"));
        assert!(hdr.contains("appver=8.0"));
        assert!(!hdr.contains("old_tok"));

        let _ = fs::remove_file(&tmp);
    }
}
