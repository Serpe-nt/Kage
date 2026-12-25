#!/usr/bin/env bash
# Everything the tries of a job need, while the machine has a network
# (.github/workflows/measure.yaml). KIND, LANE, TRIES and NEEDS are the job's.
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "only on a runner of GitHub's: this takes the machine over" >&2; exit 2; }
cd "$(dirname "$0")/../.."

# header <file> <name>: the value of its line `# name: value` or `// name: value`.
header() { sed --quiet --regexp-extended "1,20s~^(#|//) $2: *([^ ]*).*~\\2~p" "$1" | head -n 1; }

sudo install -d -o "$(id -u)" -g "$(id -g)" /target /target/qa /target/qa/runs /out /out/qa /out/qa/logs /out/qa3 /scripts /scripts/qa
apt=()
for need in ${NEEDS}; do
    case "${need}" in
    apt:*) apt+=("${need#apt:}") ;;
    image:*) docker pull --quiet "${need#image:}" ;;
    esac
done
if [ "${#apt[@]}" -gt 0 ]; then APT_INSTALL_LIMIT=5m scripts/apt.sh "${apt[@]}"; fi

case "${KIND}" in
stack)
    # tests/qa/stack.sh and its overlays name this path.
    sudo mount --bind tests/qa /scripts/qa
    # And some name the repository here (five-proxies.yaml, timers/obs.yaml).
    mkdir -p /target/qa/kage
    sudo mount --bind . /target/qa/kage
    # Chrome's sandbox makes user namespaces (as in CI's e2e job).
    sudo sysctl --write kernel.apparmor_restrict_unprivileged_userns=0
    just load-images
    rm -f target/images.tar.zst
    just build-images browser-firefox
    docker compose --file deploy/compose.yaml pull --quiet postgres
    case " ${NEEDS} " in
    *' 2.2.1 '*)
        # The release before, as it was published; its Firefox image is built
        # from the tag, like everybody's. Its folder has our secrets, so that
        # a world can go from the one release to the other.
        old=/target/qa/v2.2.1
        # Two releases' images: room for them, of what no try needs.
        sudo rm -rf /usr/local/lib/android /usr/share/dotnet /opt/ghc
        df --human-readable /
        mkdir -p "${old}"
        git archive v2.2.1 | tar --extract --directory "${old}"
        cp deploy/.env "${old}/deploy/.env"
        for image in kage@sha256:a68b4b09d12cdaa1c87ddd288ef43e0291aa7289a188a6810ff32279b323bc09 \
            kage-browser-chromium@sha256:76567e4d7be52f4232878c9429d523962ca13ab712dd8509750b8ce4af1e3c51; do
            docker pull --quiet "ghcr.io/serpe-nt/${image}"
            docker tag "ghcr.io/serpe-nt/${image}" "${image%%@*}:2.2.1"
        done
        (cd "${old}" && KAGE_BROWSER_FIREFOX_IMAGE=kage-browser-firefox:2.2.1 \
            docker compose --file deploy/compose.yaml build browser-firefox)
        ;;
    esac
    case " ${NEEDS} " in
    *' outside '*)
        # An outside of our own (outside/outside.mjs), images of Kage that trust
        # it, and the repository where the documents clone it from, with a tag
        # for the release that is tried.
        APT_INSTALL_LIMIT=5m scripts/apt.sh libnss3-tools
        outside=/target/qa/outside
        mkdir -p "${outside}"
        : > "${outside}/asked.log"
        for tag in dev 2.2.1; do
            docker image inspect "kage:${tag}" > /dev/null 2>&1 || continue
            id="$(docker create "kage:${tag}")"
            docker cp "${id}:/usr/local/bin/kage" "${outside}/kage"
            node tests/qa3/outside/root.mjs "${outside}" "${outside}/kage"
            docker cp "${outside}/kage" "${id}:/usr/local/bin/kage"
            docker commit "${id}" "kage:${tag}-outside" > /dev/null
            docker rm "${id}" > /dev/null
            rm "${outside}/kage"
            docker run --rm "kage:${tag}-outside" --version
        done
        git clone --quiet --bare "file://${PWD}" /target/qa/kage.git
        git -C /target/qa/kage.git update-ref refs/heads/main "${BASE}"
        git -C /target/qa/kage.git symbolic-ref HEAD refs/heads/main
        git -C /target/qa/kage.git update-ref refs/tags/v3.0.0 "${BASE}"
        ;;
    esac
    docker builder prune --all --force > /dev/null
    docker image ls
    ;;
rust)
    just patched-crates
    # The tag the tests start (testcontainers), not compose's digest.
    docker pull --quiet "postgres:$(sed -n 's/^const POSTGRES_TAG: &str = "\(.*\)";$/\1/p' crates/kage-store/tests/common/mod.rs)"
    for number in ${TRIES}; do
        file="tests/qa3/${LANE}/${number}.rs"
        crate="$(header "${file}" crate)"
        mkdir -p "crates/${crate}/tests"
        cp "${file}" "crates/${crate}/tests/qa3_${number}.rs"
    done
    # Each by itself: one that does not compile is that one's fault.
    for number in ${TRIES}; do
        crate="$(header "tests/qa3/${LANE}/${number}.rs" crate)"
        mkdir -p "/out/qa3/${number}"
        echo "==> compiling ${number} (${crate})"
        cargo test --locked --all-features --package "${crate}" --test "qa3_${number}" --no-run \
            > "/out/qa3/${number}/build.log" 2>&1 \
            || { echo "    it does not compile"; touch "/out/qa3/${number}/.broken"; }
    done
    ;;
sidecar)
    (cd sidecar && pnpm run build)
    for number in ${TRIES}; do
        file="tests/qa3/${LANE}/${number}.test.ts"
        cp "${file}" "sidecar/packages/$(header "${file}" package)/src/qa3-${number}.test.ts"
    done
    ;;
esac
df --human-readable / | tail -n 1
