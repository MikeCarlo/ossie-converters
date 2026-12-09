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

"""Entra authentication for a live Fabric import.

``auto`` picks the first non-interactive identity whose environment is present:
service principal secret or certificate, then workload identity
(``AZURE_FEDERATED_TOKEN_FILE``), then an app registration federated to a
user-assigned managed identity (``OSSIE_FABRIC_MI_CLIENT_ID``), then a managed
identity when the host already exposes one (App Service, pod identity). It does
not probe the IMDS endpoint. A user sign-in is used only in an interactive
terminal that is not CI. Otherwise ``auto`` fails instead of prompting.

Explicit modes never prompt except ``user``. ``user`` is refused in CI.

Tokens stay in memory. This module never logs them and never includes
``str(exception)`` from the identity library in an error. Fabric workspace
identity is not a mode: Fabric issues those tokens only to items running inside
Fabric.
"""

from __future__ import annotations

import sys
from collections.abc import Mapping
from typing import Protocol

from ossie_fabric.errors import AuthError

FABRIC_SCOPE = "https://api.fabric.microsoft.com/.default"
ONELAKE_SCOPE = "https://storage.azure.com/.default"

AUTH_AUTO = "auto"
AUTH_SERVICE_PRINCIPAL = "service-principal"
AUTH_WORKLOAD = "workload-identity"
AUTH_MANAGED = "managed-identity"
AUTH_MI_FEDERATION = "mi-federation"
AUTH_USER = "user"
AUTH_MODES = (
    AUTH_AUTO,
    AUTH_SERVICE_PRINCIPAL,
    AUTH_WORKLOAD,
    AUTH_MANAGED,
    AUTH_MI_FEDERATION,
    AUTH_USER,
)
# Scope of the managed-identity token exchanged for an app token. Microsoft's
# sample appends ``/.default`` to the federated-credential audience.
MI_TOKEN_EXCHANGE_SCOPE = "api://AzureADTokenExchange/.default"

SERVICE_PRINCIPAL_ENV_VARS = (
    "AZURE_TENANT_ID",
    "AZURE_CLIENT_ID",
    "AZURE_CLIENT_SECRET",
    "AZURE_CLIENT_CERTIFICATE_PATH",
    "AZURE_CLIENT_CERTIFICATE_PASSWORD",
    "AZURE_CLIENT_SEND_CERTIFICATE_CHAIN",
)

# A public client id for user sign-in. Distinct from AZURE_CLIENT_ID so a
# service principal's confidential client is not reused for device code.
USER_CLIENT_ID_ENV = "OSSIE_FABRIC_CLIENT_ID"
# User-assigned managed identity used as a federated credential for AZURE_CLIENT_ID.
MI_CLIENT_ID_ENV = "OSSIE_FABRIC_MI_CLIENT_ID"
_MI_HOST_ENV_VARS = (
    "IDENTITY_ENDPOINT",
    "MSI_ENDPOINT",
    "AZURE_POD_IDENTITY_AUTHORITY_HOST",
)
_WORKSPACE_IDENTITY_MODES = {"workspace-identity", "workspace_identity"}

# Set by GitHub Actions, Azure Pipelines, GitLab, and other common runners.
_CI_ENV_VARS = (
    "CI",
    "GITHUB_ACTIONS",
    "TF_BUILD",
    "BUILD_BUILDID",
    "GITLAB_CI",
    "BUILDKITE",
    "CIRCLECI",
    "TRAVIS",
    "JENKINS_URL",
    "TEAMCITY_VERSION",
)
_FALSE_FLAGS = {"", "0", "false", "no", "off"}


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


