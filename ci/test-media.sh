#!/usr/bin/env bash
# Runs the aidm-media tests with up to 3 attempts. Their integration tests are
# flaky when run in parallel on Linux (the temporary folder lock is sometimes
# still held right after a download). The first attempt runs in parallel; the
# retries run serially with --test-threads=1, which passes reliably.
# A pass that needed a retry is never silent: it prints a GitHub warning and a
# line in the job summary. Three failures in a row fail the job.
set -uo pipefail
for i in 1 2 3; do
  extra=()
  [ "$i" -gt 1 ] && extra=(-- --test-threads=1)
  # ${extra[@]+...}: bash 3.2 (macOS) treats an empty array as unbound under set -u.
  if cargo test -p aidm-media "$@" ${extra[@]+"${extra[@]}"}; then
    if [ "$i" -gt 1 ]; then
      msg="aidm-media tests passed only on attempt $i, run serially (flaky when run in parallel)"
      echo "::warning::$msg"
      [ -n "${GITHUB_STEP_SUMMARY:-}" ] && echo "- $msg" >> "$GITHUB_STEP_SUMMARY"
    fi
    exit 0
  fi
  echo "::warning::aidm-media tests failed on attempt $i"
done
echo "::error::aidm-media tests failed 3 times in a row"
exit 1
