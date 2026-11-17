"""Offline AI transport boundary regression. Run with python3 tests/ai_transport_regression.py."""
import ast
import ipaddress
import threading
import types
import io
import contextlib
import importlib.util
import os
from pathlib import Path
import socket
import sys
import time
import unittest
from unittest.mock import patch, MagicMock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

class TransportTests(unittest.TestCase):
    def setUp(self):
        self.assertTrue((ROOT / 'aitransport.py').exists(), 'missing fail-closed AI transport')
        import aitransport
        self.t = aitransport
        self.t.register_geo_provider(None)
        self.socket_guard = patch('socket.socket.connect', side_effect=AssertionError('real socket forbidden'))
        self.socket_guard.start()
        self.addCleanup(self.socket_guard.stop)
        dns_guard = patch('socket.getaddrinfo', side_effect=AssertionError('real DNS forbidden'))
        dns_guard.start()
        self.addCleanup(dns_guard.stop)
        self.addCleanup(self.t.register_geo_provider, None)

    def verdict(self, **changes):
        v = dict(ok=True, cc='DE', ip='203.0.113.5', current_ip='203.0.113.5', ts=time.time(), blocked=False, iran=False, gen=1)
        v.update(changes)
        return v

    def request(self, url='https://chatgpt.com/backend-api/wham/usage', body=None):
        return self.t.ai_request('POST' if body else 'GET', url, {}, body, 1)

    def test_denials_never_construct_connection(self):
        cases = [None, self.verdict(cc='IR'), self.verdict(ok=False), self.verdict(cc='?'),
                 self.verdict(iran=True), self.verdict(ts=float('nan')), self.verdict(ts=time.time()+10), self.verdict(ts=time.time()-91), self.verdict(current_ip='198.51.100.7'),
                 self.verdict(ip='2001:db8::1', current_ip='2001:db8::1'), self.verdict(blocked=True)]
        for v in cases:
            with self.subTest(v=v), patch.object(self.t, '_HTTPSConnection') as conn:
                self.t.register_geo_provider((lambda: v) if v else None)
                self.assertEqual(self.request()[2], 'geo_blocked')
                conn.assert_not_called()

    def test_host_and_scheme_denied(self):
        self.t.register_geo_provider(self.verdict)
        for url in ['http://chatgpt.com/x', 'https://evil.example/x', 'https://chatgpt.com.evil.example/x', 'https://user@chatgpt.com/x', 'https://chatgpt.com:444/x']:
            with self.subTest(url=url), patch.object(self.t, '_HTTPSConnection') as conn:
                self.assertEqual(self.request(url)[0], 0)
                conn.assert_not_called()

    def fake(self, status=200):
        conn = MagicMock()
        conn.getresponse.return_value.status = status
        conn.getresponse.return_value.read.return_value = b'{"ok":true}'
        conn.getresponse.return_value.getheaders.return_value = [('Retry-After', '30')]
        return conn

    def test_ok_one_request_proxy_ignored(self):
        self.t.register_geo_provider(self.verdict)
        conn = self.fake()
        with patch.dict(os.environ, {'HTTPS_PROXY':'http://evil.example:8080'}), patch.object(self.t, '_HTTPSConnection', return_value=conn):
            self.assertEqual(self.request()[0], 200)
        conn.connect.assert_called_once()
        conn.request.assert_called_once()
        self.assertEqual(conn.request.call_args.args[1], '/backend-api/wham/usage')
        conn.close.assert_called_once()

    def test_new_billing_hosts_use_guarded_transport(self):
        self.t.register_geo_provider(self.verdict)
        for host in ('api.z.ai', 'open.bigmodel.cn', 'backboard.railway.com'):
            conn = self.fake()
            with self.subTest(host=host), patch.object(self.t, '_HTTPSConnection', return_value=conn):
                self.assertEqual(self.request('https://' + host + '/fixture')[0], 200)
                conn.connect.assert_called_once()

    def test_flip_after_connect_sends_no_body(self):
        self.t.register_geo_provider(self.verdict)
        conn = self.fake()
        conn.connect.side_effect = lambda: self.t.register_geo_provider(lambda: self.verdict(cc='IR'))
        with patch.object(self.t, '_HTTPSConnection', return_value=conn):
            self.assertEqual(self.request(body=b'fixture')[2], 'geo_blocked')
        conn.request.assert_not_called()

    def test_generation_change_after_connect_denies_valid_new_route(self):
        state = self.verdict()
        self.t.register_geo_provider(lambda: dict(state))
        conn = self.fake()
        conn.connect.side_effect = lambda: state.update(gen=2)
        with patch.object(self.t, '_HTTPSConnection', return_value=conn):
            self.assertEqual(self.request(body=b'fixture')[2], 'geo_blocked')
        conn.request.assert_not_called()

    def test_observation_older_than_network_cycle_denied(self):
        self.t.register_geo_provider(lambda: self.verdict(ts=time.time()-6))
        with patch.object(self.t, '_HTTPSConnection') as conn:
            self.assertEqual(self.request()[2], 'geo_blocked')
            conn.assert_not_called()

    def test_redirect_not_followed(self):
        self.t.register_geo_provider(self.verdict)
        conn = self.fake(302)
        with patch.object(self.t, '_HTTPSConnection', return_value=conn) as factory:
            self.assertEqual(self.request()[0], 302)
            factory.assert_called_once()
        conn.request.assert_called_once()

    def test_ipv4_only_resolution(self):
        with patch('socket.getaddrinfo', return_value=[(socket.AF_INET, socket.SOCK_STREAM, 6, '', ('203.0.113.9',443))]) as dns, patch('socket.socket') as sock:
            self.t._connect_ipv4(('chatgpt.com',443), 1)
            self.assertEqual(dns.call_args.args[2], socket.AF_INET)
            sock.assert_called_once_with(socket.AF_INET, socket.SOCK_STREAM, 6)

    def test_provider_request_routes_transport(self):
        import aiproviders
        with patch.object(self.t, 'ai_request', return_value=(0,None,'geo_blocked',{})) as request:
            result = aiproviders._request('https://chatgpt.com/x', {})
        self.assertEqual(result[2], 'geo_blocked')
        request.assert_called_once()
        self.assertTrue(aiproviders._failure_flags(*[result[0],result[2],result[3]])['transport_denied'])

    def test_aiacct_explicit_fail_closed(self):
        spec = importlib.util.spec_from_file_location('aiacct_fixture', ROOT/'tools'/'aiacct.py')
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with patch.object(self.t, 'allowed', return_value=False), patch.object(module, '_resolve') as resolve:
            self.assertEqual(module.cmd_usage(MagicMock(), MagicMock(), MagicMock()), module.EXIT_FAIL)
            resolve.assert_not_called()




