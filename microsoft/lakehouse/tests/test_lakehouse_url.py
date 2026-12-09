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

from pathlib import Path

import pytest

from ossie_fabric.cli import main
from ossie_fabric.errors import ConversionError
from ossie_fabric.lakehouse_url import parse_lakehouse_url

EXAMPLE = (
    "https://app.powerbi.com/groups/ec6868c5-0254-486e-be08-f21f260b7d74/"
    "lakehouses/30f6a568-d239-4461-a604-996f090f4b7d?experience=power-bi"
)
WORKSPACE = "ec6868c5-0254-486e-be08-f21f260b7d74"
LAKEHOUSE = "30f6a568-d239-4461-a604-996f090f4b7d"
FIXTURE = Path(__file__).parent / "fixtures" / "sales.fabric.yaml"


def test_power_bi_url_example():
    assert parse_lakehouse_url(EXAMPLE) == (WORKSPACE, LAKEHOUSE)


def test_fabric_host_and_trailing_slash():
    url = (
        "https://app.fabric.microsoft.com/groups/"
        f"{WORKSPACE}/lakehouses/{LAKEHOUSE}/"
    )
    assert parse_lakehouse_url(url) == (WORKSPACE, LAKEHOUSE)


@pytest.mark.parametrize(
    "url",
    [
        "https://example.com/groups/" + WORKSPACE + "/lakehouses/" + LAKEHOUSE,
        "https://app.powerbi.com/groups/not-a-guid/lakehouses/" + LAKEHOUSE,
        "https://app.powerbi.com/workloads/lakehouse",
        "http://app.powerbi.com/groups/" + WORKSPACE + "/lakehouses/" + LAKEHOUSE,
    ],
)
def test_url_that_does_not_match_is_rejected(url: str):
    with pytest.raises(ConversionError):
        parse_lakehouse_url(url)


def test_cli_url_supplies_ids_and_keeps_auth(monkeypatch, tmp_path: Path):
    seen: dict[str, object] = {}

    def fake(document, **kwargs):
        seen["document"] = document
        seen["auth"] = kwargs.get("auth")
        return (
            {
                "version": "0.3.0.dev0",
                "name": "from-url",
                "datasets": [{"name": "orders", "source": "gold.dbo.orders"}],
            },
            [],
        )

    monkeypatch.setattr("ossie_fabric.cli.import_connection", fake)
    dest = tmp_path / "out.yaml"
    assert main(["import", "--lakehouse-url", EXAMPLE, "--auth", "user", "-o", str(dest)]) == 0
    document = seen["document"]
    assert isinstance(document, dict)
    assert document["workspace_id"] == WORKSPACE
    assert document["lakehouse_id"] == LAKEHOUSE
    assert document["api"] == "fabric-lakehouse"
    assert seen["auth"] == "user"
    assert "from-url" in dest.read_text(encoding="utf-8")


def test_cli_ids_without_a_connection_file(monkeypatch, tmp_path: Path):
    seen: dict[str, object] = {}

    def fake(document, **kwargs):
        seen["document"] = document
        return ({"version": "0.3.0.dev0", "name": "ids", "datasets": [{"name": "t", "source": "s"}]}, [])

    monkeypatch.setattr("ossie_fabric.cli.import_connection", fake)
    assert (
        main(
            [
                "import",
                "--workspace-id",
                WORKSPACE,
                "--lakehouse-id",
                LAKEHOUSE,
                "-o",
                str(tmp_path / "out.yaml"),
            ]
        )
        == 0
    )
    document = seen["document"]
    assert isinstance(document, dict)
    assert document["workspace_id"] == WORKSPACE
    assert document["lakehouse_id"] == LAKEHOUSE


def test_cli_rejects_incomplete_and_conflicting_inputs(capsys, tmp_path: Path):
    dest = tmp_path / "out.yaml"
    assert main(["import", "-o", str(dest)]) == 2
    assert "Pass -i" in capsys.readouterr().err
    assert not dest.exists()
    assert main(["import", "--workspace-id", WORKSPACE, "-o", str(dest)]) == 2
    assert "both" in capsys.readouterr().err
    assert (
        main(
            [
                "import",
                "--workspace-id",
                "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
                "--lakehouse-url",
                EXAMPLE,
                "-o",
                str(dest),
            ]
        )
        == 2
    )
    assert "does not match" in capsys.readouterr().err
    assert main(["import", "--lakehouse-url", "https://example.com/nope", "-o", str(dest)]) == 2
    assert "Unrecognized Fabric portal host" in capsys.readouterr().err
    assert main(["import", "-i", str(FIXTURE), "--workspace-id", WORKSPACE, "-o", str(dest)]) == 2
    assert "does not match" in capsys.readouterr().err


def test_help_lists_the_new_flags(capsys):
    assert main(["import", "--help"]) == 0
    text = capsys.readouterr().out
    assert "--workspace-id" in text
    assert "--lakehouse-id" in text
    assert "--lakehouse-url" in text
    assert "--auth" in text
    assert "export" not in text
