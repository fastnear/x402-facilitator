#!/bin/bash
# Gated rollout of a published release to the reference deployment, run from an
# operator workstation in a checkout of this repository:
#
#   X402_ROLLOUT_SSH=ubuntu@<host> deploy/rollout.sh vX.Y.Z [--check-only|--install-only]
#
# Phases, each stopping the rollout on the first failure:
#   1. admission   release assets, checksums, manifest source, provenance and
#                  CycloneDX attestations, installers and example applications
#                  byte-identical to the signed tag
#   2. capture     each demo's unpaid 402 before the upgrade
#   3. preflight   zero nonterminal settlements and failed units; a backup
#                  checkpoint whose dumps decode and reach S3
#   4. install     immutable release from the verified archive (skipped when
#                  already installed and reporting the version)
#   5. facilitators testnet, then Base, then mainnet: loopback readiness,
#                  NRestarts=0, release executable, zero nonterminal rows,
#                  public verifier, three readiness samples; after testnet a
#                  canary run with an authenticated /verify
#   6. merchants   packaged installer (runs the merchant checks), NEAR then
#                  Base, the RPC credential invariant, the live regression
#   7. demos       staged release copy, locked production dependencies without
#                  lifecycle scripts, runtime tests, atomic pointer swap, one
#                  restart at a time, unpaid 402 identical to the capture
#   8. validation  every workload on the release, readiness, the next canary
#
# --check-only runs phases 1 and 3 read-only (no backup, install, or restart).
# --install-only stops after backup and immutable installation. Apply reviewed
# migrations with that admin binary before running the normal rollout.
# The rollout creates no payment signature, credential, or broadcast. Previous
# immutable targets stay installed; the rollback command is printed on failure.
# Topology below is the reference deployment; edit it for another host.
set -euo pipefail

FACILITATORS=(
  "testnet 8403 x402_near_testnet https://test.x402.mikedotexe.com"
  "base 8405 x402_base https://base.x402.mikedotexe.com"
  "mainnet 8402 x402_near_mainnet https://x402.mikedotexe.com"
)
DEMOS=(
  "testnet https://x402-demo-test.mikedotexe.com"
  "base https://x402-demo-base.mikedotexe.com"
  "mainnet https://x402-demo.mikedotexe.com"
)
DATABASES="x402_near_mainnet x402_near_testnet x402_base"
REPOSITORY=${X402_ROLLOUT_REPOSITORY:-fastnear/x402-facilitator}

usage() {
  sed -n '2,6p' "$0" >&2
  exit 2
}
[ "$#" -ge 1 ] || usage
version=$1
check_only=0
install_only=0
[ "$#" -le 2 ] || usage
if [ "$#" = 2 ]; then
  case "$2" in
    --check-only) check_only=1 ;;
    --install-only) install_only=1 ;;
    *) usage ;;
  esac
