#!/usr/bin/env python3
"""Restricted automatic soga migration; use only a verified Linux soo package."""

import argparse
import contextlib
import hashlib
import ipaddress
import json
import os
from pathlib import Path, PurePosixPath
import re
import signal
import stat
import subprocess
import sys
import time
import types
import uuid


RUN_ROOT = Path('/var/lib/soo-migrate-auto')
AUTO_LOCK = Path('/run/soo-migrate-auto.lock')
SAFE_PATH = re.compile(r'/[A-Za-z0-9_./@:+-]+\Z')
HEX = re.compile(r'[0-9a-f]{64}\Z')
MAX_FILE = 256 * 1024 * 1024
MAX_ALIVE_IP_TRAFFIC_KB = str(((1 << 64) - 1) // 1024)
FIXED_ENV = {'PATH': '/usr/sbin:/usr/bin:/sbin:/bin', 'LANG': 'C', 'LC_ALL': 'C'}
TERMINAL = frozenset(('prepared', 'applied', 'rolled_back', 'failed', 'prepare_failed'))
UNFINISHED = frozenset(('preparing', 'applying', 'rolling_back', 'rollback_failed'))
REQUIRED_FILES = frozenset(('soo', 'soo-migrate.py', 'soo-migrate-auto.py'))
DEFERRED_ACTIONS = {
    'forbidden_bit_torrent': 'disable_bt_filter',
}
RUNTIME_ACTIONS = {
    'random_interval_range': 'use_fixed_intervals',
    'log_file_dir': 'use_systemd_journal',
    'vmess_auth_mode': 'require_aead_clients',
    'domain_sniff': 'omit_inactive_sniffing',
}
# Exact supported flat keys from src/config/flat.rs; the product check remains
# authoritative for values, ranges, combinations and supported panel features.
CONFIG_KEYS = frozenset('''type api server_type node_id webapi_url webapi_key
soo_webapi_key_env listen soo_listen_port soo_state_database soo_routes routes_url soo_soga_route_compatibility
soo_dns_rules dns_config_url default_dns dns_cache_time dns_strategy soo_geosite soo_geoip
geo_update_enable geo_update_interval geo_site_url geo_ip_url cert_file
key_file check_interval submit_interval submit_alive_ip_min_traffic soo_request_timeout_secs soo_stale_secs
proxy_protocol udp_proxy_protocol force_proxy_protocol soo_proxy_trusted_cidrs
tcp_timeout udp_timeout ban_private_ip ssr_cid_limit soo_max_connections
soo_handshake_timeout_secs soo_connect_timeout_secs soo_max_udp_targets
soo_max_udp_sockets soo_allow_http_loopback redis_ip_limit_enable
redis_ip_limit_addr redis_ip_limit_password redis_ip_limit_db redis_ip_limit_tls
redis_ip_limit_expiry redis_speed_limit_enable redis_speed_limit_addr
redis_speed_limit_password redis_speed_limit_db redis_speed_limit_tls redis_enable
redis_addr redis_password redis_db redis_tls conn_limit_expiry redis_tcp_limit_enable
redis_tcp_limit_addr redis_tcp_limit_password redis_tcp_limit_db redis_tcp_limit_tls user_tcp_limit
soo_redis_url_env soo_redis_namespace soo_redis_timeout_secs
soo_redis_max_connections_per_user'''.split())
NETWORK_KEYS = frozenset('''user_tcp_limit redis_tcp_limit_enable redis_tcp_limit_addr
redis_tcp_limit_password redis_tcp_limit_db redis_tcp_limit_tls default_dns dns_cache_time
dns_strategy routes_url dns_config_url geo_update_enable geo_update_interval geo_site_url geo_ip_url'''.split())


class AutoError(Exception):
    def __init__(self, reason, **diagnostic):
        super().__init__(reason)
        self.diagnostic = diagnostic


def require(value, reason, **diagnostic):
    if not value:
        raise AutoError(reason, **diagnostic)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def trusted_path(value):
    require(isinstance(value, str) and bool(SAFE_PATH.fullmatch(value)), 'path_invalid')
    path = Path(value)
    require(str(path) == value and '..' not in path.parts and '.' not in path.parts, 'path_invalid')
    for parent in [*reversed(path.parents), path]:
        info = parent.lstat()
        require(not stat.S_ISLNK(info.st_mode), 'path_untrusted', check='symlink')
        require(info.st_uid == 0, 'path_untrusted', check='not_root_owned')
        require(not info.st_mode & 0o022, 'path_untrusted', check='group_or_other_writable')
        if parent != path:
            require(stat.S_ISDIR(info.st_mode), 'path_untrusted', check='parent_not_directory')
    return path


def read_file(path, limit=MAX_FILE):
    path = trusted_path(str(path))
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK), 'rb') as handle:
        before = os.fstat(handle.fileno())
        require(stat.S_ISREG(before.st_mode), 'file_untrusted', check='not_regular')
        require(before.st_uid == 0, 'file_untrusted', check='not_root_owned')
        require(before.st_nlink == 1, 'file_untrusted', check='link_count')
        require(not before.st_mode & 0o022, 'file_untrusted', check='group_or_other_writable')
        require(before.st_size <= limit, 'file_untrusted', check='too_large')
        data = handle.read(limit + 1)
        after = os.fstat(handle.fileno())
    require((before.st_dev, before.st_ino, before.st_mtime_ns, before.st_size)
            == (after.st_dev, after.st_ino, after.st_mtime_ns, after.st_size)
            and len(data) == before.st_size, 'file_changed_during_read')
    return data


