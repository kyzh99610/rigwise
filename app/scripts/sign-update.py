#!/usr/bin/env python3
"""Sign a RigWise installer for the app's own updater (updater.rs), in minisign format.

Runs in the release workflow's `sign` job, which alone can read the private key (GitHub environment
"release", v* tags only). Needs only the Python standard library and the OpenSSL command line tool.

  sign-update.py sign <key.pem> <public-key-file> <installer> <version>   writes <installer>.minisig
  sign-update.py public-key <key.pem>                                       prints the public key line

The private key is a PEM Ed25519 key (`openssl genpkey -algorithm ed25519`). The signature is a
standard prehashed minisign signature ("ED": Ed25519 over BLAKE2b-512 of the file), so anyone can
check a download with `minisign -Vm <installer> -P <public key>`. The trusted comment names the
file and version, and updater.rs requires exactly that text, so an older signed installer can't be
passed off as a newer version. The key id is the first 8 bytes of BLAKE2b-64 of the public key.
"""
import base64
import hashlib
import os
import subprocess
import sys
import tempfile


def openssl(*args, data=None):
    return subprocess.run(["openssl", *args], input=data, check=True, capture_output=True).stdout


def public_key(key):
    der = openssl("pkey", "-in", key, "-pubout", "-outform", "DER")
    if len(der) != 44:  # 12-byte Ed25519 SubjectPublicKeyInfo header + 32-byte key
        sys.exit("not an Ed25519 key")
    pk = der[-32:]
    key_id = hashlib.blake2b(pk, digest_size=8).digest()
    return key_id, pk, base64.b64encode(b"Ed" + key_id + pk).decode()


def ed25519_sign(key, message):
    with tempfile.TemporaryDirectory() as d:
        m, s = os.path.join(d, "m"), os.path.join(d, "s")
        with open(m, "wb") as f:
            f.write(message)
        openssl("pkeyutl", "-sign", "-inkey", key, "-rawin", "-in", m, "-out", s)
        with open(s, "rb") as f:
            sig = f.read()
    if len(sig) != 64:
        sys.exit("unexpected Ed25519 signature size")
    return sig


def file_hash(path):
    h = hashlib.blake2b(digest_size=64)
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.digest()


def trusted_comment(path, version):
    # updater.rs builds the same text: "file:RigWise_<v>_x64-setup.exe version:<v>"
    return f"file:{os.path.basename(path)} version:{version}"


def sign(key, pub_file, path, version):
    key_id, _, line = public_key(key)
    with open(pub_file, encoding="ascii") as f:
        expected = f.read().strip()
    if line != expected:
        sys.exit(f"the signing key does not match {pub_file}: clients would refuse this update")
    if os.path.basename(path) != f"RigWise_{version}_x64-setup.exe":
        sys.exit(f"unexpected installer name for version {version}: {path}")
    comment = trusted_comment(path, version)
    sig = ed25519_sign(key, file_hash(path))
    global_sig = ed25519_sign(key, sig + comment.encode())
    text = (
        "untrusted comment: RigWise update signature\n"
        f"{base64.b64encode(b'ED' + key_id + sig).decode()}\n"
        f"trusted comment: {comment}\n"
        f"{base64.b64encode(global_sig).decode()}\n"
    )
    with open(path + ".minisig", "w", encoding="ascii", newline="\n") as f:
        f.write(text)
    print(f"signed {os.path.basename(path)} ({comment})")


def main():
    if len(sys.argv) == 6 and sys.argv[1] == "sign":
        sign(*sys.argv[2:6])
    elif len(sys.argv) == 3 and sys.argv[1] == "public-key":
        print(public_key(sys.argv[2])[2])
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
