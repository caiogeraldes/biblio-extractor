#!/usr/bin/env bash
# Emit a compact "evidence sheet" per sampled file so an independent reader can
# form its own bibliographic judgement without looking at the script's output.
#
# For each file: path, embedded metadata, and the first N lines of text.
set -u
LIST="$1"
OUT="$2"
: > "$OUT"
i=0
while IFS= read -r f; do
  [ -z "$f" ] && continue
  i=$((i+1))
  {
    echo "=== [$i] $f"
    case "${f,,}" in
      *.pdf)
        pdfinfo "$f" 2>/dev/null | sed -n '1,8p'
        echo "--- text ---"
        pdftotext -f 1 -l 3 -q "$f" - 2>/dev/null | sed -n '1,40p'
        ;;
      *.epub)
        echo "--- meta ---"
        ebook-meta "$f" 2>/dev/null | sed -n '1,12p'
        echo "--- text ---"
        ebook-convert "$f" /tmp/_eb.txt >/dev/null 2>&1 && sed -n '1,40p' /tmp/_eb.txt
        ;;
      *.djvu)
        echo "--- text ---"
        djvutxt "$f" 2>/dev/null | sed -n '1,40p'
        ;;
    esac
    echo
  } >> "$OUT"
done < "$LIST"
echo "wrote $i evidence sheets to $OUT"