def decode_json(data):
    def unique(pairs):
        result = {}
        for key, value in pairs:
            require(key not in result, 'json_duplicate_key')
            result[key] = value
        return result
    try:
        return json.loads(data, object_pairs_hook=unique)
    except (UnicodeError, ValueError):
        raise AutoError('json_invalid') from None


def package_read(directory):
    directory = trusted_path(str(directory))
    require(directory.is_dir(), 'package_directory_required')
    manifest_data = read_file(directory / 'manifest.json', 1024 * 1024)
    manifest = decode_json(manifest_data)
    require(isinstance(manifest, dict) and manifest.get('schema_version') == 1
            and manifest.get('name') == 'soo' and manifest.get('target') == 'x86_64-unknown-linux-gnu'
            and isinstance(manifest.get('binary_sha256'), str)
            and bool(HEX.fullmatch(manifest['binary_sha256']))
            and isinstance(manifest.get('files'), dict), 'package_manifest_invalid')
    files = manifest['files']
    require(REQUIRED_FILES <= set(files) and not {'manifest.json', 'SHA256SUMS'} & set(files)
            and len(files) <= 512, 'package_manifest_files_invalid')
    payload = {}
    for name, expected in files.items():
        require(isinstance(name, str) and name == str(PurePosixPath(name))
                and not name.startswith('/') and '..' not in PurePosixPath(name).parts
                and bool(re.fullmatch(r'[A-Za-z0-9_./-]+', name))
                and isinstance(expected, str) and bool(HEX.fullmatch(expected)), 'package_member_invalid')
        data = read_file(directory / name)
        require(digest(data) == expected, 'package_file_sha256_mismatch')
        payload[name] = data
    require(manifest['binary_sha256'] == files['soo'], 'package_binary_identity_mismatch')
    actual = set()
    for path in directory.rglob('*'):
        trusted_path(str(path))
        if not path.is_dir():
            actual.add(path.relative_to(directory).as_posix())
    require(actual == set(files) | {'manifest.json', 'SHA256SUMS'}, 'package_members_mismatch')
    sums_data = read_file(directory / 'SHA256SUMS', 1024 * 1024)
    sums = {}
    for line in sums_data.decode('ascii').splitlines():
        require(len(line) > 66 and line[64:66] == '  ' and bool(HEX.fullmatch(line[:64])),
                'package_checksums_invalid')
        require(line[66:] not in sums, 'package_checksums_invalid')
        sums[line[66:]] = line[:64]
    require(sums == {**files, 'manifest.json': digest(manifest_data)}, 'package_checksums_mismatch')
    payload['manifest.json'], payload['SHA256SUMS'] = manifest_data, sums_data
    return manifest, payload


def load_core(data, filename):
    module = types.ModuleType('soo_migrate_frozen')
    module.__file__ = str(filename)
    exec(compile(data, str(filename), 'exec'), module.__dict__)
    return module


@contextlib.contextmanager
def auto_lock(core, wait=False):
    import fcntl
    core.no_symlinks(AUTO_LOCK, missing=True)
    fd = os.open(AUTO_LOCK, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    try:
        info = os.fstat(fd)
        require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and info.st_nlink == 1
                and stat.S_IMODE(info.st_mode) == 0o600, 'auto_lock_untrusted')
        deadline = time.monotonic() + (60 if wait else 0)
        while True:
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                require(wait and time.monotonic() < deadline, 'another_auto_migration_running')
                time.sleep(0.1)
        yield
    finally:
        os.close(fd)


def run_path(value):
    path = trusted_path(value)
    require(path.parent == RUN_ROOT and bool(re.fullmatch(r'[0-9a-f]{32}', path.name))
            and stat.S_IMODE(path.stat().st_mode) == 0o700, 'run_directory_invalid')
    return path


