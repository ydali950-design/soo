#!/usr/bin/env python3
"""Restricted, journaled Linux/systemd soga -> soo migration (stdlib only).

No automatic configuration translation. See soo-migrate.schema.md before use.
Every public error is a fixed category; subprocess output is never echoed.
"""

import argparse
import contextlib
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import signal
import stat
import struct
import subprocess
import sys
import time
import uuid
from urllib.parse import urlsplit


TRANSACTIONS = Path('/var/lib/soo-migrate')
RELEASES = Path('/opt/soo/releases')
CONFIGS = Path('/etc/soo')
UNITS = Path('/etc/systemd/system')
STATE_DIRECTORY = Path('/var/lib/soo')
LOCK = Path('/run/soo-migrate.lock')
PROC = Path('/proc')
CGROUP = Path('/sys/fs/cgroup')
CHECK_ROOT = Path('/opt/soo/checks')
SYSTEMCTL = 'systemctl'
JOURNALCTL = 'journalctl'
USERADD = 'useradd'
MAX_TEXT = 256 * 1024
MAX_BINARY = 256 * 1024 * 1024
STOP_SECONDS = 180
# Linux soga 2.14.0 -h. Do not infer these paths from -c or WorkingDirectory.
DEFAULT_AUXILIARY = {'-b': '/etc/soga/blockList', '-w': '/etc/soga/whiteList',
                     '-r': '/etc/soga/routes.toml', '-d': '/etc/soga/dns.yml'}
NETWORK_FILES = {'soo_routes': ('routes.toml', MAX_TEXT),
                 'soo_dns_rules': ('dns.yml', MAX_TEXT),
                 'soo_geosite': ('geosite.dat', 32 * 1024 * 1024),
                 'soo_geoip': ('geoip.dat', 32 * 1024 * 1024)}
SAFE_PATH = re.compile(r'/[A-Za-z0-9_./@:+-]+\Z')
UNIT_NAME = re.compile(r'[A-Za-z0-9_][A-Za-z0-9_.@-]{0,180}\.service\Z')
INSTANCE = re.compile(r'[a-z0-9]+(?:-[a-z0-9]+)*\Z')
HEX = re.compile(r'[0-9a-f]{64}\Z')
# Exact interface names from the reviewed soga configuration tables and concrete
# DNS-provider examples. Placeholders and decorated deprecated names are omitted.
# This is a configuration-key catalogue, not a whitelist of machine environment.
SOGA_CONFIG_KEYS = frozenset('''access_log_clickhouse_addr
access_log_clickhouse_auto_create access_log_clickhouse_batch_size
access_log_clickhouse_database access_log_clickhouse_password
access_log_clickhouse_table access_log_clickhouse_tls access_log_clickhouse_user
access_log_dir access_log_enable access_log_mode access_log_retention_hours
anytls_fallback_addr anytls_fallback_port api auto_out_ip auto_update ban_private_ip
block_list_url block_list_white_user_id cert_domain cert_file cert_key_length
cert_mode check_interval conn_limit_expiry db_host db_max_conn db_max_idle_conn
db_max_idle_time db_name db_password db_port db_user default_dns detect_packet
detect_packet_max_len dns_cache_time dns_config_url dns_provider dns_strategy
domain_sniff dy_limit_duration dy_limit_enable dy_limit_speed dy_limit_time
dy_limit_trigger_speed dy_limit_trigger_time dy_limit_white_user_id
forbidden_bit_torrent forbidden_ports force_close_ssl force_proxy_protocol
geo_ip_url geo_site_url geo_update_enable geo_update_interval ip_user_cache_save_dir
ip_user_cache_save_enable ip_user_cache_time key_file listen log_file_dir
log_file_retention_days log_level mieru_force_user_hint mptcp mu_regex mu_suffix
node_id node_speed_limit nodes proxy_protocol random_interval_range redis_addr
redis_db redis_enable redis_ip_limit_addr redis_ip_limit_db redis_ip_limit_enable
redis_ip_limit_expiry redis_ip_limit_password redis_ip_limit_tls redis_password
redis_speed_limit_addr redis_speed_limit_db redis_speed_limit_enable
redis_speed_limit_password redis_speed_limit_sync_interval redis_speed_limit_tls
redis_tcp_limit_addr redis_tcp_limit_db redis_tcp_limit_enable
redis_tcp_limit_password redis_tcp_limit_tls redis_tls routes_url server_type
sniff_redirect sniff_timeout soga_key ss_invalid_access_count
ss_invalid_access_duration ss_invalid_access_enable ss_invalid_access_forbidden_time
ss_obfs_mode ss_obfs_udp ssr_cid_limit sub_type submit_alive_ip_min_traffic
submit_interval submit_real_ip submit_traffic_min_traffic tcp_timeout tfo tls_alpn
tls_cipher_suites tls_max_version tls_min_version tls_prefer_server_cipher_suites
trojan_remote_addr trojan_remote_port type udp_proxy_protocol udp_timeout
user_conn_limit user_ip_limit_cidr_prefix_v4 user_ip_limit_cidr_prefix_v6
user_speed_limit user_tcp_limit v2ray_fallback_addr v2ray_fallback_port
v2ray_reduce_memory vmess_aead_invalid_access_count
vmess_aead_invalid_access_duration vmess_aead_invalid_access_enable
vmess_aead_invalid_access_forbidden_time vmess_auth_mode webapi_key webapi_url
white_list_url whmcs_alter_id whmcs_method whmcs_net whmcs_obfs whmcs_password
whmcs_port whmcs_protocol whmcs_rate whmcs_service_name whmcs_tls whmcs_ws_path
DNS_ALICLOUD_ACCESS_KEY DNS_ALICLOUD_SECRET_KEY DNS_Ali_Key DNS_Ali_Secret
DNS_CF_Account_ID DNS_CF_Email DNS_CF_Key DNS_CF_Token DNS_CF_Zone_ID
DNS_DP_Id DNS_DP_Key DNS_GD_Key DNS_GD_Secret DNS_NAMECHEAP_API_KEY
DNS_NAMECHEAP_API_USER DNS_NAMECHEAP_SOURCEIP DNS_Namesilo_Key
DNS_TENCENTCLOUD_SECRET_ID DNS_TENCENTCLOUD_SECRET_KEY DNS_Tencent_SecretId
DNS_Tencent_SecretKey'''.split()) | frozenset(('vless', 'vless_flow', 'tunnel_enable', 'tunnel_proxy_protocol'))
# These exact soo extensions are accepted only from the reviewed file. Source
# environment must not activate target-only features or redirect target storage.
SOO_TARGET_CONFIG_KEYS = frozenset('''soo_webapi_key_env soo_listen_port
soo_state_database soo_routes soo_dns_rules soo_geosite soo_geoip soo_soga_route_compatibility
soo_request_timeout_secs soo_stale_secs
soo_proxy_trusted_cidrs soo_max_connections soo_handshake_timeout_secs
soo_connect_timeout_secs soo_max_udp_targets soo_max_udp_sockets
soo_allow_http_loopback soo_redis_url_env soo_redis_namespace soo_redis_timeout_secs
soo_redis_max_connections_per_user'''.split())
PROPERTIES = ('Id', 'LoadState', 'ActiveState', 'SubState', 'MainPID',
              'UnitFileState', 'FragmentPath', 'DropInPaths', 'Type', 'User',
              'Group', 'WorkingDirectory', 'Environment', 'EnvironmentFiles',
              'PassEnvironment', 'UnsetEnvironment', 'ExecStart', 'ExecStartPre',
              'ExecStartPost', 'ExecStop', 'ExecStopPost', 'ExecCondition',
              'ExecReload', 'ControlGroup', 'InvocationID', 'KillMode',
              'RootDirectory', 'RootImage', 'PrivateNetwork', 'DynamicUser',
              'NetworkNamespacePath', 'TriggeredBy', 'NRestarts', 'Result',
              'ExecMainCode', 'ExecMainStatus', 'NeedDaemonReload')
# systemd 252 omits these empty D-Bus arrays even with show --all:
# EnvironmentFiles: a(sb); command properties: a(sasbttttuii).
# No scalar identity or launch property receives a missing-value default.
EMPTY_ARRAY_PROPERTIES = frozenset(('EnvironmentFiles', 'ExecCondition', 'ExecReload',
                                    'ExecStart', 'ExecStartPre', 'ExecStartPost',
                                    'ExecStop', 'ExecStopPost'))
FIXED_ENV = {'PATH': '/usr/sbin:/usr/bin:/sbin:/bin', 'LANG': 'C', 'LC_ALL': 'C'}
CANCELLED = False


class MigrationError(Exception):
    def __init__(self, reason, **diagnostic):
        super().__init__(reason)
        self.diagnostic = diagnostic


def require(condition, reason, **diagnostic):
    if not condition:
        raise MigrationError(reason, **diagnostic)


@contextlib.contextmanager
def failure_context(**labels):
    # Callers supply fixed labels and validated unit names only. A nested
    # operation may have identified a more specific failure than its caller.
    try:
        yield
    except Exception as error:
        error.diagnostic = {**labels, **getattr(error, 'diagnostic', {})}
        raise


def sha(data):
    return hashlib.sha256(data).hexdigest()


def encoded(value):
    return (json.dumps(value, sort_keys=True, indent=2, ensure_ascii=True) + '\n').encode()


def absolute(value):
    require(isinstance(value, str) and bool(SAFE_PATH.fullmatch(value)), 'path_invalid')
    p = Path(value)
    require(str(p) == value and '..' not in p.parts and '.' not in p.parts, 'path_not_canonical')
    return p


def no_symlinks(path, missing=False):
    p = absolute(str(path))
    current = Path('/')
    for part in p.parts[1:]:
        current = current / part
        try:
            s = current.lstat()
        except FileNotFoundError:
            require(missing, 'path_missing')
            continue
        require(not stat.S_ISLNK(s.st_mode), 'path_symlink_rejected')
        if current != p:
            require(stat.S_ISDIR(s.st_mode) and s.st_uid == 0
                    and not s.st_mode & 0o022, 'parent_directory_untrusted')
    return p


def file_record(path, limit=MAX_TEXT):
    p = no_symlinks(path)
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK
    with os.fdopen(os.open(p, flags), 'rb') as handle:
        first = os.fstat(handle.fileno())
        require(stat.S_ISREG(first.st_mode), 'file_untrusted', check='not_regular')
        require(first.st_uid == 0, 'file_untrusted', check='not_root_owned')
        require(not first.st_mode & 0o022, 'file_untrusted', check='group_or_other_writable')
        require(first.st_nlink == 1, 'file_untrusted', check='link_count')
        require(first.st_size <= limit, 'file_too_large')
        data = handle.read(limit + 1)
        last = os.fstat(handle.fileno())
    require((first.st_dev, first.st_ino, first.st_size, first.st_mtime_ns)
            == (last.st_dev, last.st_ino, last.st_size, last.st_mtime_ns)
            and len(data) == first.st_size, 'file_changed_during_read')
    return {'path': str(p), 'sha256': sha(data), 'bytes': len(data),
            'mode': stat.S_IMODE(first.st_mode), 'uid': first.st_uid,
            'gid': first.st_gid, 'device': first.st_dev, 'inode': first.st_ino}, data


def same_file(record):
    current, _ = file_record(record['path'], MAX_BINARY)
    require(current == record, 'frozen_file_changed')


