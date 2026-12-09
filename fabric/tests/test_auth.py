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

"""Auth mode selection. No test contacts Entra or the instance metadata service."""

from __future__ import annotations

from pathlib import Path
from types import SimpleNamespace

import pytest

from ossie_fabric.auth import (
    AUTH_MANAGED,
    AUTH_MI_FEDERATION,
    AUTH_SERVICE_PRINCIPAL,
    AUTH_USER,
    AUTH_WORKLOAD,
    MI_TOKEN_EXCHANGE_SCOPE,
    AzureTokenProvider,
    build_credential,
    resolve_auth,
)
from ossie_fabric.cli import main
from ossie_fabric.errors import AuthError

SECRET = "super-secret-token"
TOKEN_FILE = "/var/run/secrets/azure/tokens/azure-identity-token"
FIXTURE = Path(__file__).parent / "fixtures" / "sales.fabric.yaml"


def _sp(**extra: str) -> dict[str, str]:
    env = {
        "AZURE_TENANT_ID": "tenant",
        "AZURE_CLIENT_ID": "app-client",
        "AZURE_CLIENT_SECRET": SECRET,
    }
    env.update(extra)
    return env


def test_auto_prefers_service_principal_over_other_signals():
    env = _sp(
        AZURE_FEDERATED_TOKEN_FILE=TOKEN_FILE,
        OSSIE_FABRIC_MI_CLIENT_ID="mi-client",
        IDENTITY_ENDPOINT="http://127.0.0.1:40342/metadata",
        CI="true",
    )
    assert resolve_auth("auto", env, interactive=True) == AUTH_SERVICE_PRINCIPAL
    assert resolve_auth(None, env, interactive=False) == AUTH_SERVICE_PRINCIPAL


def test_auto_selects_workload_identity_from_the_token_file_env():
    env = {
        "AZURE_TENANT_ID": "tenant",
        "AZURE_CLIENT_ID": "app-client",
        "AZURE_FEDERATED_TOKEN_FILE": TOKEN_FILE,
        "CI": "true",
    }
    assert resolve_auth("auto", env, interactive=False) == AUTH_WORKLOAD


def test_auto_selects_mi_federation_and_hosted_managed_identity():
    federated = {
        "AZURE_TENANT_ID": "tenant",
        "AZURE_CLIENT_ID": "app-client",
        "OSSIE_FABRIC_MI_CLIENT_ID": "mi-client",
        "GITHUB_ACTIONS": "true",
    }
    assert resolve_auth("auto", federated, interactive=False) == AUTH_MI_FEDERATION
    hosted = {"IDENTITY_ENDPOINT": "http://127.0.0.1:40342/msi", "IDENTITY_HEADER": "header"}
    assert resolve_auth("auto", hosted, interactive=False) == AUTH_MANAGED


def test_auto_does_not_prompt_or_probe_imds_when_noninteractive():
    with pytest.raises(AuthError, match="non-interactive") as caught:
        resolve_auth("auto", {}, interactive=False)
    text = str(caught.value)
    assert SECRET not in text
    assert "managed-identity" in text
    with pytest.raises(AuthError, match="non-interactive"):
        resolve_auth("auto", {"CI": "true"}, interactive=True)
    with pytest.raises(AuthError, match="non-interactive"):
        resolve_auth("auto", {"CI": "false"}, interactive=False)


def test_user_mode_is_refused_in_ci_and_workspace_identity_is_rejected():
    with pytest.raises(AuthError, match="CI"):
        resolve_auth("user", {"GITHUB_ACTIONS": "true"}, interactive=True)
    with pytest.raises(AuthError, match="workspace identity"):
        resolve_auth("workspace-identity", {}, interactive=True)


def test_explicit_user_mode_is_allowed_without_a_tty_outside_ci():
    assert resolve_auth("user", {}, interactive=False) == AUTH_USER


