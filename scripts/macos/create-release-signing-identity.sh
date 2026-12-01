#!/usr/bin/env bash
# Creates the self-signed code-signing identity used to sign every macOS release.
#
# macOS TCC (Accessibility) identifies an app by the designated requirement of its
# code signature. Signing every release with this one certificate keeps that
# requirement stable, so the Accessibility grant survives app updates without an
# Apple Developer ID. See docs/macos/README.md.
#
# Runs anywhere OpenSSL 3 is available (Linux, macOS, Git Bash on Windows).
# Usage: scripts/macos/create-release-signing-identity.sh <output-dir-outside-repo>
set -euo pipefail

readonly COMMON_NAME="AirSlate PC Server Release Signing"
readonly VALIDITY_DAYS=7300

if [ "$#" -ne 1 ]; then
  echo "usage: $0 <output-dir-outside-repo>" >&2
  exit 2
fi

repo_root="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
public_cert="$repo_root/assets/macos/release-signing.pem"

if [ -e "$public_cert" ]; then
  echo "error: $public_cert already exists; the release identity must not change" >&2
  echo "       (replacing it forces every macOS user to grant Accessibility again)" >&2
  exit 1
fi

if [ -e "$1" ]; then
  echo "error: $1 already exists; pass a new directory" >&2
  exit 1
fi
mkdir -p "$1"
out_dir="$(cd "$1" && pwd -P)"
case "$out_dir/" in
  "$(cd "$repo_root" && pwd -P)"/*)
    rmdir "$out_dir"
    echo "error: output directory must be outside the repository (it receives the private key)" >&2
    exit 1
    ;;
esac

case "$(openssl version)" in
  "OpenSSL 3."*) ;;
  *)
    echo "error: OpenSSL 3 is required, found: $(openssl version)" >&2
    exit 1
    ;;
esac

umask 077
cat > "$out_dir/openssl.cnf" <<EOF
[req]
prompt = no
distinguished_name = dn
x509_extensions = ext

[dn]
CN = $COMMON_NAME
O = AirSlate

[ext]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
subjectKeyIdentifier = hash
EOF

openssl req -x509 -newkey rsa:3072 -nodes -sha256 -days "$VALIDITY_DAYS" \
  -config "$out_dir/openssl.cnf" \
  -keyout "$out_dir/release-signing.key" \
  -out "$out_dir/release-signing.pem"

openssl rand -base64 24 | tr -d '\n' > "$out_dir/p12-password.txt"

# PBE-SHA1-3DES with a SHA-1 MAC is the PKCS#12 profile `security import` on macOS
# accepts; it is served by the OpenSSL 3 default provider (no legacy provider needed).
openssl pkcs12 -export \
  -name "$COMMON_NAME" \
  -inkey "$out_dir/release-signing.key" \
  -in "$out_dir/release-signing.pem" \
  -keypbe PBE-SHA1-3DES -certpbe PBE-SHA1-3DES -macalg sha1 \
  -passout "file:$out_dir/p12-password.txt" \
  -out "$out_dir/release-signing.p12"

openssl base64 -A -in "$out_dir/release-signing.p12" -out "$out_dir/release-signing.p12.base64"
rm "$out_dir/release-signing.key" "$out_dir/openssl.cnf"

cp "$out_dir/release-signing.pem" "$public_cert"
fingerprint="$(openssl x509 -in "$public_cert" -noout -fingerprint -sha1 | sed 's/^.*=//; s/://g')"

cat <<EOF

Created macOS release signing identity "$COMMON_NAME"
  SHA-1 fingerprint: $fingerprint
  public certificate (commit this): $public_cert
  private identity (keep secret, back up offline): $out_dir

Next steps:
  gh secret set MACOS_SIGNING_P12 < "$out_dir/release-signing.p12.base64"
  gh secret set MACOS_SIGNING_P12_PASSWORD < "$out_dir/p12-password.txt"
  git add assets/macos/release-signing.pem
EOF
