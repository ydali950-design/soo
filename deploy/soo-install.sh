#!/usr/bin/env bash
# Rendered by package-migration.py. This source template is not an installer.
set -euo pipefail
umask 077
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

SOO_URL='@SOO_ARCHIVE_URL@'
SOO_SHA='@SOO_ARCHIVE_SHA256@'
SOO_ROOT='@SOO_ARCHIVE_ROOT@'

if [[ $EUID -ne 0 ]]; then
    printf '%s\n' 'Run this installer as root.' >&2
    exit 1
fi
if [[ $# -gt 1 || ( $# -eq 1 && $1 != --download-only && $1 != --prepare-only ) ]]; then
    printf '%s\n' 'Usage: bash soo-install.sh [--download-only|--prepare-only]' >&2
    exit 2
fi
if [[ ! $SOO_SHA =~ ^[0-9a-f]{64}$ ]]; then
    printf '%s\n' 'Use the rendered installer from the pinned GitHub Release.' >&2
    exit 1
fi
command -v curl >/dev/null
command -v python3 >/dev/null
SOO_DOWNLOAD=$(python3 -I - <<'PY'
import os, platform, stat, sys, tempfile
from pathlib import Path
if sys.version_info < (3, 9) or platform.system() != 'Linux' or platform.machine() != 'x86_64':
    raise SystemExit('Requires Linux x86_64 and Python 3.9 or newer.')
base = Path('/opt/soo-migrate-downloads')
for path in (Path('/'), Path('/opt')):
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != 0 or info.st_mode & 0o022:
        raise SystemExit('Untrusted installation directory.')
try:
    base.mkdir(mode=0o700)
except FileExistsError:
    pass
info = base.lstat()
if not stat.S_ISDIR(info.st_mode) or info.st_uid != 0 or stat.S_IMODE(info.st_mode) != 0o700:
    raise SystemExit('Untrusted download directory.')
print(tempfile.mkdtemp(prefix='release-', dir=base))
PY
)
curl --disable --fail --location --proto '=https' --proto-redir '=https' --tlsv1.2 --retry 3 \
    --connect-timeout 15 --max-time 600 --max-filesize 67108864 \
    --output "$SOO_DOWNLOAD/package.tar.gz" "$SOO_URL"

python3 -I - "$SOO_DOWNLOAD" "$SOO_SHA" "$SOO_ROOT" <<'PY'
import hashlib, re, tarfile, sys
from pathlib import Path, PurePosixPath
root = Path(sys.argv[1])
archive = root / 'package.tar.gz'
expected, prefix = sys.argv[2:]
if archive.stat().st_size > 67108864 or hashlib.sha256(archive.read_bytes()).hexdigest() != expected:
    raise SystemExit('Archive checksum mismatch; no services were changed.')
if not re.fullmatch(r'soo-linux-x86_64-migration-[0-9a-f]{12}', prefix):
    raise SystemExit('Invalid archive identity.')
with tarfile.open(archive, 'r:gz') as package:
    members, names, total = [], set(), 0
    for member in package:
        name = member.name
        path = PurePosixPath(name)
        if (len(members) >= 256 or name in names or not name.isascii()
            or not re.fullmatch(r'[A-Za-z0-9_./-]+', name)
            or path.is_absolute() or '..' in path.parts or name != path.as_posix()
            or not path.parts or path.parts[0] != prefix
            or not (member.isfile() or member.isdir()) or member.size < 0):
            raise SystemExit('Unsafe archive member; no services were changed.')
        if member.isdir() and member.size:
            raise SystemExit('Invalid archive directory.')
        names.add(name)
        total += member.size
        if total > 134217728:
            raise SystemExit('Archive exceeds extraction limit.')
        members.append(member)
    if prefix not in names or not members:
        raise SystemExit('Missing archive root.')
    by_name = {member.name: member for member in members}
    if not by_name[prefix].isdir():
        raise SystemExit('Invalid archive root.')
    for member in members:
        for parent in PurePosixPath(member.name).parents:
            if str(parent) != '.' and (str(parent) not in by_name or not by_name[str(parent)].isdir()):
                raise SystemExit('Missing archive parent directory.')
    for member in sorted(members, key=lambda item: (len(PurePosixPath(item.name).parts), item.name)):
        target = root / member.name
        if member.isdir():
            target.mkdir(mode=0o700)
        else:
            with package.extractfile(member) as source, target.open('xb') as output:
                remaining = member.size
                while remaining:
                    data = source.read(min(1048576, remaining))
                    if not data:
                        raise SystemExit('Truncated archive member.')
                    output.write(data)
                    remaining -= len(data)
            target.chmod(0o700 if member.name == prefix + '/soo' else 0o600)
print('Verified package: ' + str(root / prefix), flush=True)
PY

if [[ ${1-} == --download-only ]]; then
    exit 0
fi
SOO_ARGS=()
if [[ ${1-} == --prepare-only ]]; then
    SOO_ARGS+=(--prepare-only)
fi
exec python3 -I -B "$SOO_DOWNLOAD/$SOO_ROOT/soo-migrate-auto.py" \
    --package "$SOO_DOWNLOAD/$SOO_ROOT" "${SOO_ARGS[@]}"
