# Licensed to the Apache Software Foundation (ASF) under one
# or more contributor license agreements.  See the NOTICE file
# distributed with this work for additional information
# regarding copyright ownership.  The ASF licenses this file
# to you under the Apache License, Version 2.0 (the
# "License"); you may not use this file except in compliance
# with the License.  You may obtain a copy of the License at
#
#   http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing,
# software distributed under the License is distributed on an
# "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
# KIND, either express or implied.  See the License for the
# specific language governing permissions and limitations
# under the License.

"""HTTP transport and redaction. Authorization headers are never copied into errors."""

from __future__ import annotations

import json
import re
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass
from typing import Mapping, Protocol

from ossie_fabric.errors import ApiError

_BEARER = re.compile(r"(?i)\bBearer\s+\S+")
_JWT = re.compile(r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b")


@dataclass(frozen=True)
class HttpResponse:
    status: int
    body: bytes
    headers: Mapping[str, str]


class Transport(Protocol):
    """One HTTP request. ``headers`` may contain a bearer token and must not be logged."""

    def request(self, method: str, url: str, headers: Mapping[str, str]) -> HttpResponse:
        """Perform ``method`` against ``url`` and return the status, body, and headers."""


class UrllibTransport:
    """Stdlib client. HTTP error bodies are returned, not raised, so callers can redact them."""

    def __init__(self, timeout: float = 60.0) -> None:
        self._timeout = timeout

    def request(self, method: str, url: str, headers: Mapping[str, str]) -> HttpResponse:
        header_map = {str(key): str(value) for key, value in headers.items()}
        request = urllib.request.Request(url, method=method, headers=header_map)
        try:
            with urllib.request.urlopen(request, timeout=self._timeout) as response:
                return HttpResponse(
                    status=getattr(response, "status", 200),
                    body=response.read(),
                    headers=_header_map(response.headers),
                )
        except urllib.error.HTTPError as exc:
            body = exc.read()
            header_items = exc.headers.items() if exc.headers is not None else ()
            return HttpResponse(status=exc.code, body=body, headers=_header_map(header_items))
        except urllib.error.URLError as exc:
            reason = exc.reason
            text = reason if isinstance(reason, str) else str(getattr(reason, "strerror", "connection failed"))
            raise ApiError(f"Could not reach {public_url(url)}: {redact(text)}") from exc


def redact(text: str, secret: str | None = None) -> str:
    """Remove bearer tokens and JWTs from text that might be shown to a user."""
    cleaned = _BEARER.sub("Bearer [redacted]", text)
    cleaned = _JWT.sub("[redacted]", cleaned)
    if secret:
        cleaned = cleaned.replace(secret, "[redacted]")
    return cleaned


def public_url(url: str) -> str:
    """URL without the query string, so continuation tokens are not echoed."""
    parts = urllib.parse.urlsplit(url)
    return urllib.parse.urlunsplit((parts.scheme, parts.netloc, parts.path, "", ""))


def error_detail(body: bytes) -> str:
    """A short Fabric error summary with secrets removed."""
    try:
        text = body.decode("utf-8")
    except UnicodeDecodeError:
        return ""
    try:
        payload = json.loads(text)
    except json.JSONDecodeError:
        payload = None
    if isinstance(payload, dict):
        bits: list[str] = []
        code = payload.get("errorCode")
        message = payload.get("message")
        if isinstance(code, str) and code.strip():
            bits.append(code.strip())
        if isinstance(message, str) and message.strip():
            bits.append(message.strip())
        if bits:
            return redact(" ".join(bits))[:300]
    collapsed = redact(" ".join(text.split()))
    return collapsed[:200]


def api_error(response: HttpResponse, url: str, secret: str | None = None) -> ApiError:
    """Build an ``ApiError`` that names the status and path and not the token."""
    detail = error_detail(response.body)
    message = f"Fabric request failed ({response.status}) for {public_url(url)}"
    if detail:
        message = f"{message}: {detail}"
    retry = response.headers.get("retry-after")
    if response.status == 429 and retry:
        message = f"{message} (retry after {retry} seconds)"
    return ApiError(redact(message, secret), status=response.status)


def decode_json(body: bytes, url: str) -> object:
    """Parse a JSON body. The error does not include the body."""
    try:
        return json.loads(body.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise ApiError(f"Response was not JSON for {public_url(url)}") from exc


def _header_map(headers: object) -> dict[str, str]:
    items = headers.items() if hasattr(headers, "items") else headers
    return {str(key).lower(): str(value) for key, value in items}
