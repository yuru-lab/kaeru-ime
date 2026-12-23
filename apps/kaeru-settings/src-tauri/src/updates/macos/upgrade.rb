# Invoked as the desktop user by brew ruby, with networking denied by macOS.
require "cask/cask_loader"
require "cask/upgrade"
require "digest"
require "sandbox"

stage = Pathname(__dir__)
home = Pathname(Dir.home)
# Homebrew's extractor needs to inherit the same sandbox as the Cask hooks.
if ARGV.length == 3
  sandbox = Sandbox.new
  sandbox.deny_all_network
  sandbox.deny_write_homebrew_repository
  sandbox.allow_write_temp_and_cache
  [stage, HOMEBREW_PREFIX/"Caskroom/kaeru-ime", HOMEBREW_LOCKS,
   home/"Library/Input Methods/.kaeru-install", home/"Library/Input Methods/KaeruIME.app",
   home/"Applications/.kaeru-install", home/"Applications/Kaeru Settings.app"].each do |path|
    sandbox.allow_write_path(path)
  end
  sandbox.run(*HOMEBREW_RUBY_EXEC_ARGS, "-I", $LOAD_PATH.join(File::PATH_SEPARATOR),
              "-rglobal", __FILE__, *ARGV, "isolated", passthrough_stdin: false)
  exit
end
abort "Expected Homebrew isolation. Check the installed brew version." unless
  ARGV.pop == "isolated" && Sandbox.inherited_sandbox?

tap = Tap.fetch("yuru-lab/tap")
recipe = tap.path/"Casks/kaeru-ime.rb"
abort "Unexpected Homebrew prefix or tap. Check the official installation." unless
  HOMEBREW_PREFIX.to_s == "/opt/homebrew" && tap.installed? &&
  tap.remote&.match?(%r{\Ahttps://github\.com/yuru-lab/homebrew-tap(?:\.git)?\z}i)
Homebrew::Trust.require_trusted_cask!("kaeru-ime", recipe, tap: tap)

lock = home/"Library/Input Methods/.kaeru-install"
File.open(lock/"brew") do |owner|
  abort "Conflicting Cask installation. Check the prior transaction." unless
    owner.flock(File::LOCK_EX | File::LOCK_NB) && (lock/"pending").file?
  tx, prior, old_sha, target, new_sha = owner.read.split
  abort "Unexpected transaction. Reopen Kaeru Settings." unless ARGV.length == 3 && ARGV[0] == tx
  inputs = [["prior", prior, old_sha, ARGV[1]], ["target", target, new_sha, ARGV[2]]]
  old, candidate = inputs.map do |side, version, sha, expected|
    content = (stage/side/"kaeru-ime.rb").binread
    # Do not evaluate a mutable tap file or reload a locally installed Ruby recipe.
    abort "Cask changed. Check the signed release." unless
      Digest::SHA256.hexdigest(content) == expected &&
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
  ENV["KAERU_BREW_TRANSACTION"] = tx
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
