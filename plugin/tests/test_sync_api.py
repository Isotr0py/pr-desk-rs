import asyncio
import importlib.util
import itertools
import json
import sys
import time
import types
import unittest
from pathlib import Path
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location(
    "sync_api_under_test", Path(__file__).parents[1] / "sync_api.py"
)
assert SPEC is not None and SPEC.loader is not None
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)
PULL_PATH = MODULE.PULL_PATH
PUSH_PATH = MODULE.PUSH_PATH
HMACVerifier = MODULE.HMACVerifier
SyncAPI = MODULE.SyncAPI
sign_request = MODULE.sign_request

TOKEN = "test-secret-123"
TIMESTAMP = "1730000000"
NONCE = "abc123def456"
SIGNED_PULL_PATH = (
    "/api/v1/plugins/extensions/astrbot_plugin_github_pr_review/sync_pull"
)
SIGNED_PUSH_PATH = (
    "/api/v1/plugins/extensions/astrbot_plugin_github_pr_review/sync_push"
)
PUSH_BODY = b'{"prs_updates":[],"todos_updates":[],"todos_new":[],"reviews_new":[]}'
PUSH_SIGNATURE = "9bd9394f72f951b84b5f15d41cd00e3437a6e4a6fa9a60b7f05c7efd04428528"
PULL_SIGNATURE = "5beab6cd98aa8199908b9834ee3b3346727495de0bc3afbb45333ea9e1b182f5"


class FakeResponse:
    def __init__(self, status_code, payload):
        self.status_code = status_code
        self.payload = payload


class FakeRequest:
    def __init__(self, path, headers=None, query=None, body=b""):
        self.path = path
        self.headers = headers or {}
        self.query = query or {}
        self._body = body

    async def body(self):
        return self._body


class FakeContext:
    def __init__(self):
        self.apis = {}

    def register_web_api(self, route, view_handler, methods, desc):
        self.apis[route] = (view_handler, methods, desc)


class FakeDatabase:
    def __init__(self):
        self.pull_calls = []
        self.push_calls = []
        self.pull_error = None
        self.push_error = None

    def sync_pull(self, since):
        self.pull_calls.append(since)
        if self.pull_error is not None:
            raise self.pull_error
        return {"prs": [], "since": since}

    def sync_push(self, payload):
        self.push_calls.append(payload)
        if self.push_error is not None:
            raise self.push_error
        return {"applied": payload.get("prs_updates", []), "conflicts": []}


class SignatureTests(unittest.TestCase):
    def test_push_fixed_vector(self):
        self.assertEqual(
            sign_request(
                TOKEN, "POST", SIGNED_PUSH_PATH, PUSH_BODY, TIMESTAMP, NONCE
            ),
            PUSH_SIGNATURE,
        )

    def test_pull_fixed_vector(self):
        self.assertEqual(
            sign_request(TOKEN, "GET", SIGNED_PULL_PATH, b"", TIMESTAMP, NONCE),
            PULL_SIGNATURE,
        )

    def test_verifier_accepts_fixed_vectors(self):
        cases = [
            ("POST", SIGNED_PUSH_PATH, PUSH_BODY, PUSH_SIGNATURE),
            ("GET", SIGNED_PULL_PATH, b"", PULL_SIGNATURE),
        ]
        for method, path, body, signature in cases:
            with self.subTest(method=method):
                verifier = HMACVerifier(TOKEN)
                self.assertTrue(
                    verifier.verify(
                        method,
                        path,
                        body,
                        TIMESTAMP,
                        NONCE,
                        signature,
                        now=1730000100,
                    )
                )

    def test_verifier_rejects_wrong_body_path_and_method(self):
        cases = [
            ("POST", SIGNED_PUSH_PATH, PUSH_BODY + b" ", PUSH_SIGNATURE),
            ("POST", SIGNED_PULL_PATH, PUSH_BODY, PUSH_SIGNATURE),
            ("GET", SIGNED_PUSH_PATH, PUSH_BODY, PUSH_SIGNATURE),
        ]
        for method, path, body, signature in cases:
            with self.subTest(method=method, path=path, body=body):
                verifier = HMACVerifier(TOKEN)
                self.assertFalse(
                    verifier.verify(
                        method,
                        path,
                        body,
                        TIMESTAMP,
                        NONCE,
                        signature,
                        now=1730000100,
                    )
                )

    def test_verifier_rejects_expired_and_future_timestamps(self):
        for now in (1730000000 - 301, 1730000000 + 301):
            with self.subTest(now=now):
                verifier = HMACVerifier(TOKEN)
                self.assertFalse(
                    verifier.verify(
                        "GET",
                        SIGNED_PULL_PATH,
                        b"",
                        TIMESTAMP,
                        NONCE,
                        PULL_SIGNATURE,
                        now=now,
                    )
                )

    def test_verifier_rejects_nonce_replay(self):
        verifier = HMACVerifier(TOKEN)
        arguments = (
            "GET",
            SIGNED_PULL_PATH,
            b"",
            TIMESTAMP,
            NONCE,
            PULL_SIGNATURE,
        )
        self.assertTrue(verifier.verify(*arguments, now=1730000100))
        self.assertFalse(verifier.verify(*arguments, now=1730000101))

    def test_verifier_cleans_expired_nonces(self):
        verifier = HMACVerifier(TOKEN)
        verifier._nonces["expired"] = 10
        self.assertTrue(
            verifier.verify(
                "GET",
                SIGNED_PULL_PATH,
                b"",
                TIMESTAMP,
                NONCE,
                PULL_SIGNATURE,
                now=1730000100,
            )
        )
        self.assertNotIn("expired", verifier._nonces)

    def test_verifier_rejects_empty_token_and_malformed_headers(self):
        empty_token = HMACVerifier("")
        self.assertFalse(
            empty_token.verify(
                "GET",
                SIGNED_PULL_PATH,
                b"",
                TIMESTAMP,
                NONCE,
                sign_request("", "GET", SIGNED_PULL_PATH, b"", TIMESTAMP, NONCE),
                now=1730000100,
            )
        )
        verifier = HMACVerifier(TOKEN)
        for timestamp, nonce, signature in [
            ("not-a-number", NONCE, PULL_SIGNATURE),
            (TIMESTAMP, "", PULL_SIGNATURE),
            (TIMESTAMP, NONCE, "not-a-signature"),
        ]:
            with self.subTest(timestamp=timestamp, nonce=nonce):
                self.assertFalse(
                    verifier.verify(
                        "GET",
                        SIGNED_PULL_PATH,
                        b"",
                        timestamp,
                        nonce,
                        signature,
                        now=1730000100,
                    )
                )


