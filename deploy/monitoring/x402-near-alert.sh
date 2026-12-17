#!/bin/bash
# Publish systemd unit failure and recovery notices to the facilitator SNS
# alert topic, once per failure episode.
#
#   x402-near-alert.sh <unit>              from OnFailure= (x402-near-alert@.service)
#   x402-near-alert.sh --recovered <unit>  from OnSuccess= (x402-near-recovered@.service)
#
# A timer-driven unit that keeps failing used to publish on every run: every
# five minutes for the canary. Now the first failure of an episode publishes
# and records a marker, and later failures stay quiet apart from one reminder
# per reminder interval. The next success publishes a single recovery notice
# and removes the marker; a success outside a failure episode publishes
# nothing. The marker is written only after a successful publish, so a failed
# notification is retried on the next failure instead of being lost.
set -euo pipefail

readonly REGION=us-east-1
readonly TOPIC_ARN=arn:aws:sns:us-east-1:341982967115:x402-facilitator-alerts
readonly STATE_DIR=${X402_ALERT_STATE_DIR:-${STATE_DIRECTORY:-/var/lib/x402-near-alert}}
readonly REMINDER_SECONDS=${X402_ALERT_REMINDER_SECONDS:-86400}

mode=failure
if [ "${1:-}" = --recovered ]; then
  mode=recovered
  shift
fi
unit=${1:?unit name required}
# The unit name becomes a file name below; accept only systemd unit syntax.
case "$unit" in
  "" | .* | *[!A-Za-z0-9@._:-]*)
    echo "error: unexpected unit name" >&2
    exit 2
    ;;
esac
case "$REMINDER_SECONDS" in
  "" | *[!0-9]*)
    echo "error: reminder interval must be whole seconds" >&2
    exit 2
    ;;
esac

host=$(hostname)
now=$(date -u +%s)
marker=$STATE_DIR/$unit.failing

timestamp() {
  date -u -d "@$1" -Is 2>/dev/null || date -u -r "$1" +%Y-%m-%dT%H:%M:%S+00:00
}

publish() {
  aws sns publish \
    --region "$REGION" \
    --topic-arn "$TOPIC_ARN" \
    --subject "$1" \
    --message "$2" >/dev/null
}

write_marker() {
  printf '%s\n%s\n' "$1" "$2" >"$marker.tmp"
  mv -f "$marker.tmp" "$marker"
}

since=
notified=
if [ -f "$marker" ]; then
  { read -r since && read -r notified; } <"$marker" || true
  case "$since$notified" in
    "" | *[!0-9]*)
      # An unreadable marker starts a fresh episode rather than hiding one.
      since=
      notified=
      ;;
  esac
fi

inspect="Inspect with: journalctl -u '$unit' -n 100"

if [ "$mode" = recovered ]; then
  [ -f "$marker" ] || exit 0
  if [ -n "$since" ]; then
    detail="after failing since $(timestamp "$since")"
  else
    detail="after an earlier failure"
  fi
  publish "x402-near unit recovered: $unit" \
    "systemd unit '$unit' succeeded on host '$host' at $(timestamp "$now") $detail."
  rm -f "$marker"
  exit 0
fi

if [ -n "$since" ]; then
  if [ $((now - notified)) -lt "$REMINDER_SECONDS" ]; then
    echo "suppressed repeat failure notice for $unit (failing since $(timestamp "$since"))"
    exit 0
  fi
  publish "x402-near unit still failing: $unit" \
    "systemd unit '$unit' on host '$host' has kept failing since $(timestamp "$since"). Further failures stay quiet until it recovers, apart from one reminder per $((REMINDER_SECONDS / 3600)) h. $inspect"
  write_marker "$since" "$now"
  exit 0
fi

publish "x402-near unit failure: $unit" \
  "systemd unit '$unit' failed on host '$host' at $(timestamp "$now"). Repeat failures stay quiet until it recovers, apart from one reminder per $((REMINDER_SECONDS / 3600)) h; a recovery notice follows the next success. $inspect"
write_marker "$now" "$now"