def save(core, directory, state):
    state['updated_unix'] = time.time()
    temp = directory / ('state-' + uuid.uuid4().hex + '.tmp')
    core.create_file(temp, core.encoded(state))
    current = directory / 'state.json'
    if current.exists():
        read_file(current, 1024 * 1024)
    os.replace(temp, current)
    core.fsync_directory(directory)


def controller_properties(unit):
    names = ('Id', 'LoadState', 'ActiveState', 'SubState', 'Result', 'MainPID', 'ControlGroup', 'ExecMainCode', 'ExecMainStatus')
    result = subprocess.run(['systemctl', 'show', unit, '--no-pager', '--all', '--property=' + ','.join(names)],
                            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            timeout=20, env=FIXED_ENV)
    props = dict(line.split('=', 1) for line in result.stdout.decode().splitlines() if '=' in line)
    require(set(names) <= set(props) and props['Id'] == unit
            and (result.returncode == 0 or props['LoadState'] == 'not-found'),
            'controller_query_failed')
    return props


def frozen_run(directory):
    directory = run_path(str(directory))
    request_data = read_file(directory / 'request.json', 1024 * 1024)
    request = decode_json(request_data)
    require(request['schema_version'] == 1 and request['run_directory'] == str(directory)
            and request['controller'] == 'soo-migrate-auto-' + directory.name + '.service'
            and request['mode'] in ('apply', 'prepare_only'), 'run_identity_invalid')
    manifest, payload = package_read(directory / 'package')
    require(digest(payload['manifest.json']) == request['manifest_sha256'], 'frozen_package_changed')
    core = load_core(payload['soo-migrate.py'], directory / 'package' / 'soo-migrate.py')
    state = decode_json(read_file(directory / 'state.json', 1024 * 1024))
    require(state['run_directory'] == str(directory) and state['controller'] == request['controller'],
            'run_state_identity_invalid')
    return core, request, state, digest(request_data)


def observed_state(core, state):
    if state.get('transaction'):
        directory = core.absolute(state['transaction'])
        require(directory.parent == core.TRANSACTIONS
                and bool(re.fullmatch(r'[0-9a-f]{32}', directory.name)), 'transaction_path_invalid')
        current = core.json_read(directory / 'state.json')
        if state.get('plan_sha256'):
            core.load_transaction(str(directory), state['plan_sha256'])
        state = {**state, 'state': current['state'], 'core_failure': current.get('failure')}
    return state


def public_result(core, state, controller=None):
    current = observed_state(core, state)
    value = {key: current.get(key) for key in ('run_directory', 'transaction', 'plan_sha256', 'controller', 'state', 'reason')}
    complete = state.get('controller_completed', False)
    if controller is not None:
        complete = complete and controller['MainPID'] == '0' and not core.cgroup_pids(controller['ControlGroup'])
    value.update(schema_version=1, terminal=current['state'] in TERMINAL and complete,
                 rollback_command=None, apply_command=None,
                 deferred_features=current.get('deferred_features', []),
                 runtime_changes=current.get('runtime_changes', []),
                 acceptance='listener_and_panel_sync_only')
    if current.get('diagnostic'):
        value['diagnostic'] = current['diagnostic']
    if value['transaction'] and value['plan_sha256']:
        command = [current['python'], '-I', '-B', current['run_directory'] + '/package/soo-migrate.py']
        tail = ['--transaction', value['transaction'], '--plan-sha256', value['plan_sha256']]
        if current['state'] in ('applied', 'applying', 'rolling_back', 'rollback_failed'):
            value['rollback_command'] = ' '.join(command + ['rollback'] + tail)
        if current['state'] == 'prepared' and not current.get('reason'):
            value['apply_command'] = ' '.join(command + ['apply'] + tail)
    if controller is not None:
        value['controller_active_state'] = controller['ActiveState']
        value['controller_sub_state'] = controller['SubState']
        value['controller_result'] = controller['Result']
        value['controller_exit_status'] = controller['ExecMainStatus']
    return value


def reject_unfinished(core, exclude=None):
    if RUN_ROOT.exists():
        for path in RUN_ROOT.iterdir():
            if path == exclude:
                continue
            old_core, _, state, _ = frozen_run(path)
            current = observed_state(old_core, state)
            require(current['state'] in ('applied', 'rolled_back', 'failed', 'prepare_failed'),
                    'unfinished_run_requires_attention')
    if core.TRANSACTIONS.exists():
        core.no_symlinks(core.TRANSACTIONS)
        for path in core.TRANSACTIONS.iterdir():
            require(path.is_dir() and bool(re.fullmatch(r'[0-9a-f]{32}', path.name)),
                    'transaction_inventory_invalid')
            current = core.json_read(path / 'state.json')
            require(current['state'] not in UNFINISHED, 'unfinished_transaction_requires_attention')