def core_functions(*names):
    nodes = [n for n in ast.parse((ROOT/'core.py').read_text()).body
             if (isinstance(n, ast.FunctionDef) and n.name in names)
             or (isinstance(n, ast.Assign) and any(getattr(x, 'id', '') == '_SUB_FLAGS' for x in n.targets))]
    ns = dict(time=time, threading=threading, ipaddress=ipaddress,
              AI_HTTP_TIMEOUT=20, AI_REFRESH_LEAD=3600, _geo_lock=threading.Lock(),
              _geo=dict(ts=0,ok=False,ip=None,known_cc=None), AI_GEO_TTL=90,
              _GEO_NO_IP=('?', 'Error', '', None), AI_LATCH={'blocked':False},
              REFRESH=3, _AI_EGRESS={}, is_iran=lambda ip: ip == '5.22.0.1',
              _trace_cc=lambda *a, **k:'DE')
    exec(compile(ast.Module(body=nodes, type_ignores=[]), 'core.py', 'exec'), ns)
    return ns

class CoreBoundaryTests(unittest.TestCase):
    def test_geo_urlopen_ignores_environment_proxy(self):
        import urllib.request
        # Execute real opener declaration, with proxy env present at creation.
        tree = ast.parse((ROOT/'core.py').read_text())
        nodes = [n for n in tree.body if
                 (isinstance(n, ast.Assign) and any(getattr(t, 'id', '') in
                  ('_NO_PROXY_OPENER', '_ALLOWED_SCHEMES') for t in n.targets))
                 or (isinstance(n, ast.FunctionDef) and n.name == '_urlopen')]
        ns = dict(urllib=__import__('urllib'))
        with patch.dict(os.environ, {'HTTPS_PROXY':'http://proxy.invalid:8080'}):
            exec(compile(ast.Module(body=nodes,type_ignores=[]),'core.py','exec'),ns)
            # An empty ProxyHandler installs no proxy handler; intercept open
            # below routing, before any DNS/socket. Default opener still has
            # environment proxies and is a separate object.
            opener = ns.get('_NO_PROXY_OPENER')
            self.assertIsNotNone(opener, 'geo must use explicit no-proxy opener')
            self.assertFalse(any(isinstance(h, urllib.request.ProxyHandler)
                                 and h.proxies for h in opener.handlers))
            with patch.object(opener, 'open', return_value='direct') as direct:
                self.assertEqual(ns['_urlopen']('https://myip.wtf/json',6), 'direct')
                direct.assert_called_once_with('https://myip.wtf/json',timeout=6)

    def test_core_egress_revoke_and_publish_generation(self):
        ns = core_functions('ai_set_egress','ai_revoke_egress','_ai_egress_verdict')
        ns['_geo'].update(ok=True,ip='203.0.113.5',cc='DE',known_cc='DE',ts=time.time())
        ns['ai_set_egress']('203.0.113.5','DE')
        before = ns['_ai_egress_verdict']()
        self.assertIsInstance(before.get('gen'), int, 'verdict requires generation')
        ns['ai_revoke_egress']()
        revoked = ns['_ai_egress_verdict']()
        self.assertFalse(revoked['ok'])
        self.assertGreater(revoked['gen'], before['gen'])
        ns['ai_set_egress']('203.0.113.5','DE')
        after = ns['_ai_egress_verdict']()
        self.assertTrue(after['ok'])
        self.assertGreater(after['gen'], revoked['gen'])
        ns['_AI_EGRESS']['ts'] = time.time()-6
        self.assertFalse(ns['_ai_egress_verdict']()['ok'])

    def test_sidecar_revokes_before_discovery_and_on_exception(self):
        tree = ast.parse((ROOT/'sidecar.py').read_text())
        nodes = [n for n in tree.body if isinstance(n,ast.FunctionDef)
                 and n.name in ('refresh_once','net_loop')]
        events = []
        stop = threading.Event()
        core = types.SimpleNamespace(ai_revoke_egress=lambda: events.append('revoke'))
        ns = dict(core=core,threading=threading,_STOP=stop,emit=MagicMock(),
                  _refresh_now=MagicMock())
        exec(compile(ast.Module(body=nodes,type_ignores=[]),'sidecar.py','exec'),ns)
        # Thread construction is the first discovery action; fail there.
        with patch.object(threading,'Thread',side_effect=RuntimeError('fixture')):
            with self.assertRaises(RuntimeError):
                ns['refresh_once']()
        self.assertEqual(events,['revoke'])
        events.clear()
        def failed_cycle():
            stop.set()
            raise RuntimeError('fixture')
        ns['refresh_once']=failed_cycle
        core.REFRESH=3
        ns['net_loop']()
        self.assertEqual(events,['revoke'])
        ns['emit'].assert_called_once()

    def test_core_sink_uses_transport(self):
        import aitransport
        ns = core_functions('_http_json_headers')
        with patch.object(aitransport, 'ai_request', return_value=(0,None,'geo_blocked',{})) as request:
            self.assertEqual(ns['_http_json_headers']('https://chatgpt.com/x', {})[2], 'geo_blocked')
        request.assert_called_once()

    def test_unknown_cloudflare_only_denied(self):
        ns = core_functions('geo_verdict','_geo_local_block','_geo_cache_hit')
        for ip, cc in [(None,None), ('203.0.113.5','?'), ('garbage','DE'), ('2001:db8::1','DE')]:
            with self.subTest(ip=ip,cc=cc):
                self.assertFalse(ns['geo_verdict'](ip,cc,True)[0])
        self.assertTrue(ns['geo_verdict']('203.0.113.5','DE',True)[0])

    def test_subscription_cache_failure_keeps_known(self):
        ns = core_functions('_account_subscription')
        ns['_AI_SUBSCRIPTIONS'] = {}
        ns['_AI_SUBSCRIPTION_LOCK'] = threading.Lock()
        ns['_prov'] = types.SimpleNamespace(fetch_subscription=MagicMock(return_value=dict(status='known',event='renews',at=2000000000,source='fixture',note=None)))
        acct = dict(id='fixture',provider='codex')
        with patch('time.time', return_value=100000):
            first = ns['_account_subscription'](acct,{})
        self.assertEqual(first['checked_at'],100000)
        with patch('time.time', return_value=121599):
            self.assertEqual(ns['_account_subscription'](acct,{}), first)
        self.assertEqual(ns['_prov'].fetch_subscription.call_count,1)
        ns['_prov'].fetch_subscription.return_value = dict(status='unknown',event=None,at=None,source='fixture',offline=True)
        with patch('time.time', return_value=121600):
            failed = ns['_account_subscription'](acct,{})
        self.assertEqual(failed['at'], first['at'])
        self.assertEqual(failed['checked_at'],first['checked_at'])
        with patch('time.time', return_value=121601):
            cached_failure = ns['_account_subscription'](acct,{})
        self.assertNotIn('offline',cached_failure)
        self.assertNotIn('geo_blocked',cached_failure)
        ns['_prov'].fetch_subscription.return_value = dict(status='known',event='ends',at=2100000000,source='fixture')
        with patch('time.time', return_value=143200):
            latest = ns['_account_subscription'](acct,{})
        self.assertEqual(latest['at'],2100000000)

    def test_success_row_attaches_subscription(self):
        ns = core_functions('ai_account_poll')
        ns.update(ai_vault_ready=lambda:True, _adopt_cli_cred=lambda a:a,
                  _unsaved_lock=threading.Lock(), AI_UNSAVED={}, _provider_is_live=lambda p:True,
                  _acct_row=lambda a,c,s,u=None,e=None,n=False:dict(status=s,usage=u),
                  _account_subscription=lambda a,c:dict(status='known',at=2000000000),
                  _prov=types.SimpleNamespace(is_unrecoverable=lambda *a:False,cred_expiry=lambda *a:time.time()+100000,fetch_usage=lambda *a:dict(session_pct=1)))
        row = ns['ai_account_poll'](dict(id='fixture',provider='codex',cred={}))
        self.assertEqual(row['subscription']['at'],2000000000)

    def test_local_deny_preserves_holds(self):
        ns = core_functions('_ai_record_outcome','_ai_err_text')
        policy = MagicMock()
        ns['aipolicy'] = policy
        ns['_TOKEN_429'] = 'refresh failed (429)'
        ns['NOT_CONFIGURED'] = ()
        ns['_AI_DEAD_FP'] = {}
        ns['_ai_record_outcome']('codex:fixture','codex',dict(error='offline',offline=True,transport_denied=True))
        self.assertEqual([c[0] for c in policy.mock_calls], ['record_offline'])


    def test_tls_identity_pinned_to_original_hostname(self):
        import aitransport
        context = MagicMock()
        sock = MagicMock()
        with patch.object(aitransport, '_connect_ipv4', return_value=sock) as connect:
            conn = aitransport._HTTPSConnection('chatgpt.com',443,timeout=1,context=context)
            conn.connect()
        connect.assert_called_once_with(('chatgpt.com',443),1)
        context.wrap_socket.assert_called_once_with(sock,server_hostname='chatgpt.com')

    def test_provider_exception_denies(self):
        import aitransport
        with patch.object(aitransport, '_HTTPSConnection') as conn:
            aitransport.register_geo_provider(lambda: 1/0)
            self.assertEqual(aitransport.ai_request('GET','https://chatgpt.com/x',{},None,1)[2],'geo_blocked')
            conn.assert_not_called()
        aitransport.register_geo_provider(None)

    def test_core_snapshot_revoked_by_failed_discovery_and_latch(self):
        ns = core_functions('ai_set_egress','_ai_egress_verdict')
        ns['_geo'].update(ok=True,ip='203.0.113.5',cc='DE',known_cc='DE',ts=time.time())
        ns['ai_set_egress']('203.0.113.5','DE')
        self.assertTrue(ns['_ai_egress_verdict']()['ok'])
        ns['ai_set_egress']('Error','?')
        v = ns['_ai_egress_verdict']()
        self.assertFalse(v['ok'])
        self.assertNotEqual(v['ip'],v['current_ip'])
        ns['AI_LATCH']['blocked'] = True
        self.assertTrue(ns['_ai_egress_verdict']()['blocked'])

    def test_sidecar_serializer_keeps_subscription(self):
        nodes = [n for n in ast.parse((ROOT/'sidecar.py').read_text()).body if isinstance(n,ast.FunctionDef) and n.name=='emit']
        import json
        stream = io.StringIO()
        ns = dict(json=json,_LOCK=threading.Lock(),_OUT=stream,_STOP=threading.Event())
        exec(compile(ast.Module(body=nodes,type_ignores=[]),'sidecar.py','exec'),ns)
        subscription = dict(status='known',event='renews',at=2000000000,checked_at=100000)
        ns['emit']('ai',accounts=[dict(id='fixture',subscription=subscription)])
        self.assertEqual(json.loads(stream.getvalue())['accounts'][0]['subscription'],subscription)

    def test_subscription_error_never_discards_usage(self):
        ns=core_functions('ai_account_poll','_account_subscription')
        ns.update(_AI_SUBSCRIPTIONS={},_AI_SUBSCRIPTION_LOCK=threading.Lock(),
                  ai_vault_ready=lambda:True,_adopt_cli_cred=lambda a:a,
                  _unsaved_lock=threading.Lock(),AI_UNSAVED={},_provider_is_live=lambda p:True,
                  _AI_FETCH_FLAGS=('offline','geo_blocked','rate_limited','retry_after','transport_denied'),
                  _acct_row=lambda a,c,s,u=None,e=None,n=False:dict(status=s,usage=u),
                  _prov=types.SimpleNamespace(is_unrecoverable=lambda *a:False,cred_expiry=lambda *a:time.time()+100000,
                    fetch_usage=lambda *a:dict(session_pct=1),fetch_subscription=MagicMock(side_effect=ValueError('fixture'))))
        row=ns['ai_account_poll'](dict(id='fixture',provider='codex',cred={}))
        self.assertEqual(row['status'],'ok')
        self.assertEqual(row['usage']['session_pct'],1)
        self.assertNotIn('offline',row)
        self.assertTrue(row['subscription']['offline'])

