#!/usr/bin/env bash
# merge-upstream.sh <old checkout> <new checkout>
#
# Brings the changes between two upstream checkouts (servers/nextjs) into ui/: a three-way merge of
# each file that came from there. Old is the commit named in README.md. Prints what is left to do.
set -euo pipefail
old=$1/servers/nextjs new=$2/servers/nextjs ui=$(cd "$(dirname "$0")/.." && pwd)
sources=(app components lib utils hooks store i18n messages models types tests
  components.json tailwind.config.ts postcss.config.mjs local-font-loading-validation.test.mjs)
by_hand=(package.json next.config.mjs next.config.ts tsconfig.json eslint.config.mjs)

list() { (cd "$1" && for s in "${sources[@]}"; do [ -e "$s" ] && find "$s" -type f; done) | sort -u; }
conflicts=() added=() removed=() dropped=()
while read -r f; do
  if [ ! -e "$old/$f" ]; then
    added+=("$f")
  elif [ -e "$new/$f" ] && cmp -s "$old/$f" "$new/$f"; then
    continue
  elif [ ! -e "$ui/$f" ]; then
    dropped+=("$f")
  elif [ ! -e "$new/$f" ]; then
    removed+=("$f")
  elif ! file -b --mime "$new/$f" | grep -q charset=binary; then
    git merge-file --diff3 -L ours -L upstream-old -L upstream-new "$ui/$f" "$old/$f" "$new/$f" || conflicts+=("$f")
  else
    conflicts+=("$f (binary: copy it by hand)")
  fi
done < <({ list "$old"; list "$new"; } | sort -u)

show() { local title=$1; shift; if [ $# -gt 0 ]; then echo "$title"; printf '  %s\n' "$@"; fi; }
show "Conflicts (look for <<<<<<<):" "${conflicts[@]}"
show "New upstream; copy what is used:" "${added[@]}"
show "Gone upstream; delete if nothing needs it:" "${removed[@]}"
show "Changed upstream, not in ui/ (see README.md for why):" "${dropped[@]}"
for f in "${by_hand[@]}"; do
  if [ -e "$new/$f" ] && ! cmp -s "$old/$f" "$new/$f"; then echo "Compare by hand: $f"; fi
done
