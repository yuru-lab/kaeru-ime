"""Embedded by the Settings worker. Only Homebrew can run verified Cask hooks."""
import fcntl
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import plistlib
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import uuid

PREFIX = Path("/opt/homebrew")
RECIPE = "kaeru-ime.rb"
HOOKS = ("install.sh", "uninstall.sh", "brew-update.sh")
IME = "KaeruIME.app"
SETTINGS = "Kaeru Settings.app"
BASE = "kaeru-ime-macos-arm64"
PACKAGE = BASE + ".tar.gz"


def require(condition, detail):
    if not condition:
        raise RuntimeError(detail)


def owned(path, directory=False):
    meta = path.lstat()
    require(meta.st_uid == os.getuid() and not meta.st_mode & 0o022 and
            (stat.S_ISDIR(meta.st_mode) if directory else
             stat.S_ISREG(meta.st_mode) and meta.st_nlink == 1),
            "Expected a protected installation. Check ownership and permissions.")


def digest(path):
    owned(path)
    sha = hashlib.sha256()
    with path.open("rb") as data:
        for chunk in iter(lambda: data.read(1024 * 1024), b""):
            sha.update(chunk)
    return sha.digest()


def manifest(root):
    owned(root, True)
    result = {}
    for path in root.rglob("*"):
        rel = path.relative_to(root)
        if path.is_symlink():
            link = os.readlink(path)
            require(rel.parent == Path("Contents/Frameworks") and Path(link).name == link
                    and link.endswith(".dylib"), "Unexpected bundle link. Rebuild the package.")
            result[rel] = link
        elif path.is_dir():
            owned(path, True)
        else:
            result[rel] = (digest(path), path.stat().st_mode & 0o111)
    return result


def unpack(archive, destination, brew=False):
    # Do not let a tar member select its destination through a previously created link.
    owned(archive)
    root = destination / IME
    root.mkdir()
    remaining = 4 << 30
    links = []
    with tarfile.open(archive, "r|gz") as entries:
        for count, entry in enumerate(entries):
            parts = PurePosixPath(entry.name).parts
            remaining -= entry.size
            require(count < 8192 and remaining >= 0 and entry.size >= 0 and
                    parts[:1] == (BASE,) and ".." not in parts and
                    (entry.isdir() or entry.isfile() or entry.issym()),
                    "Unsafe archive member. Check the release archive.")
            if brew and len(parts) == 2 and parts[1] in HOOKS:
                require(entry.isfile() and 0 < entry.size < 1048576, "Invalid Cask hook. Check the signed package.")
                with (destination / parts[1]).open("xb") as script:
                    script.write(entries.extractfile(entry).read())
                continue
            if brew and parts[1:2] != (IME,):
                require(not entry.issym(), "Unexpected Homebrew link. Check the signed archive.")
            if parts[1:2] != (IME,) or entry.isdir():
                continue
            rel = Path(*parts[2:])
            path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            if entry.issym():
                links.append((path, entry.linkname))
            else:
                with entries.extractfile(entry) as data, path.open("xb") as output:
                    shutil.copyfileobj(data, output)
                path.chmod(0o600 | (entry.mode & 0o155))
    # Apple tar stores the signed launcher's extended attributes in AppleDouble files.
    if sys.platform == "darwin" and any(root.rglob("._*")):
        # dot_clean creates an empty file for an orphan sidecar. Framework links
        # must stay absent until all regular files have been written.
        for path, _ in links:
            path.with_name("._" + path.name).unlink(missing_ok=True)
        tool = shutil.which("dot_clean", path="/usr/bin:/usr/sbin")
        require(tool, "Missing dot_clean. Restore macOS system tools before updating.")
        run(tool, "--keep=dotbar", root)
    for path, target in links:
        require(path.parent == root / "Contents/Frameworks" and Path(target).name == target
                and path.name.endswith(".dylib") and target.endswith(".dylib"),
                "Unsafe framework link. Check the release archive.")
        path.symlink_to(target)
    require(all(path.is_file() for path, _ in links),
            "Unresolved framework link. Check the library versions.")
    return root


def run(*args, cwd=None, env=None):
    return subprocess.run(args, check=True, timeout=90, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT).stdout


