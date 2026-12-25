# Release verification

The Release workflow owns one build and test job per OS. Each job checks the
files from this run. The JSONL client owns one child per suite and temporary
configuration, the engine owns each conversion, and the publisher consumes
only the artifacts from successful jobs.

```
Dispatch → Build → Install or extract → Check basic functions → Measure → Pass
             ↘             ↓                   ↓                 ↙
                                  Fail
Pass on all three platforms → Verify release files → Sign and verify → Publish
```

| State | Event and guard | Next | Work and cleanup |
|---|---|---|---|
| Dispatch | Manual run with a version and dictionary URL | Build | Start independent Linux, Windows and macOS jobs |
| Build | macOS app built | Build | Load the certificate from Actions secrets into a temporary keychain, sign, [notarize and staple](../../scripts/release/notarize-macos.sh). Remove the keychain, also on failure |
| Build | Package created | Install or extract | Use a clean location and the distributed files |
| Install or extract | Required files present | Check basic functions | Start the packaged engine with the release model |
| Check basic functions | Ready, known conversion, edits and direct typing succeed | Measure | Send fixed test inputs in independent contexts |
| Measure | All samples received and limits met | Pass | Finish the child and save the report |
| Any active check | Missing input, timeout, failed assertion, unexpected exit or missing evidence | Fail | Stop the child, retain diagnostics, block publication |
| Pass | All three jobs successful, `publish` on for upstream main, owner dispatched and triggered the run | Verify release files | Collect the three sets of artifacts |
| Pass | `publish` off, wrong repository/ref or non-owner dispatch or rerun | End | Keep the workflow artifacts. Do not create a release |
| Verify release files | All reports, files and checksums match | Sign and verify | Generate the Cask and index from these packages |
| Sign and verify | Ed25519 signature verifies under the key pinned at build time | Publish | Create a new release with the packages, checksums, Cask, index and signature |
| Verify release files or Sign and verify | Any failure | Fail | Do not create a release |

## Invariants and evidence

- No averaging across platforms. No quality score can override a failed required check.
- With `KAERU_RELEASE_METRICS=1`, each engine conversion starts with fresh counters.
  Completion writes one `KAERU_METRIC` JSON record to stderr for the test client.
  It reports intent, elapsed and budget milliseconds, deadline and inference failures,
  successful decode calls, neural candidate presence, top source and completion status.
  It records total and maximum elapsed milliseconds in backend decode calls (including
  failed calls) and the smallest CPU team requested for CPU-only decoding. These
  times exclude model lock waits, the typing gate and work outside the backend.
  The first prompt also reports its token count and the number reused from KV.
  Later rescoring calls do not contribute to those two counts.
  Outside the conversion pipeline, inference errors and expired deadlines (including
  prediction and continuation decoding) emit an additional failure record. These
  records contain no typed text. Ordinary sessions keep the failure counters for
  automatic searches to prevent reuse of incomplete results, and emit no records.
- The client measures key response independently of the engine deadline. It never retries a
  failed conversion to improve the result. A rerun starts a new job.
- Protocol checks cannot establish that a desktop application accepts the committed text.

## Checks on each platform

- Release requires the Cargo package version and the reference dictionary URL. The
  [baseline](../../scripts/release/quality-baseline.json) pins SHA-256 for that
  archive, the Kaeru Large model and the [100 cases](../../scripts/release/quality-cases.md).
- Keep app versions, installer defaults and IBus output aligned with Cargo.
  A source version bump does not publish a release. If the latest deb tag
  cannot be resolved, stop and ask for a published tag or a retry.
- On disposable runners install the Debian package, the macOS archive using its
  installer, and Windows Setup. Test the installed components through IBus, the Swift
  bridge and the Windows server pipe respectively. Check the macOS signature,
  notarization ticket, Gatekeeper assessment and minimum deployment version, and the
  Windows TSF DLL registration. The Linux tarball and Windows
  ZIP each have a separate exact conversion and inference check.
- On Linux, run the installed engine and IBus tests in separate disposable D-Bus
  sessions with an unlocked [test keyring](../../scripts/release/with-test-keyring.sh).
  On the disposable macOS runner, set a temporary unlocked keychain as the default
  for the tests. Encrypted learning requires a working OS key store on both hosts.
- [The test client](../../scripts/release_quality.py) starts a clean process for
  `kyouhaiitenki` → Space → Enter → `今日はいい天気`. A separate editing session tests
  Backspace, Escape, direct English passthrough, return to kana, and consecutive Tab
  commits using a registered phrase and a longer entry extending its reading and
  spelling. The second Tab commits only the suffix. Neither session contributes
  to the score.
- A third process performs 100 consecutive Space/Enter conversions. The first 10
  must repeat the exact phrase with neural evidence. The other 90 contribute to
  the score. All use the IBus private hint to exclude in-memory session hints
  and learned answers. Ten more examples test predictions in normal input contexts
  because private input suppresses predictions. Each case has its own context.
- The main process must report 100 explicit searches (`full`) and ten background
  searches (`prepared`). Both run the same conversion pipeline. Reusing a search
  on Space emits no second search record. Each search must have a successful decode, no inference
  errors and no exceeded deadline. Missing records, an unexpected commit or a
  nonzero exit block publication. The 95th percentile of character response must
  be at most 50 ms. For Space on scored inputs of up to 24 keys it is 500 ms.
  Measure wall time from sending the key to receiving its reply, excluding startup.
- Each build saves its JSON report even on a failed measurement. If installation fails
  before measurement, consult the job log. The publishing job requires successful
  jobs and matching reports for the same revision. It checks the case identities,
  ranks, limits and five archives/installers with SHA-256 sidecars before publishing.
  Reports are workflow artifacts and stay out of the public release.

## Reproduction

Run `python3 -m unittest discover -s tests -p 'test_release*.py'` for the policy tests.
For a built macOS application with its library and dictionary, run

```sh
KAERU_MODEL=/path/to/kaeru-large-Q5_K_M.gguf python3 scripts/release_quality.py \
  --report quality-macos.json -- dist/KaeruIME.app/Contents/MacOS/kaeru-macos-engine.sh
```

The [release workflow](../../.github/workflows/release.yml) supplies the corresponding
`ibus-stdio --user-config` commands for Windows and Linux. Running the quality client
alone does not install packages or publish anything.

## Why this shape

In [release run 49858770710](https://github.com/yuru-lab/kaeru-ime/actions/runs/49858770710)
the packaged macOS engine started but returned an incorrect conversion twice. An engine
can return dictionary candidates after a neural search stops. A successful process exit
or a weighted average alone would miss that regression.

The [CPU contention run](../BENCHMARKS.md#cpu-contention) returned a dictionary answer after just one successful decode. [Per-call timing](https://github.com/yuru-lab/kaeru-ime/blob/65c36422bbc79c5e2765700073441d8352106c55/crates/kaeru-engine/src/release_metrics.rs#L64-L83) separates time in the backend from the rest of the request.
