"""AI-only HTTPS boundary. User-space checks, not a packet-level kill switch.

No proxy, redirects, pooling or IPv6 fallback. DNS still uses OS resolver.
"""
import http.client
import ipaddress
import json
import math
import socket
import ssl
import time
import urllib.parse

_HOSTS = frozenset((
    'api.anthropic.com', 'platform.claude.com', 'chatgpt.com',
    'auth.openai.com', 'api2.cursor.sh', 'cursor.com', 'api.github.com',
    'server.codeium.com', 'api.kimi.com', 'api.cline.bot',
    'api.z.ai', 'open.bigmodel.cn', 'backboard.railway.com',
))
_geo_provider = None
_DENIED = (0, None, 'geo_blocked', {})


def register_geo_provider(fn):
    """Register process-local evidence supplier; None revokes authority."""
    global _geo_provider
    _geo_provider = fn if callable(fn) else None


def _allowed_generation():
    """Fresh evidence required each call. Exceptions and unknowns deny."""
    try:
        v = _geo_provider()
        cc = v.get('cc')
        age = time.time() - v.get('ts')
        gen = v.get('gen')
        valid = (type(gen) is int and gen >= 0 and v.get('ok') is True and v.get('blocked') is False
                and v.get('iran') is False
                and isinstance(cc, str) and len(cc) == 2
                and cc.isascii() and cc.isalpha() and cc.upper() != 'IR'
                and v.get('ip') == v.get('current_ip')
                and isinstance(ipaddress.ip_address(v['ip']), ipaddress.IPv4Address)
                and math.isfinite(age) and 0 <= age <= 5)
        return gen if valid else None
    except Exception:
        return None


def allowed(generation=None):
    """Optionally require the same observation as before DNS/TCP/TLS."""
    current = _allowed_generation()
    return current is not None and (generation is None or current == generation)


def _connect_ipv4(address, timeout):
    """Resolve A records only; numeric socket connect cannot choose IPv6."""
    host, port = address
    answers = socket.getaddrinfo(host, port, socket.AF_INET, socket.SOCK_STREAM)
    for family, kind, proto, _, target in answers:
        if family != socket.AF_INET:
            continue
        ipaddress.IPv4Address(target[0])
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM, proto)
        try:
            sock.settimeout(timeout)
            sock.connect(target)
            return sock
        except Exception:
            sock.close()
            raise  # no retry after route failure
    raise OSError('no IPv4 address')


class _HTTPSConnection(http.client.HTTPSConnection):
    def connect(self):
        # Numeric target with original hostname for certificate check and SNI.
        sock = _connect_ipv4((self.host, self.port), self.timeout)
        try:
            self.sock = self._context.wrap_socket(sock, server_hostname=self.host)
        except Exception:
            sock.close()
            raise


def ai_request(method, url, headers, body=None, timeout=20):
    """(status, JSON-or-None, raw, headers). Never raise or follow redirects."""
    conn = None
    try:
        generation = _allowed_generation()
        if generation is None:
            return _DENIED
        parsed = urllib.parse.urlsplit(url)
        if (parsed.scheme != 'https' or parsed.hostname not in _HOSTS
                or parsed.port not in (None, 443) or parsed.username is not None
                or parsed.password is not None or parsed.fragment
                or any(c in url for c in ('\r', '\n', '\t', '\\'))):
            return _DENIED
        # Host must remain the allowlisted TLS identity; never trust caller Host.
        hdrs = {k: v for k, v in headers.items() if k.lower() != 'host'}
        hdrs['Host'] = parsed.hostname
        hdrs['Connection'] = 'close'
        conn = _HTTPSConnection(parsed.hostname, 443, timeout=timeout,
                                context=ssl.create_default_context())
        if not allowed(generation):
            return _DENIED
        conn.connect()
        if not allowed(generation):
            return _DENIED
        # Disable http.client's implicit reconnect if established socket vanishes.
        conn.auto_open = 0
        path = urllib.parse.urlunsplit(('', '', parsed.path or '/', parsed.query, ''))
        conn.request(method, path, body=body, headers=hdrs)
        response = conn.getresponse()
        raw = response.read().decode('utf-8', 'replace')
        hdrs = {k.lower(): v for k, v in response.getheaders()}
        try:
            data = json.loads(raw)
        except (ValueError, TypeError):
            data = None
        return response.status, data, raw, hdrs
    except Exception as exc:
        # Never echo request, URL, token, or exception message.
        return 0, None, type(exc).__name__, {}
    finally:
        if conn is not None:
            try:
                conn.close()
            except Exception:
                pass  # close failure cannot turn a denied operation into a send