def fsync_directory(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def create_file(path, data, mode=0o600, gid=0):
    no_symlinks(path, missing=True)
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, mode)
    with os.fdopen(fd, 'wb') as handle:
        os.fchmod(handle.fileno(), mode)
        os.fchown(handle.fileno(), 0, gid)
        handle.write(data)
        handle.flush()
        os.fsync(handle.fileno())
    fsync_directory(path.parent)


def json_read(path, limit=16 * 1024 * 1024):
    _, data = file_record(path, limit)
    def unique(pairs):
        result = {}
        for key, value in pairs:
            require(key not in result, 'json_duplicate_key')
            result[key] = value
        return result
    try:
        return json.loads(data, object_pairs_hook=unique)
    except (UnicodeError, ValueError):
        raise MigrationError('json_invalid') from None


def command(argv, timeout=20, allow_failure=False, **kwargs):
    checkpoint()
    try:
        result = subprocess.run(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, timeout=timeout,
                                env=FIXED_ENV, **kwargs)
    except subprocess.TimeoutExpired:
        raise MigrationError('command_timeout') from None
    except OSError:
        raise MigrationError('command_unavailable') from None
    checkpoint()
    require(allow_failure or result.returncode == 0, 'command_failed')
    return result


def systemd(unit):
    # Inventory may include unrelated escaped systemd names. Selected source and
    # generated target names receive the narrower validation separately.
    require(isinstance(unit, str) and unit.endswith('.service') and not unit.startswith('-')
            and not any(c.isspace() or ord(c) < 32 for c in unit), 'unit_name_invalid')
    r = command([SYSTEMCTL, 'show', unit, '--no-pager', '--all',
                 '--property=' + ','.join(PROPERTIES)], allow_failure=True)
    try:
        result = dict(line.split('=', 1) for line in r.stdout.decode().splitlines() if '=' in line)
    except (UnicodeError, ValueError):
        raise MigrationError('systemd_reply_invalid') from None
    for key in EMPTY_ARRAY_PROPERTIES - set(result):
        result[key] = ''
    require(set(PROPERTIES) <= set(result), 'systemd_properties_missing')
    require(r.returncode == 0 or result['LoadState'] == 'not-found', 'systemd_query_failed')
    return {key: result[key] for key in PROPERTIES}


def cgroup_pids(group):
    require((CGROUP / 'cgroup.controllers').is_file(), 'cgroup_v2_required')
    if not group:
        return []
    require(group.startswith('/') and '..' not in Path(group).parts, 'cgroup_path_invalid')
    directory = CGROUP / group.lstrip('/')
    if not directory.exists():
        return []
    result = set()
    for p in [directory / 'cgroup.procs', *directory.rglob('cgroup.procs')]:
        try:
            result.update(int(n) for n in p.read_text().split())
        except FileNotFoundError:
            continue
    return sorted(result)


def proc_identity(pid):
    path = PROC / str(pid)
    raw = (path / 'stat').read_text()
    fields = raw[raw.rfind(')') + 2:].split()
    require(len(fields) >= 20, 'process_stat_invalid')
    executable = os.readlink(path / 'exe')
    require(not executable.endswith(' (deleted)'), 'running_binary_deleted')
    require(os.readlink(path / 'ns/net') == os.readlink(PROC / 'self/ns/net'),
            'network_namespace_unsupported')
    return {'pid': pid, 'start_ticks': int(fields[19]), 'exe': executable}


def executable_processes(name):
    result = []
    for p in PROC.iterdir():
        if not p.name.isdecimal():
            continue
        try:
            value = os.readlink(p / 'exe')
        except FileNotFoundError:
            continue
        except PermissionError:
            raise MigrationError('process_inventory_permission_denied') from None
        if Path(value.removesuffix(' (deleted)')).name == name:
            result.append(proc_identity(int(p.name)))
    return sorted(result, key=lambda item: item['pid'])


def arguments(pid):
    raw = (PROC / str(pid) / 'cmdline').read_bytes()
    require(raw.endswith(b'\0'), 'process_arguments_invalid')
    try:
        return [token.decode('utf-8') for token in raw[:-1].split(b'\0')]
    except UnicodeError:
        raise MigrationError('process_arguments_invalid') from None


def running_binary_matches(pid, record):
    info = (PROC / str(pid) / 'exe').stat()
    require((info.st_dev, info.st_ino) == (record['device'], record['inode']),
            'running_binary_inode_mismatch')


def source_arguments(argv):
    require(len(argv) >= 3 and len(argv) % 2 == 1, 'source_arguments_unsupported')
    flags = {}
    for i in range(1, len(argv), 2):
        require(argv[i] in ('-c', '-b', '-w', '-r', '-d')
                and argv[i] not in flags, 'source_arguments_unsupported')
        flags[argv[i]] = str(absolute(argv[i + 1]))
    require('-c' in flags, 'source_config_not_explicit')
    return flags


def auxiliary_missing(path):
    p = no_symlinks(path, missing=True)
    try:
        p.lstat()
    except FileNotFoundError:
        return True
    return False


def inactive_auxiliary(data):
    try:
        text = data.decode('utf-8').replace('\r\n', '\n')
    except UnicodeError:
        return False
    for line in text.split('\n'):
        body = line.lstrip(' \t')
        if body and not body.startswith('#'):
            return False
        if any((ord(c) < 32 and c != '\t') or 127 <= ord(c) <= 159
               or c in ('\u2028', '\u2029') for c in body):
            return False
    return True


def source_auxiliary_files(flags):
    entries = []
    for flag, default in DEFAULT_AUXILIARY.items():
        with failure_context(file_role='source_auxiliary_' + flag[1:]):
            entry = {'flag': flag, 'file': None}
            if flag not in flags:
                entry['default_path'] = default
            if flag in flags or not auxiliary_missing(default):
                record, data = file_record(flags.get(flag, default))
                if flag in ('-b', '-w'):
                    require(inactive_auxiliary(data), 'source_auxiliary_file_nonempty')
                entry['file'] = record
            entries.append(entry)
    return entries


def preserve_source_network_files(fields, source):
    preserved = []
    for entry in source['auxiliary_files']:
        field = {'-r': 'soo_routes', '-d': 'soo_dns_rules'}.get(entry['flag'])
        record = entry.get('file')
        if field and record:
            current, raw = file_record(record['path'])
            require(current == record, 'source_auxiliary_changed_before_conversion')
            if not inactive_auxiliary(raw):
                require(not fields.get(field) or fields[field] == record['path'],
                        'source_target_auxiliary_conflict', field=field)
                fields[field] = record['path']
                preserved.append(field)
    return preserved


def verify_source_auxiliary(entries):
    for item in entries:
        flag = item['flag']
        require(flag in DEFAULT_AUXILIARY, 'transaction_auxiliary_schema_unsupported')
        with failure_context(file_role='source_auxiliary_' + flag[1:]):
            if item['file'] is None:
                require(item.get('default_path') == DEFAULT_AUXILIARY[flag],
                        'transaction_auxiliary_schema_unsupported')
                require(auxiliary_missing(item['default_path']), 'source_auxiliary_file_appeared')
            else:
                same_file(item['file'])


def verify_help_defaults(data, entries):
    # Match one complete Go flag declaration and its immediately adjacent
    # description. An example elsewhere in the help is not a declaration.
    lines = data.split(b'\n')
    for entry in entries:
        if 'default_path' not in entry:
            continue
        flag = entry['flag'].encode('ascii')
        with failure_context(file_role='source_auxiliary_' + entry['flag'][1:]):
            matches = [i for i, line in enumerate(lines) if line.split(None, 1)[:1] == [flag]]
            require(len(matches) == 1, 'source_default_path_unconfirmed')
            i = matches[0]
            require(lines[i] == b'  ' + flag + b' string' and i + 1 < len(lines),
                    'source_default_path_unconfirmed')
            description = lines[i + 1]
            match = re.fullmatch(rb'[ \t]+[^\s\x00][^\r\n\x00]* \(default "([^"\r\n\x00]+)"\)', description)
            require(match and description.count(b'(default "') == 1
                    and match[1] == entry['default_path'].encode('ascii'), 'source_default_path_unconfirmed')


def flat_config(data):
    require(len(data) <= MAX_TEXT, 'config_too_large')
    try:
        text = data.decode('utf-8-sig')
    except UnicodeError:
        raise MigrationError('config_encoding_invalid') from None
    fields = {}
    require(not any(c in text for c in ('\v', '\f', '\x85', '\u2028', '\u2029')),
            'config_line_separator_unsupported')
    for raw in text.split('\n'):
        raw = raw.strip()
        if not raw or raw.startswith('#'):
            continue
        require('=' in raw, 'flat_config_required')
        name, value = (part.strip() for part in raw.split('=', 1))
        require(name not in fields and bool(re.fullmatch(r'[A-Za-z0-9_]+', name)),
                'config_key_invalid_or_duplicate')
        require(not any(ord(c) < 32 or ord(c) == 127 for c in value), 'config_value_invalid')
        fields[name] = value
    return fields


def source_business_environment(fields, environment):
    require(not environment or environment.endswith(b'\0'), 'source_environment_format_unsupported')
    names = {name.encode('ascii'): name for name in
             (set(fields) | SOGA_CONFIG_KEYS) - SOO_TARGET_CONFIG_KEYS}
    values = {}
    for entry in environment.split(b'\0'):
        if not entry:
            continue
        name, separator, raw = entry.partition(b'=')
        require(bool(separator), 'source_environment_format_unsupported')
        if name not in names:
            continue
        name = names[name]
        label = name if name in SOGA_CONFIG_KEYS else 'unknown'
        require(name not in values, 'source_environment_duplicate_key', field=label)
        try:
            value = raw.decode('utf-8')
        except UnicodeError:
            raise MigrationError('source_environment_encoding_invalid', field=label) from None
        require(value == value.strip() and not any(ord(c) < 32 or ord(c) == 127
                or c in ('\x85', '\u2028', '\u2029') for c in value),
                'source_environment_value_unrepresentable', field=label)
        # Empty is an actual override, not a request to fall back to the file.
        values[name] = value
    return values


def effective_source_config(config_data, environment):
    fields = flat_config(config_data)
    fields.update(source_business_environment(fields, environment))
    serialized = ('\n'.join(name + '=' + value for name, value in fields.items()) + '\n').encode()
    require(flat_config(serialized) == fields, 'source_environment_value_unrepresentable')
    return fields


def read_effective_source_config(source):
    process = source['process']
    require(proc_identity(process['pid']) == process, 'source_changed_before_conversion')
    record, data = file_record(source['config']['path'])
    require(record == source['config'], 'source_config_changed_before_conversion')
    environment = (PROC / str(process['pid']) / 'environ').read_bytes()
    require(sha(environment) == source['environment_sha256'], 'source_environment_changed_before_conversion')
    fields = effective_source_config(data, environment)
    require(sha(encoded(fields)) == source['effective_config_sha256'], 'source_effective_config_changed')
    require(proc_identity(process['pid']) == process
            and (PROC / str(process['pid']) / 'environ').read_bytes() == environment,
            'source_changed_during_conversion')
    return fields


def source_snapshot_properties(properties):
    # The declaration can contain credentials. Store only its exact digest;
    # source unit bytes remain in the root-private backup used for recovery.
    return {**properties, 'Environment': sha(properties['Environment'].encode())}