def normalize_auth_mode(value: str | None) -> str:
    """Return a known mode. ``None`` and blanks mean ``auto``."""
    if value is None or not str(value).strip():
        return AUTH_AUTO
    mode = str(value).strip().lower()
    if mode in _WORKSPACE_IDENTITY_MODES:
        raise AuthError(
            "Fabric workspace identity cannot be used by this converter. "
            "Fabric issues workspace identity tokens to items running inside Fabric "
            "(OneLake shortcuts, pipelines, semantic models, and Dataflows), not to an "
            "external process. Use a service principal, workload identity, or managed identity "
            "that is a member of the workspace."
        )
    if mode not in AUTH_MODES:
        names = ", ".join(AUTH_MODES)
        raise AuthError(f"Unknown auth mode {value!r}. Use one of: {names}.")
    return mode


def running_in_ci(env: Mapping[str, str]) -> bool:
    """True when a well-known CI variable is set to something other than false."""
    return any(_flag_set(env.get(name)) for name in _CI_ENV_VARS)


def service_principal_ready(env: Mapping[str, str]) -> bool:
    """True when tenant, client id, and a secret or certificate path are non-empty."""
    return bool(
        _text(env.get("AZURE_TENANT_ID"))
        and _text(env.get("AZURE_CLIENT_ID"))
        and (_text(env.get("AZURE_CLIENT_SECRET")) or _text(env.get("AZURE_CLIENT_CERTIFICATE_PATH")))
    )


def workload_identity_ready(env: Mapping[str, str]) -> bool:
    """True when tenant, client id, and a federated token file path are non-empty."""
    return bool(
        _text(env.get("AZURE_TENANT_ID"))
        and _text(env.get("AZURE_CLIENT_ID"))
        and _text(env.get("AZURE_FEDERATED_TOKEN_FILE"))
    )


def mi_federation_ready(env: Mapping[str, str]) -> bool:
    """True when an app id and a user-assigned managed identity client id are both set."""
    return bool(
        _text(env.get("AZURE_TENANT_ID"))
        and _text(env.get("AZURE_CLIENT_ID"))
        and _text(env.get(MI_CLIENT_ID_ENV))
    )


def managed_identity_host_ready(env: Mapping[str, str]) -> bool:
    """True when the process already has an App Service or pod-identity endpoint.

    This does not probe IMDS. A VM system-assigned identity is selected only with
    ``--auth managed-identity``.
    """
    return any(_text(env.get(name)) for name in _MI_HOST_ENV_VARS)


def resolve_auth(mode: str | None, env: Mapping[str, str], *, interactive: bool) -> str:
    """Choose a concrete mode. Raises ``AuthError`` instead of prompting unsafely."""
    selected = normalize_auth_mode(mode)
    if selected == AUTH_USER:
        if running_in_ci(env):
            raise AuthError(
                "Refusing interactive user sign-in because this looks like CI. "
                "Use --auth service-principal or --auth workload-identity."
            )
        return AUTH_USER
    if selected != AUTH_AUTO:
        return selected
    if service_principal_ready(env):
        return AUTH_SERVICE_PRINCIPAL
    if workload_identity_ready(env):
        return AUTH_WORKLOAD
    if mi_federation_ready(env):
        return AUTH_MI_FEDERATION
    if managed_identity_host_ready(env):
        return AUTH_MANAGED
    if running_in_ci(env) or not interactive:
        raise AuthError(
            "No non-interactive Entra identity was found, and interactive sign-in is disabled "
            "because this process is non-interactive (CI or no terminal). "
            "Set AZURE_TENANT_ID, AZURE_CLIENT_ID, and AZURE_CLIENT_SECRET, "
            "or AZURE_FEDERATED_TOKEN_FILE for workload identity. "
            "On a VM or App Service, pass --auth managed-identity. "
            "For a local sign-in, run in a terminal: "
            "ossie-fabric import --auth user -i <connection> -o <file>."
        )
    return AUTH_USER


