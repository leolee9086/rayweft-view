//! 当前登录用户的实例注册目录：只用于发现存活实例与分发实例令牌。
//!
//! 目录位于 %LOCALAPPDATA%\\RayweftView\\collab（或 RAYWEFT_COLLAB_HOME），
//! 继承当前用户私有目录的访问控制；真正的访问边界仍是命名管道自身的 DACL。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::identity::{self, Identity};
use super::protocol::{hex_decode, hex_encode};

const FILE_PROTO: &str = "rayweft-collab-registry/1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) instance: String,
    pub(crate) token: String,
    pub(crate) pid: u32,
    /// 发布时的文档名；存活列表以握手应答为准，这里只作诊断与测试用。
    #[allow(dead_code)]
    pub(crate) document: String,
}

#[derive(Clone, Debug)]
pub(crate) struct Registry {
    root: PathBuf,
}

impl Registry {
    /// 当前登录用户的注册目录。测试用 Registry::at 隔离，不依赖环境变量。
    pub(crate) fn user() -> Result<Self, String> {
        if let Some(dir) = std::env::var_os("RAYWEFT_COLLAB_HOME")
            && !dir.is_empty()
        {
            return Ok(Self {
                root: PathBuf::from(dir),
            });
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA")
            && !local.is_empty()
        {
            return Ok(Self {
                root: PathBuf::from(local).join("RayweftView").join("collab"),
            });
        }
        if let Some(profile) = std::env::var_os("USERPROFILE")
            && !profile.is_empty()
        {
            return Ok(Self {
                root: PathBuf::from(profile)
                    .join("AppData")
                    .join("Local")
                    .join("RayweftView")
                    .join("collab"),
            });
        }
        Err("无法定位当前用户的本地应用目录（LOCALAPPDATA 未设置）".into())
    }

    #[cfg(test)]
    pub(crate) fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[allow(dead_code)]
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    fn path_of(&self, instance: &str) -> PathBuf {
        self.root.join(format!("{instance}.entry"))
    }

    /// 写入本实例的注册项（含令牌与当前文档名）。先写临时文件再改名，避免读到半个文件。
    pub(crate) fn publish(&self, identity: &Identity, document: &str) -> io::Result<PathBuf> {
        fs::create_dir_all(&self.root)?;
        let path = self.path_of(&identity.instance);
        let body = format!(
            "proto={FILE_PROTO}\ninstance={}\ntoken={}\npid={}\ndocument={}\n",
            identity.instance,
            identity.token,
            std::process::id(),
            hex_encode(document.as_bytes())
        );
        let tmp = self
            .root
            .join(format!("{}.tmp-{}", identity.instance, std::process::id()));
        fs::write(&tmp, body)?;
        if let Err(e) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(path)
    }

    /// 关闭本机协作或窗口退出时撤销注册项。
    pub(crate) fn withdraw(&self, instance: &str) {
        let _ = fs::remove_file(self.path_of(instance));
    }

    pub(crate) fn entries(&self) -> Vec<Entry> {
        let Ok(read) = fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for item in read.flatten() {
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("entry") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path)
                && let Some(entry) = parse_entry(&text)
            {
                out.push(entry);
            }
        }
        out.sort_by(|a, b| a.instance.cmp(&b.instance));
        out
    }

    /// 精确实例标识，或唯一匹配的 6 位短码。绝不按前台焦点或文档名猜目标。
    pub(crate) fn resolve(&self, selector: &str) -> Result<Vec<Entry>, String> {
        identity::validate_selector(selector)?;
        let matched: Vec<Entry> = self
            .entries()
            .into_iter()
            .filter(|e| {
                e.instance == selector
                    || identity::short_code(&e.instance).as_deref() == Some(selector)
            })
            .collect();
        Ok(matched)
    }
}

fn parse_entry(text: &str) -> Option<Entry> {
    let mut proto = None;
    let mut instance = None;
    let mut token = None;
    let mut pid = None;
    let mut document = None;
    for line in text.lines() {
        let (key, value) = line.split_once('=')?;
        match key {
            "proto" => proto = Some(value),
            "instance" => instance = Some(value.to_string()),
            "token" => token = Some(value.to_string()),
            "pid" => pid = Some(value),
            "document" => document = Some(value),
            _ => return None,
        }
    }
    if proto? != FILE_PROTO {
        return None;
    }
    let instance = instance?;
    identity::parse_instance(&instance)?;
    let token = token?;
    if !super::protocol::is_hex(&token, 32) {
        return None;
    }
    let pid = pid?.parse().ok()?;
    let document = String::from_utf8(hex_decode(document?).ok()?).ok()?;
    Some(Entry {
        instance,
        token,
        pid,
        document,
    })
}
