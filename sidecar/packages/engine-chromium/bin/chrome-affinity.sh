#!/bin/sh
# Starts Chrome with a CPU affinity mask, so that the browser itself counts
# the processors of its persona: navigator.hardwareConcurrency is then true
# in the window, in every frame and in every worker, with nothing injected
# (spec §6.2; ADR 0009).
#
#   KAGE_CHROME    the Chrome binary
#   KAGE_CPU_LIST  the CPUs of this persona, as `taskset --cpu-list` reads
#                  them (for example 0-3 or 2,3,6,7); empty for no mask
#
# It also gives the browser the locale that LANG names, `de_DE.UTF-8` for one,
# which a person's machine has and the image does not. The C library falls
# back to plain ASCII without it, and Chrome then calls a file whose name has
# any other letter `download` (F546). The locale is the image's `C.utf8` under
# that name, in the persona's own home. The kind of characters is named apart
# and without a language, since the toolkit picks an input method by it, and
# FC_LANG keeps the fonts by the persona's language, which would follow it too.
set -eu
: "${KAGE_CHROME:?KAGE_CHROME names the Chrome binary}"
if [ -n "${LANG:-}" ] && [ -n "${HOME:-}" ]; then
    LOCPATH="${HOME}/.locale"
    mkdir -p "${LOCPATH}"
    ln -sfn /usr/lib/locale/C.utf8 "${LOCPATH}/${LANG}"
    LC_CTYPE=C.UTF-8
    FC_LANG="${LANG}"
    export LOCPATH LC_CTYPE FC_LANG
fi
if [ -n "${KAGE_CPU_LIST:-}" ]; then
    exec taskset --cpu-list "${KAGE_CPU_LIST}" "${KAGE_CHROME}" "$@"
fi
exec "${KAGE_CHROME}" "$@"