class WebAPITests(unittest.TestCase):
    def setUp(self):
        self.database = FakeDatabase()
        self.api = SyncAPI(self.database, TOKEN)
        self.context = FakeContext()
        self.api.register(self.context)
        self.nonces = itertools.count()

        web = types.ModuleType("astrbot.api.web")
        web.request = None
        web.json_response = lambda data=None, status_code=200, **kwargs: FakeResponse(
            status_code, data
        )
        web.error_response = lambda message, status_code=400, **kwargs: FakeResponse(
            status_code, {"status": "error", "message": message}
        )
        astrbot = types.ModuleType("astrbot")
        astrbot_api = types.ModuleType("astrbot.api")
        modules = {
            "astrbot": astrbot,
            "astrbot.api": astrbot_api,
            "astrbot.api.web": web,
        }
        self.module_patch = patch.dict(sys.modules, modules)
        self.module_patch.start()
        self.web = web

    def tearDown(self):
        self.module_patch.stop()

    def signed_headers(self, method, path, body=b"", token=TOKEN, timestamp=None):
        timestamp = str(int(time.time())) if timestamp is None else timestamp
        nonce = f"nonce-{next(self.nonces)}"
        signature = sign_request(token, method, path, body, timestamp, nonce)
        return {
            "X-Sync-Timestamp": timestamp,
            "X-Sync-Nonce": nonce,
            "X-Sync-Signature": signature,
        }

    def invoke(self, route, request):
        self.web.request = request
        handler = self.context.apis[route][0]
        return asyncio.run(handler())

    def test_registers_exact_routes(self):
        self.assertEqual(set(self.context.apis), {PULL_PATH, PUSH_PATH})
        self.assertEqual(self.context.apis[PULL_PATH][1], ["GET"])
        self.assertEqual(self.context.apis[PUSH_PATH][1], ["POST"])
        for _, _, description in self.context.apis.values():
            self.assertTrue(description)

    def test_pull_end_to_end(self):
        request = FakeRequest(
            SIGNED_PULL_PATH,
            self.signed_headers("GET", SIGNED_PULL_PATH),
            {"since": "2026-01-01T00:00:00Z"},
        )
        response = self.invoke(PULL_PATH, request)
        self.assertEqual(response.status_code, 200)
        self.assertEqual(
            response.payload, {"prs": [], "since": "2026-01-01T00:00:00Z"}
        )
        self.assertEqual(self.database.pull_calls, ["2026-01-01T00:00:00Z"])

    def test_pull_without_since(self):
        request = FakeRequest(
            SIGNED_PULL_PATH, self.signed_headers("GET", SIGNED_PULL_PATH)
        )
        response = self.invoke(PULL_PATH, request)
        self.assertEqual(response.status_code, 200)
        self.assertEqual(self.database.pull_calls, [None])

    def test_push_authenticates_raw_bytes_then_parses_json(self):
        body = json.dumps(
            {"prs_updates": [{"repo": "o/r", "title": "测试"}]},
            ensure_ascii=False,
            separators=(",", ":"),
        ).encode("utf-8")
        request = FakeRequest(
            SIGNED_PUSH_PATH,
            self.signed_headers("POST", SIGNED_PUSH_PATH, body),
            body=body,
        )
        response = self.invoke(PUSH_PATH, request)
        self.assertEqual(response.status_code, 200)
        self.assertEqual(
            self.database.push_calls,
            [{"prs_updates": [{"repo": "o/r", "title": "测试"}]}],
        )

    def test_wrong_body_and_path_return_401_without_database_call(self):
        body = b'{"prs_updates":[]}'
        cases = [
            FakeRequest(
                SIGNED_PUSH_PATH,
                self.signed_headers("POST", SIGNED_PUSH_PATH, b"different"),
                body=body,
            ),
            FakeRequest(
                SIGNED_PULL_PATH,
                self.signed_headers("POST", SIGNED_PUSH_PATH, body),
                body=body,
            ),
        ]
        for request in cases:
            with self.subTest(path=request.path):
                response = self.invoke(PUSH_PATH, request)
                self.assertEqual(response.status_code, 401)
        self.assertEqual(self.database.push_calls, [])

    def test_expired_timestamp_and_nonce_replay_return_401(self):
        old_timestamp = str(int(time.time()) - 301)
        expired = FakeRequest(
            SIGNED_PULL_PATH,
            self.signed_headers("GET", SIGNED_PULL_PATH, timestamp=old_timestamp),
        )
        self.assertEqual(self.invoke(PULL_PATH, expired).status_code, 401)

        headers = self.signed_headers("GET", SIGNED_PULL_PATH)
        first = FakeRequest(SIGNED_PULL_PATH, headers)
        replay = FakeRequest(SIGNED_PULL_PATH, headers)
        self.assertEqual(self.invoke(PULL_PATH, first).status_code, 200)
        self.assertEqual(self.invoke(PULL_PATH, replay).status_code, 401)
        self.assertEqual(self.database.pull_calls, [None])

    def test_empty_token_and_missing_headers_return_401(self):
        empty_api = SyncAPI(self.database, "")
        context = FakeContext()
        empty_api.register(context)
        headers = self.signed_headers("GET", SIGNED_PULL_PATH, token="")
        self.web.request = FakeRequest(SIGNED_PULL_PATH, headers)
        response = asyncio.run(context.apis[PULL_PATH][0]())
        self.assertEqual(response.status_code, 401)

        missing = FakeRequest(SIGNED_PULL_PATH)
        self.assertEqual(self.invoke(PULL_PATH, missing).status_code, 401)
        self.assertEqual(self.database.pull_calls, [])

    def test_invalid_json_and_non_object_json_return_400(self):
        for body in (b"{not-json", b"[]"):
            with self.subTest(body=body):
                request = FakeRequest(
                    SIGNED_PUSH_PATH,
                    self.signed_headers("POST", SIGNED_PUSH_PATH, body),
                    body=body,
                )
                response = self.invoke(PUSH_PATH, request)
                self.assertEqual(response.status_code, 400)
        self.assertEqual(self.database.push_calls, [])

    def test_database_errors_return_generic_500(self):
        self.database.pull_error = RuntimeError("private pull traceback")
        pull = FakeRequest(
            SIGNED_PULL_PATH, self.signed_headers("GET", SIGNED_PULL_PATH)
        )
        pull_response = self.invoke(PULL_PATH, pull)
        self.assertEqual(pull_response.status_code, 500)
        self.assertNotIn("private", str(pull_response.payload))
        self.assertNotIn("traceback", str(pull_response.payload).lower())

        self.database.push_error = RuntimeError("private push traceback")
        body = b"{}"
        push = FakeRequest(
            SIGNED_PUSH_PATH,
            self.signed_headers("POST", SIGNED_PUSH_PATH, body),
            body=body,
        )
        push_response = self.invoke(PUSH_PATH, push)
        self.assertEqual(push_response.status_code, 500)
        self.assertNotIn("private", str(push_response.payload))
        self.assertNotIn("traceback", str(push_response.payload).lower())


if __name__ == "__main__":
    unittest.main()