def verify_source_environment_declaration(unit, properties, config_data, environment):
    fields = flat_config(config_data)
    actual = source_business_environment(fields, environment)
    if not properties['Environment']:
        require(not actual, 'source_environment_declaration_mismatch')
        return
    try:
        reply = json.loads(command(['busctl', '--json=short', 'call', 'org.freedesktop.systemd1',
            '/org/freedesktop/systemd1', 'org.freedesktop.systemd1.Manager', 'GetUnit', 's', unit]).stdout)
        require(set(reply) == {'type', 'data'} and reply['type'] == 'o'
                and isinstance(reply['data'], list) and len(reply['data']) == 1
                and isinstance(reply['data'][0], str) and reply['data'][0].startswith('/'),
                'source_environment_bus_reply_invalid')
        reply = json.loads(command(['busctl', '--json=short', 'get-property', 'org.freedesktop.systemd1',
            reply['data'][0], 'org.freedesktop.systemd1.Service', 'Environment']).stdout)
        require(set(reply) == {'type', 'data'} and reply['type'] == 'as'
                and isinstance(reply['data'], list) and all(isinstance(value, str) and '\0' not in value
                                                          for value in reply['data']),
                'source_environment_bus_reply_invalid')
    except (ValueError, TypeError):
        raise MigrationError('source_environment_bus_reply_invalid') from None
    declared = source_business_environment(fields, ('\0'.join(reply['data']) + '\0').encode())
    require(actual == declared, 'source_environment_declaration_mismatch')


def node_identity(fields):
    require(fields.get('type') == 'sspanel-uim' and fields.get('api') == 'webapi',
            'panel_type_must_be_explicit')
    require(fields.get('server_type') in ('v2ray', 'ssr', 'trojan'), 'protocol_must_be_explicit')
    node = fields.get('node_id', '')
    require(node.isascii() and node.isdecimal() and 0 < int(node) <= 2**63 - 1,
            'node_id_invalid')
    url = fields.get('webapi_url', '')
    require(bool(url) and '\n' not in url, 'panel_url_missing')
    # Exactly Config::scope; do not canonicalize host case, ports or URL paths.
    scope = sha((url.rstrip('/') + '\n' + str(int(node))).encode())
    if fields['server_type'] == 'v2ray' and 'vless' in fields:
        require(fields['vless'] == 'false', 'vless_not_supported')
    return {'scope': scope, 'protocol': fields['server_type'], 'node_id': int(node),
            'endpoint_node': panel_endpoint(url, int(node))}


def panel_endpoint(url, node):
    # Config::scope above remains byte-identical to the product. This separate
    # semantic identity rejects duplicate endpoints despite host case or an
    # explicitly written default port. Ambiguous URL spellings are unsupported.
    require(url.isascii() and not any(c.isspace() or ord(c) < 32 for c in url),
            'panel_url_form_unsupported')
    try:
        parts = urlsplit(url)
        host, port = parts.hostname, parts.port
    except ValueError:
        raise MigrationError('panel_url_form_unsupported') from None
    require(parts.scheme in ('http', 'https') and host and parts.path in ('', '/')
            and not parts.query and not parts.fragment and '?' not in url and '#' not in url
            and bool(re.fullmatch(r'(?:\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9.-]+)(?::[0-9]+)?', parts.netloc)),
            'panel_url_form_unsupported')
    try:
        host = str(ipaddress.ip_address(host))
    except ValueError:
        require(':' not in host and not host.endswith('.')
                and all(re.fullmatch(r'[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?', label)
                        for label in host.split('.')), 'panel_host_unsupported')
        last = host.split('.')[-1]
        require(not last.isdecimal() and not re.fullmatch(r'0x[0-9a-f]+', last),
                'noncanonical_ipv4_not_supported')
    port = port if port is not None else (443 if parts.scheme == 'https' else 80)
    require(1 <= port <= 65535, 'panel_port_invalid')
    return sha((parts.scheme + '\n' + host + '\n' + str(port) + '\n' + str(node)).encode())


def socket_table():
    result = []
    for name, transport in (('tcp', 'tcp'), ('tcp6', 'tcp'), ('udp', 'udp'), ('udp6', 'udp')):
        path = PROC / 'net' / name
        try:
            lines = path.read_text().splitlines()[1:]
        except FileNotFoundError:
            continue
        for line in lines:
            fields = line.split()
            require(len(fields) >= 10, 'socket_table_invalid')
            local, remote, state_value = fields[1:4]
            if transport == 'tcp' and state_value != '0A':
                continue
            if transport == 'udp' and (state_value != '07' or int(remote.split(':')[1], 16) != 0):
                continue
            address, port = local.split(':')
            if int(port, 16) == 0:
                continue
            result.append({'transport': transport, 'family': 6 if name.endswith('6') else 4,
                           'address_hex': address, 'port': int(port, 16), 'inode': int(fields[9])})
    return result


def owned_sockets(pid):
    inodes = set()
    for entry in (PROC / str(pid) / 'fd').iterdir():
        try:
            link = os.readlink(entry)
        except FileNotFoundError:
            continue
        match = re.fullmatch(r'socket:\[([0-9]+)\]', link)
        if match:
            inodes.add(int(match[1]))
    return sorted((item for item in socket_table() if item['inode'] in inodes),
                  key=lambda item: (item['transport'], item['family'], item['address_hex'], item['port']))


def endpoint(item):
    return {k: item[k] for k in ('transport', 'family', 'address_hex', 'port')}


def inbound_sockets(pid, protocol):
    sockets = owned_sockets(pid)
    tcp = [s for s in sockets if s['transport'] == 'tcp']
    require(1 <= len(tcp) <= 2, 'tcp_listener_layout_unsupported')
    ports = {s['port'] for s in tcp}
    require(len(ports) == 1, 'multiple_listener_ports_unsupported')
    udp = [s for s in sockets if s['transport'] == 'udp' and s['port'] in ports]
    if protocol == 'ssr':
        require({(s['family'], s['address_hex'], s['port']) for s in udp}
                == {(s['family'], s['address_hex'], s['port']) for s in tcp},
                'ssr_udp_listener_missing')
    else:
        require(not udp, 'unexpected_udp_listener')
    return [endpoint(s) for s in tcp + udp]


def unit_file_compatible(data, unit, argv):
    allowed = {
        'Unit': {'Description', 'Documentation', 'After', 'Wants'},
        'Service': {'Type', 'User', 'Group', 'WorkingDirectory', 'ExecStart',
                    'Restart', 'RestartSec', 'LimitNOFILE', 'LimitNPROC',
                    'LimitAS', 'LimitRSS', 'LimitCORE', 'StartLimitInterval', 'StartLimitBurst',
                    'TasksMax', 'TimeoutStartSec', 'TimeoutStopSec', 'KillMode',
                    'KillSignal', 'UMask', 'StandardOutput', 'StandardError', 'Environment'},
        'Install': {'WantedBy'},
    }
    try:
        lines = data.decode('utf-8').splitlines()
    except UnicodeError:
        raise MigrationError('source_unit_encoding_unsupported') from None
    section = None
    entries = {}
    for raw in lines:
        raw = raw.strip()
        if not raw or raw.startswith(('#', ';')):
            continue
        if raw.startswith('[') and raw.endswith(']'):
            section = raw[1:-1]
            require(section in allowed, 'source_unit_section_unsupported')
            continue
        require(section in allowed and '=' in raw and not raw.endswith('\\'),
                'source_unit_syntax_unsupported')
        key, value = (v.strip() for v in raw.split('=', 1))
        require(key in allowed[section] and ((section, key) not in entries or key == 'Environment'),
                'source_unit_directive_unsupported')
        entries[(section, key)] = value
    after = set(entries.get(('Unit', 'After'), '').split())
    wants = set(entries.get(('Unit', 'Wants'), '').split())
    network = {'network.target', 'network-online.target'}
    require(after <= network | {'nss-lookup.target'}, 'source_dependencies_unsupported', field='After')
    require(wants <= network, 'source_dependencies_unsupported', field='Wants')
    require(entries.get(('Install', 'WantedBy'), '') in ('', 'multi-user.target'),
            'source_install_semantics_unsupported')
    start = entries.get(('Service', 'ExecStart'), '')
    instance = unit.partition('@')[2].removesuffix('.service')
    start = start.replace('%i', instance).replace('%n', unit)
    tokens = start.split()
    require(tokens == argv and all(bool(SAFE_PATH.fullmatch(v)) or v in ('-c', '-b', '-w', '-r', '-d')
                                  for v in tokens), 'source_execstart_not_direct')
    return 'nss-lookup.target' in after


def source_start_declaration(properties):
    # systemd 252 reload clears ExecStart's execution record without changing
    # the running process. Parse the entire single-command representation;
    # never accept a command prefix while ignoring unknown trailing fields.
    raw = properties['ExecStart']
    require(raw.startswith('{ ') and raw.endswith(' }'), 'source_execstart_format_unsupported')
    names = ('path', 'argv[]', 'ignore_errors', 'start_time', 'stop_time', 'pid', 'code', 'status')
    parts = raw[2:-2].split(' ; ')
    require(len(parts) == len(names), 'source_execstart_format_unsupported')
    fields = {}
    for name, part in zip(names, parts):
        require(part.startswith(name + '='), 'source_execstart_format_unsupported')
        fields[name] = part[len(name) + 1:]
    require(fields['ignore_errors'] == 'no' and fields['stop_time'] == '[n/a]'
            and fields['code'] == '(null)' and fields['status'] == '0/0',
            'source_execstart_execution_state_unsupported')
    require(bool(re.fullmatch(r'\[[^\x00-\x1f\x7f\[\];{}]+\]', fields['start_time']))
            and bool(re.fullmatch(r'[1-9][0-9]*', properties['MainPID']))
            and fields['pid'] in ('0', properties['MainPID']),
            'source_execstart_execution_state_unsupported')
    argv = fields['argv[]'].split(' ')
    require(argv[0] == fields['path'] and bool(SAFE_PATH.fullmatch(fields['path'])),
            'source_execstart_not_direct')
    source_arguments(argv)
    return {name: fields[name] for name in ('path', 'argv[]', 'ignore_errors')}


def comparable_source_properties(properties):
    return {**properties, 'ExecStart': source_start_declaration(properties)}


def comparable_source(source):
    properties = comparable_source_properties(source['properties'])
    declaration = properties['ExecStart']
    require(declaration['path'] == source['process']['exe']
            and sha(encoded(declaration['argv[]'].split(' '))) == source['arguments_sha256'],
            'source_execstart_process_mismatch')
    return {**source, 'properties': properties}


def sources_equal(expected, actual):
    return [comparable_source(s) for s in expected] == [comparable_source(s) for s in actual]


def source_snapshot(unit, process):
    require(bool(UNIT_NAME.fullmatch(unit)), 'source_unit_name_unsupported')
    with failure_context(stage='inspect_source', source_unit=unit):
        return inspect_source(unit, process)


