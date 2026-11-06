#!/usr/bin/env bash
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
WORK="$ROOT/.experiments/mozc"
REV=c4ed4683fb400b240e81d0a3895d024e3e21325e
SRC="$WORK/mozc-$REV/src"
mkdir -p "$WORK" "$WORK/build-home/.config"
if [[ ! -f "$WORK/source.tar.gz" ]]; then
  curl -fL "https://github.com/google/mozc/archive/$REV.tar.gz" -o "$WORK/source.tar.gz"
fi
echo "6f61eb2d022cbd2d9146bcc2838e77b2c6e68dae2e91c75ffe71c316441c5e0d  $WORK/source.tar.gz" | sha256sum -c -
[[ -d "$SRC" ]] || tar -xzf "$WORK/source.tar.gz" -C "$WORK"
if [[ ! -f "$WORK/bazel" ]]; then
  curl -fL https://github.com/bazelbuild/bazel/releases/download/9.0.2/bazel-9.0.2-linux-x86_64 -o "$WORK/bazel"
fi
echo "422e7a1690b76d7e615c29091d3aca28d0bd3a93fe3c93cbefb8f72d774926d5  $WORK/bazel" | sha256sum -c -
chmod +x "$WORK/bazel"
mkdir -p "$SRC/candidate_bridge" "$WORK/profile"
cp "$ROOT/native/mozc_bridge/"{candidate_bridge.cc,BUILD.bazel} "$SRC/candidate_bridge/"
if [[ -f "$ROOT/native/mozc_bridge/MODULE.bazel.lock" ]]; then
  cp "$ROOT/native/mozc_bridge/MODULE.bazel.lock" "$SRC/MODULE.bazel.lock"
fi
cd "$SRC"
JVM=()
# Reuse this host's already-trusted certificate store, never disable TLS checking.
[[ ! -f /etc/ssl/certs/java/cacerts ]] || JVM+=(--host_jvm_args=-Djavax.net.ssl.trustStore=/etc/ssl/certs/java/cacerts)
"$WORK/bazel" --batch "${JVM[@]}" --output_user_root="$WORK/bazel-cache" build \
  --action_env="HOME=$WORK/build-home" --action_env="XDG_CONFIG_HOME=$WORK/build-home/.config" \
  --jobs="${JOBS:-4}" --spawn_strategy=local --genrule_strategy=local --config=release_build \
  //candidate_bridge:mozc_candidate_bridge //data_manager/oss:mozc.data 2>&1 | tee "$WORK/build.log"
mkdir -p "$WORK/bin"
install -m 755 bazel-bin/candidate_bridge/mozc_candidate_bridge "$WORK/bin/mozc_candidate_bridge"
install -m 644 bazel-bin/data_manager/oss/mozc.data "$WORK/bin/mozc.data"
sha256sum "$WORK/bin/"* > "$WORK/binary-sha256.txt"
