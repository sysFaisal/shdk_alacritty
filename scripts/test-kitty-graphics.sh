#!/usr/bin/env bash
# Local Kitty Graphics Protocol interop & smoke check script for shdk_alacritty.
# Run inside shdk_alacritty to visually verify rendering, clipping, query, and delete selectors.

set -euo pipefail

printf '=== Installed interop tools ===\n'
for tool in yazi kitten kitty chafa timg imgcat; do
    if command -v "$tool" >/dev/null 2>&1; then
        printf '  [OK] %s (%s)\n' "$tool" "$(command -v "$tool")"
    else
        printf '  [--] %s (not installed)\n' "$tool"
    fi
done

printf '\n=== Protocol smoke tests (raw APC sequences) ===\n'

# 1. Feature query (Kitty 0.50 e=): check supported actions & keys
printf '1) Feature query (a=q,e=T,U=1,o=z,f=100,t=s): '
printf '\033_Ga=q,i=1,e=T,U=1,o=z,f=100,t=s\033\\'
sleep 0.1
printf '(check terminal reply)\n'

# 2. Normal query validation (1x1 RGBA red pixel)
printf '2) Valid query (a=q,f=32,s=1,v=1): '
printf '\033_Ga=q,i=2,f=32,s=1,v=1;/wAA/w==\033\\'
sleep 0.1
printf '\n'

# 3. Direct placement with sub-cell offset (X=4, Y=6)
printf '3) Direct placement 4x2 cells with X=4,Y=6:\n'
printf '\033_Ga=T,i=3,f=32,s=1,v=1,c=4,r=2,X=4,Y=6,q=2;/wAA/w==\033\\\n\n'
sleep 0.2

# 4. Zlib-compressed 1x1 RGBA green pixel (python3 required)
if command -v python3 >/dev/null 2>&1; then
    payload="$(python3 -c 'import base64,zlib; print(base64.b64encode(zlib.compress(bytes([0,255,0,255]))).decode())')"
    printf '4) Zlib compressed placement (o=z) 4x2 cells:\n'
    printf '\033_Ga=T,i=4,f=32,s=1,v=1,o=z,c=4,r=2,q=2;%s\033\\\n\n' "$payload"
    sleep 0.2
fi

# 5. Delete placement keeping data (d=i) and re-place (a=p), then free (d=I)
printf '5) Delete lowercase (d=i) then re-place (a=p), then delete all (d=A):\n'
printf '\033_Ga=d,d=i,i=3,q=2\033\\'
printf '\033_Ga=p,i=3,c=2,r=1,q=2\033\\\n'
sleep 0.5
printf '\033_Ga=d,d=A,q=2\033\\'

printf '\nDone. Optional manual checks:\n'
command -v chafa >/dev/null 2>&1 && printf '  chafa -f kitty <image.png>\n'
command -v yazi  >/dev/null 2>&1 && printf '  yazi (preview PNG/JPEG, scroll, alt-screen swap)\n'
command -v timg  >/dev/null 2>&1 && printf '  timg -pk <image.png>\n'
command -v kitten >/dev/null 2>&1 && printf '  kitten icat <image.png>\n'
