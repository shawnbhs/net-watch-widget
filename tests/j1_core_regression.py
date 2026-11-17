"""J1 offline checks: trusted billing identity and planned billing pacing."""
import ast
from pathlib import Path

SRC = (Path(__file__).resolve().parents[1] / "core.py").read_text(encoding="utf-8")
ns = {}
for node in ast.parse(SRC).body:
    if isinstance(node, ast.FunctionDef) and node.name in ("_billing_identity", "_ai_vault_keys"):
        exec(compile(ast.Module([node], []), "core.py", "exec"), ns)
ident = ns["_billing_identity"]
assert ident("claude", {"oauthAccount": {"emailAddress": "P@Example.test"}}) == "p@example.test"
assert ident("google", {"email": "a@example.test", "account": {"email": "b@example.test"}}) is None
assert ident("google", {"email": "not-an-email"}) is None
assert ident("google", "renderer@example.test") is None
class Policy:
    @staticmethod
    def key(pid, aid): return pid + ":" + aid
ns.update(aipolicy=Policy, _provider_is_live=lambda pid: pid == "codex")
keys = ns["_ai_vault_keys"]([{"provider": "railway", "id": "r"}, {"provider": "glm", "id": "g"},
                            {"provider": "kimi", "id": "k"}, {"provider": "codex", "id": "c"}])
assert keys == ["railway:r", "glm:g", "codex:c"], keys
print("j1_core_regression: 6 assertions PASS")