fi
[[ "$version" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || usage
ssh_target=${X402_ROLLOUT_SSH:?set X402_ROLLOUT_SSH=user@host}
repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
archive="x402-near-facilitator-${version}-x86_64-unknown-linux-gnu.tar.gz"
started=$(date +%s)
phase_started=

log() { printf '[%s] %s\n' "$(date -u +%H:%M:%S)" "$*"; }
die() {
  log "ROLLOUT STOPPED: $*"
  if [ -n "${previous:-}" ]; then
    log "previous targets: $previous"
  fi
  exit 1
}
phase() {
  local now
  now=$(date +%s)
  [ -z "$phase_started" ] || log "  ($((now - phase_started))s)"
  phase_started=$now
  log "== $*"
}
remote() { ssh -o BatchMode=yes -o ConnectTimeout=15 "$ssh_target" "$@"; }

# ------------------------------------------------------------------ admission
phase "admission of $version"
git -C "$repo_root" fetch --quiet --tags origin
commit=$(git -C "$repo_root" rev-parse --verify --quiet "${version}^{commit}") || die "no tag $version"
git -C "$repo_root" verify-tag "$version" >/dev/null 2>&1 || die "tag $version does not verify locally"
release=$(gh release view "$version" -R "$REPOSITORY" --json isDraft,assets --jq '"\(.isDraft) \(.assets|length)"')
[ "$release" = "false 9" ] || die "release is not a published nine-asset release ($release)"
gh release download "$version" -R "$REPOSITORY" -D "$work/assets" >/dev/null
(cd "$work/assets" && for f in *.sha256; do shasum -a 256 -c "$f" >/dev/null || exit 1; done) || die "checksum mismatch"
[ "$(jq -r '.source.commit // empty' "$work/assets/release-manifest.json")" = "$commit" ] || die "manifest source is not the tag commit"
image=$(cat "$work/assets/x402-near-facilitator-${version}-oci.digest")
for subject in "$work/assets/$archive" "oci://$image"; do
  for predicate in https://slsa.dev/provenance/v1 https://cyclonedx.org/bom; do
    count=$(gh attestation verify "$subject" --repo "$REPOSITORY" \
      --signer-workflow "$REPOSITORY/.github/workflows/release.yml" \
      --source-ref "refs/tags/$version" --source-digest "$commit" \
      --predicate-type "$predicate" --format json 2>/dev/null | jq length) || count=0
    [ "${count:-0}" -ge 1 ] || die "attestation $predicate failed for $subject"
  done
done
mkdir -p "$work/extract" "$work/tag"
tar -xzf "$work/assets/$archive" -C "$work/extract"
top="$work/extract/${archive%.tar.gz}"
for f in deploy/install-release.sh deploy/promote-release.sh \
  deploy/merchant/install-release.sh deploy/merchant/promote-release.sh; do
  git -C "$repo_root" show "$version:$f" | cmp -s - "$top/$f" || die "$f differs from the signed tag"
done
git -C "$repo_root" archive "$version" examples/resource-server examples/merchant-api migrations | tar -x -C "$work/tag"
for app in resource-server merchant-api; do
  diff -rq "$work/tag/examples/$app" "$top/examples/$app" >/dev/null || die "examples/$app differs from the signed tag"
done
(cd "$top" && shasum -a 256 -c examples-assets.sha256 >/dev/null) || die "examples checksum manifest failed"
archive_sha=$(shasum -a 256 "$work/assets/$archive" | cut -c1-64)
installer_sha=$(shasum -a 256 "$top/deploy/install-release.sh" | cut -c1-64)
admin_sha=$(shasum -a 256 "$top/x402-near-admin" | cut -c1-64)
facilitator_sha=$(shasum -a 256 "$top/x402-near-facilitator" | cut -c1-64)
log "admitted: source ${commit:0:12}, archive $archive_sha, image ${image##*@}"

# ------------------------------------------------------------------ capture
if [ "$check_only" = 0 ] && [ "$install_only" = 0 ]; then
  phase "capture unpaid demo challenges"
  for demo in "${DEMOS[@]}"; do
    read -r name url <<<"$demo"
    curl -sS -D "$work/$name.pre.h" -o "$work/$name.pre.body" -X POST "$url/work" \
      -H 'Content-Type: application/json' --data '{"canary":"x402-rollout"}' --max-time 20 >/dev/null
    awk 'tolower($1)=="payment-required:"{print $2}' "$work/$name.pre.h" | tr -d '\r' | base64 -d | jq -S . >"$work/$name.pre.pr.json"
    jq -S . "$work/$name.pre.body" >"$work/$name.pre.body.json"
    [ -s "$work/$name.pre.pr.json" ] || die "could not capture the $name demo challenge"
  done
fi

# ------------------------------------------------------------------ preflight
phase "preflight"
previous=$(remote "for e in testnet base mainnet; do printf '%s=%s ' \$e \$(readlink /opt/x402-near-facilitator/current-\$e | sed 's#.*/##'); done")
remote "sudo bash -s -- $check_only $DATABASES" <<'EOF' || die "preflight failed"
set -euo pipefail
check_only=$1; shift
for db in "$@"; do
  n=$(sudo -u postgres psql -d "$db" -Atc "select count(*) from settlements where state not in ('succeeded','failed')")
  [ "$n" = 0 ] || { echo "$db has $n nonterminal settlements"; exit 1; }
done
[ "$(systemctl --failed --no-legend | wc -l)" = 0 ] || { echo "failed units present"; exit 1; }
echo "zero nonterminal settlements and failed units"
[ "$check_only" = 1 ] && exit 0
since=$(date -u +"%Y-%m-%d %H:%M:%S")
systemctl start x402-near-backup.service
decoded=0
for f in $(ls -t /var/backups/x402-near/*.dump | head -4); do pg_restore --file=/dev/null "$f" && decoded=$((decoded + 1)); done
pushed=$(journalctl -u x402-near-backup.service --since "$since" -o cat --no-pager | grep -c 'pushed .* to s3://' || true)
[ "$decoded" = 4 ] && [ "$pushed" = 4 ] || { echo "backup checkpoint incomplete ($decoded decoded, $pushed pushed)"; exit 1; }
echo "backup checkpoint $(ls -t /var/backups/x402-near/*.dump | head -1 | sed -E 's/.*-([0-9TZ]+)\.dump/\1/'): 4 dumps decode, 4 pushed"
EOF
log "previous targets: $previous"
if [ "$check_only" = 1 ]; then
  phase "check-only complete"
  exit 0
fi

# ------------------------------------------------------------------ install
phase "install"
upload=$(remote 'mktemp -d "$HOME/x402-rollout.XXXXXXXX"')
[[ "$upload" =~ ^/home/[A-Za-z0-9_-]+/x402-rollout\.[A-Za-z0-9]{8}$ ]] || die "unexpected upload path"
scp -q "$work/assets/$archive" "$work/assets/$archive.sha256" "$top/deploy/install-release.sh" "$ssh_target:$upload/"
remote "sudo bash -s -- $version $archive_sha $installer_sha $admin_sha $facilitator_sha $upload" <<'EOF' || die "install failed"
set -euo pipefail
version=$1; want_archive=$2; want_installer=$3
archive="x402-near-facilitator-${version}-x86_64-unknown-linux-gnu.tar.gz"
release=/opt/x402-near-facilitator/releases/$version
if [ -d "$release" ]; then
  echo "already installed"
else
  stage=$(mktemp -d /root/x402-install.XXXXXX); trap 'rm -rf "$stage"' EXIT
  install -m 0600 "$6/$archive" "$6/$archive.sha256" "$stage/"
  install -m 0700 "$6/install-release.sh" "$stage/"
  [ "$(sha256sum "$stage/$archive" | cut -c1-64)" = "$want_archive" ] || { echo "archive hash mismatch"; exit 1; }
  [ "$(sha256sum "$stage/install-release.sh" | cut -c1-64)" = "$want_installer" ] || { echo "installer hash mismatch"; exit 1; }
  (cd "$stage" && sh ./install-release.sh "$stage/$archive" "$stage/$archive.sha256" | tail -1)
fi
[ "$(sha256sum "$release/x402-near-admin" | cut -c1-64)" = "$4" ]
[ "$(sha256sum "$release/x402-near-facilitator" | cut -c1-64)" = "$5" ]
want="${version#v}"
[ "$("$release/x402-near-facilitator" --version)" = "x402-near-facilitator $want" ]
[ "$("$release/x402-near-admin" --version)" = "x402-near-admin $want" ]
echo "binaries report $want on the host"
EOF
remote "rm -rf -- '$upload'"
if [ "$install_only" = 1 ]; then
  phase "install-only complete, no promotion"
  exit 0
fi

# Compare the signed tag's SQL with the same checksums the service requires.
# Allow later migrations for binary rollback, but never switch any pointer
# with a required migration missing on even one instance.
phase "schema compatibility"
for db in $DATABASES; do
  applied=$(remote "sudo -u postgres psql -XAt -v ON_ERROR_STOP=1 -d $db -c \"SELECT version, encode(checksum, 'hex') FROM _sqlx_migrations WHERE success\"") || die "$db migration read failed"
  for migration in "$work/tag/migrations/"*.sql; do
    file=${migration##*/}
    [[ "$file" =~ ^([0-9]+)_.+\.sql$ ]] || die "unexpected migration filename"
    number=$((10#${BASH_REMATCH[1]}))
    digest=$(shasum -a 384 "$migration" | cut -c1-96)
    grep -Fqx "$number|$digest" <<<"$applied" || die "$db missing or incompatible $file"
  done
  log "  $db migrations verified"
done

# ------------------------------------------------------------------ facilitators
promote_facilitator() {
  local instance=$1 port=$2 database=$3
  remote "sudo bash -s -- $version $instance $port $database" <<'EOF'
set -euo pipefail
version=$1; instance=$2; port=$3; database=$4; unit=x402-near-facilitator@$instance
nonterminal() { sudo -u postgres psql -d "$database" -Atc "select count(*) from settlements where state not in ('succeeded','failed')"; }
[ "$(nonterminal)" = 0 ] || { echo "$database has nonterminal settlements"; exit 1; }
sh "/opt/x402-near-facilitator/releases/$version/deploy/promote-release.sh" "$instance" "$version" >/dev/null
systemctl restart "$unit"
for _ in $(seq 1 60); do
  sleep 2
  curl -fsS --max-time 5 "http://127.0.0.1:$port/readyz" 2>/dev/null | grep -q '"ready":true' && break
done
curl -fsS --max-time 5 "http://127.0.0.1:$port/readyz" | grep -q '"ready":true' || { echo "$instance not ready"; exit 1; }
[ "$(systemctl show -p NRestarts --value "$unit")" = 0 ] || { echo "$instance restarted"; exit 1; }
exe=$(readlink -f "/proc/$(systemctl show -p MainPID --value "$unit")/exe")
[ "$exe" = "/opt/x402-near-facilitator/releases/$version/x402-near-facilitator" ] || { echo "$instance runs $exe"; exit 1; }
[ "$(nonterminal)" = 0 ] || { echo "$database has nonterminal settlements after restart"; exit 1; }
echo "$instance ready on $version"
EOF
}
phase "facilitators"
for entry in "${FACILITATORS[@]}"; do
  read -r instance port database url <<<"$entry"
  promote_facilitator "$instance" "$port" "$database" || die "$instance promotion failed"
  bash "$repo_root/scripts/verify-deployment.sh" "$url" >/dev/null 2>&1 || die "$instance public verifier failed"
  for _ in 1 2 3; do
    sleep 5
    [ "$(curl -sS --max-time 8 -o /dev/null -w '%{http_code}' "$url/readyz")" = 200 ] || die "$instance readiness sample failed"
  done
  log "  $instance: verifier and three readiness samples passed"
  if [ "$instance" = testnet ]; then
    remote "sudo bash -s" <<'EOF' || die "testnet canary checkpoint failed"
set -euo pipefail
since=$(date -u +"%Y-%m-%d %H:%M:%S")
systemctl start x402-canary.service
[ "$(systemctl show -p Result --value x402-canary.service)" = success ]
journalctl -u x402-canary.service --since "$since" -o cat --no-pager | grep -q 'VerifyCanaryOk network=testnet value=1'
echo "canary success with authenticated testnet /verify"
EOF
  fi
done

# ------------------------------------------------------------------ merchants
phase "merchants"
remote "sudo bash -s -- $version" <<'EOF' || die "merchant rollout failed"
set -euo pipefail
version=$1
release=/opt/x402-near-facilitator/releases/$version/deploy/merchant
if [ -d "/opt/x402-merchant/releases/$version" ]; then
  echo "merchant $version already installed"
else
  (cd /root && sh "$release/install-release.sh" "$version" | grep -E '^# (pass|fail) |installed')
fi
for entry in near:4034 base:4035; do
  network=${entry%%:*}; port=${entry#*:}; unit=x402-merchant-api@$network
  sh "$release/promote-release.sh" "$network" "$version" >/dev/null
  systemctl restart "$unit"
  for _ in $(seq 1 30); do
    sleep 2
    curl -fsS --max-time 15 "http://127.0.0.1:$port/readyz" 2>/dev/null | grep -q '"ready":true' && break
  done
  curl -fsS --max-time 15 "http://127.0.0.1:$port/readyz" | grep -q '"ready":true' || { echo "merchant $network not ready"; exit 1; }
  pid=$(systemctl show -p MainPID --value "$unit")
  [ "$(readlink -f "/proc/$pid/cwd")" = "/opt/x402-merchant/releases/$version" ] || { echo "merchant $network not on $version"; exit 1; }
  if [ -e "/etc/systemd/system/$unit.service.d/rpc-credential.conf" ]; then
    tr '\0' '\n' <"/proc/$pid/environ" | grep -q '^RPC_URL_FILE=' || { echo "merchant $network lost RPC_URL_FILE"; exit 1; }
    ! tr '\0' '\n' <"/proc/$pid/environ" | grep -q '^RPC_URL=' || { echo "merchant $network exposes RPC_URL"; exit 1; }
  fi
  echo "merchant $network ready on $version"
done
EOF
[ -d "$repo_root/examples/merchant-api/node_modules" ] || npm --prefix "$repo_root/examples/merchant-api" ci --no-audit --no-fund >/dev/null
(cd "$repo_root/examples/merchant-api" && npm run -s regression | tail -1) || die "merchant regression failed"

# ------------------------------------------------------------------ demos
phase "demos"
remote "sudo bash -s -- $version" <<'EOF' || die "demo staging failed"
set -euo pipefail
version=$1
source=/opt/x402-near-facilitator/releases/$version/examples/resource-server
destination=/opt/x402-demo/releases/$version
if [ ! -d "$destination" ]; then
  [ ! -e "$source/node_modules" ] || { echo "release copy has node_modules"; exit 1; }
  stage=$(mktemp -d "/opt/x402-demo/releases/.stage-$version.XXXXXX"); home=$(mktemp -d)
  trap 'rm -rf "$stage" "$home"' EXIT
  chmod 0700 "$stage"
  cp -a "$source/." "$stage/"
  diff -r "$source" "$stage" >/dev/null
  (cd "$stage" && HOME="$home" npm ci --omit=dev --ignore-scripts --no-audit --no-fund >/dev/null 2>&1)
  (cd "$stage" && node check-imports.mjs >/dev/null && node --test --test-reporter=tap $(ls *.test.mjs) >"$home/tests" 2>&1) \
    || { tail -20 "$home/tests"; exit 1; }
  grep -E '^# (pass|fail) ' "$home/tests" | tr '\n' ' '; echo
  chown -R root:root "$stage"; find "$stage" -type d -exec chmod 0755 {} +; find "$stage" -type f -exec chmod 0644 {} +
  mv "$stage" "$destination"
fi
ln -sfn "$destination" /opt/x402-demo/.app.new
mv -Tf /opt/x402-demo/.app.new /opt/x402-demo/app
echo "demo pointer at $version"
EOF
for demo in "${DEMOS[@]}"; do
  read -r name url <<<"$demo"
  remote "sudo systemctl restart x402-demo@$name"
  ok=0
  for _ in 1 2 3 4 5 6; do
    sleep 3
    curl -sS -D "$work/$name.post.h" -o "$work/$name.post.body" -X POST "$url/work" \
      -H 'Content-Type: application/json' --data '{"canary":"x402-rollout"}' --max-time 20 >/dev/null 2>&1 || continue
    head -1 "$work/$name.post.h" | grep -q 402 && { ok=1; break; }
  done
  [ "$ok" = 1 ] || die "$name demo did not return 402"
  awk 'tolower($1)=="payment-required:"{print $2}' "$work/$name.post.h" | tr -d '\r' | base64 -d | jq -S . >"$work/$name.post.pr.json"
  jq -S . "$work/$name.post.body" >"$work/$name.post.body.json"
  cmp -s "$work/$name.pre.pr.json" "$work/$name.post.pr.json" && cmp -s "$work/$name.pre.body.json" "$work/$name.post.body.json" \
    || die "$name demo challenge changed"
  log "  $name demo: unpaid 402 identical to the pre-upgrade capture"
done

# ------------------------------------------------------------------ validation
phase "validation"
remote "sudo bash -s -- $version" <<'EOF' || die "final validation failed"
set -euo pipefail
version=$1
for unit in x402-near-facilitator@testnet x402-near-facilitator@base x402-near-facilitator@mainnet \
  x402-merchant-api@near x402-merchant-api@base x402-demo@testnet x402-demo@base x402-demo@mainnet; do
  pid=$(systemctl show -p MainPID --value "$unit")
  case "$unit" in x402-near-facilitator*) target=$(readlink -f "/proc/$pid/exe") ;; *) target=$(readlink -f "/proc/$pid/cwd") ;; esac
  case "$target" in */releases/$version*) ;; *) echo "$unit runs $target"; exit 1 ;; esac
  [ "$(systemctl is-active "$unit")" = active ] && [ "$(systemctl show -p NRestarts --value "$unit")" = 0 ] || { echo "$unit unhealthy"; exit 1; }
done
[ "$(systemctl --failed --no-legend | wc -l)" = 0 ]
nginx -t >/dev/null 2>&1
previous_start=$(systemctl show -p ExecMainStartTimestampMonotonic --value x402-canary.service)
for _ in $(seq 1 80); do
  current_start=$(systemctl show -p ExecMainStartTimestampMonotonic --value x402-canary.service)
  if [ -n "$current_start" ] && [ "$current_start" != "$previous_start" ] &&
     [ "$(systemctl show -p ActiveState --value x402-canary.service)" = inactive ]; then
    break
  fi
  sleep 5
done
[ -n "$current_start" ] && [ "$current_start" != "$previous_start" ] &&
  [ "$(systemctl show -p ActiveState --value x402-canary.service)" = inactive ] ||
  { echo "no new completed scheduled canary"; exit 1; }
[ "$(systemctl show -p Result --value x402-canary.service)" = success ] || { echo "scheduled canary failed"; exit 1; }
echo "eight workloads on $version, zero failed units, nginx valid, scheduled canary passed"
EOF
for entry in "${FACILITATORS[@]}"; do
  read -r _ _ _ url <<<"$entry"
  [ "$(curl -sS --max-time 10 -o /dev/null -w '%{http_code}' "$url/readyz")" = 200 ] || die "$url not ready"
done
for host in https://merchant-near.mikedotexe.com https://merchant-base.mikedotexe.com; do
  [ "$(curl -sS --max-time 15 -o /dev/null -w '%{http_code}' "$host/readyz")" = 200 ] || die "$host not ready"
done
phase "rollout of $version complete in $(($(date +%s) - started))s"
