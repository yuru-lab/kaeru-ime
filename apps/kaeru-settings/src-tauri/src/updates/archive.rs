use crate::update_index::{self, Channel, Purpose, Receipt};
use flate2::bufread::GzDecoder;
use ring::digest;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufReader, Read, Seek, Write},
    os::unix::fs::{symlink, MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

pub(super) const INDEX: &str = "update-index.json";
pub(super) const SIGNATURE: &str = "update-index.sig";
pub(super) const PACKAGE: &str = "kaeru-ime-linux-x64.tar.gz";
const INDEX_LIMIT: u64 = 16 * 1024;
const EXPANDED_LIMIT: u64 = 8 << 30;
const MEMBER_LIMIT: usize = 1024;
const INVALID: &str =
    "配布物の構成が公式アーカイブと一致しません。公式ページから再導入してください。";
const NETWORK: &str = "GitHub から配布物を取得できません。通信環境を確認して再試行してください。";

fn disk(e: io::Error) -> String {
    format!("更新ファイルを確認できません ({e})。権限と空き容量を確認してください。")
}

fn allowed_redirect(location: &str) -> bool {
    location.parse::<ureq::http::Uri>().is_ok_and(|uri| {
        uri.scheme_str() == Some("https")
            && matches!(
                uri.authority().map(|a| a.as_str()),
                Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
            )
    })
}

fn download(
    dir: &Path,
    tag: &str,
    name: &str,
    limit: u64,
    progress: &impl Fn(u64, u64),
    request: impl Fn(&str) -> Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<(), String> {
    let get = |url: &str| request(url).map_err(|_| NETWORK);
    let mut response = get(&format!(
        "https://github.com/yuru-lab/kaeru-ime/releases/download/{tag}/{name}"
    ))?;
    if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .filter(|url| allowed_redirect(url))
            .ok_or(NETWORK)?;
        response = get(location)?;
    }
    if response.status() != 200 || response.body().content_length().is_some_and(|n| n > limit) {
        return Err(NETWORK.into());
    }
    let mut source = response.body_mut().as_reader().take(limit + 1);
    let mut file = File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dir.join(name))
        .map_err(disk)?;
    let mut buffer = [0; 65536];
    let mut total = 0;
    if name == PACKAGE {
        progress(0, limit);
    }
    loop {
        let n = source.read(&mut buffer).map_err(|_| NETWORK)?;
        if n == 0 {
            break;
        }
        let next = total + n as u64;
        if next > limit {
            return Err(INVALID.into());
        }
        file.write_all(&buffer[..n]).map_err(disk)?;
        if name == PACKAGE && next * 100 / limit != total * 100 / limit {
            progress(next, limit);
        }
        total = next;
    }
    if name != INDEX && total != limit {
        return Err(NETWORK.into());
    }
    file.sync_all().map_err(disk)
}

pub(super) fn fetch(
    dir: &Path,
    key: &[u8],
    id: &str,
    installed: &str,
    target: &str,
    expected_size: Option<u64>,
    progress: impl Fn(u64, u64),
) -> Result<Receipt, String> {
    let version = semver::Version::parse(target).map_err(|_| INVALID)?;
    let current = semver::Version::parse(installed).map_err(|_| INVALID)?;
    let matches_offer = match expected_size {
        Some(_) => version > current,
        None => installed == target,
    };
    if !version.build.is_empty() || !version.pre.is_empty() || !matches_offer {
        return Err(INVALID.into());
    }
    let tag = format!("v{target}");
    let get = |name: &str, limit| {
        download(dir, &tag, name, limit, &progress, |url| {
            let seconds = if name == PACKAGE { 600 } else { 30 };
            ureq::get(url)
                .header("User-Agent", "kaeru-settings")
                .config()
                .https_only(true)
                .max_redirects(0)
                .timeout_global(Some(Duration::from_secs(seconds)))
                .build()
                .call()
        })
    };
    get(INDEX, INDEX_LIMIT)?;
    get(SIGNATURE, 64)?;
    let now = UNIX_EPOCH
        .elapsed()
        .map_err(|_| "時計を確認して再試行してください。")?
        .as_secs();
    let purpose = match expected_size {
        Some(_) => Purpose::Offer {
            installed,
            expected_tag: &tag,
            now,
        },
        None => Purpose::Bootstrap { installed, now },
    };
    prepare(dir, key, id, purpose, expected_size, get)
}

fn regular(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let m = file.metadata()?;
    if !m.is_file()
        || m.nlink() != 1
        || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o7000 != 0
    {
        return Err(io::Error::other(INVALID));
    }
    Ok(file)
}