def listen_address(source):
    rows = [row for row in source['listeners'] if row['transport'] == 'tcp']
    require(len(rows) == 1, 'source_listen_layout_unsupported')
    row = rows[0]
    packed = bytes.fromhex(row['address_hex'])
    if sys.byteorder == 'little':
        packed = b''.join(packed[i:i + 4][::-1] for i in range(0, len(packed), 4))
    address = ipaddress.ip_address(packed)
    require(address.version == row['family'], 'source_listen_layout_unsupported')
    return str(address)


def reject_blockers(blockers):
    if blockers:
        first = dict(blockers[0])
        reason = first.pop('reason')
        raise AutoError(reason, **first, blockers=blockers)


def strip_legacy_fields(fields, changes, protocol, known_fields=()):
    # Only field compatibility errors may be accumulated. Identity, input
    # trust and state checks still abort immediately, without a partial plan.
    blockers = []

    def check(ok, reason, field):
        if not ok:
            error = {'field': field, 'reason': reason}
            if error not in blockers:
                blockers.append(error)

    def remove(name, permitted, reason):
        if name in fields:
            check(fields[name] in permitted, reason, name)
            del fields[name]
            changes.append({'field': name, 'action': 'remove_explicit_inactive_field'})

    def adapt(name, permitted, reason):
        if name in fields:
            check(fields.pop(name) in permitted, reason, name)
        changes.append({'field': name, 'action': RUNTIME_ACTIONS[name]})

    for name, action in DEFERRED_ACTIONS.items():
        if name not in fields:
            continue
        value = fields.pop(name)
        check(value in ('true', 'false'), 'forbidden_bit_torrent_unsupported', name)
        enabled = value == 'true'
        changes.append({'field': name, 'action': action if enabled else 'remove_explicit_inactive_field'})
    if 'submit_alive_ip_min_traffic' in fields:
        value = fields['submit_alive_ip_min_traffic']
        # Compare decimal text to avoid Python's integer digit limit while
        # accepting leading zeros exactly as the product's u64 parser does.
        significant = value.lstrip('0') or '0'
        check(value.isascii() and value.isdecimal()
              and (len(significant), significant) <= (len(MAX_ALIVE_IP_TRAFFIC_KB), MAX_ALIVE_IP_TRAFFIC_KB),
              'submit_alive_ip_min_traffic_unsupported', 'submit_alive_ip_min_traffic')
    for name, minimum, maximum in (('user_tcp_limit', '0', '4294967295'),
                                    ('redis_tcp_limit_db', '0', '9223372036854775807'),
                                    ('dns_cache_time', '0', '525600'),
                                    ('geo_update_interval', '1', '8760')):
        if name in fields:
            value = fields[name]
            significant = value.lstrip('0') or '0'
            check(value.isascii() and value.isdecimal()
                  and (len(minimum), minimum) <= (len(significant), significant)
                  <= (len(maximum), maximum), 'source_network_field_invalid', name)
    for name in ('redis_tcp_limit_enable', 'redis_tcp_limit_tls', 'geo_update_enable'):
        if name in fields:
            check(fields[name] in ('true', 'false'), 'source_network_field_invalid', name)
    if 'dns_strategy' in fields:
        check(fields['dns_strategy'] in ('ipv4_first', 'ipv6_first', 'ipv4_only', 'ipv6_only'),
              'source_network_field_invalid', 'dns_strategy')
    if fields.get('redis_tcp_limit_enable') == 'true':
        check(bool(fields.get('redis_tcp_limit_addr')), 'source_network_field_invalid', 'redis_tcp_limit_addr')
    for name in ('user_conn_limit', 'user_speed_limit', 'node_speed_limit',
                 'submit_traffic_min_traffic'):
        remove(name, {'0'}, 'nonzero_legacy_limit_unsupported')
    for name in ('sniff_redirect', 'detect_packet', 'auto_update', 'access_log_enable'):
        remove(name, {'false'}, 'enabled_legacy_feature_unsupported')
    remove('tunnel_enable', {'false'}, 'enabled_legacy_feature_unsupported')
    remove('tunnel_proxy_protocol', {'true', 'false'}, 'source_config_field_unsupported')
    remove('log_level', {'info'}, 'legacy_log_level_unsupported')
    if fields.get('api') == 'webapi':
        remove('db_port', {''}, 'nonempty_template_field_unsupported')
    if protocol == 'v2ray' and fields.get('vless') == 'false':
        remove('vless_flow', {''}, 'nonempty_template_field_unsupported')
        if all(fields.get(name) == '' for name in ('cert_file', 'key_file', 'cert_domain', 'cert_mode')):
            remove('cert_mode', {''}, 'nonempty_template_field_unsupported')
            remove('cert_key_length', {'ec-256'}, 'source_config_field_unsupported')
            remove('force_close_ssl', {'false'}, 'enabled_legacy_feature_unsupported')
            remove('v2ray_reduce_memory', {'false'}, 'enabled_legacy_feature_unsupported')
    if 'vless' in fields:
        check(protocol == 'v2ray', 'vless_field_not_applicable', 'vless')
        remove('vless', {'false'}, 'vless_not_supported')
    adapt('random_interval_range', {'0', '10'}, 'random_interval_range_unsupported')
    adapt('log_file_dir', {'', 'false', '/etc/soga/'}, 'log_file_dir_unsupported')
    # sniff_redirect and detect_packet checked above. Audit lists remain inactive;
    # routing/DNS resources are copied, frozen, and checked by the target binary.
    adapt('domain_sniff', {'', 'tls,http,quic'}, 'domain_sniff_unsupported')
    if protocol == 'ssr':
        check(fields.get('ssr_cid_limit') == 'false', 'ssr_cid_limit_explicit_false_required',
              'ssr_cid_limit')
    if protocol == 'v2ray':
        adapt('vmess_auth_mode', {'auto', 'aead'}, 'vmess_auth_mode_explicit_aead_required')
    if 'soga_key' in fields:
        del fields['soga_key']
        changes.append({'field': 'soga_key', 'action': 'remove_source_license'})
    # These documented empty template values enable no feature. Nonempty values
    # are deliberately rejected, including credentials for another panel API.
    for name in ('nodes', 'db_host', 'db_name', 'db_user', 'db_password',
                 'v2ray_fallback_addr', 'v2ray_fallback_port', 'trojan_remote_addr',
                 'trojan_remote_port', 'cert_domain', 'dns_provider'):
        remove(name, {''}, 'nonempty_template_field_unsupported')
    for name in ('cert_file', 'key_file'):
        if fields.get(name) == '' and protocol != 'trojan':
            del fields[name]
            changes.append({'field': name, 'action': 'remove_empty_non_tls_path'})
        elif fields.get(name) and protocol != 'trojan':
            check(False, 'non_trojan_tls_files_unsupported', name)
    for name in fields:
        check(name in CONFIG_KEYS, 'source_config_field_unsupported',
              name if name in known_fields else 'unknown')
    reject_blockers(blockers)


