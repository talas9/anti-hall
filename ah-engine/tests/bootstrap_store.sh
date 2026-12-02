#!/bin/sh
# Fresh shell bootstrap must reject an archive whose engine cannot preserve its shipped defaults.
set -eu
repo=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
plugin=$repo/plugins/anti-hall
tmp=$(mktemp -d "${TMPDIR:-/tmp}/ah-bootstrap-store.XXXXXX")
trap 'rm -rf "$tmp"' EXIT HUP INT TERM
version=9.8.7
triple=x86_64-unknown-linux-gnu
member=ah-engine-v$version-$triple
mkdir -p "$tmp/package/$member" "$tmp/releases/ah-engine-v$version" "$tmp/home"
cat > "$tmp/package/$member/ah-engine" <<'ENGINE'
#!/bin/sh
case "$*" in
  'config materialize') printf '%s\n' 'defaults.pristine.d/objects: engine.toml' >&2; exit 1 ;;
  *) printf '%s\n' 9.8.7 ;;
esac
ENGINE
printf '#!/bin/sh\nexit 0\n' > "$tmp/package/$member/ah-hook"
chmod 755 "$tmp/package/$member/ah-engine" "$tmp/package/$member/ah-hook"
archive=$tmp/releases/ah-engine-v$version/$member.tar.gz
tar -czf "$archive" -C "$tmp/package" "$member"
if command -v sha256sum >/dev/null 2>&1; then sha=$(sha256sum "$archive" | cut -d' ' -f1); else sha=$(shasum -a 256 "$archive" | cut -d' ' -f1); fi
printf '{\n "schema": 1,\n "version": "%s",\n "assets": {\n "%s.tar.gz": "%s"\n }\n}\n' "$version" "$member" "$sha" > "$tmp/lock"
if HOME=$tmp/home AH_ENGINE_PLUGIN_ROOT=$plugin AH_WRAPPER_TEST=1 \
  AH_ENGINE_RELEASE_BASE=file://$tmp/releases AH_BOOTSTRAP_UNAME_S=Linux \
  AH_BOOTSTRAP_UNAME_M=x86_64 AH_BOOTSTRAP_UNAME_R=5.15.0 AH_BOOTSTRAP_LIBC=gnu \
  sh "$plugin/hooks/install.sh" --download --lock "$tmp/lock" > "$tmp/out" 2> "$tmp/err"; then
  printf '%s\n' 'FAIL shell bootstrap accepted incomplete store population' >&2
  exit 1
fi
state=$tmp/home/.anti-hall/ah-engine
[ ! -e "$state/bin/ah-engine" ] && [ ! -e "$state/bin/ah-hook" ]
[ ! -e "$state/bootstrap.installed" ]
grep -q 'why=materialize_failed' "$state/bootstrap.log"
grep -q 'materialize_failed' "$tmp/err"
grep -q 'engine.toml' "$tmp/err" || { cat "$tmp/err" >&2; printf '%s\n' 'FAIL shell bootstrap discarded the failed filename' >&2; exit 1; }
if [ -n "${AH_HOOK_BIN:-}" ]; then
  mkdir -p "$tmp/native-home"
  if HOME=$tmp/native-home AH_ENGINE_PLUGIN_ROOT=$plugin AH_WRAPPER_TEST=1 \
    AH_ENGINE_RELEASE_BASE=file://$tmp/releases AH_BOOTSTRAP_UNAME_S=Linux \
    AH_BOOTSTRAP_UNAME_M=x86_64 AH_BOOTSTRAP_UNAME_R=5.15.0 AH_BOOTSTRAP_LIBC=gnu \
    "$AH_HOOK_BIN" --plugin-root "$plugin" install --lock "$tmp/lock" > "$tmp/native.out" 2> "$tmp/native.err"; then
    printf '%s\n' 'FAIL native bootstrap accepted incomplete store population' >&2
    exit 1
  fi
  grep -q 'engine.toml' "$tmp/native.err" || { cat "$tmp/native.err" >&2; printf '%s\n' 'FAIL native installer discarded the failed filename' >&2; exit 1; }
  [ ! -e "$tmp/native-home/.anti-hall/ah-engine/bin/ah-engine" ]
fi
printf '%s\n' 'bootstrap_store: 1 passed, 0 failed'
