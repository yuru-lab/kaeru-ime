# Invoked as the desktop user by brew ruby, with networking denied by macOS.
require "cask/cask_loader"
require "cask/upgrade"
require "digest"

stage = Pathname(__dir__)
tap = Tap.fetch("yuru-lab/tap")
recipe = tap.path/"Casks/kaeru-ime.rb"
abort "Unexpected Homebrew prefix or tap. Check the official installation." unless
  HOMEBREW_PREFIX.to_s == "/opt/homebrew" && tap.installed? &&
  tap.remote&.match?(%r{\Ahttps://github\.com/yuru-lab/homebrew-tap(?:\.git)?\z}i)
Homebrew::Trust.require_trusted_cask!("kaeru-ime", recipe, tap: tap)

lock = Pathname(Dir.home)/"Library/Input Methods/.kaeru-install"
File.open(lock/"brew") do |owner|
  abort "Conflicting Cask installation. Check the prior transaction." unless
    owner.flock(File::LOCK_EX | File::LOCK_NB) && (lock/"pending").file?
  tx, prior, old_sha, target, new_sha = owner.read.split
  abort "Unexpected transaction. Reopen Kaeru Settings." unless ENV.fetch("KAERU_BREW_TRANSACTION") == tx
  old, candidate = [["prior", prior, old_sha], ["target", target, new_sha]].map do |side, version, sha|
    content = (stage/side/"kaeru-ime.rb").binread
    # Do not evaluate a mutable tap file or reload a locally installed Ruby recipe.
    abort "Cask changed. Check the signed release." unless
      Digest::SHA256.hexdigest(content) == ENV.fetch("KAERU_#{side.upcase}_RECIPE") &&
      (side == "prior" || recipe.binread == content)
    cask = Cask::CaskLoader.from_content(content, tap: tap)
    archive = stage/side/"kaeru-ime-macos-arm64.tar.gz"
    abort "Unexpected Cask. Check both signed archives." unless
      cask.full_name == "yuru-lab/tap/kaeru-ime" && cask.version.to_s == version &&
      cask.sha256.to_s == sha && Digest::SHA256.file(archive).hexdigest == sha &&
      cask.url.to_s == "https://github.com/yuru-lab/kaeru-ime/releases/download/v#{version}/#{archive.basename}"
    cask.download = archive
    cask
  end
  abort "Unexpected or pinned Cask. Check the Homebrew installation." unless
    old.installed_version&.to_s == prior && !old.pinned? && !candidate.staged_path.exist? &&
    !candidate.metadata_versioned_path.exist? && old.tab.source["tap"] == tap.name
  Cask::Quarantine.cask!(cask: candidate, download_path: candidate.download)
  queue = Homebrew::DownloadQueue.default
  installer = Cask::Installer.new(candidate, upgrade: true, require_sha: true, skip_cask_deps: true,
                                 download_queue: queue)
  Cask::Upgrade.upgrade_cask(old, candidate, binaries: false, force: false, require_sha: true,
                             quit: false, skip_cask_deps: true, verbose: false, download_queue: queue,
                             new_cask_installer: installer)
  # The parent may disappear before publishing the installation receipt.
  File.open(lock/"brew-complete", "wx", 0o600) do |record|
    record.write(tx)
    record.fsync
  end
  File.open(lock, &:fsync)
end