def inspect_source(unit, process):
    properties = systemd(unit)
    require(properties['Id'] == unit and properties['ActiveState'] == 'active'
            and properties['SubState'] == 'running'
            and properties['MainPID'] == str(process['pid']), 'source_not_running')
    require(properties['NeedDaemonReload'] == 'no', 'source_unit_needs_daemon_reload')
    require(properties['Type'] in ('simple', 'exec') and properties['KillMode'] == 'control-group',
            'source_service_type_unsupported')
    require(bool(properties['ExecStart']), 'source_execstart_missing')
    require(properties['UnitFileState'] in ('enabled', 'disabled'), 'source_enable_state_unsupported')
    for key in ('DropInPaths', 'EnvironmentFiles', 'PassEnvironment', 'UnsetEnvironment',
                'ExecStartPre', 'ExecStartPost', 'ExecStop', 'ExecStopPost', 'ExecCondition', 'ExecReload',
                'RootDirectory', 'RootImage', 'NetworkNamespacePath', 'TriggeredBy'):
        require(not properties[key], 'source_launch_semantics_unsupported')
    require(properties['PrivateNetwork'] == 'no' and properties['DynamicUser'] == 'no',
            'source_namespace_unsupported')
    require(cgroup_pids(properties['ControlGroup']) == [process['pid']], 'source_children_unsupported')
    argv = arguments(process['pid'])
    require(argv[0] == process['exe'], 'source_executable_mismatch')
    flags = source_arguments(argv)
    declaration = source_start_declaration(properties)
    require(declaration['path'] == process['exe'] and declaration['argv[]'] == ' '.join(argv),
            'source_execstart_process_mismatch')
    env = (PROC / str(process['pid']) / 'environ').read_bytes()
    with failure_context(file_role='source_unit'):
        unit_record, unit_data = file_record(properties['FragmentPath'])
        after_nss_lookup = unit_file_compatible(unit_data, unit, argv)
    with failure_context(file_role='source_binary'):
        binary_record, _ = file_record(process['exe'], MAX_BINARY)
        running_binary_matches(process['pid'], binary_record)
    with failure_context(file_role='source_config'):
        config_record, config_data = file_record(flags['-c'])
        fields = effective_source_config(config_data, env)
        verify_source_environment_declaration(unit, properties, config_data, env)
        node = node_identity(fields)
    extras = source_auxiliary_files(flags)
    listeners = inbound_sockets(process['pid'], node['protocol'])
    require(proc_identity(process['pid']) == process
            and (PROC / str(process['pid']) / 'environ').read_bytes() == env
            and comparable_source_properties(systemd(unit)) == comparable_source_properties(properties),
            'source_changed_during_inspection')
    return {'unit': unit, 'process': process, 'properties': source_snapshot_properties(properties), 'binary': binary_record,
            'config': config_record, 'unit_file': unit_record, 'auxiliary_files': extras,
            'arguments_sha256': sha(encoded(argv)), 'environment_sha256': sha(env),
            'effective_config_sha256': sha(encoded(fields)),
            'node': node, 'listeners': listeners, 'after_nss_lookup': after_nss_lookup}


def discover_sources():
    r = command([SYSTEMCTL, 'list-units', '--type=service', '--state=running',
                 '--no-legend', '--plain', '--no-pager'])
    units = [line.split()[0] for line in r.stdout.decode().splitlines() if line.strip()]
    running = executable_processes('soga')
    by_pid = {p['pid']: p for p in running}
    found = []
    seen = set()
    for unit in units:
        properties = systemd(unit)
        pid = int(properties['MainPID'])
        if pid in by_pid:
            require(pid not in seen, 'source_unit_alias_unsupported')
            found.append(source_snapshot(unit, by_pid[pid]))
            seen.add(pid)
    require(seen == set(by_pid), 'soga_outside_supported_systemd_service')
    return sorted(found, key=lambda item: item['unit'])


def inspect(output):
    sources = discover_sources()
    mapping = {'schema_version': 1, 'instances': [
        {'source_unit': s['unit'], 'instance': None, 'config': None, 'environment_file': None}
        for s in sources]}
    if output:
        create_file(absolute(output), encoded(mapping))
    return {'schema_version': 1, 'action': 'inspect', 'state': 'inspected',
            'sources': [{'source_unit': s['unit'], 'source_config': s['config']['path']}
                        for s in sources], 'mapping': mapping}


class Transaction:
    def __init__(self, path, state):
        self.path = path
        self.state = state

    def save(self):
        self.state['updated_unix'] = time.time()
        temp = self.path / ('state-' + uuid.uuid4().hex + '.tmp')
        create_file(temp, encoded(self.state))
        current = self.path / 'state.json'
        if current.exists():
            file_record(current, 16 * 1024 * 1024)
        os.replace(temp, current)
        fsync_directory(self.path)

    def intent(self, action, instance=None):
        checkpoint()
        self.state['events'].append({'action': action, 'instance': instance,
                                     'unix': time.time()})
        self.save()


def create_directory(path, mode=0o700, uid=0, gid=0):
    no_symlinks(path, missing=True)
    path.mkdir(mode=mode)
    os.chown(path, uid, gid)
    os.chmod(path, mode)
    fsync_directory(path.parent)


def root_directory(path, mode=0o755):
    no_symlinks(path, missing=True)
    if not path.exists():
        root_directory(path.parent)
        create_directory(path, mode)
    s = path.stat()
    require(stat.S_ISDIR(s.st_mode) and s.st_uid == 0 and not s.st_mode & 0o022,
            'directory_untrusted')


def ensure_account(tx, create=True):
    import grp
    import pwd
    try:
        user = pwd.getpwnam('soo')
    except KeyError:
        user = None
    try:
        group = grp.getgrnam('soo')
    except KeyError:
        group = None
    require((user is None) == (group is None), 'soo_account_partial_or_conflicting')
    if user is None:
        require(create, 'soo_account_missing')
        tx.intent('create_soo_account')
        command([USERADD, '--system', '--user-group', '--home-dir', str(STATE_DIRECTORY),
                 '--no-create-home', '--shell', '/usr/sbin/nologin', 'soo'])
        user, group = pwd.getpwnam('soo'), grp.getgrnam('soo')
        tx.state['retained_resources'].append('soo_account')
        tx.save()
    require(user.pw_uid != 0 and group.gr_gid != 0 and user.pw_gid == group.gr_gid
            and user.pw_dir == str(STATE_DIRECTORY)
            and user.pw_shell in ('/usr/sbin/nologin', '/sbin/nologin', '/bin/false'),
            'soo_account_not_dedicated')
    no_symlinks(STATE_DIRECTORY, missing=True)
    if not STATE_DIRECTORY.exists():
        require(create, 'soo_state_directory_missing')
        tx.intent('create_state_directory')
        create_directory(STATE_DIRECTORY, 0o700, user.pw_uid, group.gr_gid)
        tx.state['retained_resources'].append(str(STATE_DIRECTORY))
        tx.save()
    s = STATE_DIRECTORY.stat()
    require(stat.S_ISDIR(s.st_mode) and s.st_uid == user.pw_uid and s.st_gid == group.gr_gid
            and stat.S_IMODE(s.st_mode) == 0o700, 'soo_state_directory_permissions_invalid')
    return {'uid': user.pw_uid, 'gid': group.gr_gid}


def ledger_paths(fields, identity):
    default = STATE_DIRECTORY / ('traffic-' + identity['scope'] + '.db')
    explicit = absolute(fields['soo_state_database']) if 'soo_state_database' in fields else default
    require(explicit.parent == STATE_DIRECTORY, 'ledger_directory_unsupported')
    return sorted({str(default), str(explicit)})


def absent_ledgers(paths):
    # This one dedicated directory is owned by soo, unlike input/config paths.
    # Do not weaken the general root-owned parent rule.
    no_symlinks(STATE_DIRECTORY, missing=True)
    if STATE_DIRECTORY.exists():
        import pwd
        user = pwd.getpwnam('soo')
        info = STATE_DIRECTORY.stat()
        require(stat.S_ISDIR(info.st_mode) and info.st_uid == user.pw_uid
                and info.st_gid == user.pw_gid and stat.S_IMODE(info.st_mode) == 0o700,
                'soo_state_directory_permissions_invalid')
    for value in paths:
        require(absolute(value).parent == STATE_DIRECTORY, 'ledger_directory_unsupported')
        for suffix in ('', '.lock', '-journal', '-wal', '-shm'):
            p = Path(value + suffix)
            require(not os.path.lexists(p), 'ledger_already_exists')


def existing_soo_nodes():
    nodes = []
    for process in executable_processes('soo'):
        argv = arguments(process['pid'])
        require(len(argv) == 4 and argv[1] == 'run' and argv[2] in ('-c', '--config'),
                'existing_soo_arguments_unsupported')
        p = absolute(argv[3])
        require(p.suffix == '.conf', 'existing_soo_config_format_unsupported')
        record, data = file_record(p)
        fields = flat_config(data)
        identity = node_identity(fields)
        nodes.append({'node': identity, 'ledgers': ledger_paths(fields, identity),
                      'process': process, 'config': record})
    return nodes


def reject_duplicate_nodes(instances):
    scopes = [item['node']['scope'] for item in instances]
    endpoints = [item['node']['endpoint_node'] for item in instances]
    ledger_sets = [ledger_family(item['ledger_guards']) for item in instances]
    require(len(set(scopes)) == len(scopes) and len(set(endpoints)) == len(endpoints)
            and sum(len(paths) for paths in ledger_sets) == len(set().union(*ledger_sets)),
            'mapping_duplicate_panel_node_or_ledger')
    ledgers = set().union(*ledger_sets)
    for other in existing_soo_nodes():
        require(other['node']['scope'] not in scopes and other['node']['endpoint_node'] not in endpoints
                and not ledger_family(other['ledgers']) & ledgers,
                'existing_soo_panel_node_or_ledger_conflict')


def ledger_family(paths):
    return {path + suffix for path in paths for suffix in ('', '.lock', '-journal', '-wal', '-shm')}


def valid_elf(data):
    require(len(data) >= 64 and data[:6] == b'\x7fELF\x02\x01', 'linux_elf64_required')
    machine = {'x86_64': 62, 'aarch64': 183}.get(os.uname().machine)
    require(machine is not None and struct.unpack_from('<H', data, 18)[0] == machine,
            'elf_machine_mismatch')
    require(struct.unpack_from('<H', data, 16)[0] in (2, 3), 'elf_type_invalid')


def release_record(directory, digest):
    no_symlinks(directory, missing=True)
    if not directory.exists():
        return None
    info = directory.stat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == info.st_gid == 0
            and stat.S_IMODE(info.st_mode) == 0o755, 'release_directory_untrusted')
    require({p.name for p in directory.iterdir()} == {'soo'}, 'release_contents_unexpected')
    record, data = file_record(directory / 'soo', MAX_BINARY)
    require(record['sha256'] == digest and record['mode'] == 0o755 and record['gid'] == 0,
            'release_binary_mismatch')
    valid_elf(data)
    return {'directory_device': info.st_dev, 'directory_inode': info.st_ino, 'binary': record}


def target_environment(fields, data):
    required = set()
    if 'webapi_key' not in fields:
        required.add(fields.get('soo_webapi_key_env', 'SOO_PANEL_KEY'))
    if fields.get('soo_redis_url_env'):
        required.add(fields['soo_redis_url_env'])
    require(all(re.fullmatch(r'SOO_[A-Z0-9_]+', name) for name in required),
            'environment_name_not_business_scoped')
    values = {}
    if data is not None:
        try:
            lines = data.decode('utf-8').splitlines()
        except UnicodeError:
            raise MigrationError('environment_encoding_invalid') from None
        for line in lines:
            if not line or line.startswith('#'):
                continue
            require('=' in line, 'environment_format_unsupported')
            name, value = line.split('=', 1)
            require(name in required and name not in values
                    and bool(re.fullmatch(r'[A-Za-z_][A-Za-z0-9_]*', name)),
                    'environment_key_unsupported')
            # Unquoted systemd EnvironmentFile subset, exact literal bytes.
            require(value and not any(c.isspace() or c in "'\"\\" or ord(c) < 32 for c in value),
                    'environment_value_format_unsupported')
            values[name] = value
    require(set(values) == required, 'environment_credentials_missing')


