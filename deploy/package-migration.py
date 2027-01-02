#!/usr/bin/env python3
"""Build a pinned Linux migration release without rebuilding the verified product."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import tarfile


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--binary-sha256', required=True)
    parser.add_argument('--binary-source', required=True)
    parser.add_argument('--binary-build-url', required=True)
    parser.add_argument('--tag', required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[1]

    def git(*argv):
        return subprocess.check_output(['git', *argv], cwd=repo).decode().strip()

    if not re.fullmatch(r'[0-9a-f]{64}', args.binary_sha256) or sha(args.binary) != args.binary_sha256:
        raise SystemExit('Verified binary hash mismatch.')
    if not re.fullmatch(r'[0-9a-f]{40}', args.binary_source):
        raise SystemExit('Expected full binary source commit.')
    if not re.fullmatch(r'migration-[0-9]{8}\.[0-9]+', args.tag):
        raise SystemExit('Expected pinned migration release tag.')
    if not re.fullmatch(r'https://github\.com/ydali950-design/soo/actions/runs/[0-9]+', args.binary_build_url):
        raise SystemExit('Expected soo build provenance URL.')
    if git('status', '--porcelain'):
        raise SystemExit('Commit reviewed source and documentation before packaging.')
    head = git('rev-parse', 'HEAD')
    if git('diff', '--name-only', args.binary_source, head, '--', 'src', 'Cargo.toml', 'Cargo.lock', 'build.rs'):
        raise SystemExit('Product differs from the verified binary source.')
    args.output.mkdir(parents=True, exist_ok=True)
    stage = args.output / ('soo-linux-x86_64-migration-' + head[:12])
    stage.mkdir()
    shutil.copyfile(args.binary, stage / 'soo')
    for source, target in [('deploy/soo-migrate.py', 'soo-migrate.py'),
                           ('deploy/soo-migrate-auto.py', 'soo-migrate-auto.py')]:
        shutil.copyfile(repo / source, stage / target)
    files = ['deploy/MIGRATE.md', 'deploy/soo-migrate.schema.md', 'deploy/soo-migrate-auto.schema.md',
             'deploy/soo.env.example', 'docs/SOO_MIGRATION_ACCEPTANCE.md', 'docs/FLAT_CONFIG.md',
             'docs/NETWORK_CONFIG.md',
             'docs/SOGA_CONFIG_SEMANTICS.md', 'examples/soo.conf', 'examples/soo-ssr.conf',
             'examples/soo-trojan.conf', 'examples/routes.toml',
             'src/ssr/LICENSE', 'src/ssr/NOTICE.md', 'src/vmess/LICENSE', 'src/vmess/SOURCES.md']
    for relative in files:
        target = stage / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(repo / relative, target)
    (stage / 'README.txt').write_text(
        'soo Linux x86_64 migration package\n\n'
        'Read deploy/MIGRATE.md for supported source settings and recovery.\n'
        'As root: python3 -I -B soo-migrate-auto.py --package "$(pwd -P)"\n'
        'Keep the package and reported run/transaction directories for rollback.\n'
        'Requires Linux x86_64 glibc, Python 3.9+, systemd and cgroup v2.\n'
        'The online-IP traffic threshold is preserved; BT blocking remains deferred and disclosed.\n'
        'Review runtime_changes for the documented differences in runtime behavior.\n'
        'Other unsupported source behavior is rejected before stopping source services.\n'
        'The product is the existing verified Thin LTO build described in manifest.json.\n',
        encoding='utf-8', newline='\n')
    manifest = {
        'schema_version': 1, 'name': 'soo', 'target': 'x86_64-unknown-linux-gnu',
        'migration_source_commit': head, 'binary_source_commit': args.binary_source,
        'binary_sha256': args.binary_sha256, 'binary_bytes': args.binary.stat().st_size,
        'binary_build_url': args.binary_build_url,
        'files': {p.relative_to(stage).as_posix(): sha(p) for p in sorted(stage.rglob('*')) if p.is_file()},
    }
    (stage / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n', encoding='utf-8', newline='\n')
    (stage / 'SHA256SUMS').write_text(''.join(
        sha(p) + '  ' + p.relative_to(stage).as_posix() + '\n'
        for p in sorted(stage.rglob('*')) if p.is_file() and p.name != 'SHA256SUMS'), encoding='utf-8', newline='\n')
    archive = stage.with_suffix('.tar.gz')
    epoch = int(git('show', '-s', '--format=%ct', head))

    def normalize(info):
        info.uid = info.gid = 0
        info.uname = info.gname = 'root'
        info.mtime = epoch
        info.mode = 0o755 if info.isdir() or info.name == stage.name + '/soo' else 0o644
        return info

    with archive.open('xb') as output, gzip.GzipFile(filename='', mode='wb', fileobj=output, mtime=epoch) as compressed:
        with tarfile.open(fileobj=compressed, mode='w', format=tarfile.USTAR_FORMAT) as package:
            package.add(stage, arcname=stage.name, filter=normalize)
    with tarfile.open(archive, 'r:gz') as package:
        for member in package:
            if member.isfile() and package.extractfile(member).read() != (args.output / member.name).read_bytes():
                raise SystemExit('Packaged bytes differ from staged source.')
    replacements = {
        '@SOO_ARCHIVE_URL@': 'https://github.com/ydali950-design/soo/releases/download/' + args.tag + '/' + archive.name,
        '@SOO_ARCHIVE_SHA256@': sha(archive), '@SOO_ARCHIVE_ROOT@': stage.name,
    }
    installer = (repo / 'deploy/soo-install.sh').read_text(encoding='utf-8')
    for key, value in replacements.items():
        if installer.count(key) != 1:
            raise SystemExit('Installer template does not match the packaging contract.')
        installer = installer.replace(key, value)
    setup = args.output / 'soo-install.sh'
    with setup.open('x', encoding='utf-8', newline='\n') as output:
        output.write(installer)
    receipt = {
        'source_commit': head, 'tag': args.tag, 'archive': archive.name,
        'archive_bytes': archive.stat().st_size, 'archive_sha256': sha(archive),
        'installer': setup.name, 'installer_sha256': sha(setup), 'manifest': manifest,
    }
    with (args.output / 'release.json').open('x', encoding='utf-8', newline='\n') as output:
        output.write(json.dumps(receipt, indent=2) + '\n')
    print(json.dumps({key: value for key, value in receipt.items() if key != 'manifest'}))


if __name__ == '__main__':
    main()
