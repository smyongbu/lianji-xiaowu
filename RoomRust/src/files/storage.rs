//! The unprivileged application owns all paths. The sender only supplies a base name.
use super::{folder, BLOCK_SIZE};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tempfile::{NamedTempFile, TempDir, TempPath};
use unicode_general_category::{get_general_category, GeneralCategory};
use uuid::Uuid;

const MAX_RECEIVE_MIB: u64 = 200 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Location {
    Documents,
    Desktop,
    Downloads,
    Custom,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Settings {
    pub accept_incoming: bool,
    pub max_receive_mb: u64,
    pub relay_only: bool,
    pub location: Location,
    pub custom_path: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            accept_incoming: true,
            max_receive_mb: MAX_RECEIVE_MIB,
            relay_only: false,
            location: Location::Documents,
            custom_path: None,
        }
    }
}

impl Settings {
    pub fn parse(mut value: serde_json::Value) -> Result<Self> {
        // Earlier versions stored only a desktop toggle.
        if value.is_object() && value.get("location").is_none() {
            let desktop = value["saveToDesktop"].as_bool().context("保存位置无效。")?;
            value["location"] = serde_json::json!(if desktop { "desktop" } else { "documents" });
        }
        let settings: Self = serde_json::from_value(value).context("文件设置无效。")?;
        ensure!(
            matches!(
                settings.max_receive_mb,
                100 | 500 | 1024 | 2048 | 4096 | MAX_RECEIVE_MIB
            ),
            "请选择有效的单文件接收上限。"
        );
        if settings.location == Location::Custom {
            let path = settings
                .custom_path
                .as_deref()
                .context("请选择接收文件夹。")?;
            ensure!(valid_directory_path(path), "请输入完整的文件夹路径。");
        }
        Ok(settings)
    }

    pub fn load(path: Option<&Path>) -> Self {
        let Some(path) = path else {
            return Self::default();
        };
        match fs::read(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Self::default(),
            Ok(bytes) => {
                if let Some(saved) = serde_json::from_slice(&bytes)
                    .ok()
                    .and_then(|v| Self::parse(v).ok())
                {
                    return saved;
                }
            }
            Err(_) => {}
        }
        // Fail closed if previously saved settings were unreadable.
        Self {
            accept_incoming: false,
            ..Self::default()
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let folder = path.parent().context("配置路径无效。")?;
        fs::create_dir_all(folder)?;
        let mut tmp = NamedTempFile::new_in(folder)?;
        serde_json::to_writer(&mut tmp, self)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
        Ok(())
    }
}

fn valid_directory_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::UNC(_, _)))
        {
            return false;
        }
    }
    path.is_absolute()
        && !path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
}

// Keep a local hint per accepted custom transfer so a new offer never needs
// to scan all previously selected folders. Keys are hashes, never sender paths.
pub(super) fn hint_path(settings: Option<&Path>, checkpoint: &Path) -> Option<PathBuf> {
    Some(
        settings?
            .parent()?
            .join("resume-folders")
            .join(checkpoint.file_name()?)
            .with_extension("folder"),
    )
}

pub(super) fn remember_folder(hint: &Path, folder: &Path) -> Result<()> {
    let dir = hint.parent().context("续传记录目录无效。")?;
    fs::create_dir_all(dir)?;
    clear_expired(dir, &["folder"])?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut tmp, folder)?;
    tmp.persist(hint)?;
    Ok(())
}

pub(super) fn remembered_folder(hint: &Path) -> Option<PathBuf> {
    let path: PathBuf = serde_json::from_slice(&fs::read(hint).ok()?).ok()?;
    valid_directory_path(&path).then_some(path)
}

pub(super) fn validate(name: &str, size: u64) -> Result<()> {
    ensure!(
        size <= MAX_RECEIVE_MIB * 1024 * 1024,
        "单个传输任务最大 200 GB。"
    );
    ensure!(
        !name.is_empty()
            && name.encode_utf16().count() <= 220
            && name == name.trim()
            && !name.ends_with('.')
            && !name.chars().any(|c| "<>:\"/\\|?*".contains(c)
                || c.is_control()
                || get_general_category(c) == GeneralCategory::Format),
        "文件名无效，请重命名后再发送。"
    );
    let stem = name
        .split('.')
        .next()
        .unwrap()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("LPT")
        .or_else(|| stem.strip_prefix("COM"))
        .is_some_and(|suffix| suffix.chars().count() == 1 && "0123456789¹²³".contains(suffix));
    ensure!(!reserved, "请换一个 Windows 可用的文件名。");
    Ok(())
}