class RefreshGeoTests(unittest.TestCase):
    def credentials(self):
        import base64
        import json
        payload = base64.urlsafe_b64encode(json.dumps(dict(exp=time.time()+100)).encode()).decode().rstrip('=')
        return dict(
            claude=dict(claudeAiOauth=dict(accessToken='fixture',refreshToken='fixture',
                         expiresAt=int((time.time()+100)*1000),scopes=['user:profile'])),
            codex=dict(tokens=dict(access_token='x.'+payload+'.x',refresh_token='fixture',account_id='fixture')),
            cursor=dict(cursor=dict(accessToken='fixture',refreshToken='fixture')))

    def test_refresh_adapters_preserve_region_block(self):
        import aiproviders as prov
        import aitransport
        for pid,cred in self.credentials().items():
            for status in (403,451):
                with self.subTest(pid=pid,status=status), patch.object(aitransport,'ai_request',
                        return_value=(status,None,'unsupported_country',{})) as request:
                    self.assertEqual(prov.refresh_cred(pid,cred), (None,'geo_blocked'))
                    request.assert_called_once()
        self.assertEqual(prov._classify(403,'permission denied'),'refresh failed (403)')
        self.assertEqual(prov._classify(0,'geo_blocked'),'offline')

    def poll_namespace(self,prov):
        ns=core_functions('ai_account_poll')
        ns.update(ai_vault_ready=lambda:True,_adopt_cli_cred=lambda a:a,
                  _unsaved_lock=threading.Lock(),AI_UNSAVED={},_provider_is_live=lambda p:True,
                  _acct_row=lambda a,c,s,u=None,e=None,n=False:dict(status=s,error=e,usage=u),
                  _account_subscription=MagicMock(),_prov=prov,_needs_login=lambda *a:False,
                  _TOKEN_429='refresh failed (429)',_GEO_VENDOR={},
                  _AI_FETCH_FLAGS=('offline','geo_blocked','transport_denied'))
        return ns

    def test_valid_token_refresh_geo_block_latches_before_usage_and_subscription(self):
        import aiproviders as prov
        import aitransport
        for pid,cred in self.credentials().items():
            ns=self.poll_namespace(prov)
            with self.subTest(pid=pid), patch.object(prov,'cred_expiry',return_value=time.time()+100), \
                    patch.object(prov,'is_unrecoverable',return_value=False), \
                    patch.object(prov,'fetch_usage') as usage, \
                    patch.object(aitransport,'ai_request',return_value=(403,None,'unsupported_country',{})) as request:
                row=ns['ai_account_poll'](dict(id='fixture',provider=pid,cred=cred))
                self.assertTrue(ns['AI_LATCH']['blocked'])
                self.assertTrue(row.get('geo_blocked'))
                request.assert_called_once()
                usage.assert_not_called()
                ns['_account_subscription'].assert_not_called()
            aitransport.register_geo_provider(lambda:dict(ok=True,cc='DE',ip='203.0.113.5',
                current_ip='203.0.113.5',ts=time.time(),iran=False,gen=1,blocked=ns['AI_LATCH']['blocked']))
            try:
                with patch.object(aitransport,'_HTTPSConnection') as conn:
                    self.assertEqual(aitransport.ai_request('GET','https://chatgpt.com/x',{})[2],'geo_blocked')
                    conn.assert_not_called()
            finally:
                aitransport.register_geo_provider(None)

    def test_local_refresh_deny_is_recoverable_not_latched(self):
        import aiproviders as prov
        import aitransport
        ns=self.poll_namespace(prov)
        with patch.object(prov,'cred_expiry',return_value=time.time()-10), \
                patch.object(prov,'is_unrecoverable',return_value=False), \
                patch.object(prov,'fetch_usage') as usage, \
                patch.object(aitransport,'ai_request',return_value=(0,None,'geo_blocked',{})) as request:
            row=ns['ai_account_poll'](dict(id='fixture',provider='claude',cred=self.credentials()['claude']))
        self.assertTrue(row.get('offline'))
        self.assertFalse(row.get('geo_blocked'))
        self.assertFalse(ns['AI_LATCH']['blocked'])
        request.assert_called_once()
        usage.assert_not_called()
        ns['_account_subscription'].assert_not_called()

    def test_legacy_refresh_geo_block_stops_valid_token_fallback(self):
        import json
        import base64
        import aiproviders as prov
        creds=self.credentials()
        for pid in ('claude','codex'):
            for adapter in ([None] if pid=='claude' else [None,prov]):
                ns=core_functions('_claude_token','_codex_token','_geo_blocked_body','_token_failure')
                ns.update(json=json,base64=base64,_prov=adapter,_LEGACY_PENDING={},
                    _pick_cred=lambda *a,**k:('fixture',creds[pid],None),
                    CLAUDE_CRED_PATHS=(),CODEX_CRED_PATHS=(),CLAUDE_CLIENT='fixture',CODEX_CLIENT='fixture',
                    CLAUDE_TOKEN='fixture',CODEX_TOKEN='fixture',CLAUDE_UA='fixture',CODEX_UA='fixture',
                    NOT_CONFIGURED_CLAUDE='missing',NOT_CONFIGURED_CODEX='missing',_TOKEN_429='refresh failed (429)',
                    _http_json=MagicMock(return_value=(451,None,'unsupported_country')))
                with self.subTest(pid=pid,adapter=adapter is not None), \
                        patch.object(prov,'refresh_cred',return_value=(None,'geo_blocked')) as refresh:
                    result=ns['_'+pid+'_token']()
                    self.assertIsNone(result[0])
                    self.assertEqual(result[-1],'geo_blocked')
                    self.assertTrue(ns['AI_LATCH']['blocked'])
                    if adapter is prov:
                        refresh.assert_called_once()
                    else:
                        ns['_http_json'].assert_called_once()
                    self.assertTrue(ns['_token_failure'](result[-1]).get('geo_blocked'))

if __name__ == '__main__':
    unittest.main(verbosity=2)