def unit_bytes(item, binary):
    after = 'After=network-online.target'
    if item['source'].get('after_nss_lookup'):
        after += ' nss-lookup.target'
    unit = '\n'.join([
        '[Unit]', 'Description=soo migrated instance', 'Wants=network-online.target',
        after, 'Conflicts=' + item['source']['unit'],
        'Before=' + item['source']['unit'], '', '[Service]', 'Type=exec',
        'User=soo', 'Group=soo', 'WorkingDirectory=' + str(STATE_DIRECTORY),
        'UMask=0077', 'ExecStartPre=' + binary + ' check --migration-compat --config ' + item['target_config'],
        'ExecStart=' + binary + ' run --config ' + item['target_config'],
        *(['EnvironmentFile=' + item['target_environment']] if item['target_environment'] else []),
        'Restart=on-failure', 'RestartSec=5s', 'KillSignal=SIGTERM', 'KillMode=control-group',
        'TimeoutStopSec=120', 'LimitNOFILE=65536', 'NoNewPrivileges=true',
        'CapabilityBoundingSet=CAP_NET_BIND_SERVICE', 'AmbientCapabilities=CAP_NET_BIND_SERVICE',
        'PrivateTmp=true', 'PrivateDevices=true', 'ProtectSystem=strict',
        'ProtectHome=true', 'ReadWritePaths=' + str(STATE_DIRECTORY),
        'ProtectKernelTunables=true', 'ProtectKernelModules=true', 'ProtectControlGroups=true',
        'RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6', 'RestrictSUIDSGID=true',
        'RestrictRealtime=true', 'LockPersonality=true', 'StandardOutput=journal',
        'StandardError=journal', '', '[Install]', 'WantedBy=multi-user.target', ''])
    return unit.encode()


def stop_help_probe(unit):
    # Do not use command() here: its cancellation checkpoint must not interrupt
    # cleanup. An already collected transient unit can reject stop/reset-failed.
    def control(*args):
        try:
            return subprocess.run([SYSTEMCTL, *args], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, timeout=8, env=FIXED_ENV)
        except (OSError, subprocess.TimeoutExpired):
            raise MigrationError('sandbox_stop_unconfirmed') from None

    try:
        control('stop', unit)
    finally:
        control('reset-failed', unit)
    status = control('show', unit, '--property=ActiveState,SubState,MainPID,ControlGroup')
    require(status.returncode == 0 and sorted(status.stdout.splitlines()) ==
            [b'ActiveState=inactive', b'ControlGroup=', b'MainPID=0', b'SubState=dead'],
            'sandbox_stop_unconfirmed')


def remove_help_root(directory):
    # Only files created by this probe and empty mount-point directories from
    # the isolated systemd root. Never traverse a link or recursively delete.
    allowed = {'dev', 'etc', 'proc', 'root', 'run', 'sys', 'tmp', 'usr', 'usr/share',
               'usr/share/zoneinfo', 'var', 'var/tmp'}
    directories = [directory]
    files = []
    for parent in directories:
        for path in parent.iterdir():
            relative = str(path.relative_to(directory))
            info = path.lstat()
            if relative in ('soga', 'stdout', 'stderr'):
                require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and info.st_nlink == 1,
                        'sandbox_cleanup_unsafe')
                files.append(path)
            else:
                require(relative in allowed and stat.S_ISDIR(info.st_mode), 'sandbox_cleanup_unsafe')
                directories.append(path)
    for path in files:
        path.unlink()
    for path in reversed(directories):
        path.rmdir()


def sandbox_source_help(backup, expected_sha):
    record, data = file_record(backup, MAX_BINARY)
    require(record['sha256'] == expected_sha, 'backup_changed')
    directory = Path('/opt') / ('soo-help-probe-' + uuid.uuid4().hex)
    unit = directory.name + '.service'
    require(systemd(unit)['LoadState'] == 'not-found', 'sandbox_unit_exists')
    create_directory(directory, 0o755)
    stopped = True
    try:
        out, err = directory / 'stdout', directory / 'stderr'
        create_file(directory / 'soga', data, 0o555)
        create_file(out, b'')
        create_file(err, b'')
        properties = [
            'BindReadOnlyPaths=/usr/share/zoneinfo', 'InaccessiblePaths=/proc /sys /run',
            'RootDirectory=' + str(directory), 'SystemCallFilter=~@network-io',
            'CapabilityBoundingSet=', 'KillMode=control-group', 'DynamicUser=yes',
            'PrivateNetwork=yes', 'ProtectSystem=strict', 'ProtectHome=yes', 'PrivateTmp=yes',
            'NoNewPrivileges=yes', 'PrivateDevices=yes', 'RuntimeMaxSec=12', 'TimeoutStopSec=2',
            'MemoryMax=134217728', 'TasksMax=32', 'LimitFSIZE=65536', 'WorkingDirectory=/',
            'StandardOutput=file:' + str(out), 'StandardError=file:' + str(err),
        ]
        argv = ['systemd-run', '--quiet', '--wait', '--unit', unit]
        for setting in properties:
            argv.extend(['--property', setting])
        stopped = False
        try:
            result = command([*argv, '--', '/soga', '-h'], timeout=20, allow_failure=True)
        finally:
            stop_help_probe(unit)
            stopped = True
        require(result.returncode == 0, 'sandbox_execution_failed')
        _, stdout = file_record(out, 65536)
        _, stderr = file_record(err, 65536)
        return stdout + (b'\n' if stdout and not stdout.endswith(b'\n') else b'') + stderr
    finally:
        if stopped:
            remove_help_root(directory)


def local_check(tx, binary_data, config_data, account, resources=()):
    tx.intent('ensure_check_root')
    root_directory(CHECK_ROOT)
    for ancestor in (Path('/opt'), Path('/opt/soo'), CHECK_ROOT):
        info = ancestor.stat()
        require(info.st_uid == info.st_gid == 0 and stat.S_IMODE(info.st_mode) == 0o755,
                'check_root_permissions_invalid')
    if str(CHECK_ROOT) not in tx.state['retained_resources']:
        tx.state['retained_resources'].append(str(CHECK_ROOT))
        tx.save()
    require(not os.statvfs(CHECK_ROOT).f_flag & os.ST_NOEXEC, 'check_directory_noexec')
    directory = CHECK_ROOT / tx.path.name
    require(not directory.exists(), 'check_directory_exists')
    tx.intent('create_check_directory')
    create_directory(directory, 0o750, gid=account['gid'])
    created = []
    try:
        create_file(directory / 'soo', binary_data, 0o750, account['gid'])
        created.append('soo')
        create_file(directory / 'soo.conf', config_data, 0o640, account['gid'])
        created.append('soo.conf')
        for filename, data in resources:
            create_file(directory / filename, data, 0o640, account['gid'])
            created.append(filename)
        r = command([str(directory / 'soo'), 'check', '--migration-compat', '--config', str(directory / 'soo.conf')],
                    timeout=30, allow_failure=True, user=account['uid'], group=account['gid'],
                    extra_groups=[], cwd=str(STATE_DIRECTORY))
        require(r.returncode == 0 and b'configuration_valid\n' in r.stdout.splitlines(keepends=True),
                'soo_check_failed')
    finally:
        # Only exclusively created files; no recursive deletion.
        for name in reversed(created):
            p = directory / name
            if p.exists():
                p.unlink()
        directory.rmdir()


def target_absent(item):
    for key in ('target_directory', 'target_unit_path'):
        p = Path(item[key])
        no_symlinks(p, missing=True)
        require(not p.exists(), 'target_path_already_exists')
    require(systemd(item['target_unit'])['LoadState'] == 'not-found', 'target_unit_already_exists')


def target_unit_unchanged(item):
    props = systemd(item['target_unit'])
    require(props['Id'] == item['target_unit'] and props['LoadState'] == 'loaded'
            and props['FragmentPath'] == item['target_unit_path']
            and not props['DropInPaths'] and props['User'] == props['Group'] == 'soo'
            and props['Type'] == 'exec' and props['KillMode'] == 'control-group'
            and props['ExecStart'] and props['ExecStartPre'],
            'target_unit_semantics_changed')
    for key in ('Environment', 'PassEnvironment', 'UnsetEnvironment', 'ExecStartPost',
                'ExecStop', 'ExecStopPost', 'ExecCondition', 'ExecReload', 'RootDirectory',
                'RootImage', 'NetworkNamespacePath', 'TriggeredBy'):
        require(not props[key], 'target_unit_semantics_changed')
    return props


def source_unit_unchanged(source):
    source_files_unchanged(source)
    props = source_snapshot_properties(systemd(source['unit']))
    require(props['NeedDaemonReload'] == 'no', 'source_unit_needs_daemon_reload')
    # ExecStart's serialized value also includes process execution timestamps;
    # frozen unit bytes + exact FragmentPath + no drop-ins/hooks protect its
    # command while these effective launch properties must remain identical.
    changing = {'ActiveState', 'SubState', 'MainPID', 'UnitFileState', 'ControlGroup',
                'InvocationID', 'NRestarts', 'Result', 'ExecMainCode', 'ExecMainStatus', 'ExecStart'}
    for key in set(PROPERTIES) - changing:
        require(props[key] == source['properties'][key], 'source_unit_semantics_changed')
    return props


def validate_listen(fields, source):
    try:
        address = ipaddress.ip_address(fields.get('listen', '::'))
    except ValueError:
        raise MigrationError('listen_address_invalid') from None
    require('%' not in str(address), 'listen_scope_unsupported')
    packed = address.packed
    # /proc/net stores each 32-bit address word in host byte order.
    if sys.byteorder == 'little':
        packed = b''.join(packed[i:i + 4][::-1] for i in range(0, len(packed), 4))
    expected = {(address.version, packed.hex().upper())}
    actual = {(s['family'], s['address_hex']) for s in source['listeners'] if s['transport'] == 'tcp'}
    require(actual == expected, 'configured_listen_would_change_scope')
    if 'soo_listen_port' in fields:
        require(int(fields['soo_listen_port']) == source['listeners'][0]['port'],
                'configured_listen_port_mismatch')


