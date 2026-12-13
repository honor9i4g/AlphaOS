#!/bin/sh
# newapp.sh - create a new .alphx app from the template and build it with axb.
# Usage: ./newapp.sh <name>
set -e
cd "$(dirname "$0")"

if [ -z "$1" ]; then
    echo "usage: ./newapp.sh <name>"
    exit 1
fi
NAME="$1"

if [ ! -x ./axb ]; then
    make axb
fi
if [ -f "apps/$NAME.c" ]; then
    echo "app '$NAME' already exists"
    exit 1
fi

cp apps/template.c "apps/$NAME.c"
sed -i "s/my .alphx app/$NAME .alphx app/" "apps/$NAME.c"
./axb "apps/$NAME.c" "$NAME.alphx"
echo ""
echo "Created apps/$NAME.c and $NAME.alphx"
echo "Run it (with ars runtime): ./ars $NAME.alphx"
