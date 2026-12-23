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
struct Lease<'a> {
    private: &'a Path,
    healthy: &'a dyn Fn(&str) -> bool,
    restart: &'a dyn Fn() -> Result<()>,
}

fn copy_pair(plan: &Plan, stage: &Path, private: &Path) -> io::Result<()> {
    fs::create_dir(private)?;
    for (side, version) in [("prior", &plan.installed), ("target", &plan.target)] {
        let dir = private.join(side);
        fs::create_dir(&dir)?;
        let package = installer::package(plan.channel, version)?;
        for (name, max) in [
            ("update-index.json", 16384u64),
            ("update-index.sig", 64),
            (&package, 1 << 32),
        ] {
            let path = stage.join(side).join(name);
            if !path.symlink_metadata()?.is_file() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut dest = File::create_new(dir.join(name))?;
            let count = io::copy(&mut File::open(path)?.take(max + 1), &mut dest)?;
            if !(1..=max).contains(&count) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            dest.sync_all()?;
        }
    }
    Ok(())
}

fn mark(private: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut f = File::create_new(private.join(name))?;
    f.write_all(bytes)?;
    f.sync_all()
}

fn run(
    plan: &Plan,
    stage: &Path,
    lease: &Lease<'_>,
    phase: &dyn Fn(&str),
    verify: impl Fn(&Plan, &Path) -> Result<()>,
    mut execute: impl FnMut(&mut Command) -> io::Result<bool>,
) -> Result<()> {
    let private = lease.private;
    let disk = |e: io::Error| {
        format!("Windows 更新ファイルを準備できません ({e})。空き容量と配布物を確認してください。")
    };
    copy_pair(plan, stage, private).map_err(disk)?;
    verify(plan, private)?;
    let prior = private.join("prior");
    let target = private.join("target");
    if plan.channel == super::WindowsZip {
        let file = installer::package(plan.channel, &plan.installed).map_err(disk)?;
        installer::unpack(&prior.join(file), &prior.join("checked"), &plan.installed)
            .map_err(disk)?;
    }
    let mut upgrade = installer::command(plan.channel, &target, &plan.target).map_err(disk)?;
    let seal = || -> io::Result<_> {
        [prior.clone(), target.clone()]
            .map(|dir| super::fingerprint(&dir.join("update-index.json")))
            .into_iter()
            .collect::<io::Result<Vec<_>>>()
    };
    let evidence = seal().map_err(disk)?;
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
    let updated = execute(&mut upgrade).map_err(|_| repair())? && (lease.healthy)(&plan.target);
    if !updated {
        phase("restoring");
        mark(private, "restoring", &journal).map_err(|_| repair())?;
        if !seal().is_ok_and(|s| s == evidence) || verify(plan, private).is_err() {
            return Err(repair());
        }
        // Use a new extraction from verified bytes, even if the preflight copy survived.
        let mut rollback =
            installer::command(plan.channel, &prior, &plan.installed).map_err(|_| repair())?;
        if !execute(&mut rollback).unwrap_or(false) || !(lease.healthy)(&plan.installed) {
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