def prepare(binary, binary_sha, mapping_path, validation_configs=None):
    require(bool(HEX.fullmatch(binary_sha)), 'sha256_invalid')
    binary_record, binary_data = file_record(absolute(binary), MAX_BINARY)
    require(binary_record['sha256'] == binary_sha, 'binary_sha256_mismatch')
    valid_elf(binary_data)
    mapping_record, _ = file_record(absolute(mapping_path))
    mapping = json_read(absolute(mapping_path), MAX_TEXT)
    require(set(mapping) == {'schema_version', 'instances'} and mapping['schema_version'] == 1
            and isinstance(mapping['instances'], list) and mapping['instances'], 'mapping_invalid')
    sources = discover_sources()
    by_unit = {s['unit']: s for s in sources}
    require(bool(sources), 'no_running_soga')
    instances = []
    seen_units, seen_names = set(), set()
    release = RELEASES / binary_sha
    existing_release = release_record(release, binary_sha)
    for row in mapping['instances']:
        require(isinstance(row, dict) and set(row) == {'source_unit', 'instance', 'config', 'environment_file'},
                'mapping_instance_invalid')
        source_unit, name = row['source_unit'], row['instance']
        require(isinstance(source_unit, str) and source_unit in by_unit
                and source_unit not in seen_units, 'mapping_source_invalid')
        require(isinstance(name, str) and len(name) <= 48 and bool(INSTANCE.fullmatch(name))
                and name not in seen_names, 'mapping_instance_name_invalid')
        seen_units.add(source_unit)
        seen_names.add(name)
        config_path = absolute(row['config'])
        require(config_path.suffix == '.conf', 'target_flat_conf_required')
        config_record, data = file_record(config_path)
        fields = flat_config(data)
        preserve_source_network_files(fields, by_unit[source_unit])
        identity = node_identity(fields)
        require(identity == by_unit[source_unit]['node'], 'source_target_identity_mismatch')
        validate_listen(fields, by_unit[source_unit])
        environment_record, environment_data = (None, None)
        if row['environment_file'] is not None:
            environment_record, environment_data = file_record(absolute(row['environment_file']))
        target_environment(fields, environment_data)
        external = []
        copied = []
        for field in ('cert_file', 'key_file', *NETWORK_FILES):
            if fields.get(field):
                limit = NETWORK_FILES[field][1] if field in NETWORK_FILES else MAX_TEXT
                record, _ = file_record(absolute(fields[field]), limit)
                external.append(record)
                if field in NETWORK_FILES:
                    copied.append({'field': field, 'filename': NETWORK_FILES[field][0], 'file': record})
        paths = ledger_paths(fields, identity)
        absent_ledgers(paths)
        check_interval = int(fields.get('check_interval', '60'))
        request_timeout = int(fields.get('soo_request_timeout_secs', '10'))
        require(1 <= check_interval <= 120 and 1 <= request_timeout <= 60, 'readiness_budget_invalid')
        directory = CONFIGS / name
        item = {'instance': name, 'source': by_unit[source_unit], 'node': identity,
                'input_config': config_record, 'input_environment': environment_record,
                'external_files': external, 'copied_files': copied,
                'ledger': fields.get('soo_state_database', str(STATE_DIRECTORY / ('traffic-' + identity['scope'] + '.db'))),
                'ledger_guards': paths, 'target_directory': str(directory),
                'target_config': str(directory / 'soo.conf'),
                'target_environment': str(directory / 'soo.env') if environment_record else None,
                'target_unit': 'soo@' + name + '.service',
                'target_unit_path': str(UNITS / ('soo@' + name + '.service')),
                'readiness_seconds': check_interval + 4 * request_timeout + 30}
        item['unit_sha256'] = sha(unit_bytes(item, str(release / 'soo')))
        target_absent(item)
        instances.append(item)
    require(seen_units == set(by_unit), 'mapping_must_cover_all_running_soga')
    reject_duplicate_nodes(instances)
    root_directory(TRANSACTIONS, 0o700)
    require(stat.S_IMODE(TRANSACTIONS.stat().st_mode) == 0o700, 'transaction_root_permissions_invalid')
    directory = TRANSACTIONS / uuid.uuid4().hex
    create_directory(directory)
    tx = Transaction(directory, {'schema_version': 1, 'state': 'preparing', 'events': [],
                               'instances': {}, 'retained_resources': [], 'failure': None})
    tx.save()
    try:
        account = ensure_account(tx)
        create_directory(directory / 'inputs')
        create_directory(directory / 'backups')
        create_file(directory / 'inputs' / 'soo', binary_data, 0o700)
        help_by_binary = {}
        for item in instances:
            name = item['instance']
            backup = directory / 'backups' / name
            inputs = directory / 'inputs' / name
            create_directory(backup)
            create_directory(inputs)
            source = item['source']
            for filename, record in [('unit', source['unit_file']), ('soga', source['binary']),
                                     ('soga.conf', source['config'])] + [
                                     ('aux-' + e['flag'][1:], e['file']) for e in source['auxiliary_files']
                                     if e['file'] is not None]:
                current, data = file_record(record['path'], MAX_BINARY)
                require(current == record, 'frozen_file_changed')
                create_file(backup / filename, data)
            if any('default_path' in entry for entry in source['auxiliary_files']):
                with failure_context(stage='check_source_defaults', source_unit=source['unit'],
                                     file_role='source_binary'):
                    digest = source['binary']['sha256']
                    if digest not in help_by_binary:
                        tx.intent('check_source_defaults', name)
                        help_by_binary[digest] = sandbox_source_help(backup / 'soga', digest)
                    help_data = help_by_binary[digest]
                    verify_help_defaults(help_data, source['auxiliary_files'])
                    item['source_help_sha256'] = sha(help_data)
            same_file(item['input_config'])
            config_data = Path(item['input_config']['path']).read_bytes()
            fields = flat_config(config_data)
            fields['soo_soga_route_compatibility'] = 'true'
            resources = []
            for copied in item['copied_files']:
                record, raw = file_record(copied['file']['path'], NETWORK_FILES[copied['field']][1])
                require(record == copied['file'], 'frozen_file_changed')
                create_file(inputs / copied['filename'], raw)
                resources.append((copied['filename'], raw))
                fields[copied['field']] = copied['filename']
            config_data = ('\n'.join(key + '=' + value for key, value in fields.items()) + '\n').encode()
            item['target_config_sha256'] = sha(config_data)
            create_file(inputs / 'soo.conf', config_data)
            if item['input_environment']:
                same_file(item['input_environment'])
                create_file(inputs / 'soo.env', Path(item['input_environment']['path']).read_bytes())
            create_file(inputs / 'soo.service', unit_bytes(item, str(release / 'soo')))
            tx.intent('check_configuration', name)
            with failure_context(stage='check_configuration', source_unit=source['unit'],
                                 file_role='target_config'):
                local_check(tx, binary_data, config_data, account, resources)
            if validation_configs is not None and source['unit'] in validation_configs:
                validation_fields = flat_config(validation_configs[source['unit']])
                require(node_identity(validation_fields) == item['node'], 'validation_node_identity_changed')
                validation_fields['soo_soga_route_compatibility'] = 'true'
                for copied in item['copied_files']:
                    validation_fields[copied['field']] = copied['filename']
                validation_data = ('\n'.join(key + '=' + value for key, value in validation_fields.items()) + '\n').encode()
                create_file(inputs / 'source-network.conf', validation_data)
                item['source_network_sha256'] = sha(validation_data)
                tx.intent('check_original_network_configuration', name)
                with failure_context(stage='check_original_network_configuration', source_unit=source['unit'],
                                     file_role='source_config'):
                    local_check(tx, binary_data, validation_data, account, resources)
            tx.state['instances'][name] = {'source_touched': False, 'target_touched': False,
                                           'ready': False, 'restored': False}
        require(sources_equal(sources, discover_sources()), 'sources_changed_during_prepare')
        for item in instances:
            absent_ledgers(item['ledger_guards'])
        plan = {'schema_version': 1, 'transaction_id': directory.name, 'prepared_unix': time.time(),
                'account': account, 'binary': binary_record, 'mapping': mapping_record,
                'existing_release': existing_release,
                'release_directory': str(release), 'target_binary': str(release / 'soo'),
                'instances': instances}
        create_file(directory / 'plan.json', encoded(plan))
        tx.state['plan_sha256'] = sha(encoded(plan))
        tx.state['state'] = 'prepared'
        tx.save()
        return {'schema_version': 1, 'action': 'prepare', 'state': 'prepared',
                'transaction': str(directory), 'plan_sha256': tx.state['plan_sha256'],
                'instances': len(instances), 'retained_resources': tx.state['retained_resources']}
    except BaseException as error:
        tx.state['state'] = 'prepare_failed'
        tx.state['diagnostic'] = {'stage': 'preparing', **getattr(error, 'diagnostic', {})}
        tx.save()
        raise


def load_transaction(path, expected):
    require(bool(HEX.fullmatch(expected)), 'sha256_invalid')
    p = absolute(path)
    require(p.parent == TRANSACTIONS and bool(re.fullmatch(r'[0-9a-f]{32}', p.name)),
            'transaction_path_invalid')
    no_symlinks(p)
    require(stat.S_IMODE(p.stat().st_mode) == 0o700 and p.stat().st_uid == 0,
            'transaction_permissions_invalid')
    record, _ = file_record(p / 'plan.json', 16 * 1024 * 1024)
    require(record['sha256'] == expected, 'plan_sha256_mismatch')
    plan, state_value = json_read(p / 'plan.json'), json_read(p / 'state.json')
    require(plan['schema_version'] == state_value['schema_version'] == 1
            and plan['transaction_id'] == p.name and state_value['plan_sha256'] == expected,
            'transaction_identity_mismatch')
    tx = Transaction(p, state_value)
    validate_frozen(tx, plan)
    return tx, plan


def validate_frozen(tx, plan):
    # Old transactions must use their original frozen script. Reject this
    # schema difference before any apply/rollback can stop or start a service.
    for item in plan['instances']:
        source = item['source']
        require(isinstance(source.get('effective_config_sha256'), str)
                and bool(HEX.fullmatch(source['effective_config_sha256']))
                and isinstance(source.get('properties', {}).get('Environment'), str)
                and bool(HEX.fullmatch(source['properties']['Environment']))
                and source['properties'].get('NeedDaemonReload') == 'no',
                'transaction_environment_schema_unsupported')
        flags = source_arguments(source_start_declaration(source['properties'])['argv[]'].split(' '))
        extras = source['auxiliary_files']
        require(len(extras) == len(DEFAULT_AUXILIARY)
                and {e['flag'] for e in extras} == set(DEFAULT_AUXILIARY),
                'transaction_auxiliary_schema_unsupported')
        if any('default_path' in entry for entry in extras):
            require(isinstance(item.get('source_help_sha256'), str)
                    and bool(HEX.fullmatch(item['source_help_sha256'])),
                    'transaction_auxiliary_schema_unsupported')
        for entry in extras:
            flag, record = entry['flag'], entry['file']
            path = flags.get(flag, DEFAULT_AUXILIARY[flag])
            require(entry.get('default_path') == (None if flag in flags else path)
                    and ((record is None and flag not in flags)
                         or (isinstance(record, dict) and record.get('path') == path)),
                    'transaction_auxiliary_schema_unsupported')
    _, data = file_record(tx.path / 'inputs' / 'soo', MAX_BINARY)
    require(sha(data) == plan['binary']['sha256'], 'frozen_binary_changed')
    for item in plan['instances']:
        p = tx.path / 'inputs' / item['instance']
        for filename, digest in [('soo.conf', item.get('target_config_sha256', item['input_config']['sha256'])),
                                 ('soo.service', item['unit_sha256'])] + ([
                                 ('soo.env', item['input_environment']['sha256'])] if item['input_environment'] else []):
            _, raw = file_record(p / filename)
            require(sha(raw) == digest, 'frozen_input_changed')
        if 'source_network_sha256' in item:
            _, raw = file_record(p / 'source-network.conf')
            require(sha(raw) == item['source_network_sha256'], 'frozen_input_changed')
        fields = flat_config((p / 'soo.conf').read_bytes())
        seen = set()
        for copied in item.get('copied_files', []):
            field = copied.get('field')
            require(field in NETWORK_FILES and field not in seen
                    and copied.get('filename') == NETWORK_FILES[field][0]
                    and fields.get(field) == copied['filename']
                    and copied.get('file') in item['external_files'], 'transaction_network_schema_unsupported')
            seen.add(field)
            record, _ = file_record(p / copied['filename'], NETWORK_FILES[field][1])
            require(record['sha256'] == copied['file']['sha256']
                    and record['bytes'] == copied['file']['bytes'], 'frozen_input_changed')
        require(sha(unit_bytes(item, plan['target_binary'])) == item['unit_sha256'],
                'unit_template_changed')
        source = item['source']
        for filename, original in [('unit', source['unit_file']), ('soga', source['binary']),
                                   ('soga.conf', source['config'])] + [
                                   ('aux-' + e['flag'][1:], e['file']) for e in source['auxiliary_files']
                                   if e['file'] is not None]:
            record, _ = file_record(tx.path / 'backups' / item['instance'] / filename, MAX_BINARY)
            require(record['sha256'] == original['sha256'] and record['bytes'] == original['bytes'],
                    'backup_changed')