pub(super) fn checkpoint(folder: &Path, offer: &[u8]) -> PathBuf {
    folder
        .join(".续传缓存")
        .join(format!("{}.part", hex::encode_upper(Sha256::digest(offer))))
}

fn marker(path: &Path) -> PathBuf {
    path.with_extension("part.done")
}

pub(super) fn exists(path: &Path) -> bool {
    path.is_file() || marker(path).is_file()
}

fn clear_expired(folder: &Path, extensions: &[&str]) -> io::Result<()> {
    for entry in fs::read_dir(folder)?.flatten() {
        let name = entry.file_name();
        let Some((key, ext)) = name.to_str().and_then(|n| n.split_once('.')) else {
            continue;
        };
        if !extensions.contains(&ext)
            || key.len() != 64
            || !key.bytes().all(|c| c.is_ascii_hexdigit())
        {
            continue;
        }
        if entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(7 * 24 * 60 * 60))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

// The .NET wire protocol hashes the concatenation of SHA-256 hashes for 512 KiB blocks.
fn prefix(file: &mut File, length: u64, cancel: &AtomicBool) -> Result<Sha256> {
    let mut manifest = Sha256::new();
    let mut remaining = length;
    let mut buffer = vec![0u8; BLOCK_SIZE];
    while remaining > 0 {
        ensure!(!cancel.load(Ordering::Acquire), "已停止校验。");
        let n = remaining.min(BLOCK_SIZE as u64) as usize;
        file.read_exact(&mut buffer[..n])?;
        manifest.update(Sha256::digest(&buffer[..n]));
        remaining -= n as u64;
    }
    Ok(manifest)
}

pub(super) enum Prepared {
    Receiving(Partial),
    AlreadySaved(PathBuf),
}

pub(super) struct Partial {
    file: Option<File>,
    path: TempPath,
    hash: Sha256,
    block: Option<Sha256>,
    pub committed: u64,
}

impl Partial {
    pub fn create(folder: &Path) -> Result<Self> {
        fs::create_dir_all(folder)?;
        let path = folder.join(format!("{}.part", Uuid::new_v4().simple()));
        let file = File::create_new(&path)?;
        Ok(Self {
            file: Some(file),
            path: TempPath::try_from_path(path)?,
            hash: Sha256::new(),
            block: None,
            committed: 0,
        })
    }

    pub fn prepare(
        path: &Path,
        folder: &Path,
        size: u64,
        expected: [u8; 32],
        cancel: &AtomicBool,
    ) -> Result<Prepared> {
        let cache = path.parent().context("缓存路径无效。")?;
        fs::create_dir_all(cache)?;
        ensure!(fs::symlink_metadata(cache)?.is_dir(), "续传目录无效。");
        clear_expired(cache, &["part", "part.done"])?;
        let receipt = marker(path);
        if !path.exists() && receipt.is_file() {
            // Recheck the saved bytes before answering an offer whose completion ACK was lost.
            if let Ok(name) = fs::read_to_string(&receipt) {
                if let Some(name) = name.strip_prefix("folder:") {
                    if validate(name, 0).is_ok() {
                        let saved = folder.join(name);
                        if fs::symlink_metadata(&saved).is_ok_and(|metadata| metadata.is_dir()) {
                            return Ok(Prepared::AlreadySaved(saved));
                        }
                    }
                } else if validate(&name, size).is_ok() {
                    let saved = folder.join(&name);
                    if let Ok(mut existing) = File::open(&saved) {
                        if existing.metadata()?.len() == size
                            && prefix(&mut existing, size, cancel)?.finalize()[..] == expected
                        {
                            return Ok(Prepared::AlreadySaved(saved));
                        }
                    }
                }
            }
            let _ = fs::remove_file(receipt);
        }
        if let Ok(metadata) = fs::symlink_metadata(path) {
            ensure!(metadata.is_file(), "续传文件路径无效。");
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
        }
        let mut file = options.open(path)?;
        let current = file.metadata()?.len().min(size);
        let mut offset = if current == size {
            current
        } else {
            current - current % (BLOCK_SIZE as u64)
        };
        file.set_len(offset)?;
        let mut hash = prefix(&mut file, offset, cancel)?;
        if offset == size && hash.clone().finalize()[..] != expected {
            if offset == 0 {
                bail!("空文件标识无效。");
            }
            offset = 0;
            file.set_len(0)?;
            file.rewind()?;
            hash = Sha256::new();
        }
        let mut temp = TempPath::try_from_path(path.to_owned())?;
        temp.disable_cleanup(offset > 0);
        Ok(Prepared::Receiving(Self {
            file: Some(file),
            path: temp,
            hash,
            block: Some(Sha256::new()),
            committed: offset,
        }))
    }

    pub fn digest(&self) -> [u8; 32] {
        self.hash.clone().finalize().into()
    }

    pub fn write(&mut self, bytes: &[u8], total: u64, commit: bool) -> io::Result<()> {
        let file = self.file.as_mut().expect("receiving file");
        file.write_all(bytes)?;
        if let Some(hash) = &mut self.block {
            hash.update(bytes);
            if commit {
                file.sync_all()?;
                self.hash.update(hash.finalize_reset());
                self.committed = total;
                self.path.disable_cleanup(true);
            }
        } else {
            self.hash.update(bytes);
        }
        Ok(())
    }

    pub fn is_folder_archive(&mut self, size: u64) -> Result<bool> {
        folder::marked(self.file.as_mut().context("待保存文件已关闭。")?, size)
    }

    pub fn stage_folder(
        &mut self,
        inbox: &Path,
        root: &str,
        size: u64,
        cancel: &AtomicBool,
    ) -> Result<TempDir> {
        let file = self.file.as_mut().context("待保存文件已关闭。")?;
        file.sync_all()?;
        folder::stage(file, inbox, root, size, cancel)
    }

    pub fn complete_folder(mut self, saved: &Path) {
        if self.block.is_some() {
            if let Some(name) = saved.file_name().and_then(|name| name.to_str()) {
                let _ = self.write_receipt(format!("folder:{name}").as_bytes());
            }
        }
        self.discard();
    }

    fn write_receipt(&self, bytes: &[u8]) -> Result<()> {
        let receipt = marker(&self.path);
        let mut tmp = NamedTempFile::new_in(receipt.parent().context("续传目录无效。")?)?;
        tmp.write_all(bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist(receipt)?;
        Ok(())
    }

    pub fn discard(&mut self) {
        self.path.disable_cleanup(false);
    }

    pub fn save(mut self, folder: &Path, original: &str) -> Result<PathBuf> {
        let file = self.file.take().context("待保存文件已关闭。")?;
        file.sync_all()?;
        drop(file);
        let (stem, extension) = match original.rfind('.') {
            Some(index) => original.split_at(index),
            None => (original, ""),
        };
        for index in 0..=9999 {
            let name = if index == 0 {
                original.to_owned()
            } else {
                format!("{stem} ({index}){extension}")
            };
            let destination = folder.join(&name);
            if destination.exists() {
                continue;
            }
            if self.block.is_some() {
                self.write_receipt(name.as_bytes())?;
            }
            // Persist without replacing an existing file, even if two rooms finish together.
            let mut temp = TempPath::try_from_path(self.path.to_path_buf())?;
            temp.disable_cleanup(true);
            match temp.persist_noclobber(&destination) {
                Ok(()) => {
                    self.path.disable_cleanup(true);
                    return Ok(destination);
                }
                Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.error.into()),
            }
        }
        bail!("重名文件过多，无法保存。")
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            if self.block.is_some() {
                // Only blocks durably acknowledged to the sender survive an interruption.
                let _ = file.set_len(self.committed);
            }
        }
    }
}