def convert_config(core, source):
    require(len(source['auxiliary_files']) == len(core.DEFAULT_AUXILIARY)
            and {item['flag'] for item in source['auxiliary_files']} == set(core.DEFAULT_AUXILIARY),
            'source_implicit_auxiliary_files_unsupported')
    record, data = core.file_record(source['config']['path'])
    require(record == source['config'], 'source_config_changed_before_conversion')
    original = core.flat_config(data)
    fields = core.read_effective_source_config(source)
    # Direct node/key override is observed. Other environment values must not
    # erase unsupported features (including unsupported defaults) in the file.
    original_changes = []
    changes = [{'field': name, 'action': 'read_effective_environment_value'}
               for name in sorted(fields) if name not in original or fields[name] != original[name]]
    blockers = {}
    for stage, layer, actions in (('convert_original', dict(original), original_changes),
                                  ('convert_effective', fields, changes)):
        try:
            strip_legacy_fields(layer, actions, source['node']['protocol'], core.SOGA_CONFIG_KEYS)
        except AutoError as error:
            if not error.diagnostic.get('blockers'):
                raise
            for issue in error.diagnostic['blockers']:
                blockers.setdefault((issue['field'], issue['reason']),
                                    {**issue, 'stage': stage, 'file_role': 'source_config'})
    reject_blockers(list(blockers.values()))
    for field in core.preserve_source_network_files(fields, source):
        changes.append({'field': field, 'action': 'preserve_source_auxiliary'})
    fields['soo_soga_route_compatibility'] = 'true'
    changes.append({'field': 'soo_soga_route_compatibility', 'action': 'require_explicit_route_health_off'})
    for field in ('routes_url', 'dns_config_url', 'geo_site_url', 'geo_ip_url'):
        if fields.get(field):
            changes.append({'field': field, 'action': 'retain_remote_url_response_not_frozen'})
    if fields.get('geo_update_enable') == 'true':
        changes.append({'field': 'geo_update_enable', 'action': 'retain_remote_geo_updates'})
    # An override cannot hide a feature enabled in the original file. Keep
    # its warning even when the effective value has explicitly disabled it.
    deferred = {item['field'] for item in original_changes if item['action'] in DEFERRED_ACTIONS.values()}
    for change in changes:
        if change['field'] in deferred and change['action'] == 'remove_explicit_inactive_field':
            change['action'] = DEFERRED_ACTIONS[change['field']]
    require(bool(fields.get('webapi_key')) and 'soo_webapi_key_env' not in fields
            and 'soo_redis_url_env' not in fields, 'automatic_environment_credentials_unsupported')
    if 'ban_private_ip' not in fields:
        fields['ban_private_ip'] = 'false'
        changes.append({'field': 'ban_private_ip', 'action': 'preserve_soga_default_false'})
    if fields.get('listen'):
        core.validate_listen(fields, source)
    fields['listen'] = listen_address(source)
    changes.append({'field': 'listen', 'action': 'preserve_actual_listener'})
    if 'soo_listen_port' in fields:
        core.validate_listen(fields, source)
    new_ip = {'redis_ip_limit_enable', 'redis_ip_limit_addr', 'redis_ip_limit_password',
              'redis_ip_limit_db', 'redis_ip_limit_tls', 'redis_ip_limit_expiry'}
    ip_key = 'redis_ip_limit_enable' if new_ip & set(fields) else 'redis_enable'
    for key in (ip_key, 'redis_speed_limit_enable', 'redis_tcp_limit_enable'):
        require(fields.get(key, 'false') in ('true', 'false'), 'redis_switch_invalid', field=key)
    max_connections = fields.get('soo_redis_max_connections_per_user', '0')
    require(max_connections.isascii() and max_connections.isdecimal(), 'redis_connection_limit_invalid',
            field='soo_redis_max_connections_per_user')
    enabled = fields.get(ip_key, 'false') == 'true' or fields.get('redis_speed_limit_enable', 'false') == 'true' or bool(max_connections.lstrip('0'))
    if enabled and 'soo_redis_namespace' not in fields:
        fields['soo_redis_namespace'] = 'soo-' + digest(fields['webapi_url'].rstrip('/').encode())[:60]
        changes.append({'field': 'soo_redis_namespace', 'action': 'derive_panel_url_namespace'})
    require(core.node_identity(fields) == source['node'], 'converted_node_identity_changed')
    core.validate_listen(fields, source)
    data = ('\n'.join(key + '=' + value for key, value in fields.items()) + '\n').encode()
    return data, changes, enabled


