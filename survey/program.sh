# program.sh <program>: exit 0 when it starts and tells about itself. Many tools end with 1 after their usage.
broken='error while loading shared libraries|command not found|Can.t locate .* in @INC|Traceback \(most recent call last\)|Execution halted|UnsupportedClassVersionError|Unable to locate a Java|UnsatisfiedLinkError|bad interpreter|No such file or directory$'
usage='usage|options?|version|synopsis|help|arguments'
all=""
for argument in --help --version -h ''; do
  rc=0
  # shellcheck disable=SC2086 # The last try has no argument.
  timeout -k 2 25 "$1" ${argument} </dev/null >/tmp/out 2>&1 || rc=$?
  text="$(head -c 20000 /tmp/out | tr -d '\0' | grep -v 'cannot change locale')"
  all="${all}--- $1 ${argument}: exit ${rc}"$'\n'"$(printf '%s' "${text}" | head -n 40)"$'\n'
  # 255 is `exit(-1)`, and no signal.
  if [ "${rc}" -ge 128 ] && [ "${rc}" -lt 192 ] || printf '%s' "${text}" | grep -Eq "${broken}"; then continue; fi
  if [ "${rc}" -eq 0 ] || printf '%s' "${text}" | grep -Eiq "${usage}"; then
    printf '%s' "${all}"
    exit 0
  fi
done
printf '%s' "${all}"
if file="$(command -v "$1")" && [ "$(head -c 2 "${file}" | tr -d '\0')" = '#!' ]; then printf 'interpreter: %s\n' "$(head -c 200 "${file}" | head -n 1 | tr -d '\0')"; fi
[ "${rc}" -ge 128 ] && [ "${rc}" -lt 192 ] && kill -"$((rc - 128))" $$
exit 1
