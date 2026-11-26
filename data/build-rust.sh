#!/bin/sh
set -eu
cargo=$1
manifest=$2
target_dir=$3
package=$4
output=$5
"$cargo" build --locked --release --manifest-path "$manifest" --target-dir "$target_dir" -p "$package"
cp "$target_dir/release/$package" "$output"