def source_files_unchanged(source):
    for key, role in (('unit_file', 'source_unit'), ('binary', 'source_binary'), ('config', 'source_config')):
        with failure_context(source_unit=source['unit'], file_role=role):
            same_file(source[key])
    with failure_context(source_unit=source['unit']):
        verify_source_auxiliary(source['auxiliary_files'])


def target_files_unchanged(item, plan, allow_missing=False):
    records = [(plan['target_binary'], plan['binary']['sha256'], 0o755, 0),
               (item['target_config'], item.get('target_config_sha256', item['input_config']['sha256']), 0o640, plan['account']['gid']),
               (item['target_unit_path'], item['unit_sha256'], 0o644, 0)]
    if item['target_environment']:
        records.append((item['target_environment'], item['input_environment']['sha256'], 0o600, 0))
    records.extend((str(Path(item['target_directory']) / copied['filename']),
                    copied['file']['sha256'], 0o640, plan['account']['gid'])
                   for copied in item.get('copied_files', []))
    for path, digest, mode, gid in records:
        if allow_missing and not Path(path).exists():
            no_symlinks(path, missing=True)
            continue
        record, _ = file_record(path, MAX_BINARY)
        require(record['sha256'] == digest and record['mode'] == mode and record['gid'] == gid,
                'installed_file_changed')


def stopped(unit, original_process, expected_listeners):
    p = systemd(unit)
    require(p['ActiveState'] in ('inactive', 'failed') and p['MainPID'] == '0'
            and not cgroup_pids(p['ControlGroup']), 'service_stop_unconfirmed')
    if original_process:
        try:
            now = proc_identity(original_process['pid'])
        except FileNotFoundError:
            now = None
        require(now is None or now['start_ticks'] != original_process['start_ticks'],
                'old_process_still_running')
    current = [endpoint(s) for s in socket_table()]
    require(not any(s in current for s in expected_listeners), 'listener_release_unconfirmed')


def stop_service(tx, unit, instance, listeners, original=None, allow_failed_start=False,
                 verify_before_stop=None):
    before = systemd(unit) if verify_before_stop is None else verify_before_stop()
    if before is None:
        return False
    failed_start = (allow_failed_start and (before['ActiveState'] == 'failed' or
                    (before['ActiveState'] == 'activating' and before['SubState'] == 'auto-restart'))
                    and before['MainPID'] == '0' and before['Result'] == 'exit-code'
                    and not cgroup_pids(before['ControlGroup']))
    tx.intent('stop_service', instance)
    if verify_before_stop is not None and verify_before_stop() is None:
        return False
    command([SYSTEMCTL, 'stop', unit], timeout=STOP_SECONDS)
    stopped(unit, original, listeners)
    after = systemd(unit)
    require(after['Result'] == 'success' or (failed_start and after['Result'] == 'exit-code'),
            'service_stop_result_not_clean')
    if verify_before_stop is not None:
        return True


def enable_state(tx, unit, enabled, instance):
    tx.intent('enable_service' if enabled else 'disable_service', instance)
    command([SYSTEMCTL, 'enable' if enabled else 'disable', unit], timeout=30)
    expected = 'enabled' if enabled else 'disabled'
    require(systemd(unit)['UnitFileState'] == expected, 'enable_state_not_restored')


def target_process(item, plan, props):
    current = proc_identity(int(props['MainPID']))
    require(current['exe'] == plan['target_binary'], 'target_executable_mismatch')
    record, _ = file_record(current['exe'], MAX_BINARY)
    require(record['sha256'] == plan['binary']['sha256'], 'target_binary_changed')
    running_binary_matches(current['pid'], record)
    require(arguments(current['pid']) == [plan['target_binary'], 'run', '--config', item['target_config']],
            'target_arguments_changed')
    status = (PROC / str(current['pid']) / 'status').read_text().splitlines()
    uid = [line.split()[1:] for line in status if line.startswith('Uid:')]
    require(uid == [[str(plan['account']['uid'])] * 4], 'target_process_user_changed')
    require(cgroup_pids(props['ControlGroup']) == [current['pid']], 'target_process_tree_unexpected')
    return current


def stop_unready_target(tx, item, plan, previous_group):
    # Only identity observation is retried. systemctl retains its own timeout;
    # a mismatch never authorizes stopping an unverified process.
    deadline = time.monotonic() + 15
    groups = {previous_group} if previous_group else set()
    state_fields = ('ActiveState', 'SubState', 'MainPID', 'InvocationID',
                    'NRestarts', 'ControlGroup', 'Result')

    def same_state(before, after):
        return all(before[key] == after[key] for key in state_fields)

    def snapshot():
        target_files_unchanged(item, plan)
        props = target_unit_unchanged(item)
        if props['ControlGroup']:
            groups.add(props['ControlGroup'])
        return props

    def observe():
        before = snapshot()
        pid = int(before['MainPID'])
        identity = None
        if pid:
            proc_files = {str(PROC / str(pid) / name)
                          for name in ('stat', 'exe', 'ns/net', 'cmdline', 'status')}
            try:
                identity = target_process(item, plan, before)
            except FileNotFoundError as error:
                # A missing installed binary is never a process-exit retry.
                target_files_unchanged(item, plan)
                if error.filename not in proc_files:
                    raise
                after = snapshot()
                if same_state(before, after):
                    try:
                        proc_identity(pid)
                    except FileNotFoundError as missing:
                        if missing.filename not in proc_files:
                            raise
                    else:
                        raise error
                return None
            except MigrationError as error:
                if error.args != ('target_executable_mismatch',):
                    raise
                target_files_unchanged(item, plan)
                return None
        else:
            settled = ((before['ActiveState'] == 'inactive' and before['Result'] == 'success')
                       or (before['Result'] == 'exit-code'
                           and (before['ActiveState'] == 'failed'
                                or (before['ActiveState'] == 'activating'
                                    and before['SubState'] == 'auto-restart'))))
            if not settled:
                return None
        after = snapshot()
        if not same_state(before, after):
            return None
        for group in groups:
            expected = [pid] if pid and group == before['ControlGroup'] else []
            require(cgroup_pids(group) == expected,
                    'target_process_tree_unexpected' if pid else 'service_stop_unconfirmed')
        return before, identity

    while time.monotonic() < deadline:
        checkpoint()
        verified = observe()
        if verified is not None:
            def verify_before_stop():
                if time.monotonic() >= deadline:
                    return None
                current = observe()
                if (current is None or not same_state(verified[0], current[0])
                        or verified[1] != current[1] or time.monotonic() >= deadline):
                    return None
                return current[0]

            if stop_service(tx, item['target_unit'], item['instance'], item['source']['listeners'],
                            verified[1], allow_failed_start=True, verify_before_stop=verify_before_stop):
                require(all(not cgroup_pids(group) for group in groups), 'service_stop_unconfirmed')
                return groups
        time.sleep(0.25)
    raise MigrationError('target_stop_identity_deadline')


def readiness(item, plan):
    unit = item['target_unit']
    deadline = time.monotonic() + item['readiness_seconds']
    identity = None
    invocation = None
    while time.monotonic() < deadline:
        checkpoint()
        props = target_unit_unchanged(item)
        require(props['ActiveState'] in ('active', 'activating'), 'target_start_failed')
        require(props['NRestarts'] == '0', 'target_restarted_during_readiness')
        if props['ActiveState'] == 'active' and props['MainPID'] != '0':
            current = target_process(item, plan, props)
            require(bool(re.fullmatch(r'[0-9a-f]{32}', props['InvocationID'])), 'invocation_missing')
            if identity is None:
                identity, invocation = current, props['InvocationID']
            require(current == identity and props['InvocationID'] == invocation, 'target_restarted_during_readiness')
            actual = [endpoint(s) for s in owned_sockets(current['pid'])
                      if s['transport'] == 'tcp' or s['port'] == item['source']['listeners'][0]['port']]
            require(all(s in item['source']['listeners'] for s in actual), 'target_listener_mismatch')
            r = command([JOURNALCTL, '--no-pager', '--output=json', '--all',
                         '_SYSTEMD_INVOCATION_ID=' + invocation, '--lines=2000'])
            require(len(r.stdout.splitlines()) < 2000, 'readiness_journal_window_exceeded')
            events = set()
            for line in r.stdout.splitlines():
                try:
                    entry = json.loads(line)
                    if entry.get('_SYSTEMD_INVOCATION_ID') != invocation or entry.get('_PID') != str(current['pid']):
                        continue
                    message = json.loads(entry['MESSAGE'])
                    fields = message.get('fields', {})
                    event = fields.get('event')
                    require(event not in ('command_failed', 'listener_reload_failed', 'panel_sync_failed',
                                          'authorization_snapshot_expired', 'traffic_requires_reconciliation'),
                            'target_reported_startup_failure')
                    if event in ('listening', 'panel_sync_ok'):
                        require(fields.get('node_id') == item['node']['node_id'], 'target_journal_node_mismatch')
                        if event == 'listening' or 'listening' in events:
                            events.add(event)
                except (ValueError, TypeError, KeyError):
                    continue
            if events == {'listening', 'panel_sync_ok'}:
                listeners = inbound_sockets(current['pid'], item['node']['protocol'])
                require(listeners == item['source']['listeners'], 'target_listener_mismatch')
                require(systemd(item['source']['unit'])['ActiveState'] in ('inactive', 'failed'),
                        'source_restarted_during_cutover')
                require(proc_identity(current['pid']) == current and systemd(unit)['InvocationID'] == invocation,
                        'target_changed_during_readiness')
                return {'process': current, 'invocation_id': invocation,
                        'events': sorted(events), 'listeners': listeners}
        time.sleep(0.25)
    raise MigrationError('readiness_deadline_exceeded')


def install(tx, plan):
    if plan['existing_release'] is None:
        tx.intent('install_release')
        root_directory(RELEASES)
        create_directory(Path(plan['release_directory']), 0o755)
        create_file(Path(plan['target_binary']), (tx.path / 'inputs' / 'soo').read_bytes(), 0o755)
        tx.state['retained_resources'].append(plan['release_directory'])
        tx.save()
    else:
        require(release_record(Path(plan['release_directory']), plan['binary']['sha256'])
                == plan['existing_release'], 'release_changed_since_prepare')
    root_directory(CONFIGS)
    for item in plan['instances']:
        name = item['instance']
        inputs = tx.path / 'inputs' / name
        tx.intent('install_instance_files', name)
        create_directory(Path(item['target_directory']), 0o750, gid=plan['account']['gid'])
        create_file(Path(item['target_config']), (inputs / 'soo.conf').read_bytes(), 0o640, plan['account']['gid'])
        for copied in item.get('copied_files', []):
            create_file(Path(item['target_directory']) / copied['filename'],
                        (inputs / copied['filename']).read_bytes(), 0o640, plan['account']['gid'])
        if item['target_environment']:
            create_file(Path(item['target_environment']), (inputs / 'soo.env').read_bytes())
        create_file(Path(item['target_unit_path']), (inputs / 'soo.service').read_bytes(), 0o644)
        tx.state['retained_resources'].extend((item['target_directory'], item['target_unit_path']))
        tx.save()
    tx.intent('daemon_reload')
    command([SYSTEMCTL, 'daemon-reload'], timeout=30)
    for item in plan['instances']:
        target_unit_unchanged(item)


