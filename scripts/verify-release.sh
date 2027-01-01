#!/usr/bin/env bash
# Checks that a published release is complete and usable: tag, GitHub release, npm packages, attestations of the CLI
# archive and the Node addon, and the binary.
# Usage: scripts/verify-release.sh <version>   (for example 0.4.0)
set -uo pipefail

version="${1:?usage: verify-release.sh <version>}"
root="$(cd "$(dirname "$0")/.." && pwd)"
config="$root/callisto.toml"

# Releases go to origin's GitHub repository.
repo="$(git -C "$root" remote get-url origin | sed -E 's#^(https://github\.com/|git@github\.com:)##; s#\.git$##')"
template="$(sed -n 's/^tag-template = "\(.*\)"/\1/p' "$config")"
expected_assets="$(sed -n 's/^targets = \[\(.*\)\]/\1/p' "$config" | tr ',' '\n' | grep -c .)"
for value in "$repo" "$template"; do
  [[ -n "$value" ]] || { echo "FAIL: could not read the origin repository or the tag-template from callisto.toml"; exit 2; }
done
tag="${template//\{version\}/$version}"
crate="${template%%@*}"

failed=0
check() { # description, then a command that succeeds when the check holds
  local what="$1"; shift
  if "$@" > /dev/null 2>&1; then echo "ok    $what"; else echo "FAIL  $what"; failed=1; fi
}

check "tag $tag exists on origin" git -C "$root" ls-remote --exit-code --tags origin "refs/tags/$tag"

release_json="$(gh release view "$tag" --repo "$repo" --json isDraft,isPrerelease,assets 2> /dev/null || true)"
check "GitHub release is published, not a draft or prerelease" \
  jq -e '.isDraft == false and .isPrerelease == false' <<< "$release_json"
check "GitHub release has $expected_assets assets" \
  jq -e --argjson n "$expected_assets" '(.assets | length) == $n' <<< "$release_json"

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) target="aarch64-apple-darwin" platform="darwin-arm64" ;;
  Darwin-x86_64) target="x86_64-apple-darwin" platform="darwin-x64" ;;
  Linux-aarch64) target="aarch64-unknown-linux-gnu" platform="linux-arm64-gnu" ;;
  Linux-x86_64) target="x86_64-unknown-linux-gnu" platform="linux-x64-gnu" ;;
  *) target="" platform="" ;;
esac
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
asset="$crate-$target.tar.gz"
if [[ -z "$target" ]] || ! jq -e --arg a "$asset" '.assets[] | select(.name == $a)' <<< "$release_json" > /dev/null 2>&1; then
  echo "SKIP  no release asset for this host ($(uname -s)-$(uname -m)): attestation and binary not checked"
else
  if gh release download "$tag" --repo "$repo" --pattern "$asset" --dir "$work" > /dev/null 2>&1; then
    check "attestation verifies for $asset" gh attestation verify "$work/$asset" --repo "$repo"
    tar -xzf "$work/$asset" -C "$work"
    check "binary reports version $version" test "$("$work/$crate" --version 2> /dev/null)" = "$crate $version"
    mkdir -p "$work/fixture/src"
    printf 'export function verifyReleaseNeedle() {\n  return 1;\n}\n' > "$work/fixture/src/a.ts"
    check "binary generates and verifies a barrel in a fresh fixture" \
      bash -c "'$work/$crate' --cwd '$work/fixture' && '$work/$crate' verify --cwd '$work/fixture' && grep -q verifyReleaseNeedle '$work/fixture/src/index.ts'"
  else
    echo "FAIL  could not download $asset"; failed=1
  fi
fi

# The release attests each `.node` addon before it is packed into its platform package, so the packed file must verify.
addon_pkg="@orin-dx/firkin-$platform"
addon="firkin_napi.$platform.node"
if [[ -z "$platform" ]]; then
  echo "SKIP  no Node addon for this host ($(uname -s)-$(uname -m)): addon attestation not checked"
elif (cd "$work" && npm pack "${addon_pkg}@${version}" > /dev/null 2>&1) && mkdir -p "$work/addon" &&
  tar -xzf "$work"/orin-dx-firkin-"$platform"-"$version".tgz -C "$work/addon" 2> /dev/null; then
  check "attestation verifies for $addon in ${addon_pkg}@${version}" \
    gh attestation verify "$work/addon/package/$addon" --repo "$repo"
else
  echo "FAIL  could not download ${addon_pkg}@${version}"; failed=1
fi

product="$(sed -n 's/^product-package = "cargo\/\(.*\)"/\1/p' "$config")"
check "crate ${product}@${version} is published on crates.io" cargo info --registry crates-io "${product}@${version}"

for pkg in \
  "@orin-dx/firkin" \
  "@orin-dx/firkin-darwin-arm64" \
  "@orin-dx/firkin-darwin-x64" \
  "@orin-dx/firkin-linux-arm64-gnu" \
  "@orin-dx/firkin-linux-x64-gnu"; do
  check "npm package ${pkg}@${version} is published" \
    bash -c "test \"\$(npm view '${pkg}@${version}' version 2>/dev/null)\" = '${version}'"
  check "npm package ${pkg}@${version} carries provenance attestation" \
    bash -c "npm view '${pkg}@${version}' dist.attestations --json 2>/dev/null | jq -e '.provenance.predicateType != null'"
done

exit "$failed"
