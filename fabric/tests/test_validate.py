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

import subprocess
import sys
from pathlib import Path

import yaml

from ossie_fabric.cli import main

ROOT = Path(__file__).resolve().parents[2]
FIXTURE = Path(__file__).parent / "fixtures" / "sales.fabric.yaml"
VALIDATE = ROOT / "ossie" / "validation" / "validate.py"
LATEST = Path("/tmp/apache-ossie/validation/validate.py")


def _validate(path: Path, script: Path) -> None:
    result = subprocess.run([sys.executable, str(script), str(path)], check=False, capture_output=True, text=True)
    assert result.returncode == 0, result.stdout + result.stderr


def test_import_export_and_round_trip_validate(tmp_path: Path):
    if not VALIDATE.is_file():
        raise AssertionError(f"Ossie validator is not checked out at {VALIDATE}")
    ossie = tmp_path / "sales.ossie.yaml"
    assert main(["import", "-i", str(FIXTURE), "-o", str(ossie)]) == 0
    _validate(ossie, VALIDATE)
    if LATEST.is_file():
        _validate(ossie, LATEST)
    snapshot = tmp_path / "snapshot.yaml"
    assert main(["export", "-i", str(ossie), "-o", str(snapshot)]) == 0
    again = tmp_path / "again.ossie.yaml"
    assert main(["import", "-i", str(snapshot), "-o", str(again)]) == 0
    _validate(again, VALIDATE)
    assert yaml.safe_load(ossie.read_text(encoding="utf-8")) == yaml.safe_load(again.read_text(encoding="utf-8"))