def build_credential(
    kind: str,
    env: Mapping[str, str],
    *,
    client_id: str | None = None,
    tenant_id: str | None = None,
    mi_client_id: str | None = None,
) -> object:
    """Build the credential for a resolved kind. Does not log secrets."""
    if kind == AUTH_SERVICE_PRINCIPAL:
        _require_service_principal(env)
        from azure.identity import EnvironmentCredential

        return EnvironmentCredential()
    if kind == AUTH_WORKLOAD:
        return _workload_credential(env, client_id=client_id, tenant_id=tenant_id)
    if kind == AUTH_MANAGED:
        return _managed_identity_credential(env, mi_client_id=mi_client_id or client_id)
    if kind == AUTH_MI_FEDERATION:
        return _mi_federation_credential(env, client_id=client_id, tenant_id=tenant_id, mi_client_id=mi_client_id)
    if kind == AUTH_USER:
        return _UserCredential(
            client_id=client_id or _text(env.get(USER_CLIENT_ID_ENV)),
            tenant_id=tenant_id or _text(env.get("AZURE_TENANT_ID")),
        )
    names = ", ".join(AUTH_MODES)
    raise AuthError(f"Unknown auth mode {kind!r}. Use one of: {names}.")


def _workload_credential(env: Mapping[str, str], *, client_id: str | None, tenant_id: str | None) -> object:
    missing = _missing(
        env,
        ("AZURE_TENANT_ID", "AZURE_CLIENT_ID", "AZURE_FEDERATED_TOKEN_FILE"),
        overrides={"AZURE_TENANT_ID": tenant_id, "AZURE_CLIENT_ID": client_id},
    )
    if missing:
        raise AuthError(
            "Workload identity needs " + ", ".join(missing) + ". This mode does not prompt or read a client secret."
        )
    from azure.identity import WorkloadIdentityCredential

    return WorkloadIdentityCredential(
        tenant_id=tenant_id or _text(env.get("AZURE_TENANT_ID")),
        client_id=client_id or _text(env.get("AZURE_CLIENT_ID")),
        token_file_path=_text(env.get("AZURE_FEDERATED_TOKEN_FILE")),
    )


def _managed_identity_credential(env: Mapping[str, str], *, mi_client_id: str | None) -> object:
    from azure.identity import ManagedIdentityCredential

    # User-assigned when a client id is present. System-assigned otherwise.
    # AZURE_CLIENT_SECRET is ignored so a leftover secret cannot change this mode.
    client = mi_client_id or _text(env.get("AZURE_CLIENT_ID"))
    if client:
        return ManagedIdentityCredential(client_id=client)
    return ManagedIdentityCredential()


def _mi_federation_credential(
    env: Mapping[str, str],
    *,
    client_id: str | None,
    tenant_id: str | None,
    mi_client_id: str | None,
) -> object:
    app_id = client_id or _text(env.get("AZURE_CLIENT_ID"))
    tenant = tenant_id or _text(env.get("AZURE_TENANT_ID"))
    managed_id = mi_client_id or _text(env.get(MI_CLIENT_ID_ENV))
    missing = [
        name
        for name, value in (
            ("AZURE_TENANT_ID", tenant),
            ("AZURE_CLIENT_ID", app_id),
            (MI_CLIENT_ID_ENV, managed_id),
        )
        if not value
    ]
    if missing:
        raise AuthError(
            "Managed-identity federation needs "
            + ", ".join(missing)
            + ". AZURE_CLIENT_ID is the app registration. "
            + f"{MI_CLIENT_ID_ENV} is the user-assigned managed identity client id. "
            "This mode does not prompt."
        )
    from azure.identity import ClientAssertionCredential, ManagedIdentityCredential

    managed = ManagedIdentityCredential(client_id=managed_id)

    def assertion() -> str:
        try:
            access = managed.get_token(MI_TOKEN_EXCHANGE_SCOPE)
        except Exception as exc:
            raise AuthError(_auth_message(exc)) from exc
        token = getattr(access, "token", None)
        if not isinstance(token, str) or not token:
            raise AuthError("Managed identity token exchange returned an empty assertion.")
        return token

    return ClientAssertionCredential(tenant, app_id, assertion)