fn verified(
    dir: &Path,
    key: &[u8],
    id: &str,
    purpose: Purpose<'_>,
    expected_size: Option<u64>,
    acquire: impl FnOnce(&str, u64) -> Result<(), String>,
) -> Result<(Receipt, File), String> {
    if !fs::symlink_metadata(dir).map_err(disk)?.is_dir() {
        return Err(INVALID.into());
    }
    let read = |name: &str, limit: u64| -> io::Result<_> {
        let mut bytes = Vec::new();
        regular(&dir.join(name))?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let index = update_index::verify(
        &read(INDEX, INDEX_LIMIT).map_err(disk)?,
        &read(SIGNATURE, 64).map_err(disk)?,
        key,
        id,
        Channel::LinuxArchive,
        purpose,
    )?;
    let (name, size) = index.files().next().ok_or(INVALID)?;
    if expected_size.is_some_and(|n| n != size) {
        return Err(INVALID.into());
    }
    acquire(name, size)?;
    let mut file = regular(&dir.join(name)).map_err(disk)?;
    let receipt = index.verify_staged(|_| file.try_clone())?;
    file.rewind().map_err(disk)?;
    Ok((receipt, file))
}

fn prepare(
    dir: &Path,
    key: &[u8],
    id: &str,
    purpose: Purpose<'_>,
    expected_size: Option<u64>,
    acquire: impl FnOnce(&str, u64) -> Result<(), String>,
) -> Result<Receipt, String> {
    let (receipt, mut file) = verified(dir, key, id, purpose, expected_size, acquire)?;
    extract(&mut file, &dir.join("tree")).map_err(disk)?;
    File::open(dir).and_then(|d| d.sync_all()).map_err(disk)?;
    Ok(receipt)
}

pub(super) fn recheck(
    dir: &Path,
    key: &[u8],
    id: &str,
    purpose: Purpose<'_>,
) -> Result<Receipt, String> {
    let (receipt, mut file) = verified(dir, key, id, purpose, None, |_, _| Ok(()))?;
    if manifest(&mut file).map_err(disk)? != installed(&dir.join("tree")).map_err(disk)? {
        return Err(INVALID.into());
    }
    Ok(receipt)
}

pub(super) fn compare(expected: &Path, actual: &Path) -> Result<(), String> {
    if installed(expected).map_err(disk)? != installed(actual).map_err(disk)? {
        return Err(INVALID.into());
    }
    Ok(())
}

#[derive(PartialEq)]
enum Member {
    Dir,
    Link(std::ffi::OsString),
    File { executable: bool, sha256: String },
}
type Tree = BTreeMap<PathBuf, Member>;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, INVALID)
}

fn fingerprint(
    mut source: impl Read,
    size: u64,
    mode: u32,
    budget: &mut u64,
) -> io::Result<Member> {
    *budget = budget.checked_sub(size).ok_or_else(invalid)?;
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut buf = [0; 65536];
    let mut left = size;
    while left > 0 {
        let len = left.min(buf.len() as u64) as usize;
        source.read_exact(&mut buf[..len])?;
        hash.update(&buf[..len]);
        left -= len as u64;
    }
    Ok(Member::File {
        executable: mode & 0o100 != 0,
        sha256: hex::encode(hash.finish()),
    })
}

fn installed(root: &Path) -> io::Result<Tree> {
    let mut tree = Tree::new();
    let mut todo = vec![PathBuf::new()];
    let mut budget = EXPANDED_LIMIT;
    while let Some(path) = todo.pop() {
        let full = if path.as_os_str().is_empty() {
            root.to_owned()
        } else {
            root.join(&path)
        };
        let meta = fs::symlink_metadata(&full)?;
        if meta.uid() != unsafe { libc::geteuid() }
            || (path.as_os_str().is_empty() && !meta.is_dir())
        {
            return Err(invalid());
        }
        let member = if meta.is_dir() {
            for child in fs::read_dir(&full)? {
                if todo.len() + tree.len() + 1 >= MEMBER_LIMIT {
                    return Err(invalid());
                }
                todo.push(path.join(child?.file_name()));
            }
            Member::Dir
        } else if meta.is_symlink() {
            Member::Link(fs::read_link(full)?.into_os_string())
        } else if meta.is_file() {
            fingerprint(regular(&full)?, meta.len(), meta.mode(), &mut budget)?
        } else {
            return Err(invalid());
        };
        tree.insert(path, member);
    }
    Ok(tree)
}