def signature(ime, settings, version):
    for bundle, identifier in [(ime, "dev.kaeru.inputmethod.KaeruIME"),
                               (settings, "dev.kaeru.ime.settings")]:
        with (bundle / "Contents/Info.plist").open("rb") as data:
            info = plistlib.load(data)
        require(info["CFBundleIdentifier"] == identifier and info["CFBundleShortVersionString"] == version,
                "Package identity or version mismatch. Check the signed archive.")
        run("/usr/bin/codesign", "--verify", "--strict", "--deep", bundle)
    run("/usr/sbin/spctl", "--assess", "--type", "execute", ime)
    rules = []
    for binary in [ime / "Contents/MacOS/kaeru-ime", settings]:
        run("/usr/bin/codesign", "--verify", "-R=anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists", binary)
        lines = run("/usr/bin/codesign", "-d", "-r-", binary).splitlines()
        rules.append(next(line for line in lines if line.startswith(b"designated => ")))
    require(rules[0] == rules[1], "Keychain requirements differ. Check the signed pair.")
    return rules[0]


def is_v2_version(version):
    parts = version.split(".")
    return len(parts) == 3 and all(p.isdigit() for p in parts) and tuple(int(p) for p in parts) >= (0, 4, 0)


def has_klex_magic(path):
    if not path.is_file():
        return False
    with path.open("rb") as f:
        return f.read(8) == b"KRUVOC01"


def probe_command(ime, home, version):
    engine = ime / "Contents/MacOS/kaeru-ime"
    lexicon = ime / "Contents/Resources/lexicon"
    frameworks = ime / "Contents/Frameworks"
    libllama = frameworks / "libllama.dylib"
    models = home / "Library/Application Support/kaeru-ime/models"
    if libllama.is_symlink() or libllama.exists():
        return [
            engine, "ibus-stdio", "--llama-dylib", libllama,
            "--model", models / "kaeru-large-Q5_K_M.gguf",
            "--lexicon-dir", lexicon,
        ], False
    require(is_v2_version(version),
            "Missing libllama.dylib in legacy update bundle.")
    require(not (frameworks.is_dir() and any(
        p.name.startswith("libggml") and p.name.endswith(".dylib") for p in frameworks.iterdir()
    )), "Found libggml without libllama.dylib in update bundle.")
    require(has_klex_magic(lexicon / "vocab_trie.klex"),
            "Missing or invalid packaged lexicon in Pure Rust update bundle.")
    v2_dir = models / "kaeru-v2-20m"
    if (v2_dir / "explorer.k3").is_file() and (v2_dir / "charlm.kclm").is_file():
        return [
            engine, "ibus-stdio", "--model-dir", v2_dir,
            "--lexicon-dir", lexicon,
        ], False
    return [engine, "ibus-stdio", "--demo-rules"], True


def probe(ime, settings, version, home, stage):
    with tempfile.TemporaryDirectory(dir=stage) as profile:
        env = dict(HOME=profile, CFFIXED_USER_HOME=profile, TMPDIR=profile,
                   PATH="/usr/bin:/bin", XDG_CONFIG_HOME=profile, XDG_DATA_HOME=profile)
        engine = ime / "Contents/MacOS/kaeru-ime"
        for binary, flag in [(engine, "--kaeru-version"), (settings / "Contents/MacOS/kaeru-settings", "--kaeru-probe")]:
            require(run(binary, flag, cwd=profile, env=env) == f"{version}\n".encode(),
                    "Startup probe returned the wrong version. Check the release binaries.")
        command, lexical_only = probe_command(ime, home, version)
        flags = ["--lexical-only"] if lexical_only else []
        run("/usr/bin/python3", "-E", "-s", stage / "smoke-engine.py", "--timeout", "30",
            *flags, "--", *command, cwd=profile, env=env)


def restart(ime):
    run("/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister",
        "-f", ime)
    request = ime.parent / ".kaeru-recovery/start"
    reply = request.with_suffix(".reply")
    token = str(uuid.uuid4())
    version = (ime.parent / ".kaeru-receipt").read_text().split()[1]
    publish(request, token.encode())
    try:
        run("/usr/bin/open", "-g", ime)
        deadline = time.monotonic() + 45
        while time.monotonic() < deadline:
            if reply.exists() and reply.read_text() == f"{token} {version}":
                return
            time.sleep(0.2)
        raise RuntimeError("IMK did not confirm engine startup. Reopen Kaeru IME and Settings.")
    finally:
        request.unlink(missing_ok=True)
        reply.unlink(missing_ok=True)


