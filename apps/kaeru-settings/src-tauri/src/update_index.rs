//! Offline verification only. The updater supplies the pinned publisher key,
//! trusted installation facts and clock, never values from the webview.
use ring::{digest, signature};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::io::{self, Read};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Channel {
    LinuxArchive,
    LinuxDeb,
    MacArchive,
    Homebrew,
    WindowsSetup,
    WindowsZip,
}

use Channel::*;
const CHANNELS: [Channel; 6] = [
    LinuxArchive,
    LinuxDeb,
    MacArchive,
    Homebrew,
    WindowsSetup,
    WindowsZip,
];

impl Channel {
    pub(crate) fn max_size(self) -> u64 {
        if self == Homebrew {
            1 << 20
        } else {
            1 << 32
        }
    }

    pub(crate) fn target(
        self,
        version: &str,
    ) -> (&'static str, &'static str, &'static str, String) {
        match self {
            LinuxArchive => (
                "linux",
                "x86_64",
                "archive",
                "kaeru-ime-linux-x64.tar.gz".into(),
            ),
            LinuxDeb => (
                "linux",
                "x86_64",
                "deb",
                format!("kaeru-ime_{version}_amd64.deb"),
            ),
            MacArchive => (
                "macos",
                "aarch64",
                "archive",
                "kaeru-ime-macos-arm64.tar.gz".into(),
            ),
            Homebrew => ("macos", "aarch64", "homebrew", "kaeru-ime.rb".into()),
            WindowsSetup => (
                "windows",
                "x86_64",
                "setup",
                format!("KaeruIME-Setup-{version}-x64.exe"),
            ),
            WindowsZip => (
                "windows",
                "x86_64",
                "zip",
                "kaeru-ime-windows-x64.zip".into(),
            ),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index<'a> {
    schema: u8,
    repository: String,
    tag: String,
    expires_unix: u64,
    #[serde(borrow)]
    artifacts: [&'a RawValue; 6],
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    os: String,
    arch: String,
    channel: String,
    name: String,
    size: u64,
    sha256: String,
}

/// Deserialize only from protected storage under the installation lock.
#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    install_id: String,
    channel: Channel,
    version: String,
    index_sha256: String,
}

#[cfg(unix)]
impl Receipt {
    /// Values must come from the committed local installation record.
    pub(crate) fn retained(
        install_id: &str,
        channel: Channel,
        version: &str,
        index_sha256: &str,
    ) -> Self {
        Self {
            install_id: install_id.into(),
            channel,
            version: version.into(),
            index_sha256: index_sha256.into(),
        }
    }
}

pub enum Purpose<'a> {
    Bootstrap {
        installed: &'a str,
        now: u64,
    },
    Offer {
        installed: &'a str,
        expected_tag: &'a str,
        now: u64,
    },
    /// Only the active transaction can authorize its exact prior receipt.
    Recovery {
        prior: &'a Receipt,
    },
}

#[derive(Debug)]
pub struct VerifiedIndex {
    receipt: Receipt,
    files: Vec<Artifact>,
}

fn stable(version: &str) -> Result<Version, String> {
    Version::parse(version)
        .ok()
        .filter(|v| v.pre.is_empty() && v.build.is_empty())
        .ok_or_else(|| {
            "Expected stable MAJOR.MINOR.PATCH. Check the installed version and release tag.".into()
        })
}

fn object<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, String> {
    // Derived struct deserializers also accept positional arrays.
    if !bytes.trim_ascii_start().starts_with(b"{") {
        return Err("Expected a JSON object for each index and artifact. Rebuild schema 1.".into());
    }
    serde_json::from_slice(bytes)
        .map_err(|e| format!("Invalid update index ({e}). Rebuild schema 1."))
}

pub fn verify(
    bytes: &[u8],
    signature: &[u8],
    trusted_key: &[u8],
    install_id: &str,
    channel: Channel,
    purpose: Purpose<'_>,
) -> Result<VerifiedIndex, String> {
    if bytes.len() > 16 * 1024 {
        return Err("Update index exceeds 16 KiB. Check the release assets.".into());
    }
    signature::UnparsedPublicKey::new(&signature::ED25519, trusted_key)
        .verify(bytes, signature)
        .map_err(|_| "Invalid update signature. Check the pinned key and original index bytes.")?;
    let index: Index = object(bytes)?;
    if index.schema != 1 || index.repository != "yuru-lab/kaeru-ime" || index.expires_unix == 0 {
        return Err("Expected a schema 1 yuru-lab/kaeru-ime index with positive expiry. Check release metadata.".into());
    }
    if install_id.trim().is_empty() {
        return Err("Missing installation identity. Verify installation ownership.".into());
    }
    let version = index
        .tag
        .strip_prefix('v')
        .ok_or("Missing release tag prefix. Use vMAJOR.MINOR.PATCH.")?;
    let target = stable(version)?;
    let receipt = Receipt {
        install_id: install_id.into(),
        channel,
        version: version.into(),
        index_sha256: hex::encode(digest::digest(&digest::SHA256, bytes)),
    };
    match purpose {
        Purpose::Bootstrap { now, .. } | Purpose::Offer { now, .. } if now >= index.expires_unix =>
            return Err("Update index expired. Check the clock and fetch a fresh offer.".into()),
        Purpose::Bootstrap { installed, .. } if installed != version =>
            return Err("Bootstrap version differs from installed IME. Check the current release.".into()),
        Purpose::Offer { installed, expected_tag, .. } if index.tag != expected_tag || target <= stable(installed)? =>
            return Err("Expected the exact offered tag above installed version. Refresh the offer.".into()),
        Purpose::Recovery { prior } if prior != &receipt =>
            return Err("Recovery differs from the protected receipt. Restore the exact prior index and installation.".into()),
        _ => {}
    }

    let mut artifacts: Vec<Artifact> = index
        .artifacts
        .iter()
        .map(|a| object(a.get().as_bytes()))
        .collect::<Result<_, _>>()?;
    let mut files = Vec::new();
    for kind in CHANNELS {
        let (os, arch, method, name) = kind.target(version);
        let i = artifacts
            .iter()
            .position(|a| a.name == name && a.os == os && a.arch == arch && a.channel == method)
            .ok_or_else(|| {
                format!(
                    "Expected exactly one {name} for {os}/{arch}/{method}. Check release targets."
                )
            })?;
        let file = artifacts.swap_remove(i);
        let max = kind.max_size();
        if !(1..=max).contains(&file.size)
            || file.sha256.len() != 64
            || !file
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(format!("Invalid metadata for {name}. Supply 1..={max} bytes and a lowercase SHA-256 digest."));
        }
        if kind == channel || (kind == MacArchive && channel == Homebrew) {
            files.push(file);
        }
    }
    Ok(VerifiedIndex { receipt, files })
}