def original_network_config(core, source, converted):
    # Keep effective credentials/node/listener identity, but validate every network
    # option in the original file even if an environment override replaced it.
    record, original = core.file_record(source['config']['path'])
    require(record == source['config'], 'source_config_changed_before_conversion')
    original, fields = core.flat_config(original), core.flat_config(converted)
    for name in NETWORK_KEYS:
        if name in original:
            fields[name] = original[name]
        else:
            fields.pop(name, None)
    return ('\n'.join(key + '=' + value for key, value in fields.items()) + '\n').encode()


def failure_reason(error, core):
    if isinstance(error, (AutoError, core.MigrationError)) and error.args:
        reason = error.args[0]
        if isinstance(reason, str) and re.fullmatch(r'[a-z0-9_]+', reason):
            return reason
    return 'local_state_or_io_error'


def reported_changes(report, actions):
    selected = {change['field'] for item in report for change in item['changes']
                if change['action'] == actions.get(change['field'])}
    return [{'field': key, 'action': actions[key]} for key in sorted(selected)]


def deferred_features(report):
    return reported_changes(report, DEFERRED_ACTIONS)


def runtime_changes(report):
    return reported_changes(report, RUNTIME_ACTIONS)


def transaction_directories(core):
    if not core.TRANSACTIONS.exists():
        return set()
    return {str(path) for path in core.TRANSACTIONS.iterdir() if path.is_dir()}