def retain(root, inputs, version, brew):
    names = (PACKAGE, "update-index.json", "update-index.sig") + ((RECIPE,) if brew else ())
    dest = root / version
    if not dest.exists():
        with tempfile.TemporaryDirectory(dir=root) as temp:
            for name in names:
                shutil.copyfile(inputs / name, Path(temp) / name)
            Path(temp).rename(dest)
    owned(dest, True)
    for name in names:
        require(digest(inputs / name) == digest(dest / name),
                "Retained release differs. Preserve it and check the signed distribution.")


def installation(lease):
    meta = lease.lstat()
    identity = f"{meta.st_dev}:{meta.st_ino}"
    pinned = lease.with_suffix(".id")
    owned(pinned)
    require(pinned.read_text() == identity + "\n", "Client lock changed. Check the original installation.")
    return identity


def publish(path, data):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as record:
        record.write(data)
        record.flush()
        os.fsync(record.fileno())
    Path(record.name).replace(path)
    directory = os.open(path.parent, os.O_RDONLY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


def prepare_runner(settings, recovery):
    binary = settings / "Contents/MacOS/kaeru-settings"
    with tempfile.TemporaryDirectory(dir=recovery) as tmp:
        copy = Path(tmp) / "runner"
        shutil.copyfile(binary, copy)
        copy.chmod(0o700)
        fingerprint = digest(copy)
        require(fingerprint == digest(binary), "Invalid recovery executable. Check free space.")
        copy.replace(recovery / "runner")
    return fingerprint.hex()


def bundle_paths(home):
    methods, apps = home / "Library/Input Methods", home / "Applications"
    return [(parent / name, parent / ".kaeru-install/new.app", parent / ".kaeru-install/previous.app")
            for parent, name in [(methods, IME), (apps, SETTINGS)]]


def restore(paths, old, new):
    # Check BOTH surviving generations before moving anything, also on a repeated recovery.
    for i, (live, incoming, backup) in enumerate(paths):
        if backup.exists():
            require(manifest(backup) == old[i] and
                    (not live.exists() or (not incoming.exists() and manifest(live) == new[i])),
                    "Unexpected recovery files. Preserve both versions for repair.")
        else:
            require(manifest(live) == old[i], "Missing original bundle. Preserve the recovery files.")
    for live, incoming, backup in reversed(paths):
        if backup.exists():
            if live.exists():
                live.rename(incoming)
            backup.rename(live)


def cask_inputs(stage, source, version, extracted):
    # Parse the exact shared template as bytes. Do not evaluate tap code here.
    sha = digest(source / PACKAGE).hex()
    expected = (stage / "kaeru-ime.rb.in").read_bytes().replace(b"@VERSION@", version.encode()).replace(
        b"@ARM_SHA@", sha.encode()).replace(b"@REPO@", b"yuru-lab/kaeru-ime")
    require(digest(source / RECIPE) == hashlib.sha256(expected).digest(),
            "Unexpected recipe. Check the signed Cask and archive.")
    hooks = {name: digest(extracted / name) for name in HOOKS}
    return sha, hooks, hashlib.sha256(expected).hexdigest()


def cask_installed(version, release):
    sha, hooks, _ = release
    room = PREFIX / "Caskroom/kaeru-ime"
    metadata = room / ".metadata"
    receipt = metadata / "INSTALL_RECEIPT.json"
    package = room / version / BASE
    for path in (receipt, package):
        require(path.resolve(strict=True) == path, "Linked Homebrew registration. Repair the Cask.")
    owned(receipt)
    require(receipt.stat().st_size < 1048576, "Excessive Homebrew receipt. Repair the Cask.")
    tab = json.loads(receipt.read_bytes())
    source = tab["source"]
    script = {"executable": str(package / "uninstall.sh"), "sudo": False,
              "args": ["--homebrew", version, sha]}
    require(source["tap"] == "yuru-lab/tap" and source["version"] == version and
            {p.name for p in room.iterdir() if not p.name.startswith(".")} == {version} and
            tab["uninstall_artifacts"] == [
                {"uninstall": [{"script": script}]},
                {"zap": [{"trash": ["~/Library/Application Support/kaeru-ime"]}]},
            ] and
            (metadata / version).is_dir() and
            all(digest(package / name) == hashes for name, hashes in hooks.items()),
            "Mismatched Homebrew registration or hooks. Repair using the official Cask.")


def check_tap(stage):
    tap = PREFIX / "Library/Taps/yuru-lab/homebrew-tap"
    recipe = tap / "Casks" / RECIPE
    require(recipe.resolve(strict=True) == recipe and
            digest(recipe) == digest(stage / "target" / RECIPE),
            "Official tap does not match the signed release. Wait for the tap to update.")


def cask_command(home, stage, token, releases):
    env = dict(HOME=str(home), PATH="/usr/bin:/bin:/usr/sbin:/sbin", TMPDIR=str(stage),
               HOMEBREW_NO_AUTO_UPDATE="1", HOMEBREW_NO_INSTALL_CLEANUP="1",
               HOMEBREW_DEVELOPER="1", HOMEBREW_NO_INSTALL_FROM_API="1",
               HOMEBREW_NO_ANALYTICS="1", HOMEBREW_CACHE=str(stage / "cache"),
               NONINTERACTIVE="1")
    # brew strips custom environment variables before starting Ruby.
    return subprocess.Popen([PREFIX / "bin/brew", "ruby", stage / "upgrade.rb", token, releases[0][2], releases[1][2]],
                            cwd=stage, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, start_new_session=True)


def cask_switch(home, stage, lock, token, prior, target, releases, verify):
    old, new = (item[0] for item in releases)
    cask_installed(prior, releases[0])
    check_tap(stage)
    publish(lock / "brew", f"{token} {prior} {old} {target} {new}\n".encode())
    # A timed-out or orphaned Homebrew process must never race recovery.
    publish(lock / "uncertain", b"Homebrew")
    try:
        child = cask_command(home, stage, token, releases)
    except OSError:
        (lock / "uncertain").unlink()
        raise
    deadline = time.monotonic() + 120
    approved = False
    try:
        while not (lock / "probe").exists():
            require(child.poll() is None and time.monotonic() < deadline,
                    "Homebrew did not install the new pair. Check the tap and permissions.")
            time.sleep(0.2)
        verify()
        approved = True
    finally:
        try:
            publish(lock / "verdict", f"{token} {'ok' if approved else 'stop'}\n".encode())
        finally:
            child.wait(timeout=90)
        require(child.returncode >= 0, "Homebrew terminated unexpectedly. Keep recovery files.")
        (lock / "uncertain").unlink()
    require(child.returncode == 0 and (lock / "brew-complete").read_text() == token,
            "Homebrew rejected the Cask. Check its registration.")
    cask_installed(target, releases[1])


def recover(home, stage, journal):
    # Rust authenticates both retained packages and supplies the exact pending record.
    methods, apps = home / "Library/Input Methods", home / "Applications"
    lock, separate = methods / ".kaeru-install", apps / ".kaeru-install"
    lease, receipt = methods / ".kaeru-clients", methods / ".kaeru-receipt"
    pending = lock / "pending"
    root = methods / ".kaeru-recovery"
    for path in (home, home / "Library", methods, apps, stage, lock, separate, root):
        owned(path, True)
    for path in (receipt, lease, pending):
        owned(path)
    data = json.loads(journal)
    with (lock / "active").open() as owner, lease.open() as clients:
        fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
        fcntl.flock(clients, fcntl.LOCK_EX | fcntl.LOCK_NB)
        require(pending.read_bytes() == journal and installation(lease) == data["id"] and
                os.path.samestat(os.fstat(clients.fileno()), lease.lstat()) and
                digest(root / "runner").hex() == data["runner"],
                "Recovery transaction changed. Check the installation before repair.")
        prior, target = data["prior"], data["target"]
        actual = receipt.read_text()
        brew = data["channel"] == "Homebrew"
        releases = []
        completed = False
        if brew and (lock / "brew").exists():
            with (lock / "brew").open() as guard:
                fcntl.flock(guard, fcntl.LOCK_EX | fcntl.LOCK_NB)
                if (lock / "brew-complete").exists():
                    for record in ("brew-complete", "verdict"):
                        owned(lock / record)
                    require((lock / "brew-complete").read_text() == data["token"] and
                            (lock / "verdict").read_text() == data["token"] + " ok\n",
                            "Unexpected Homebrew decision. Keep both versions for repair.")
                    completed = True
                require(completed or not (lock / "uncertain").exists(),
                        "Unresolved Homebrew process. Check Caskroom before repair.")
        generations = []
        for version, index_sha in [(prior, data["prior_hash"]), (target, data["target_hash"])]:
            inputs = root / version
            owned(inputs, True)
            require(digest(inputs / "update-index.json").hex() == index_sha,
                    "Recovery index changed. Check the retained release.")
            tree = stage / version
            tree.mkdir()
            app = unpack(inputs / PACKAGE, tree, brew)
            if brew:
                releases.append(cask_inputs(stage, inputs, version, tree))
            generations.append((manifest(app), manifest(app / "Contents/Resources" / SETTINGS)))
            if version == prior:
                require(digest(app / "Contents/Resources" / SETTINGS / "Contents/MacOS/kaeru-settings").hex()
                        == data["runner"], "Unexpected recovery runner. Check the signed installation.")
        before = f"homebrew {prior} {releases[0][0]}" if brew else f"archive {prior}"
        after = f"homebrew {target} {releases[1][0]}" if brew else f"archive {target}"
        committed = actual == f"{after} {data['target_hash']}\n"
        require(committed or (actual == data["receipt"] and actual in
                (f"{before}\n", f"{before} {data['prior_hash']}\n")),
                "Unrecognized commit. Preserve the transaction.")
        if brew:
            committed = committed or completed
            cask_installed(target if committed else prior, releases[int(committed)])
        paths = bundle_paths(home)
        for i, (_, incoming, backup) in enumerate(paths):
            for path, generation in [(incoming, 1), (backup, 0)]:
                if os.path.lexists(path):
                    require(manifest(path) == generations[generation][i],
                            "Unexpected recovery files. Preserve both versions for repair.")
        if not committed:
            restore(paths, *generations)
        ime, settings = methods / IME, apps / SETTINGS
        version = target if committed else prior
        require((manifest(ime), manifest(settings)) == generations[int(committed)],
                "Recovered files differ. Preserve the transaction.")
        signature(ime, settings, version)
        probe(ime, settings, version, home, stage)
        if completed and actual == data["receipt"]:
            publish(receipt, f"{after} {data['target_hash']}\n".encode())
        pending.unlink()
        shutil.rmtree(separate)
        shutil.rmtree(lock)
    restart(ime)


def drain(clients):
    deadline = time.monotonic() + 20
    while True:
        try:
            fcntl.flock(clients, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return
        except BlockingIOError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.1)


def apply(home, stage, prior, target, token, expected_id, phase, channel="MacArchive"):
    brew = channel == "Homebrew"
    methods = home / "Library/Input Methods"
    apps = home / "Applications"
    ime, settings = methods / IME, apps / SETTINGS
    lock, separate = methods / ".kaeru-install", apps / ".kaeru-install"
    receipt, lease = methods / ".kaeru-receipt", methods / ".kaeru-clients"
    recovery = methods / ".kaeru-recovery"
    for path in (home, home / "Library", methods, apps, stage):
        owned(path, True)
    lock.mkdir(mode=0o700)
    keep = False
    outcome = None
    try:
        separate.mkdir(mode=0o700)
    except BaseException:
        lock.rmdir()
        raise
    try:
        owned(lease)
        owned(receipt)
        require(installation(lease) == expected_id, "Client lock changed. Check the original installation.")
        previous = receipt.read_text()
        prior_hash = digest(stage / "prior/update-index.json").hex()
        target_hash = digest(stage / "target/update-index.json").hex()
        recovery.mkdir(mode=0o700, exist_ok=True)
        owned(recovery, True)
        before = unpack(stage / "prior" / PACKAGE, lock, brew)
        after = unpack(stage / "target" / PACKAGE, separate, brew)
        old_record, new_record = f"archive {prior}", f"archive {target}"
        if brew:
            releases = [cask_inputs(stage, stage / "prior", prior, lock),
                        cask_inputs(stage, stage / "target", target, separate)]
            cask_installed(prior, releases[0])
            check_tap(stage)
            old_record, new_record = f"homebrew {prior} {releases[0][0]}", f"homebrew {target} {releases[1][0]}"
        require(previous in (f"{old_record}\n", f"{old_record} {prior_hash}\n"),
                "Unexpected receipt. Check the original installation method.")
        retain(recovery, stage / "prior", prior, brew)
        retain(recovery, stage / "target", target, brew)
        old = (manifest(before), manifest(before / "Contents/Resources" / SETTINGS))
        require(old == (manifest(ime), manifest(settings)), "Installed files differ. Reinstall the official archive.")
        new_settings = after / "Contents/Resources" / SETTINGS
        new = (manifest(after), manifest(new_settings))
        policy = signature(ime, settings, prior)
        require(policy == signature(after, new_settings, target), "Signing requirement changed. Check the publisher.")
        probe(ime, settings, prior, home, stage)
        # Copy onto each destination volume before closing admission.
        next_ime, next_settings = lock / "new.app", separate / "new.app"
        for source, destination in [(after, next_ime), (new_settings, next_settings)]:
            run("/bin/cp", "-pR", source, destination)
        runner = prepare_runner(settings, recovery)
        journal = dict(channel=channel, token=token, prior=prior, target=target, receipt=previous, runner=runner,
                       prior_hash=prior_hash, target_hash=target_hash, id=expected_id)
        with (lock / "active").open("xb") as owner, lease.open() as clients:
            fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
            publish(lock / "pending", json.dumps(journal).encode())
            outcome = "waiting"
            drain(clients)
            require(old == (manifest(ime), manifest(settings)) and new == (manifest(next_ime), manifest(next_settings)),
                    "Files changed during staging. Check the installation.")
            require(receipt.read_text() == previous and installation(lease) == expected_id and
                    os.path.samestat(os.fstat(clients.fileno()), lease.lstat()),
                    "Installation identity changed. Check the receipt and lease.")
            phase("applying")
            paths = bundle_paths(home)
            def verify():
                require(new == (manifest(ime), manifest(settings)) and signature(ime, settings, target) == policy,
                        "Installed release differs from verified files. Restore the previous release.")
                probe(ime, settings, target, home, stage)
            try:
                if brew:
                    cask_switch(home, stage, lock, token, prior, target, releases, verify)
                else:
                    for live, incoming, backup in paths:
                        live.rename(backup)
                        incoming.rename(live)
                    verify()
                publish(lock / "receipt", f"{new_record} {target_hash}\n".encode())
                (lock / "receipt").replace(receipt)
                outcome = "committed"
            except BaseException:
                keep = True
                phase("restoring")
                try:
                    if brew:
                        require(not (lock / "uncertain").exists(), "Homebrew status unknown. Keep recovery files.")
                        cask_installed(prior, releases[0])
                    restore(paths, old, new)
                    require(old == (manifest(ime), manifest(settings)) and signature(ime, settings, prior) == policy,
                            "Restoration mismatch. Keep recovery files for repair.")
                    probe(ime, settings, prior, home, stage)
                except BaseException:
                    phase("repair")
                    raise
                outcome = "restored"
                keep = False
                raise
            finally:
                if not keep:
                    (lock / "pending").unlink()
    finally:
        if not keep:
            shutil.rmtree(separate)
            shutil.rmtree(lock)
            if outcome:
                if outcome == "committed":
                    phase("restarting")
                try:
                    restart(ime)
                except Exception:
                    phase("repair")
                    raise
                if outcome == "restored":
                    phase("restored")


def report(event):
    try:
        print(event, flush=True)
    except BrokenPipeError:
        if event == "applying":
            raise
        return
    if event == "applying":
        require(sys.stdin.readline() == "verified\n", "Package verification failed. Check the signed downloads.")


if __name__ == "__main__":
    os.umask(0o077)
    if sys.argv[3] == "recover":
        recover(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[4].encode())
    else:
        apply(Path(sys.argv[1]), Path(sys.argv[2]), *sys.argv[3:7], report, sys.argv[7])