def test_service_principal_build_uses_environment_credential_and_hides_errors(monkeypatch):
    created: list[str] = []

    class EnvironmentCredential:
        def __init__(self, **kwargs: object) -> None:
            assert SECRET not in repr(kwargs)
            created.append("environment")

        def get_token(self, scope: str) -> SimpleNamespace:
            raise RuntimeError(f"secret={SECRET} scope={scope}")

    class DeviceCodeCredential:
        def __init__(self, *args: object, **kwargs: object) -> None:
            raise AssertionError("device code")

    monkeypatch.setattr("azure.identity.EnvironmentCredential", EnvironmentCredential)
    monkeypatch.setattr("azure.identity.DeviceCodeCredential", DeviceCodeCredential)
    monkeypatch.setattr("azure.identity.ManagedIdentityCredential", DeviceCodeCredential)
    credential = build_credential(AUTH_SERVICE_PRINCIPAL, _sp())
    provider = AzureTokenProvider(credential)
    with pytest.raises(AuthError) as caught:
        provider.token("https://api.fabric.microsoft.com/.default")
    assert created == ["environment"]
    assert SECRET not in str(caught.value)
    assert "RuntimeError" in str(caught.value)


def test_service_principal_mode_names_missing_variables_and_does_not_prompt():
    with pytest.raises(AuthError, match="AZURE_CLIENT_SECRET") as caught:
        build_credential(AUTH_SERVICE_PRINCIPAL, {"AZURE_TENANT_ID": "tenant", "AZURE_CLIENT_ID": "app"})
    assert "does not prompt" in str(caught.value)


def test_workload_identity_is_constructed_from_env_without_reading_the_file(monkeypatch):
    seen: dict[str, object] = {}

    class WorkloadIdentityCredential:
        def __init__(self, **kwargs: object) -> None:
            seen.update(kwargs)

        def get_token(self, scope: str) -> SimpleNamespace:
            return SimpleNamespace(token="workload-access-token")

    monkeypatch.setattr("azure.identity.WorkloadIdentityCredential", WorkloadIdentityCredential)
    env = {
        "AZURE_TENANT_ID": "tenant",
        "AZURE_CLIENT_ID": "app-client",
        "AZURE_FEDERATED_TOKEN_FILE": TOKEN_FILE,
    }
    provider = AzureTokenProvider(build_credential(AUTH_WORKLOAD, env))
    assert provider.token("https://storage.azure.com/.default") == "workload-access-token"
    assert seen["token_file_path"] == TOKEN_FILE
    assert seen["client_id"] == "app-client"
    assert "workload-access-token" not in repr(seen)


def test_managed_identity_passes_the_user_assigned_client_id(monkeypatch):
    seen: dict[str, object] = {}

    class ManagedIdentityCredential:
        def __init__(self, **kwargs: object) -> None:
            seen.update(kwargs)

    monkeypatch.setattr("azure.identity.ManagedIdentityCredential", ManagedIdentityCredential)
    build_credential(AUTH_MANAGED, {"AZURE_CLIENT_ID": "mi-client", "AZURE_CLIENT_SECRET": SECRET})
    assert seen == {"client_id": "mi-client"}
    seen.clear()
    build_credential(AUTH_MANAGED, {})
    assert seen == {}


def test_mi_federation_exchanges_a_managed_identity_assertion(monkeypatch):
    constructed: list[tuple[object, ...]] = []
    scopes: list[str] = []

    class ManagedIdentityCredential:
        def __init__(self, **kwargs: object) -> None:
            constructed.append(("mi", kwargs.get("client_id")))

        def get_token(self, scope: str) -> SimpleNamespace:
            scopes.append(scope)
            return SimpleNamespace(token="assertion-token")

    class ClientAssertionCredential:
        def __init__(self, tenant_id: str, client_id: str, func: object, **kwargs: object) -> None:
            constructed.append(("app", tenant_id, client_id))
            self._func = func

        def get_token(self, scope: str) -> SimpleNamespace:
            assertion = self._func()
            assert assertion == "assertion-token"
            assert scope == "https://api.fabric.microsoft.com/.default"
            return SimpleNamespace(token="app-access-token")

    monkeypatch.setattr("azure.identity.ManagedIdentityCredential", ManagedIdentityCredential)
    monkeypatch.setattr("azure.identity.ClientAssertionCredential", ClientAssertionCredential)
    env = {
        "AZURE_TENANT_ID": "tenant",
        "AZURE_CLIENT_ID": "app-client",
        "OSSIE_FABRIC_MI_CLIENT_ID": "mi-client",
    }
    provider = AzureTokenProvider(build_credential(AUTH_MI_FEDERATION, env))
    assert provider.token("https://api.fabric.microsoft.com/.default") == "app-access-token"
    assert scopes == [MI_TOKEN_EXCHANGE_SCOPE]
    assert ("mi", "mi-client") in constructed
    assert ("app", "tenant", "app-client") in constructed


