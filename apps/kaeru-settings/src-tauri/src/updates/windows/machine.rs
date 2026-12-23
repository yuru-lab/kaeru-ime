use super::super::Plan;
use super::installer;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    process::Command,
};

type Result<T> = std::result::Result<T, String>;
const STOP: &str = "Windows の更新準備ができません。導入時と同じ方法で更新してください。";
const REPAIR: &str =
    "復旧を確認できません。処理の終了を確認し、導入時と同じ方法で修復してください。";

// The worker must own all session leases and protected storage until terminal health.
pub(super) struct Lease<'a> {
    pub(super) private: &'a Path,
    pub(super) healthy: &'a dyn Fn(&str) -> bool,
    pub(super) restart: &'a dyn Fn() -> Result<()>,
}

fn transfer(
    plan: &Plan,
    root: &Path,
    mut copy: impl FnMut(&Path, u64) -> io::Result<()>,
) -> io::Result<()> {
    for (side, version) in [("prior", &plan.installed), ("target", &plan.target)] {
        let dir = root.join(side);
        let package = installer::package(plan.channel, version)?;
        for (name, max) in [
            ("update-index.json", 16384u64),
            ("update-index.sig", 64),
            (&package, 1 << 32),
        ] {
            copy(&dir.join(name), max)?;
        }
    }
    Ok(())
}

pub(super) fn send(plan: &Plan, stage: &Path, writer: &mut impl Write) -> io::Result<()> {
    transfer(plan, stage, |path, max| {
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || !(1..=max).contains(&meta.len()) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        writer.write_all(&meta.len().to_le_bytes())?;
        if io::copy(&mut File::open(path)?.take(meta.len()), writer)? != meta.len() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    })
}

fn receive(plan: &Plan, private: &Path, source: &mut impl Read) -> io::Result<()> {
    fs::create_dir(private)?;
    fs::create_dir(private.join("prior"))?;
    fs::create_dir(private.join("target"))?;
    transfer(plan, private, |path, max| {
        let mut length = [0; 8];
        source.read_exact(&mut length)?;
        let n = u64::from_le_bytes(length);
        let mut dest = File::create_new(path)?;
        if !(1..=max).contains(&n) || io::copy(&mut source.take(n), &mut dest)? != n {
            return Err(io::ErrorKind::InvalidData.into());
        }
        dest.sync_all()
    })
}

fn seal(private: &Path) -> io::Result<[String; 2]> {
    Ok([
        super::fingerprint(&private.join("prior/update-index.json"))?,
        super::fingerprint(&private.join("target/update-index.json"))?,
    ])
}

pub(super) fn decision(private: &Path, plan: &Plan) -> io::Result<Option<bool>> {
    let journal = serde_json::to_vec(&(plan, seal(private)?))?;
    if fs::read(private.join("applying"))? != journal {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut result = None;
    for (terminal, success) in [("updated", true), ("restored", false)] {
        let record = private.join(terminal);
        if record.try_exists()? {
            if result.is_some() || fs::read(record)? != journal {
                return Err(io::ErrorKind::InvalidData.into());
            }
            result = Some(success);
        }
    }
    Ok(result)
}

pub(super) fn mark(private: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut f = File::create_new(private.join(name))?;
    f.write_all(bytes)?;
    f.sync_all()
}

pub(super) fn run(
    plan: &Plan,
    input: &mut impl Read,
    lease: &Lease<'_>,
    phase: &dyn Fn(&str),
    verify: impl Fn(&Plan, &Path) -> Result<()>,
    mut execute: impl FnMut(&mut Command, bool) -> io::Result<bool>,
) -> Result<()> {
    let private = lease.private;
    let disk = |e: io::Error| {
        format!("Windows 更新ファイルを準備できません ({e})。空き容量と配布物を確認してください。")
    };
    receive(plan, private, input).map_err(disk)?;
    verify(plan, private)?;
    let prior = private.join("prior");
    let target = private.join("target");
    if plan.channel == super::WindowsZip {
        let file = installer::package(plan.channel, &plan.installed).map_err(disk)?;
        installer::unpack(&prior.join(file), &prior.join("checked"), &plan.installed)
            .map_err(disk)?;
    }
    let mut upgrade = installer::command(plan.channel, &target, &plan.target).map_err(disk)?;
    let evidence = seal(private).map_err(disk)?;
    if !(lease.healthy)(&plan.installed) {
        return Err(STOP.into());
    }
    let journal = serde_json::to_vec(&(plan, &evidence)).map_err(|_| STOP)?;
    mark(private, "applying", &journal).map_err(disk)?;
    phase("applying");
    let repair = || {
        phase("repair");
        REPAIR.to_string()
    };
    // A wait error is not evidence of termination. Never run a second installer then.
    let updated =
        execute(&mut upgrade, false).map_err(|_| repair())? && (lease.healthy)(&plan.target);
    if !updated {
        phase("restoring");
        mark(private, "restoring", &journal).map_err(|_| repair())?;
        if !seal(private).is_ok_and(|s| s == evidence) || verify(plan, private).is_err() {
            return Err(repair());
        }
        // Use a new extraction from verified bytes, even if the preflight copy survived.
        let mut rollback =
            installer::command(plan.channel, &prior, &plan.installed).map_err(|_| repair())?;
        if !execute(&mut rollback, true).unwrap_or(false) || !(lease.healthy)(&plan.installed) {
            return Err(repair());
        }
    }
    let terminal = if updated { "updated" } else { "restored" };
    mark(private, terminal, &journal).map_err(|_| repair())?;
    phase("restarting");
    (lease.restart)()?;
    if updated {
        Ok(())
    } else {
        Err("更新できなかったため以前の版に戻しました。設定から再試行してください。".into())
    }
}

#[cfg(test)]
mod tests;