def controller_work(core, directory, request, state):
    # Caller holds both locks through the error receipt and transaction lookup.
    previous = None
    try:
        reject_unfinished(core, directory)
        state['state'] = 'preflighting'
        save(core, directory, state)
        sources = core.discover_sources()
        require(bool(sources), 'no_running_soga')
        core.create_directory(directory / 'configs')
        rows, report, blockers = [], [], []
        validation_configs = {}
        namespaces, panels = {}, {}
        for source in sources:
            name = 'node-' + str(source['node']['node_id']) + '-' + source['node']['scope'][:16]
            try:
                with core.failure_context(stage='convert_source', source_unit=source['unit']):
                    data, changes, redis_enabled = convert_config(core, source)
            except AutoError as error:
                if not error.diagnostic.get('blockers'):
                    raise
                blockers.extend({**issue, 'source_unit': source['unit']}
                                for issue in error.diagnostic['blockers'])
                continue
            fields = core.flat_config(data)
            validation_configs[source['unit']] = original_network_config(core, source, data)
            if redis_enabled:
                panel = core.panel_endpoint(fields['webapi_url'], 0)
                namespace = fields['soo_redis_namespace']
                require(panel not in namespaces or namespaces[panel] == namespace, 'panel_namespace_conflict')
                require(namespace not in panels or panels[namespace] == panel, 'namespace_panel_conflict')
                namespaces[panel], panels[namespace] = namespace, panel
            config = directory / 'configs' / (name + '.conf')
            core.create_file(config, data)
            rows.append({'source_unit': source['unit'], 'instance': name, 'config': str(config), 'environment_file': None})
            report.append({'source_unit': source['unit'], 'instance': name, 'changes': changes,
                           'redis_isolated_from_soga': redis_enabled or fields.get('redis_tcp_limit_enable') == 'true'})
        reject_blockers(blockers)
        state['deferred_features'] = deferred_features(report)
        state['runtime_changes'] = runtime_changes(report)
        core.create_file(directory / 'conversion.json', core.encoded({'schema_version': 1, 'instances': report}))
        mapping = directory / 'mapping.json'
        core.create_file(mapping, core.encoded({'schema_version': 1, 'instances': rows}))
        require(core.sources_equal(sources, core.discover_sources()), 'sources_changed_during_conversion')
        previous = transaction_directories(core)
        state['state'] = 'preparing'
        save(core, directory, state)
        manifest = core.json_read(directory / 'package' / 'manifest.json')
        result = core.prepare(str(directory / 'package' / 'soo'), manifest['binary_sha256'], str(mapping),
                              validation_configs=validation_configs)
        state.update(transaction=result['transaction'], plan_sha256=result['plan_sha256'])
        tx, plan = core.load_transaction(result['transaction'], result['plan_sha256'])
        require(core.sources_equal(sources, [item['source'] for item in sorted(plan['instances'], key=lambda item: item['source']['unit'])]),
                'sources_changed_before_prepare_completed')
        state['state'] = 'prepared'
        save(core, directory, state)
        if request['mode'] == 'apply':
            state['state'] = 'applying'
            save(core, directory, state)
            core.apply_transaction(tx, plan)
            state['state'] = tx.state['state']
            save(core, directory, state)
        state['controller_completed'] = True
        save(core, directory, state)
        return 0
    except BaseException as error:
        state['reason'] = failure_reason(error, core)
        state['diagnostic'] = {'stage': state['state'], **getattr(error, 'diagnostic', {})}
        if previous is not None and not state.get('transaction'):
            created = transaction_directories(core) - previous
            if len(created) == 1:
                state['transaction'] = created.pop()
        state['state'] = 'failed'
        state = observed_state(core, state)
        state['controller_completed'] = True
        save(core, directory, state)
        return 1


def execute_controller(directory, request_sha):
    core, request, state, actual_sha = frozen_run(directory)
    require(actual_sha == request_sha and state['state'] == 'submitted', 'controller_request_invalid')
    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, core.interrupted)
    try:
        with auto_lock(core, wait=True), core.machine_lock():
            return controller_work(core, directory, request, state)
    except BaseException as error:
        state.update(state='failed', reason=failure_reason(error, core), controller_completed=True)
        state['diagnostic'] = {'stage': 'controller', **getattr(error, 'diagnostic', {})}
        save(core, directory, state)
        return 1