fn relative(path: &Path) -> io::Result<PathBuf> {
    let path = path
        .strip_prefix("kaeru-ime-linux-x64")
        .map_err(|_| invalid())?;
    if !path.components().all(|c| matches!(c, Component::Normal(_)))
        || path.components().count() > 2
    {
        return Err(invalid());
    }
    Ok(path.to_owned())
}

fn manifest(file: &mut File) -> io::Result<Tree> {
    let mut tree = Tree::new();
    let mut budget = EXPANDED_LIMIT;
    let mut tar = tar::Archive::new(GzDecoder::new(BufReader::new(file)));
    // Raw headers let us reject sparse files and unbounded extended names before allocation.
    for entry in tar.entries()?.raw(true) {
        let mut entry = entry?;
        let path = relative(&entry.path()?)?;
        let size = entry.size();
        let mode = entry.header().mode()?;
        if tree.len() >= MEMBER_LIMIT || tree.contains_key(&path) || mode & 0o7000 != 0 {
            return Err(invalid());
        }
        let member = match entry.header().entry_type() {
            tar::EntryType::Directory if size == 0 => Member::Dir,
            tar::EntryType::Regular => fingerprint(&mut entry, size, mode, &mut budget)?,
            tar::EntryType::Symlink if size == 0 && path.parent() == Some(Path::new("lib")) => {
                let target = entry.link_name()?.ok_or_else(invalid)?.into_owned();
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(invalid)?;
                let dest = target.to_str().ok_or_else(invalid)?;
                // Each hop appends a numeric version, so chains cannot cycle or leave lib/.
                let (_, versions) = dest.split_once(".so.").ok_or_else(invalid)?;
                if !name.starts_with("lib")
                    || !name.contains(".so")
                    || !dest.strip_prefix(name).is_some_and(|s| s.starts_with('.'))
                    || !versions
                        .split('.')
                        .all(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
                {
                    return Err(invalid());
                }
                Member::Link(target.into_os_string())
            }
            _ => return Err(invalid()),
        };
        tree.insert(path, member);
    }
    let mut gzip = tar.into_inner();
    let mut tail = Vec::new();
    gzip.by_ref().take(10241).read_to_end(&mut tail)?;
    if !(512..=10240).contains(&tail.len())
        || tail.iter().any(|b| *b != 0)
        || gzip.into_inner().read(&mut [0])? != 0
    {
        return Err(invalid());
    }
    if tree.get(Path::new("")) != Some(&Member::Dir) {
        return Err(invalid());
    }
    for (path, member) in &tree {
        if path
            .parent()
            .is_some_and(|p| tree.get(p) != Some(&Member::Dir))
        {
            return Err(invalid());
        }
        if let Member::Link(target) = member {
            if !matches!(
                tree.get(&Path::new("lib").join(target)),
                Some(Member::File { .. } | Member::Link(_))
            ) {
                return Err(invalid());
            }
        }
    }
    for name in [
        "bin/kaeru-ime",
        "bin/kaeru-settings",
        "kaeru-ibus.sh",
        "install.sh",
    ] {
        if !matches!(
            tree.get(Path::new(name)),
            Some(Member::File {
                executable: true,
                ..
            })
        ) {
            return Err(invalid());
        }
    }
    if !matches!(
        tree.get(Path::new("lib/libllama.so")),
        Some(Member::File { .. } | Member::Link(_))
    ) {
        return Err(invalid());
    }
    Ok(tree)
}

fn extract(file: &mut File, root: &Path) -> io::Result<()> {
    let tree = manifest(file)?;
    file.rewind()?;
    for (path, member) in &tree {
        if *member == Member::Dir {
            fs::create_dir(root.join(path))?;
        }
    }
    let mut tar = tar::Archive::new(GzDecoder::new(BufReader::new(file)));
    for entry in tar.entries()?.raw(true) {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = relative(&entry.path()?)?;
        let Some(Member::File { executable, .. }) = tree.get(&path) else {
            return Err(invalid());
        };
        let mut output = File::options()
            .create_new(true)
            .write(true)
            .mode(if *executable { 0o700 } else { 0o600 })
            .open(root.join(path))?;
        if io::copy(&mut entry, &mut output)? != entry.size() {
            return Err(invalid());
        }
        output.sync_all()?;
    }
    for (path, member) in tree.iter().rev() {
        match member {
            Member::Link(target) => symlink(target, root.join(path))?,
            Member::Dir => File::open(root.join(path))?.sync_all()?,
            Member::File { .. } => (),
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
