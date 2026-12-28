#!/bin/sh
# Run the real Linux backends against scripted kernel responses. The linker
# redirects calls only in these two executables. No capture hardware is needed.
set -eu
cd "$(dirname "$0")/../.."
mkdir -p target
work=$(mktemp -d target/linux-tests.XXXXXXXX)
trap 'rm -rf -- "$work"' EXIT

cargo build --locked --offline --target-dir "$work" -p qpw-audio -p qpw-video
for test in alsa v4l2; do
    case $test in
        alsa) wrap=--wrap=read,--wrap=write ;;
        v4l2) wrap=--wrap=mmap,--wrap=munmap ;;
    esac
    cc -std=gnu11 -Wall -Wextra -Werror -fPIC -c "tools/linux-tests/$test.c" -o "$work/$test.o"
    rustc --edition=2021 "tools/linux-tests/$test.rs" \
        --extern "qpw_audio=$work/debug/libqpw_audio.rlib" \
        --extern "qpw_video=$work/debug/libqpw_video.rlib" \
        -C "link-arg=$work/$test.o" -C "link-arg=-Wl,--wrap=ioctl,--wrap=poll,$wrap" \
        -o "$work/$test"
    "$work/$test"
done