def test_user_mode_reuses_azure_cli_and_otherwise_device_code(monkeypatch, capsys):
    calls: list[str] = []

    class AzureCliCredential:
        def __init__(self, **kwargs: object) -> None:
            calls.append("cli")

        def get_token(self, scope: str) -> SimpleNamespace:
            return SimpleNamespace(token="cli-access-token")

    class DeviceCodeCredential:
        def __init__(self, **kwargs: object) -> None:
            raise AssertionError("device code")

    monkeypatch.setattr("azure.identity.AzureCliCredential", AzureCliCredential)
    monkeypatch.setattr("azure.identity.DeviceCodeCredential", DeviceCodeCredential)
    provider = AzureTokenProvider(build_credential(AUTH_USER, {}))
    assert provider.token("https://api.fabric.microsoft.com/.default") == "cli-access-token"

    class FailingCli:
        def __init__(self, **kwargs: object) -> None:
            pass

        def get_token(self, scope: str) -> SimpleNamespace:
            raise RuntimeError(SECRET)

    class Device:
        def __init__(self, **kwargs: object) -> None:
            self._prompt = kwargs["prompt_callback"]

        def get_token(self, scope: str) -> SimpleNamespace:
            self._prompt("https://microsoft.com/devicelogin", "ABCD-EFGH", None)
            return SimpleNamespace(token="device-access-token")

    monkeypatch.setattr("azure.identity.AzureCliCredential", FailingCli)
    monkeypatch.setattr("azure.identity.DeviceCodeCredential", Device)
    provider = AzureTokenProvider(build_credential(AUTH_USER, {"OSSIE_FABRIC_CLIENT_ID": "public-client"}))
    assert provider.token("https://api.fabric.microsoft.com/.default") == "device-access-token"
    err = capsys.readouterr().err
    assert "ABCD-EFGH" in err
    assert "devicelogin" in err
    assert SECRET not in err
    assert "device-access-token" not in err


def test_cli_auth_flag_is_rejected_when_unknown_and_ignored_for_offline_input(tmp_path, capsys):
    dest = tmp_path / "out.yaml"
    assert main(["import", "--auth", "browser", "-i", str(FIXTURE), "-o", str(dest)]) == 2
    assert not dest.exists()
    assert main(["import", "--auth", "user", "-i", str(FIXTURE), "-o", str(dest)]) == 0
    assert dest.is_file()
    capsys.readouterr()


def test_connection_file_selects_service_principal_without_a_prompt(monkeypatch, tmp_path, capsys):
    created: list[str] = []

    class EnvironmentCredential:
        def __init__(self, **kwargs: object) -> None:
            created.append("environment")

        def get_token(self, scope: str) -> SimpleNamespace:
            raise RuntimeError(SECRET)

    class DeviceCodeCredential:
        def __init__(self, *args: object, **kwargs: object) -> None:
            raise AssertionError("device code")

    monkeypatch.setenv("AZURE_TENANT_ID", "tenant")
    monkeypatch.setenv("AZURE_CLIENT_ID", "app-client")
    monkeypatch.setenv("AZURE_CLIENT_SECRET", SECRET)
    monkeypatch.setattr("azure.identity.EnvironmentCredential", EnvironmentCredential)
    monkeypatch.setattr("azure.identity.DeviceCodeCredential", DeviceCodeCredential)
    source = tmp_path / "live.yaml"
    source.write_text(
        "api: fabric-lakehouse\nauth: service-principal\nworkspace_id: w\nlakehouse_id: l\n",
        encoding="utf-8",
    )
    code = main(["import", "-i", str(source), "-o", str(tmp_path / "out.yaml")])
    assert code == 1
    assert created == ["environment"]
    assert not (tmp_path / "out.yaml").exists()
    assert SECRET not in capsys.readouterr().err
