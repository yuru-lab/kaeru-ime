use super::Asset;
use crate::update_index::Channel;
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};
pub(super) const INDEX: &str = "update-index.json";
pub(super) const SIGNATURE: &str = "update-index.sig";
pub(super) const INDEX_LIMIT: u64 = 16 * 1024;
const INVALID: &str = "配布物のサイズが一致しません。公式の配布物を確認してください。";
const NETWORK: &str = "GitHub から配布物を取得できません。通信環境を確認して再試行してください。";

pub(super) fn sizes(channel: Channel, version: &str, assets: &[Asset]) -> Option<Vec<u64>> {
    let unique = |name: &str, max: u64| {
        let mut iter = assets.iter().filter(|a| a.name == name);
        let n = iter.next()?.size;
        (iter.next().is_none() && (1..=max).contains(&n)).then_some(n)
    };
    unique(INDEX, INDEX_LIMIT)?;
    if unique(SIGNATURE, 64)? != 64 {
        return None;
    }
    let size = |kind: Channel| unique(&kind.target(version).3, kind.max_size());
    let package = size(channel)?;
    Some(if channel == Channel::Homebrew {
        vec![size(Channel::MacArchive)?, package]
    } else {
        vec![package]
    })
}

fn disk(e: io::Error) -> String {
    format!("更新ファイルを確認できません ({e})。権限と空き容量を確認してください。")
}

pub(super) fn allowed_redirect(location: &str) -> bool {
    location.parse::<ureq::http::Uri>().is_ok_and(|uri| {
        uri.scheme_str() == Some("https")
            && matches!(
                uri.authority().map(|a| a.as_str()),
                Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
            )
    })
}

pub(super) fn download(
    dir: &Path,
    tag: &str,
    name: &str,
    limit: u64,
    progress: &dyn Fn(u64, u64),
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
    let mut opts = File::options();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut file = opts
        .create_new(true)
        .write(true)
        .open(dir.join(name))
        .map_err(disk)?;
    let mut buffer = [0; 65536];
    let mut total = 0;
    if !matches!(name, INDEX | SIGNATURE) {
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
        if !matches!(name, INDEX | SIGNATURE) && next * 100 / limit != total * 100 / limit {
            progress(next, limit);
        }
        total = next;
    }
    if name != INDEX && total != limit {
        return Err(NETWORK.into());
    }
    file.sync_all().map_err(disk)
}

pub(super) fn get(
    dir: &Path,
    tag: &str,
    name: &str,
    limit: u64,
    progress: &dyn Fn(u64, u64),
) -> Result<(), String> {
    download(dir, tag, name, limit, progress, |url| {
        let seconds = if !matches!(name, INDEX | SIGNATURE) {
            600
        } else {
            30
        };
        ureq::get(url)
            .header("User-Agent", "kaeru-settings")
            .config()
            .https_only(true)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(seconds)))
            .build()
            .call()
    })
}
