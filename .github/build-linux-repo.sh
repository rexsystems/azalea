#!/usr/bin/env bash
# Builds signed apt and rpm repositories from one release's packages.
#
# Usage: build-linux-repo.sh <folder with the .deb and .rpm files> <output folder>
#
# Env:
#   BASE_URL     where the output folder is served, without a trailing slash
#   GPG_KEY_ID   fingerprint of the signing key, already in the gpg keyring
#
# Needs apt-utils, createrepo-c, rpm and gnupg.
set -euo pipefail

SRC=$(realpath "$1")
OUT=$2
: "${BASE_URL:?}" "${GPG_KEY_ID:?}"

die() { echo "::error::$*" >&2; exit 1; }
sign() { gpg --batch --yes --local-user "$GPG_KEY_ID" --digest-algo SHA512 "$@"; }

[ ! -e "$OUT" ] || die "$OUT already exists"
mkdir -p "$OUT/apt/pool" "$OUT/rpm"
OUT=$(realpath "$OUT")

# --- packages: exactly one per format and architecture, all one version ---
# `+` means a space in some S3 URLs, so it is left out of the file names. The
# version inside the package keeps it.
VERSION=
check() { # <file> <name> <version>
  [ "$2" = azalea ] || die "$1 is the package '$2', expected azalea"
  [ "${VERSION:=$3}" = "$3" ] || die "$1 has version $3, the others have $VERSION"
}

shopt -s nullglob
for arch in amd64 arm64; do
  found=("$SRC"/*_"$arch".deb)
  [ ${#found[@]} -eq 1 ] || die "${#found[@]} .deb files for $arch, expected 1"
  deb=${found[0]}
  check "$deb" "$(dpkg-deb -f "$deb" Package)" "$(dpkg-deb -f "$deb" Version)"
  [ "$(dpkg-deb -f "$deb" Architecture)" = "$arch" ] || die "$deb is not for $arch"
  cp "$deb" "$OUT/apt/pool/azalea_${VERSION//+/.}_$arch.deb"
done
for arch in x86_64 aarch64; do
  found=("$SRC"/*."$arch".rpm)
  [ ${#found[@]} -eq 1 ] || die "${#found[@]} .rpm files for $arch, expected 1"
  rpm=${found[0]}
  read -r name version release rpm_arch < <(rpm -qp --qf '%{NAME} %{VERSION} %{RELEASE} %{ARCH}\n' "$rpm")
  check "$rpm" "$name" "$version"
  [ "$rpm_arch" = "$arch" ] || die "$rpm is not for $arch"
  mkdir -p "$OUT/rpm/$arch"
  cp "$rpm" "$OUT/rpm/$arch/azalea-${VERSION//+/.}-$release.$arch.rpm"
done

gpg --batch --armor --export "$GPG_KEY_ID" > "$OUT/apt/azalea.asc"
[ -s "$OUT/apt/azalea.asc" ] || die "No public key for $GPG_KEY_ID"
cp "$OUT/apt/azalea.asc" "$OUT/rpm/azalea.asc"

# --- apt ---
cd "$OUT/apt"
DIST=dists/stable
# i386 stays empty: without it apt prints a notice on every update on PCs that
# also have 32-bit packages (Steam, Wine).
for arch in amd64 arm64 i386; do
  dir=$DIST/main/binary-$arch
  mkdir -p "$dir"
  apt-ftparchive --arch "$arch" packages pool > "$dir/Packages"
  gzip -9nk "$dir/Packages"
done
RELEASE=$(mktemp)
{
  echo "Acquire-By-Hash: yes"
  apt-ftparchive \
    -o APT::FTPArchive::Release::Origin=Azalea \
    -o APT::FTPArchive::Release::Label=Azalea \
    -o APT::FTPArchive::Release::Suite=stable \
    -o APT::FTPArchive::Release::Codename=stable \
    -o APT::FTPArchive::Release::Components=main \
    -o "APT::FTPArchive::Release::Architectures=amd64 arm64 i386" \
    release "$DIST"
} > "$RELEASE"
install -m 644 "$RELEASE" "$DIST/Release"
rm "$RELEASE"
# apt asks for indexes by hash, so an update that runs during an upload never
# mixes the old Release file with the new Packages.
for dir in "$DIST"/main/binary-*; do
  mkdir -p "$dir/by-hash/SHA256" "$dir/by-hash/SHA512"
  for file in "$dir/Packages" "$dir/Packages.gz"; do
    cp "$file" "$dir/by-hash/SHA256/$(sha256sum "$file" | cut -d' ' -f1)"
    cp "$file" "$dir/by-hash/SHA512/$(sha512sum "$file" | cut -d' ' -f1)"
  done
done
sign --clearsign -o "$DIST/InRelease" "$DIST/Release"
sign --armor --detach-sign -o "$DIST/Release.gpg" "$DIST/Release"
cat > azalea.sources <<EOF
Types: deb
URIs: $BASE_URL/apt
Suites: stable
Components: main
Signed-By: /usr/share/keyrings/azalea.asc
EOF

# --- rpm ---
cd "$OUT/rpm"
# Ubuntu's rpm looks for gpg under a name that Ubuntu does not install.
rpmsign --define "_gpg_name $GPG_KEY_ID" --define "__gpg $(command -v gpg)" \
  --addsign ./*/*.rpm > /dev/null
# rpm reports an unsigned package as fine too, so look for the signature.
KEYS=$(mktemp -d)
rpm --dbpath "$KEYS" --import azalea.asc
for rpm in ./*/*.rpm; do
  result=$(rpmkeys --dbpath "$KEYS" --checksig "$rpm") || die "$result"
  [[ $result == *"signatures OK"* ]] || die "$rpm is not signed: $result"
done
rm -r "$KEYS"
for arch in x86_64 aarch64; do
  createrepo_c --quiet "$arch"
  sign --armor --detach-sign "$arch/repodata/repomd.xml"
done
# dnf keeps metadata for two days by default; new releases should show up now.
cat > azalea.repo <<EOF
[azalea]
name=Azalea
baseurl=$BASE_URL/rpm/\$basearch
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=$BASE_URL/rpm/azalea.asc
metadata_expire=60
EOF

echo "Built the apt and rpm repositories for azalea $VERSION"