impl VerifiedIndex {
    pub fn files(&self) -> impl Iterator<Item = (&str, u64)> {
        self.files
            .iter()
            .map(|file| (file.name.as_str(), file.size))
    }

    /// Supply complete streams from protected staging, opened by verified basename.
    pub fn verify_staged<R: Read>(
        self,
        mut open: impl FnMut(&str) -> io::Result<R>,
    ) -> Result<Receipt, String> {
        let mut buffer = [0; 64 * 1024];
        for file in self.files {
            let read_error =
                |e| format!("Cannot read {} ({e}). Check protected staging.", file.name);
            // Read one extra byte to reject trailing data without hashing an unbounded stream.
            let mut reader = open(&file.name).map_err(read_error)?.take(file.size + 1);
            let mut hash = digest::Context::new(&digest::SHA256);
            loop {
                let n = reader.read(&mut buffer).map_err(read_error)?;
                if n == 0 {
                    break;
                }
                hash.update(&buffer[..n]);
            }
            if reader.limit() != 1 || hex::encode(hash.finish()) != file.sha256 {
                return Err(format!(
                    "Size or SHA-256 mismatch for {}. Restore the exact signed payload.",
                    file.name
                ));
            }
        }
        Ok(self.receipt)
    }
}

#[cfg(test)]
mod tests;
