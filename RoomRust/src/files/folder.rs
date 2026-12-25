//! Extract only the PAX TAR layout emitted by the folder picker.
use super::storage::validate;
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::{Builder, TempDir};

const BLOCK: usize = 512;
const MARKER: &[u8] = b"23 BridgeRoom.folder=1\n";
const MAX_METADATA: u64 = 64 * 1024;

fn read_header(file: &mut File) -> Result<[u8; BLOCK]> {
    let mut block = [0; BLOCK];
    file.read_exact(&mut block)?;
    Ok(block)
}

fn number(field: &[u8]) -> Result<u64> {
    let text = std::str::from_utf8(field)?.trim_matches(['\0', ' ']);
    Ok(u64::from_str_radix(text, 8)?)
}

fn check_header(block: &[u8; BLOCK], kind: u8) -> Result<u64> {
    ensure!(
        &block[257..263] == b"ustar\0" && block[156] == kind,
        "文件夹归档格式无效。"
    );
    let sum = block
        .iter()
        .enumerate()
        .map(|(i, &byte)| {
            if (148..156).contains(&i) {
                32
            } else {
                u64::from(byte)
            }
        })
        .sum::<u64>();
    ensure!(number(&block[148..156])? == sum, "文件夹归档头校验失败。");
    number(&block[124..136])
}

pub(super) fn marked(file: &mut File, size: u64) -> Result<bool> {
    if size < 4 * BLOCK as u64 {
        return Ok(false);
    }
    file.rewind()?;
    let block = read_header(file)?;
    if &block[..16] != b"BridgeRoomFolder"
        || check_header(&block, b'g').ok() != Some(MARKER.len() as u64)
    {
        return Ok(false);
    }
    let mut marker = [0; MARKER.len()];
    file.read_exact(&mut marker)?;
    Ok(marker == MARKER)
}

fn padding(file: &mut File, size: u64) -> Result<()> {
    let bytes = (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64;
    let mut padding = [0; BLOCK];
    file.read_exact(&mut padding[..bytes as usize])?;
    ensure!(
        padding.iter().all(|&byte| byte == 0),
        "文件夹归档填充无效。"
    );
    Ok(())
}

fn metadata(mut records: &[u8]) -> Result<(&str, u64)> {
    let mut path = None;
    let mut size = None;
    while !records.is_empty() {
        let split = records
            .iter()
            .position(|&byte| byte == b' ')
            .context("文件夹归档记录无效。")?;
        let count = std::str::from_utf8(&records[..split])?.parse::<usize>()?;
        ensure!(
            count > split + 2 && count <= records.len() && records[count - 1] == b'\n',
            "文件夹归档记录长度无效。"
        );
        let record = std::str::from_utf8(&records[split + 1..count - 1])?;
        let (key, value) = record.split_once('=').context("文件夹归档记录无效。")?;
        match key {
            "path" if path.is_none() => path = Some(value),
            "size" if size.is_none() => size = Some(value.parse::<u64>()?),
            _ => bail!("文件夹归档包含不支持的记录。"),
        }
        records = &records[count..];
    }
    Ok((
        path.context("缺少文件夹归档路径。")?,
        size.context("缺少文件夹归档大小。")?,
    ))
}

pub(super) fn stage(
    file: &mut File,
    inbox: &Path,
    root: &str,
    size: u64,
    cancel: &AtomicBool,
) -> Result<TempDir> {
    validate(root, 0)?;
    let staging = Builder::new().prefix(".联机小屋-").tempdir_in(inbox)?;
    let mut buffer = vec![0; super::BLOCK_SIZE];
    file.seek(std::io::SeekFrom::Start(2 * BLOCK as u64))?;
    let mut root_seen = false;
    loop {
        ensure!(!cancel.load(Ordering::Acquire), "已取消还原文件夹。");
        let header = read_header(file)?;
        if header == [0; BLOCK] {
            ensure!(
                root_seen && read_header(file)? == [0; BLOCK] && file.stream_position()? == size,
                "文件夹归档结尾无效。"
            );
            return Ok(staging);
        }
        let length = check_header(&header, b'x')?;
        ensure!((1..=MAX_METADATA).contains(&length), "文件夹归档记录过大。");
        let mut records = vec![0; length as usize];
        file.read_exact(&mut records)?;
        padding(file, length)?;
        let (path, length) = metadata(&records)?;
        let entry = read_header(file)?;
        let directory = path.ends_with('/');
        let kind = if directory { b'5' } else { b'0' };
        let header_size = check_header(&entry, kind)?;
        ensure!(!directory || length == 0, "目录记录不能包含文件内容。");
        ensure!(
            header_size == if length < (1 << 33) { length } else { 0 },
            "文件夹归档大小与记录不符。"
        );
        ensure!(
            length <= size.saturating_sub(file.stream_position()?),
            "文件夹归档内容不完整。"
        );

        let mut components = path.strip_suffix('/').unwrap_or(path).split('/');
        ensure!(
            components.next() == Some(root),
            "文件夹归档路径超出原目录。"
        );
        let mut target = staging.path().to_owned();
        for component in components {
            validate(component, 0)?;
            target.push(component);
        }
        if !root_seen {
            ensure!(
                directory && target == staging.path(),
                "缺少原文件夹目录记录。"
            );
            root_seen = true;
        } else if directory {
            fs::create_dir(&target)?;
        } else {
            let mut output = File::create_new(&target)?;
            let mut remaining = length;
            while remaining > 0 {
                ensure!(!cancel.load(Ordering::Acquire), "已取消还原文件夹。");
                let n = remaining.min(buffer.len() as u64) as usize;
                file.read_exact(&mut buffer[..n])?;
                output.write_all(&buffer[..n])?;
                remaining -= n as u64;
            }
            output.sync_all()?;
        }
        padding(file, length)?;
    }
}

pub(super) fn publish(staging: &TempDir, inbox: &Path, root: &str) -> Result<PathBuf> {
    for index in 0..=9999 {
        let name = if index == 0 {
            root.to_owned()
        } else {
            format!("{root} ({index})")
        };
        let destination = inbox.join(name);
        #[cfg(not(windows))]
        match fs::create_dir(&destination) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
        // Windows refuses to replace a directory. On Unix the exclusive reservation is ours.
        match fs::rename(staging.path(), &destination) {
            Ok(()) => return Ok(destination),
            Err(error) => {
                #[cfg(windows)]
                if fs::symlink_metadata(&destination).is_ok() {
                    continue;
                }
                #[cfg(not(windows))]
                let _ = fs::remove_dir(&destination);
                return Err(error.into());
            }
        }
    }
    bail!("重名文件夹过多，无法保存。")
}
