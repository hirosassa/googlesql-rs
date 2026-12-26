#!/usr/bin/env bash
# Run a command while sampling memory, then append a one-row result to
# $GITHUB_STEP_SUMMARY. Used by the #276 measurement workflow only.
#   usage: ci-measure.sh <label> <cmd> [args...]
# Never fails the step itself: the exit code is recorded and the job's final
# step decides the verdict, so later steps still get measured after a failure.
set -uo pipefail

label=$1
shift
out=${MEASURE_DIR:-/tmp/measure}
mkdir -p "$out"
samples="$out/$label.samples"
timelog="$out/$label.time"

# 2s samples of used/available RAM and swap (MB); the peak is taken afterwards.
(
  while :; do
    free -m | awk -v t="$(date +%s)" '/^Mem:/{u=$3;a=$7} /^Swap:/{s=$3} END{print t, u, a, s}'
    sleep 2
  done
) >"$samples" &
sampler=$!

start=$(date +%s)
/usr/bin/time -v -o "$timelog" "$@"
rc=$?
end=$(date +%s)
kill "$sampler" 2>/dev/null || true

# GNU time reports the largest single process (rustc), in KB.
maxrss_mb=$(awk '/Maximum resident set size/{printf "%d", $NF/1024}' "$timelog")
peak_used=$(awk 'BEGIN{m=0} $2>m{m=$2} END{print m}' "$samples")
min_avail=$(awk 'BEGIN{m=1e9} $3<m{m=$3} END{print m}' "$samples")
peak_swap=$(awk 'BEGIN{m=0} $4>m{m=$4} END{print m}' "$samples")
oom=$(sudo dmesg 2>/dev/null | grep -ci 'out of memory\|oom-kill' || true)

summary=${GITHUB_STEP_SUMMARY:-/dev/null}
if [[ ! -s "$summary" ]]; then
  {
    echo "### ${MEASURE_TAG:-measure}"
    echo
    echo "| step | rc | wall (s) | max single-proc RSS (MB) | peak system used (MB) | min available (MB) | peak swap (MB) | dmesg OOM lines |"
    echo "|---|---|---|---|---|---|---|---|"
  } >>"$summary"
fi
row="| $label | $rc | $((end - start)) | ${maxrss_mb:-?} | $peak_used | $min_avail | $peak_swap | $oom |"
# Also to the job log: step summaries are not retrievable through the API.
echo "MEASURE ${MEASURE_TAG:-} $row"
echo "| $label | $rc | $((end - start)) | ${maxrss_mb:-?} | $peak_used | $min_avail | $peak_swap | $oom |" >>"$summary"
echo "$label rc=$rc" >>"$out/results"
exit 0
