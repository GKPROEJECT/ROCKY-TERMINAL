#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
pkgver="$(sed -n 's/^version = "\(.*\)"/\1/p' "${repo_root}/Cargo.toml" | head -n1)"
pkgrel="$(sed -n 's/^pkgrel=\([0-9][0-9]*\)$/\1/p' "${repo_root}/packaging/PKGBUILD" | head -n1)"
if [[ -z "${pkgver}" || -z "${pkgrel}" ]]; then
  printf 'Could not read Cargo version or Arch package release.\n' >&2
  exit 1
fi

build_dir="$(mktemp -d "${TMPDIR:-/tmp}/rocky-package.XXXXXX")"
trap 'rm -rf -- "$build_dir"' EXIT

tar -czf "${build_dir}/rocky-${pkgver}.tar.gz" \
  -C "${repo_root}" Cargo.toml Cargo.lock src data docs README.md
cp "${repo_root}/packaging/PKGBUILD" "${build_dir}/PKGBUILD"

(
  cd "${build_dir}"
  makepkg --force --noconfirm
)

package="${build_dir}/rocky-${pkgver}-${pkgrel}-x86_64.pkg.tar.zst"
if [[ ! -f "${package}" ]]; then
  printf 'makepkg did not produce the expected package: %s\n' "${package}" >&2
  exit 1
fi

pacman -Qp --info "${package}" >/dev/null
for entry in \
  usr/bin/rocky \
  usr/share/applications/rocky.desktop \
  usr/share/icons/hicolor/scalable/apps/rocky.svg \
  usr/share/doc/rocky/README.md \
  usr/share/doc/rocky/typography.md \
  usr/share/rocky/shell-integration/rocky.bash; do
  if ! bsdtar -tf "${package}" | grep -Fx "${entry}" >/dev/null; then
    printf 'Package is missing required path: %s\n' "${entry}" >&2
    exit 1
  fi
done

mkdir -p "${repo_root}/dist"
install -m 0644 "${package}" "${repo_root}/dist/"
printf 'Package created: %s\n' "${repo_root}/dist/$(basename "${package}")"