def submit(package, prepare_only):
    manifest, payload = package_read(package)
    require(read_file(Path(__file__).absolute()) == payload['soo-migrate-auto.py'], 'entrypoint_package_mismatch')
    core = load_core(payload['soo-migrate.py'], Path(package) / 'soo-migrate.py')
    core.valid_elf(payload['soo'])
    with auto_lock(core):
        reject_unfinished(core)
        core.root_directory(RUN_ROOT, 0o700)
        require(stat.S_IMODE(RUN_ROOT.stat().st_mode) == 0o700, 'run_root_permissions_invalid')
        directory = RUN_ROOT / uuid.uuid4().hex
        core.create_directory(directory)
        core.create_directory(directory / 'package')
        for name, data in payload.items():
            target = directory / 'package' / name
            if not target.parent.exists():
                core.root_directory(target.parent, 0o700)
            core.create_file(target, data, 0o700 if name == 'soo' else 0o600)
        python = str(Path(sys.executable).resolve())
        require(bool(SAFE_PATH.fullmatch(python)), 'python_path_invalid')
        controller = 'soo-migrate-auto-' + directory.name + '.service'
        request = {'schema_version': 1, 'run_directory': str(directory), 'controller': controller,
                   'manifest_sha256': digest(payload['manifest.json']), 'mode': 'prepare_only' if prepare_only else 'apply'}
        request_data = core.encoded(request)
        core.create_file(directory / 'request.json', request_data)
        state = {'schema_version': 1, 'run_directory': str(directory), 'controller': controller,
                 'transaction': None, 'plan_sha256': None, 'state': 'submitted', 'reason': None,
                 'python': python, 'controller_completed': False}
        save(core, directory, state)
        try:
            core.command(['systemd-run', '--quiet', '--unit=' + controller, '--remain-after-exit',
                          '--property=Type=exec', '--property=UMask=0077', '--property=KillMode=control-group',
                          '--property=TimeoutStopSec=900', '--property=Restart=no',
                          python, '-I', '-B', str(directory / 'package' / 'soo-migrate-auto.py'),
                          '--_controller', str(directory), '--_request-sha256', digest(request_data)], timeout=30)
        except BaseException:
            # A timed-out D-Bus submission may have started the controller.
            # Keep submitted state so a new invocation cannot hide uncertainty.
            return {**public_result(core, state), 'reason': 'controller_submission_unconfirmed'}, 1
    # Only the observer receives terminal/SSH signals; never signal the unit.
    for sig in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, lambda _number, _frame: None)
    deadline = time.monotonic() + 24 * 60 * 60
    while True:
        props = controller_properties(controller)
        # Read the durable receipt after process state: a fast failure can finish
        # between the two reads and must not be mistaken for a missing receipt.
        state = core.json_read(directory / 'state.json')
        if state['controller_completed'] and props['MainPID'] == '0':
            result = public_result(core, state, props)
            expected = 'prepared' if prepare_only else 'applied'
            success = (result['state'] == expected and result['terminal']
                       and props['ActiveState'] == 'active' and props['SubState'] == 'exited'
                       and props['Result'] == 'success' and props['ExecMainStatus'] == '0')
            return result, 0 if success else 1
        if props['LoadState'] == 'not-found' or (props['ActiveState'] in ('inactive', 'failed') and props['MainPID'] == '0'):
            return {**public_result(core, state, props), 'reason': 'controller_ended_without_receipt', 'terminal': False}, 1
        if time.monotonic() >= deadline:
            return {**public_result(core, state, props), 'reason': 'controller_wait_deadline', 'terminal': False}, 1
        time.sleep(0.25)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument('--package')
    group.add_argument('--status')
    group.add_argument('--_controller', help=argparse.SUPPRESS)
    parser.add_argument('--prepare-only', action='store_true')
    parser.add_argument('--_request-sha256', help=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    try:
        require(sys.platform == 'linux' and sys.version_info >= (3, 9), 'linux_python39_required')
        require(sys.flags.optimize == 0, 'python_optimization_not_supported')
        require(os.geteuid() == 0, 'root_required')
        require(not args.prepare_only or args.package, 'prepare_only_requires_package')
        require(bool(args._controller) == bool(args._request_sha256), 'internal_arguments_invalid')
        os.umask(0o077)
        sys.dont_write_bytecode = True
        if args._controller:
            return execute_controller(run_path(args._controller), args._request_sha256)
        if args.status:
            core, _, state, _ = frozen_run(run_path(args.status))
            value, code = public_result(core, state, controller_properties(state['controller'])), 0
        else:
            value, code = submit(args.package, args.prepare_only)
        print(json.dumps(value, sort_keys=True))
        return code
    except Exception as error:
        reason = 'local_state_or_io_error'
        if isinstance(error, AutoError) or (type(error).__module__ == 'soo_migrate_frozen' and type(error).__name__ == 'MigrationError'):
            if error.args and isinstance(error.args[0], str) and re.fullmatch(r'[a-z0-9_]+', error.args[0]):
                reason = error.args[0]
        diagnostic = {'stage': 'status' if args.status else 'submit', **getattr(error, 'diagnostic', {})}
        print(json.dumps({'schema_version': 1, 'state': 'failed', 'reason': reason, 'diagnostic': diagnostic,
                          'run_directory': args.status, 'deferred_features': [], 'runtime_changes': [],
                          'transaction': None, 'plan_sha256': None, 'controller': None, 'rollback_command': None}))
        return 1


if __name__ == '__main__':
    sys.exit(main())
