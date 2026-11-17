#!/usr/bin/env python3
"""Offline K1: execute actual function ASTs without importing credential/config code."""
import ast
from pathlib import Path
import types
import unittest

ROOT = Path(__file__).resolve().parents[1]
ERROR = "Automatic sign-in disabled: direct IPv4 non-Iran egress cannot be guaranteed for CLI/browser login. Import existing local credentials instead."


def functions(file, names, **scope):
    tree = ast.parse((ROOT / file).read_text())
    selected = [n for n in tree.body if isinstance(n, (ast.FunctionDef, ast.Assign))
                and ((isinstance(n, ast.FunctionDef) and n.name in names)
                     or (isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id == 'AI_LOGIN_BLOCK_REASON' for t in n.targets)))]
    exec(compile(ast.Module(body=selected, type_ignores=[]), str(ROOT / file), 'exec'), scope)
    return scope


def forbidden(*a, **k):
    raise AssertionError('blocked login touched sandbox/process/network/credentials')


class LoginClosure(unittest.TestCase):
    def test_sidecar_gate_denies_even_with_allowed_geo(self):
        core = types.SimpleNamespace(ai_vault_ready=lambda: True,
            AI_LATCH={'blocked': False}, geo_verdict=lambda *a, **k: (True, 'US', 'ok'))
        scope = functions('sidecar.py', {'_login_gate'}, core=core, _state={})
        self.assertEqual(scope['_login_gate']('add'), ERROR)

    def test_sidecar_entry_denies_before_sandbox_or_account_read(self):
        events = []
        scope = functions('sidecar.py', {'_login_gate', 'isolated_login'},
            core=types.SimpleNamespace(ai_vault_ready=lambda: True, AI_LATCH={'blocked': False},
                geo_verdict=lambda *a, **k: (True, 'US', 'ok'), _vault=types.SimpleNamespace(get_account=forbidden)),
            _state={}, _login_claim=lambda _: object(), _login_release=lambda: None,
            _login_api=forbidden, ai_accounts_emit=lambda **kw: events.append(kw),
            _login_progress=forbidden, _call=forbidden)
        for kwargs in ({}, {'account_id': 'existing'}):
            scope['isolated_login']('claude', **kwargs)
        self.assertEqual([e.get('err') for e in events], [ERROR, ERROR])

    def test_ailogin_launch_has_no_argv_override_bypass(self):
        scope = functions('ailogin.py', {'launch_login'},
            _slug=lambda p: p, provider_env_spec=lambda p: {},
            subprocess=types.SimpleNamespace(Popen=forbidden),
            assert_sandbox_path_safe=forbidden, login_command=forbidden)
        box = types.SimpleNamespace(closed=False, provider='claude', dir='/unused')
        for argv in (None, ['fake-cli'], ['wsl.exe', 'fake-cli']):
            with self.subTest(argv=argv), self.assertRaisesRegex(RuntimeError, 'Automatic sign-in disabled'):
                scope['launch_login']('claude', box, argv=argv)

    def test_ailogin_capability_never_prepares_sandbox(self):
        scope = functions('ailogin.py', {'isolated_login_supported'},
            _slug=lambda p: p, _PROVIDER_ENV={'claude': {}, 'codex': {}}, _prov=None,
            provider_env_spec=lambda p: {}, login_command=forbidden,
            tempfile=types.SimpleNamespace(mkdtemp=forbidden))
        for provider in ('claude', 'codex', 'unknown'):
            self.assertFalse(scope['isolated_login_supported'](provider))

    def test_legacy_launch_denied(self):
        scope = functions('core.py', {'ai_login_launch'}, AI_LOGIN_CMD={'claude': 'fake-cli'},
            shlex=types.SimpleNamespace(split=forbidden), subprocess=types.SimpleNamespace(Popen=forbidden))
        with self.assertRaisesRegex(RuntimeError, 'Automatic sign-in disabled'):
            scope['ai_login_launch']('claude')

    def test_legacy_capture_denied_before_geo_or_credential_read(self):
        scope = functions('core.py', {'ai_login_capture'}, AI_LOGIN_WAIT=300,
            geo_verdict=forbidden, _AI_EGRESS={}, AI_LATCH={'blocked': False},
            _cli_cred_paths=forbidden, ai_login_launch=forbidden)
        self.assertEqual(scope['ai_login_capture']('claude'), (False, ERROR))

    def test_sidecar_open_never_calls_browser_or_logs_payload(self):
        events = []
        tree = ast.parse((ROOT / 'sidecar.py').read_text())
        dispatch = next(n for n in tree.body if isinstance(n, ast.FunctionDef) and any(
            isinstance(x, ast.Constant) and x.value == 'cmd must be a string' for x in ast.walk(n)))
        scope = {'core': types.SimpleNamespace(ourl=forbidden),
                 'emit': lambda *a, **kw: events.append((a, kw))}
        exec(compile(ast.Module(body=[dispatch], type_ignores=[]), '<sidecar dispatcher>', 'exec'), scope)
        for url in ('https://claude.ai/?secret=DO_NOT_LOG', 'https://bgpview.io/ip/1.1.1.1'):
            scope[dispatch.name]({'cmd': 'open', 'url': url})
        self.assertEqual(len(events), 2)
        self.assertNotIn('DO_NOT_LOG', repr(events))


if __name__ == '__main__':
    unittest.main()
