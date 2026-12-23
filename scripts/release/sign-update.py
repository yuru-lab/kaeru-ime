"""Sign the final release index on the publisher and verify it against the build pin."""
import os
from pathlib import Path
import re
import subprocess
import tempfile

key = os.environ.pop("KAERU_UPDATE_SIGNING_KEY", "")
pin = os.environ.get("KAERU_UPDATE_PUBLIC_KEY", "")
if not key or not re.fullmatch("[0-9a-f]{64}", pin):
    raise SystemExit("Missing signing key or invalid Ed25519 pin. Check the release secret and workflow.")

index = Path("update-assets/update-index.json")
# RFC 8410 SubjectPublicKeyInfo for a raw Ed25519 public key.
public = bytes.fromhex("302a300506032b6570032100" + pin)
cmd = ["openssl", "pkeyutl", "-rawin", "-inkey", "/dev/stdin", "-in", index]
try:
    signature = subprocess.check_output([*cmd, "-sign"], input=key.encode())
    with tempfile.NamedTemporaryFile() as temp:
        temp.write(signature)
        temp.flush()
        subprocess.run([*cmd, "-verify", "-pubin", "-keyform", "DER", "-sigfile", temp.name],
                       input=public, check=True)
except subprocess.CalledProcessError:
    raise SystemExit("Update signing or verification failed. Check the Ed25519 secret and build pin.")

with index.with_suffix(".sig").open("xb") as output:
    output.write(signature)
