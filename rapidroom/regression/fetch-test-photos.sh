#!/usr/bin/env bash
# Download RapidRoom's own CC0 test photos (github.com/RapidRoom/test-photos,
# release v2) and verify each file against the SHA-256 pinned in this repo.
#
#   rapidroom/regression/fetch-test-photos.sh                      # all 57 raws (about 2.2 GB)
#   rapidroom/regression/fetch-test-photos.sh 'japan-a7c2-hdr01-*' japan-rx100m7-sky-01
#   rapidroom/regression/fetch-test-photos.sh --list               # print the ids and exit
#
# Arguments are ids or shell globs over ids (file names without .ARW).
# Files go to $RAPIDROOM_TEST_PHOTOS, default ~/.cache/rapidroom-test-photos/v2.
# Files already present with the right hash are not downloaded again.
# A file with a wrong hash is deleted, and the script exits non-zero.
# Per-file details (camera, lens, settings, category, HDR sets) are in the
# repo's manifest.json.
# Exit status: 0 all files verified, 1 a download or hash check failed,
# 2 bad usage or no id matches.
set -euo pipefail

TAG=v2
BASE="https://github.com/RapidRoom/test-photos/releases/download/$TAG"
SUMS="$(cd "$(dirname "$0")" && pwd)/test-photos-$TAG.sha256"

if command -v sha256sum >/dev/null; then
  hash_of() { sha256sum "$1" | cut -d' ' -f1; }
else
  hash_of() { shasum -a 256 "$1" | cut -d' ' -f1; }
fi

case "${1:-}" in
  --list) sed 's/^[0-9a-f]*  //; s/\.ARW$//' "$SUMS"; exit 0 ;;
  -h|--help) sed -n '2,/^set -/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
  -*) echo "unknown option: $1 (try --help)" >&2; exit 2 ;;
esac
command -v curl >/dev/null || { echo "curl is required" >&2; exit 2; }
DIR="${RAPIDROOM_TEST_PHOTOS:-${HOME:?set HOME or RAPIDROOM_TEST_PHOTOS}/.cache/rapidroom-test-photos/$TAG}"

wanted() {
  local id=$1 pat
  [ "${#PATTERNS[@]}" -eq 0 ] && return 0
  for pat in ${PATTERNS[@]+"${PATTERNS[@]}"}; do
    # shellcheck disable=SC2053  # glob match is intended
    [[ $id == $pat ]] && return 0
  done
  return 1
}

PATTERNS=("$@")
mkdir -p "$DIR"
part=
trap '[ -z "$part" ] || rm -f "$part"' EXIT
ok=0 bad=0 matched=0
while read -r sum file || [ -n "${sum:-}" ]; do
  file=${file%$'\r'}
  id=${file%.ARW}
  wanted "$id" || continue
  matched=$((matched + 1))
  dest="$DIR/$file"
  if [ -f "$dest" ]; then
    if [ "$(hash_of "$dest")" = "$sum" ]; then
      echo "ok   $id (cached)"; ok=$((ok + 1)); continue
    fi
    echo "warn $id (cached file has the wrong hash, deleted)"; rm -f "$dest"
  fi
  part="$dest.part"
  if ! curl -sSL --fail --retry 3 --connect-timeout 30 --speed-limit 1024 --speed-time 60 \
       --proto '=https' --proto-redir '=https' -o "$part" "$BASE/$file"; then
    echo "FAIL $id (download)"; rm -f "$part"; part=; bad=$((bad + 1)); continue
  fi
  if [ "$(hash_of "$part")" = "$sum" ]; then
    mv "$part" "$dest"; part=; echo "ok   $id"; ok=$((ok + 1))
  else
    echo "BAD  $id (sha256 mismatch, download deleted)"; rm -f "$part"; part=; bad=$((bad + 1))
  fi
done < "$SUMS"

if [ "$matched" -eq 0 ]; then
  echo "no test photo matches: $*" >&2; exit 2
fi
echo "$ok ok, $bad failed, in $DIR"
[ "$bad" -eq 0 ]