class _UserCredential:
    """Existing ``az login`` session, then device-code sign-in. No browser listener.

    The device-code credential is created only after Azure CLI cannot provide a
    token, so a working ``az login`` does not open a device-code prompt.
    """

    def __init__(self, *, client_id: str | None, tenant_id: str | None) -> None:
        from azure.identity import AzureCliCredential

        cli_tenant = tenant_id or ""
        self._cli = AzureCliCredential(tenant_id=cli_tenant, process_timeout=10)
        self._client_id = client_id
        self._tenant_id = tenant_id
        self._device: object | None = None

    def get_token(self, scope: str) -> object:
        try:
            return self._cli.get_token(scope)
        except Exception:
            # The CLI error can contain local paths. Do not surface it.
            if self._device is None:
                self._device = _device_credential(self._client_id, self._tenant_id)
            get_token = getattr(self._device, "get_token", None)
            if not callable(get_token):
                raise AuthError("Authentication failed: device-code credential has no get_token method.")
            return get_token(scope)


def _device_credential(client_id: str | None, tenant_id: str | None) -> object:
    from azure.identity import DeviceCodeCredential

    kwargs: dict[str, object] = {"prompt_callback": _device_prompt}
    if client_id:
        kwargs["client_id"] = client_id
    if tenant_id:
        kwargs["tenant_id"] = tenant_id
    try:
        from azure.identity import TokenCachePersistenceOptions

        kwargs["cache_persistence_options"] = TokenCachePersistenceOptions(name="ossie-fabric")
        return DeviceCodeCredential(**kwargs)
    except Exception:
        kwargs.pop("cache_persistence_options", None)
        return DeviceCodeCredential(**kwargs)


def _device_prompt(verification_uri: str, user_code: str, _expires_on: object) -> None:
    """Show the device-code instructions. The user code is not an access token."""
    print(
        f"Sign in with your Entra account: open {verification_uri} and enter code {user_code}.",
        file=sys.stderr,
    )


def _missing(
    env: Mapping[str, str],
    names: tuple[str, ...],
    *,
    overrides: Mapping[str, str | None] | None = None,
) -> list[str]:
    overrides = overrides or {}
    missing: list[str] = []
    for name in names:
        value = overrides[name] if name in overrides and overrides[name] else env.get(name)
        if not _text(value):
            missing.append(name)
    return missing


def _require_service_principal(env: Mapping[str, str]) -> None:
    missing: list[str] = []
    if not _text(env.get("AZURE_TENANT_ID")):
        missing.append("AZURE_TENANT_ID")
    if not _text(env.get("AZURE_CLIENT_ID")):
        missing.append("AZURE_CLIENT_ID")
    if not _text(env.get("AZURE_CLIENT_SECRET")) and not _text(env.get("AZURE_CLIENT_CERTIFICATE_PATH")):
        missing.append("AZURE_CLIENT_SECRET or AZURE_CLIENT_CERTIFICATE_PATH")
    if missing:
        raise AuthError(
            "Service principal authentication needs "
            + ", ".join(missing)
            + ". This mode does not prompt."
        )


def _auth_message(exc: BaseException) -> str:
    # Do not interpolate str(exc). Identity libraries sometimes include secret
    # material or the raw token request in the exception text.
    return (
        f"Authentication failed ({type(exc).__name__}). "
        "For CI, set AZURE_TENANT_ID, AZURE_CLIENT_ID, and AZURE_CLIENT_SECRET. "
        "For a local user, run ossie-fabric import --auth user in a terminal."
    )


def _flag_set(value: str | None) -> bool:
    if value is None:
        return False
    return value.strip().lower() not in _FALSE_FLAGS


def _text(value: str | None) -> str | None:
    if value is None:
        return None
    stripped = value.strip()
    return stripped or None
