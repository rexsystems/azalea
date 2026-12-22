#!/usr/bin/env bash
# Uploads the output of build-linux-repo.sh to R2.
#
# Usage: upload-linux-repo.sh <folder>
#
# Env: R2_BUCKET, R2_ENDPOINT, AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY
#
# Packages go first and the signed indexes last, so nobody is offered a file
# that is not there yet. Packages of earlier releases stay for KEEP_DAYS, for
# people whose apt or dnf still has the previous index.
set -euo pipefail
cd "$1"
: "${R2_BUCKET:?}" "${R2_ENDPOINT:?}"
KEEP_DAYS=${KEEP_DAYS:-14}

s3() {
  local attempt
  for attempt in 1 2 3 4; do
    aws s3 "$@" --endpoint-url "$R2_ENDPOINT" --cli-read-timeout 300 --only-show-errors && return
    [ "$attempt" -lt 4 ] || break
    echo "R2 upload attempt $attempt failed; retrying in $((attempt * 10))s"
    sleep $((attempt * 10))
  done
  echo "::error::R2 upload failed"
  return 1
}
upload() { # <cache seconds> <aws filters...>
  local age=$1
  shift
  s3 cp . "s3://$R2_BUCKET/" --recursive --cache-control "public, max-age=$age" --exclude '*' "$@"
}

upload 300 --include 'apt/pool/*' --include 'rpm/*.rpm'
upload 300 --include 'apt/dists/*/by-hash/*' --include 'rpm/*/repodata/*' --exclude '*/repomd.xml*'
upload 0 --include 'apt/dists/*' --exclude '*/by-hash/*' --exclude '*Release*' \
  --include 'apt/azalea.*' --include 'rpm/azalea.*'
upload 0 --include 'apt/dists/*Release*' --include 'rpm/*/repodata/repomd.xml*'

# --- drop what earlier releases left behind ---
cutoff=$(date -u -d "$KEEP_DAYS days ago" +%Y-%m-%dT%H:%M:%S)
for prefix in apt/ rpm/; do
  aws s3api list-objects-v2 --bucket "$R2_BUCKET" --prefix "$prefix" \
    --endpoint-url "$R2_ENDPOINT" --output text \
    --query "Contents[?LastModified<'$cutoff'].[Key]" |
    while read -r key; do
      if [ "$key" = None ] || [ -e "$key" ]; then continue; fi
      echo "Deleting old $key"
      aws s3 rm "s3://$R2_BUCKET/$key" --endpoint-url "$R2_ENDPOINT" --only-show-errors
    done
done
