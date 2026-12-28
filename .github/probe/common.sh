P="$PWD/.github/probe"; W="${RUNNER_TEMP}/w"; mkdir -p "$W/out"; chmod 777 "$W/out"
sudo mkdir /mnt/base && sudo mount -t squashfs -o loop,ro "${RUNNER_TEMP}"/base/*.sqfs /mnt/base
source scripts/project-install/images.sh
E=()
in_base() {
  docker run --rm --init --network none --user 1000:1000 --cap-drop ALL --security-opt no-new-privileges \
    --pids-limit 4096 --read-only -v /tmp -v /home/sandbox -v /mnt/base:/base:ro -v "$P:/probe:ro" -v "$W:/w:ro" -v "$W/out:/out" \
    -v "$PWD/scripts/acceptance:/acceptance:ro" \
    -v /mnt/base/base-env:/opt/env:ro -v /mnt/base/base-tools:/opt/tools:ro "${E[@]}" "${PROJECT_RUNTIME_IMAGE}" "$@" 2>&1
}
