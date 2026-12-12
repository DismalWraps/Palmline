#!/usr/bin/env bash
# Tests the card driver memory guard (linux/common.sh: palmline_gpu_guard_*)
# on a stand-in DRM folder and pressure file: no card, no kernel and no game.
#
#   ./linux/tests/gpu-guard.sh
#
# LINUX_SRC=<dir with common.sh> tests another copy of the scripts.
#
# No `set -e`: a failed assertion must not stop the ones after it.
set -uo pipefail

TESTS_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
LINUX_SRC="${LINUX_SRC:-$TESTS_DIR/..}"
# shellcheck source=../common.sh
source "$LINUX_SRC/common.sh"

WORK="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$WORK"' EXIT

FAILED=0

assert_eq() {
  local what="$1" expected="$2" actual="$3"
  if [[ "$expected" == "$actual" ]]; then
    printf 'ok: %s\n' "$what"
  else
    printf 'FAIL: %s\n  expected: %s\n  actual:   %s\n' "$what" "$expected" "$actual" >&2
    FAILED=1
  fi
}

MiB=$(( 1 << 20 ))
drm="$WORK/drm"
mkdir -p "$drm/card0/device" "$drm/card1/device"
printf '0x10de\n' > "$drm/card0/device/vendor"
printf '0x1002\n' > "$drm/card1/device/vendor"
printf '%s\n' "$(( 8192 * MiB ))" > "$drm/card1/device/mem_info_gtt_total"
printf '%s\n' "$(( 1000 * MiB ))" > "$drm/card1/device/mem_info_gtt_used"
psi="$WORK/pressure"
printf 'some avg10=60.00 avg60=1.00 avg300=0.50 total=1\nfull avg10=12.50 avg60=0.00 avg300=0.00 total=1\n' > "$psi"

assert_eq "the AMD card is found, the other maker's passed over" \
  "$drm/card1/device" "$(palmline_gpu_guard_device "$drm")"
assert_eq "no AMD card, no device" "" "$(palmline_gpu_guard_device "$WORK/none")"

assert_eq "off by default" 0 "$(unset PALMLINE_GPU_GUARD PALMLINE_STEAMDECK; palmline_gpu_guard_percent)"
assert_eq "on: 85 percent" 85 "$(PALMLINE_GPU_GUARD=1 palmline_gpu_guard_percent)"
assert_eq "the Steam Deck name turns it on" 85 "$(PALMLINE_STEAMDECK=1 palmline_gpu_guard_percent)"
assert_eq "a set line" 90 "$(PALMLINE_GPU_GUARD=1 PALMLINE_GPU_GUARD_PERCENT=90 palmline_gpu_guard_percent)"
assert_eq "a line out of range is 85" 85 "$(PALMLINE_GPU_GUARD=1 PALMLINE_GPU_GUARD_PERCENT=99 palmline_gpu_guard_percent 2>/dev/null)"
assert_eq "a line that is no number is 85" 85 "$(PALMLINE_GPU_GUARD=1 PALMLINE_GPU_GUARD_PERCENT=x palmline_gpu_guard_percent 2>/dev/null)"

dev="$drm/card1/device"
palmline_gpu_guard_reason "$dev" 6963 40 "$psi"
assert_eq "below the line, little stall: no reason" "" "$PALMLINE_GPU_GUARD_WHY"

printf '%s\n' "$(( 7000 * MiB ))" > "$dev/mem_info_gtt_used"
palmline_gpu_guard_reason "$dev" 6963 40 "$psi"
assert_eq "at the line: stopped for the driver's memory" 1 \
  "$([[ "$PALMLINE_GPU_GUARD_WHY" == "the card driver's memory reached 7000 of 8192 MiB"* ]] && echo 1)"

printf '%s\n' "$(( 1000 * MiB ))" > "$dev/mem_info_gtt_used"
printf 'some avg10=90.00 avg60=1.00 avg300=0.50 total=1\nfull avg10=41.20 avg60=0.00 avg300=0.00 total=1\n' > "$psi"
palmline_gpu_guard_reason "$dev" 6963 40 "$psi"
assert_eq "a stall past its line stops it" 1 \
  "$([[ "$PALMLINE_GPU_GUARD_WHY" == "everything stood still for memory 41%"* ]] && echo 1)"
palmline_gpu_guard_reason "$dev" 6963 0 "$psi"
assert_eq "the stall line at 0 is off" "" "$PALMLINE_GPU_GUARD_WHY"
palmline_gpu_guard_reason "$dev" 6963 40 "$WORK/no-pressure-file"
assert_eq "no pressure file: no reason" "" "$PALMLINE_GPU_GUARD_WHY"

printf '%s\n' "$(( 8000 * MiB ))" > "$dev/mem_info_gtt_used"
assert_eq "the line already crossed: not started" 1 \
  "$(PALMLINE_GPU_GUARD=1 palmline_gpu_guard_start "$drm" 2>/dev/null; echo $?)"
assert_eq "off: started without a guard" "0:" \
  "$(unset PALMLINE_GPU_GUARD PALMLINE_STEAMDECK; palmline_gpu_guard_start "$drm"; echo "$?:$PALMLINE_GPU_GUARD_PID")"

if [[ "$FAILED" -ne 0 ]]; then
  printf 'gpu-guard: FAILED\n' >&2
  exit 1
fi
printf 'gpu-guard: all passed\n'
