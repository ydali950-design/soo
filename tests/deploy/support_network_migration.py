"""Private loopback route/DNS fixtures for the real systemd migration harness.

No Geo source path is assumed here. Geo copy/freeze checks remain in
test_migration_network.py; these runtime cases prove local routes and DNS only.
"""

from contextlib import closing
import hashlib
import socket
import socketserver
import struct
import threading
import time


class Resolver(socketserver.UDPServer):
    def __init__(self):
        self.lock = threading.Lock()
        self.queries = []
        self.errors = []
        super().__init__(("127.0.0.1", 0), Answer)
        self.thread = threading.Thread(target=self.serve_forever, name="migration-test-dns")
        self.thread.start()

    @property
    def address(self):
        return "127.0.0.1:" + str(self.server_address[1])

    def observed(self, name):
        with self.lock:
            return [dict(row) for row in self.queries if row["name"] == name]

    def close(self):
        self.shutdown()
        self.thread.join(timeout=5)
        self.server_close()
        if self.thread.is_alive() or self.errors:
            raise RuntimeError("network_dns_fixture_failed")


class Answer(socketserver.BaseRequestHandler):
    def handle(self):
        try:
            data, sock = self.request
            if len(data) < 17 or struct.unpack("!H", data[4:6])[0] != 1:
                raise ValueError("dns_fixture_question_count")
            offset, labels = 12, []
            while True:
                length = data[offset]
                offset += 1
                if length == 0:
                    break
                if length > 63 or offset + length >= len(data):
                    raise ValueError("dns_fixture_question_label")
                labels.append(data[offset:offset + length].decode("ascii").lower())
                offset += length
            name = ".".join(labels)
            kind, family = struct.unpack("!HH", data[offset:offset + 4])
            if family != 1 or not name.endswith(".example.test"):
                raise ValueError("dns_fixture_question_name")
            with self.server.lock:
                self.server.queries.append({"name": name, "type": kind, "at_ns": time.monotonic_ns()})
            answer = (b"\xc0\x0c" + struct.pack("!HHIH", 1, 1, 60, 4)
                      + socket.inet_aton("127.0.0.1")) if kind == 1 else b""
            reply = (data[:2] + struct.pack("!HHHHH", 0x8180, 1, int(bool(answer)), 0, 0)
                     + data[12:offset + 4] + answer)
            sock.sendto(reply, self.client_address)
        except Exception as exc:
            with self.server.lock:
                self.server.errors.append(type(exc).__name__)


def domain_session(aux, socks, destination):
    # Retain the existing payload, identity, sequence and accounting methods;
    # only SOCKS address encoding changes from IPv4 to a domain name.
    class DomainSession(aux.Session):
        def __init__(self):
            self.sock = None
            self.identity = next(aux.IDS)
            self.sequence = 0
            self.last_command = time.monotonic()
            try:
                raw = destination[0].encode("ascii")
                if not 1 <= len(raw) <= 255:
                    raise ValueError("network_probe_domain_length")
                self.sock = socket.create_connection(socks, timeout=aux.IO_TIMEOUT)
                self.sock.settimeout(aux.IO_TIMEOUT)
                self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                self.sock.sendall(b"\x05\x01\x00")
                if aux.exact(self.sock, 2) != b"\x05\x00":
                    raise ValueError("socks_method")
                self.sock.sendall(b"\x05\x01\x00\x03" + bytes([len(raw)]) + raw
                                  + struct.pack("!H", destination[1]))
                reply = aux.exact(self.sock, 4)
                if reply[:3] != b"\x05\x00\x00":
                    raise ValueError("socks_reply")
                count = aux.exact(self.sock, 1)[0] if reply[3] == 3 else {1: 4, 4: 16}.get(reply[3])
                if count is None:
                    raise ValueError("socks_address")
                aux.exact(self.sock, count + 2)
            except BaseException:
                self.close()
                raise

    return DomainSession()


