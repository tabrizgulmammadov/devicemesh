#!/bin/sh
# Encrypted backup of the bot installation (ADR 0022), run by devicemesh-bot-backup.service as the
# bot account. Writes bot-YYYYMMDDTHHMMSSZ.dmbk into the service's state folder and keeps the
# newest $KEEP of them. The passphrase comes from the systemd credential "passphrase" and goes to
# devicemesh-bot through its environment only; it is never printed.
set -eu

dir=${STATE_DIRECTORY:?run me through devicemesh-bot-backup.service}
keep=${KEEP:-14}
case $keep in '' | *[!0-9]* | 0) echo "KEEP must be a number above 0, not '$keep'." >&2; exit 1 ;; esac

DEVICEMESH_BACKUP_PASSPHRASE=$(cat "${CREDENTIALS_DIRECTORY:?no credential}/passphrase")
export DEVICEMESH_BACKUP_PASSPHRASE
/usr/local/bin/devicemesh-bot --config /var/lib/devicemesh-bot backup \
    --out "$dir/bot-$(date -u +%Y%m%dT%H%M%SZ).dmbk"
unset DEVICEMESH_BACKUP_PASSPHRASE

# The names sort by time. Only files of this pattern are counted or removed.
find "$dir" -maxdepth 1 -type f -name 'bot-*.dmbk' -printf '%f\n' |
    grep -E '^bot-[0-9]{8}T[0-9]{6}Z\.dmbk$' | sort -r | tail -n +"$((keep + 1))" |
    while IFS= read -r old; do
        rm -f -- "$dir/$old"
        echo "Removed the old backup $old."
    done
echo "$(find "$dir" -maxdepth 1 -type f -name 'bot-*.dmbk' | wc -l) backups in $dir (keeping $keep)."
