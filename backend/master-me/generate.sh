#!/usr/bin/env bash
# Writes src/generated.rs again after a change below dsp/. Needs Faust:
#   nix shell nixpkgs#faust -c backend/master-me/generate.sh
#
# Single precision is not enough: the compressors add up the signal for as long
# as the station plays, and stop working after some hours.
# -ftz replaces tiny numbers by zero: the filters fade out into them in silence,
# and many processors need a hundred times as long for each.
set -euo pipefail
cd "$(dirname "$0")/dsp"
faust -lang rust -double -ftz 2 -cn MasterMe -a architecture.rs -o ../src/generated.rs master_me.dsp
