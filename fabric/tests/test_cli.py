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

import os
import subprocess
import sys
import tomllib
from pathlib import Path

import yaml

from ossie_fabric.cli import main

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = Path(__file__).parent / "fixtures" / "sales.fabric.yaml"


def test_project_script_is_ossie_fabric():
    project = tomllib.loads((ROOT / "pyproject.toml").read_text(encoding="utf-8"))
    scripts = project["project"]["scripts"]
    assert next(iter(scripts)) == "ossie-fabric"
    assert project["project"]["requires-python"] == ">=3.11"
    assert project["project"]["name"] == "apache-ossie-fabric"


def test_import_writes_the_file_and_not_stdout(capsys, tmp_path: Path):
    dest = tmp_path / "nested" / "out.ossie.yaml"
    assert main(["import", "-i", str(FIXTURE), "-o", str(dest)]) == 0
    captured = capsys.readouterr()
    assert captured.out == ""
    assert "version: 0.3.0.dev0" in dest.read_text(encoding="utf-8")
    assert "custom_extensions" not in dest.read_text(encoding="utf-8")
    assert captured.err.startswith("Conversion notices (")
    assert "\n  [datasets.orders.fields.payload] " in "\n" + captured.err


def test_strict_exits_1_and_quiet_hides_notices_without_changing_success(capsys, tmp_path: Path):
    strict = tmp_path / "strict.yaml"
    assert main(["import", "--strict", "-i", str(FIXTURE), "-o", str(strict)]) == 1
    assert strict.is_file()
    capsys.readouterr()
    quiet = tmp_path / "quiet.yaml"
    assert main(["import", "-q", "-i", str(FIXTURE), "-o", str(quiet)]) == 0
    assert capsys.readouterr().err == ""
    assert main(["--quiet", "import", "--strict", "-i", str(FIXTURE), "-o", str(tmp_path / "both.yaml")]) == 1
    assert capsys.readouterr().err == ""


def test_usage_errors_exit_2_and_help_mentions_both_directions(capsys):
    assert main(["import"]) == 2
    assert main(["frobnicate", "-i", "x", "-o", "y"]) == 2
    assert main(["import", "--not-a-flag", "-i", "x", "-o", "y"]) == 2
    assert "usage" in capsys.readouterr().err.lower()
    assert main(["--help"]) == 0
    help_text = capsys.readouterr().out
    assert "import" in help_text
    assert "export" in help_text


def test_missing_input_exits_1_and_writes_nothing(capsys, tmp_path: Path):
    dest = tmp_path / "should-not-exist.yaml"
    assert main(["import", "-i", str(tmp_path / "missing.yaml"), "-o", str(dest)]) == 1
    assert not dest.exists()
    assert "Cannot read input file" in capsys.readouterr().err


def test_export_round_trip_and_bom(tmp_path: Path):
    ossie = tmp_path / "model.ossie.yaml"
    assert main(["import", "-i", str(FIXTURE), "-o", str(ossie)]) == 0
    snapshot = tmp_path / "back.yaml"
    assert main(["export", "-i", str(ossie), "-o", str(snapshot)]) == 0
    bom = tmp_path / "bom.yaml"
    bom.write_bytes(b"\xef\xbb\xbf" + snapshot.read_bytes())
    again = tmp_path / "again.ossie.yaml"
    assert main(["import", "-i", str(bom), "-o", str(again)]) == 0
    assert yaml.safe_load(ossie.read_text(encoding="utf-8")) == yaml.safe_load(again.read_text(encoding="utf-8"))


def test_duplicate_key_is_rejected(tmp_path: Path):
    source = tmp_path / "dup.yaml"
    source.write_text("api: fabric-lakehouse\napi: fabric-lakehouse\n", encoding="utf-8")
    assert main(["import", "-i", str(source), "-o", str(tmp_path / "out.yaml")]) == 1
    assert not (tmp_path / "out.yaml").exists()


def test_module_help():
    env = os.environ.copy()
    env["PYTHONPATH"] = str(ROOT / "src")
    result = subprocess.run(
        [sys.executable, "-m", "ossie_fabric", "--help"],
        check=False,
        capture_output=True,
        text=True,
        env=env,
    )
    assert result.returncode == 0
    assert "import" in result.stdout and "export" in result.stdout
