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

"""Microsoft Entra tokens via DefaultAzureCredential.

Tokens are held only in memory. This module never logs them and never includes
``str(exception)`` from the identity library in an error, because those messages
can echo secret material.

``DefaultAzureCredential`` already reads service-principal environment variables,
including certificate authentication:

- ``AZURE_TENANT_ID``
- ``AZURE_CLIENT_ID``
- ``AZURE_CLIENT_SECRET`` (client secret)
- ``AZURE_CLIENT_CERTIFICATE_PATH`` (PEM or PFX)
- ``AZURE_CLIENT_CERTIFICATE_PASSWORD`` (optional)
- ``AZURE_CLIENT_SEND_CERTIFICATE_CHAIN`` (optional; set to ``true`` when the
  tenant requires the certificate chain)

Interactive browser login is disabled. Azure CLI authentication works only when
a session already exists; this process does not run ``az login``.
"""

from __future__ import annotations

from typing import Protocol

from ossie_fabric.errors import AuthError

FABRIC_SCOPE = "https://api.fabric.microsoft.com/.default"
ONELAKE_SCOPE = "https://storage.azure.com/.default"

SERVICE_PRINCIPAL_ENV_VARS = (
    "AZURE_TENANT_ID",
    "AZURE_CLIENT_ID",
    "AZURE_CLIENT_SECRET",
    "AZURE_CLIENT_CERTIFICATE_PATH",
    "AZURE_CLIENT_CERTIFICATE_PASSWORD",
    "AZURE_CLIENT_SEND_CERTIFICATE_CHAIN",
)


class TokenProvider(Protocol):
    """Returns a bearer token for one scope. Implementations must not log it."""

    def token(self, scope: str) -> str:
        """Return an access token for ``scope``."""


class AzureTokenProvider:
    """Cache one token per scope. The cache is never written to logs or errors."""

    def __init__(self, credential: object) -> None:
        self._credential = credential
        self._cache: dict[str, str] = {}

    def token(self, scope: str) -> str:
        cached = self._cache.get(scope)
        if cached is not None:
            return cached
        get_token = getattr(self._credential, "get_token", None)
        if not callable(get_token):
            raise AuthError("Authentication failed: credential has no get_token method.")
        try:
            access = get_token(scope)
        except Exception as exc:
            raise AuthError(_auth_message(exc)) from exc
        value = getattr(access, "token", None)
        if not isinstance(value, str) or not value:
            raise AuthError("Authentication failed: token response was empty.")
        self._cache[scope] = value
        return value


def default_credential() -> object:
    """Build the process credential chain with browser login left out."""
    from azure.identity import DefaultAzureCredential

    return DefaultAzureCredential(exclude_interactive_browser_credential=True)


def _auth_message(exc: BaseException) -> str:
    # Do not interpolate str(exc). Identity libraries sometimes include secret
    # material or the raw token request in the exception text.
    names = ", ".join(SERVICE_PRINCIPAL_ENV_VARS)
    return (
        f"Authentication failed ({type(exc).__name__}). "
        f"Service principal variables: {names}. "
        "DefaultAzureCredential also accepts Azure CLI, managed identity, and "
        "workload identity. Interactive browser login is disabled."
    )