class Fixture:
    def __init__(self, harness, case):
        self.h, self.case = harness, case
        self.resolvers = []
        self.route_target = None
        self.closed = False
        try:
            self.route_target = case.aux.Target()
            self.resolvers.append(Resolver())
            self.resolvers.append(Resolver())
        except BaseException:
            self.close()
            raise
        self.group, self.default = self.resolvers
        self.settings = {"default_dns": self.default.address, "dns_cache_time": "10", "dns_strategy": "ipv4_only"}
        self.files = {
            "r": ("enable=true\n[[routes]]\nrules=['domain:route.example.test']\nhealth_check=false\n"
                  "[[routes.Outs]]\ntype='redirect'\nserver='127.0.0.1'\nport="
                  + str(self.route_target.server_address[1])
                  + "\n[[routes]]\nrules=['*']\nhealth_check=false\n[[routes.Outs]]\ntype='direct'\n").encode(),
            "d": ("'" + self.group.address + "':\n  strategy: ipv4_only\n"
                  "  rules:\n    - domain:dns.example.test\n").encode(),
        }
        case.record["network_resources"] = {
            "scope": "local_route_dns_only",
            "files": {flag: {"sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data)}
                      for flag, data in self.files.items()},
        }

    def probe(self, peer, label, socks, child):
        h, case, aux = self.h, self.case, self.case.aux
        aux.target_count(case.target, 0)
        for kind, target in (("route", self.route_target), ("dns", case.target)):
            domain = f"{label}-{peer.protocol}-{case.nonce}.{kind}.example.test"
            evidence = {"probe": label, "protocol": peer.protocol, "network_kind": kind,
                        "domain": domain, "pid": child.pid, "echoes": []}
            case.record["probes"].append(evidence)
            # Request the original target's port for both cases. Only the route
            # rule can send the route probe to the separate redirect endpoint.
            with closing(domain_session(aux, (h.HOST, socks), (domain, case.target.server_address[1]))) as session:
                for size in (32, 65536):
                    evidence["echoes"].append(session.exchange(b"P", size))
                evidence["target"] = aux.target_count(target, 1)
                other = case.target if kind == "route" else self.route_target
                with target.lock:
                    expected = session.identity in target.identities
                with other.lock:
                    unexpected = session.identity in other.identities
                h.require(expected and not unexpected and child.poll() is None, "network_probe_identity")
            aux.target_count(target, 0)
            evidence["dns_queries"] = {"group": self.group.observed(domain), "default": self.default.observed(domain)}
            if kind == "dns":
                h.require(any(row["type"] == 1 for row in evidence["dns_queries"]["group"])
                          and not evidence["dns_queries"]["default"], "network_dns_rule_not_used")
            evidence["valid"] = True

    def check_preserved(self, peer, item, values, generated):
        h = self.h
        expected = {"soo_routes": ("r", "routes.toml"), "soo_dns_rules": ("d", "dns.yml")}
        rows = {row["field"]: row for row in item["copied_files"]}
        h.require(set(rows) == set(expected), "network_copied_file_set")
        original_values = dict(line.split("=", 1) for line in generated.read_text().splitlines())
        for field, (flag, filename) in expected.items():
            source = peer.files["aux-" + flag]
            row = rows[field]
            h.require(row["filename"] == filename and row["file"]["path"] == str(source)
                      and row["file"]["sha256"] == peer.original["aux-" + flag]
                      and values[field] == filename and original_values[field] == str(source)
                      and source.read_bytes() == self.files[flag]
                      and (peer.config.parent / filename).read_bytes() == self.files[flag],
                      "network_resource_not_preserved")
        h.require(all(values.get(key) == value and original_values.get(key) == value
                      for key, value in self.settings.items()), "network_settings_not_preserved")
        source_check = peer.config.parent / "source-network.conf"
        h.require(h.digest(source_check) == item["source_network_sha256"], "network_original_check_digest")
        peer.check_resources(installed=True)

    def close(self):
        if self.closed:
            return
        self.closed = True
        errors = []
        for resolver in self.resolvers:
            try:
                resolver.close()
            except Exception as exc:
                errors.append(type(exc).__name__)
        if self.route_target is not None:
            try:
                self.route_target.close()
                self.h.require(not self.route_target.errors, "network_route_fixture_failed")
            except Exception as exc:
                errors.append(type(exc).__name__)
        self.case.record["network_cleanup"] = {"closed": True, "errors": errors}
        self.h.require(not errors, "network_fixture_cleanup_failed")