def rollback_transaction(tx, plan):
    global CANCELLED
    # SIGKILL/power loss still require the same explicit rollback command later.
    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, signal.SIG_IGN)
    CANCELLED = False
    tx.state['state'] = 'rolling_back'
    tx.save()
    errors = []
    for item in reversed(plan['instances']):
        name = item['instance']
        progress = tx.state['instances'][name]
        if not progress['source_touched']:
            continue
        try:
            stopped_target_groups = None
            target_files_unchanged(item, plan)
            source_unit_unchanged(item['source'])
            new = target_unit_unchanged(item)
            old = systemd(item['source']['unit'])
            old_running = old['ActiveState'] == 'active' and old['SubState'] == 'running' and int(old['MainPID'])
            if old_running:
                # The durable stop intent can precede the actual stop (or an
                # earlier rollback already restored this instance). Its owned
                # listener must not be mistaken for a still-running target.
                require(new['ActiveState'] in ('inactive', 'failed') and new['MainPID'] == '0'
                        and not cgroup_pids(new['ControlGroup']), 'old_and_target_overlap')
                restored_source(item, proc_identity(int(old['MainPID'])))
            else:
                # Never start old while a new process, cgroup or listener is uncertain.
                if progress['ready']:
                    new_identity = target_process(item, plan, new) if int(new['MainPID']) else None
                    stop_service(tx, item['target_unit'], name, item['source']['listeners'], new_identity)
                else:
                    stopped_target_groups = stop_unready_target(tx, item, plan, new['ControlGroup'])
            enable_state(tx, item['target_unit'], False, name)
            enable_state(tx, item['source']['unit'], item['source']['properties']['UnitFileState'] == 'enabled', name)
            source_unit_unchanged(item['source'])
            if not old_running:
                # Existing ledgers are expected after a new service ran; only
                # live competing soo identities/ledger ownership are checked.
                reject_duplicate_nodes([item])
                tx.intent('restart_original_service', name)
                if stopped_target_groups is not None:
                    target_files_unchanged(item, plan)
                    target_unit_unchanged(item)
                    stopped(item['target_unit'], None, item['source']['listeners'])
                    require(all(not cgroup_pids(group) for group in stopped_target_groups),
                            'service_stop_unconfirmed')
                command([SYSTEMCTL, 'start', item['source']['unit']], timeout=STOP_SECONDS)
            deadline = time.monotonic() + 30
            while True:
                props = systemd(item['source']['unit'])
                if props['ActiveState'] == 'active' and props['SubState'] == 'running' and int(props['MainPID']):
                    process = proc_identity(int(props['MainPID']))
                    try:
                        restored_source(item, process)
                        break
                    except MigrationError as error:
                        require(str(error) in ('tcp_listener_layout_unsupported', 'ssr_udp_listener_missing'),
                                str(error))
                require(time.monotonic() < deadline, 'original_restart_deadline')
                time.sleep(0.25)
            progress['restored'] = True
            progress['ready'] = False
            tx.save()
        except (MigrationError, OSError, ValueError) as error:
            errors.append({'instance': name, 'reason': error.args[0] if isinstance(error, MigrationError) else 'rollback_io_error'})
            tx.save()
    tx.state['rollback_errors'] = errors
    tx.state['state'] = 'rollback_failed' if errors else 'rolled_back'
    tx.save()
    require(not errors, 'rollback_incomplete')


def restored_source(item, process):
    restored = source_snapshot(item['source']['unit'], process)
    for key in ('binary', 'config', 'unit_file', 'auxiliary_files', 'arguments_sha256',
                'effective_config_sha256', 'node', 'listeners'):
        require(restored[key] == item['source'][key], 'original_restore_mismatch')
    return restored


def snapshot_difference_paths(expected, actual, prefix=''):
    # Source snapshots contain a fixed key structure. Persist only key/index
    # paths: never values, argv, config text or process environment contents.
    if isinstance(expected, dict) and isinstance(actual, dict):
        paths = []
        for key in sorted(set(expected) | set(actual)):
            path = prefix + '.' + key if prefix else key
            if key not in expected or key not in actual:
                paths.append(path)
            else:
                paths.extend(snapshot_difference_paths(expected[key], actual[key], path))
        return paths
    if isinstance(expected, list) and isinstance(actual, list):
        if len(expected) != len(actual):
            return [prefix]
        return [path for index, (left, right) in enumerate(zip(expected, actual))
                for path in snapshot_difference_paths(left, right, prefix + '[' + str(index) + ']')]
    return [] if expected == actual else [prefix]


def apply_transaction(tx, plan):
    require(tx.state['state'] == 'prepared', 'apply_requires_prepared_state')
    require(sources_equal([item['source'] for item in sorted(plan['instances'], key=lambda i: i['source']['unit'])],
                          discover_sources()),
            'sources_changed_since_prepare')
    require(release_record(Path(plan['release_directory']), plan['binary']['sha256'])
            == plan['existing_release'], 'release_changed_since_prepare')
    for item in plan['instances']:
        target_absent(item)
        absent_ledgers(item['ledger_guards'])
        for external in item['external_files']:
            same_file(external)
    reject_duplicate_nodes(plan['instances'])
    require(ensure_account(tx, create=False) == plan['account'], 'soo_account_changed')
    tx.state['state'] = 'applying'
    tx.save()
    try:
        install(tx, plan)
        for item in plan['instances']:
            name = item['instance']
            progress = tx.state['instances'][name]
            source_files_unchanged(item['source'])
            current_source = source_snapshot(item['source']['unit'], item['source']['process'])
            differences = snapshot_difference_paths(comparable_source(item['source']),
                                                    comparable_source(current_source))
            if differences:
                tx.state['source_difference'] = {'instance': name, 'paths': differences}
                tx.save()
            require(not differences, 'source_changed_before_cutover')
            target_files_unchanged(item, plan)
            target_unit_unchanged(item)
            for external in item['external_files']:
                same_file(external)
            absent_ledgers(item['ledger_guards'])
            reject_duplicate_nodes([item])
            progress['source_touched'] = True
            tx.intent('begin_source_cutover', name)
            stop_service(tx, item['source']['unit'], name, item['source']['listeners'], item['source']['process'])
            target_files_unchanged(item, plan)
            target_unit_unchanged(item)
            for external in item['external_files']:
                same_file(external)
            absent_ledgers(item['ledger_guards'])
            reject_duplicate_nodes([item])
            progress['target_touched'] = True
            tx.intent('start_target', name)
            command([SYSTEMCTL, 'start', item['target_unit']], timeout=STOP_SECONDS)
            progress['readiness'] = readiness(item, plan)
            progress['ready'] = True
            tx.save()
            enable_state(tx, item['source']['unit'], False, name)
            enable_state(tx, item['target_unit'], True, name)
        for item in plan['instances']:
            target_files_unchanged(item, plan)
            source_files_unchanged(item['source'])
            for external in item['external_files']:
                same_file(external)
            evidence = tx.state['instances'][item['instance']]['readiness']
            current = target_unit_unchanged(item)
            require(current['ActiveState'] == 'active' and current['UnitFileState'] == 'enabled'
                    and current['InvocationID'] == evidence['invocation_id'] and current['NRestarts'] == '0'
                    and target_process(item, plan, current) == evidence['process']
                    and inbound_sockets(evidence['process']['pid'], item['node']['protocol']) == evidence['listeners'],
                    'target_changed_before_commit')
            old = systemd(item['source']['unit'])
            require(old['ActiveState'] in ('inactive', 'failed') and old['MainPID'] == '0'
                    and old['UnitFileState'] == 'disabled' and not cgroup_pids(old['ControlGroup']),
                    'source_changed_before_commit')
        checkpoint()
        tx.state['state'] = 'applied'
        tx.save()
    except BaseException as error:
        tx.state['failure'] = error.args[0] if isinstance(error, MigrationError) else 'apply_interrupted_or_io_error'
        tx.state['diagnostic'] = {'stage': 'applying', **getattr(error, 'diagnostic', {})}
        tx.save()
        rollback_transaction(tx, plan)
        raise MigrationError('apply_failed_rolled_back', **tx.state['diagnostic']) from None


@contextlib.contextmanager
def machine_lock():
    import fcntl
    no_symlinks(LOCK, missing=True)
    fd = os.open(LOCK, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    try:
        s = os.fstat(fd)
        require(stat.S_ISREG(s.st_mode) and s.st_uid == 0 and stat.S_IMODE(s.st_mode) == 0o600,
                'lock_file_untrusted')
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise MigrationError('another_migration_running') from None
        yield
    finally:
        os.close(fd)


def interrupted(_signum, _frame):
    # Do not raise inside subprocess.communicate: keep its bounded wait/reaping.
    global CANCELLED
    CANCELLED = True


def checkpoint():
    require(not CANCELLED, 'signal_interrupted')


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    subs = parser.add_subparsers(dest='action', required=True)
    inspect_parser = subs.add_parser('inspect')
    inspect_parser.add_argument('--output')
    prepare_parser = subs.add_parser('prepare')
    for name in ('binary', 'sha256', 'mapping'):
        prepare_parser.add_argument('--' + name, required=True)
    for name in ('apply', 'rollback'):
        p = subs.add_parser(name)
        p.add_argument('--transaction', required=True)
        p.add_argument('--plan-sha256', required=True)
    args = parser.parse_args(argv)
    try:
        require(sys.platform == 'linux' and sys.version_info >= (3, 9), 'linux_python39_required')
        require(sys.flags.optimize == 0, 'python_optimization_not_supported')
        require(os.geteuid() == 0, 'root_required')
        os.umask(0o077)
        for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
            signal.signal(sig, interrupted)
        with machine_lock():
            if args.action == 'inspect':
                result = inspect(args.output)
            elif args.action == 'prepare':
                result = prepare(args.binary, args.sha256, args.mapping)
            else:
                tx, plan = load_transaction(args.transaction, args.plan_sha256)
                if args.action == 'apply':
                    apply_transaction(tx, plan)
                else:
                    require(tx.state['state'] in ('applied', 'applying', 'rolling_back', 'rollback_failed'),
                            'rollback_state_invalid')
                    rollback_transaction(tx, plan)
                result = {'schema_version': 1, 'action': args.action, 'state': tx.state['state'],
                          'transaction': str(tx.path), 'plan_sha256': args.plan_sha256,
                          'retained_resources': tx.state['retained_resources'],
                          'acceptance': 'listener_and_panel_sync_only'}
        print(json.dumps(result, sort_keys=True))
        return 0
    except (MigrationError, OSError, ValueError, KeyError, TypeError, UnicodeError):
        error = sys.exc_info()[1]
        reason = error.args[0] if isinstance(error, MigrationError) else 'local_state_or_io_error'
        diagnostic = {'stage': args.action, **getattr(error, 'diagnostic', {})}
        print(json.dumps({'schema_version': 1, 'action': args.action, 'state': 'failed', 'reason': reason,
                          'diagnostic': diagnostic}))
        return 1


if __name__ == '__main__':
    sys.exit(main())
