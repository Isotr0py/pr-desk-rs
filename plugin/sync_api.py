import asyncio
import hashlib
import hmac
import json
import threading
import time
from collections.abc import Callable

PULL_PATH = "/astrbot_plugin_github_pr_review/sync_pull"
PUSH_PATH = "/astrbot_plugin_github_pr_review/sync_push"


def sign_request(
    token: str,
    method: str,
    path: str,
    body: bytes,
    timestamp: str,
    nonce: str,
) -> str:
    body_hash = hashlib.sha256(body).hexdigest()
    message = f"{timestamp}\n{nonce}\n{method}\n{path}\n{body_hash}"
    return hmac.new(token.encode("utf-8"), message.encode("utf-8"), hashlib.sha256).hexdigest()


class HMACVerifier:
    def __init__(
        self,
        token: str,
        tolerance: int = 300,
        clock: Callable[[], float] = time.time,
    ) -> None:
        self.token = token
        self.tolerance = tolerance
        self._clock = clock
        self._nonces: dict[str, float] = {}
        self._lock = threading.Lock()

    def verify(
        self,
        method: str,
        path: str,
        body: bytes,
        timestamp: str,
        nonce: str,
        signature: str,
        *,
        now: float | None = None,
    ) -> bool:
        if not self.token or not nonce or not isinstance(signature, str):
            return False
        try:
            timestamp_value = int(timestamp)
        except (TypeError, ValueError):
            return False

        current_time = self._clock() if now is None else now
        if abs(current_time - timestamp_value) > self.tolerance:
            return False

        expected = sign_request(
            self.token, method, path, body, timestamp, nonce
        )
        if not hmac.compare_digest(
            expected.encode("ascii"), signature.encode("utf-8")
        ):
            return False

        with self._lock:
            expired = [
                value
                for value, expires_at in self._nonces.items()
                if expires_at < current_time
            ]
            for value in expired:
                del self._nonces[value]
            if nonce in self._nonces:
                return False
            self._nonces[nonce] = timestamp_value + self.tolerance
        return True


class SyncAPI:
    def __init__(self, database, token: str) -> None:
        self.database = database
        self._verifier = HMACVerifier(token)

    def register(self, context) -> None:
        context.register_web_api(
            PULL_PATH,
            self.sync_pull,
            ["GET"],
            "Pull PR Desk database changes using HMAC authentication",
        )
        context.register_web_api(
            PUSH_PATH,
            self.sync_push,
            ["POST"],
            "Push PR Desk database changes using HMAC authentication",
        )

    def _authenticated(self, request, method: str, body: bytes) -> bool:
        return self._verifier.verify(
            method,
            request.path,
            body,
            request.headers.get("X-Sync-Timestamp", ""),
            request.headers.get("X-Sync-Nonce", ""),
            request.headers.get("X-Sync-Signature", ""),
        )

    async def sync_pull(self):
        from astrbot.api.web import error_response, json_response, request

        if not self._authenticated(request, "GET", b""):
            return error_response("Sync authentication failed", status_code=401)
        try:
            result = await asyncio.to_thread(
                self.database.sync_pull, request.query.get("since")
            )
        except Exception:
            return error_response("Database operation failed", status_code=500)
        return json_response(result)

    async def sync_push(self):
        from astrbot.api.web import error_response, json_response, request

        try:
            body = await request.body()
        except Exception:
            return error_response("Unable to read request body", status_code=400)
        if not self._authenticated(request, "POST", body):
            return error_response("Sync authentication failed", status_code=401)
        try:
            payload = json.loads(body)
        except (json.JSONDecodeError, UnicodeDecodeError):
            return error_response("Invalid JSON payload", status_code=400)
        if not isinstance(payload, dict):
            return error_response("JSON payload must be an object", status_code=400)
        try:
            result = await asyncio.to_thread(self.database.sync_push, payload)
        except Exception:
            return error_response("Database operation failed", status_code=500)
        return json_response(result)
