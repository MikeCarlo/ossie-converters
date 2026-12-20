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

"""Python and Rust CLIs emit the same conversion for every shared fixture case."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest
import yaml

FIXTURES = Path(__file__).resolve().parents[2] / "fixtures"
PYTHON_ROOT = Path(__file__).resolve().parents[1]


def test_python_and_rust_match_every_shared_case(tmp_path: Path):
    rust = _rust_binary()
    python = _python_binary()
    cases = yaml.safe_load((FIXTURES / "cases.yaml").read_text(encoding="utf-8"))["cases"]
    outputs: dict[str, dict[str, Path]] = {"python": {}, "rust": {}}
    ran = 0
    for case in cases:
        if case.get("requires_tmdl") and not _tmdl_available():
            continue
        for language, binary in (("python", python), ("rust", rust)):
            work = tmp_path / language / case["id"]
            work.mkdir(parents=True)
            code, output, warnings = _run_case(binary, case, work, outputs[language])
            expected = int(case.get("exit_code", 0))
            assert code == expected, f"{language} {case['id']} exited {code}, expected {expected}"
            if output is not None:
                outputs[language][case["id"]] = output
            outputs[language][f"{case['id']}::warnings"] = warnings
        _assert_same(
            case,
            outputs["python"].get(case["id"]),
            outputs["rust"].get(case["id"]),
            outputs["python"][f"{case['id']}::warnings"],
            outputs["rust"][f"{case['id']}::warnings"],
            python,
        )
        ran += 1
    assert ran, "no shared fixture cases ran"


def _run_case(binary, case, work: Path, previous: dict):
    command = [*binary, case["command"]]
    if case.get("translate_dax"):
        command.append("--translate-dax")
    source = _input_path(case, previous)
    command.extend(["-i", str(source)])
    output = None
    if case.get("pbip"):
        output = work / "out"
        command.extend(["--pbip", str(output)])
    elif case.get("output_kind") == "file":
        suffix = ".bim" if case["command"] == "export" else ".yaml"
        if case.get("input_from") == "sales-bim-export" or str(source).endswith(".bim"):
            suffix = ".yaml" if case["command"] == "import" else ".bim"
        output = work / f"out{suffix}"
        command.extend(["-o", str(output)])
    completed = subprocess.run(command, capture_output=True, text=True, check=False)
    warnings = [
        line for line in completed.stderr.splitlines() if line and not line.startswith("Wrote ")
    ]
    return completed.returncode, output, warnings


def _input_path(case, previous: dict) -> Path:
    if "input_from" in case:
        return previous[case["input_from"]]
    return FIXTURES / case["input"]


def _assert_same(case, python_out, rust_out, python_warn, rust_warn, python_bin):
    assert python_warn == rust_warn, (
        f"{case['id']} warnings differ:\npython={python_warn}\nrust={rust_warn}"
    )
    if python_out is None and rust_out is None:
        return
    assert python_out is not None and rust_out is not None
    if case.get("output_kind") == "directory" or case.get("pbip"):
        python_model = _reimport(python_bin, _semantic_model(python_out))
        rust_model = _reimport(python_bin, _semantic_model(rust_out))
        assert python_model == rust_model, f"{case['id']} PBIP reimport differs"
        return
    if python_out.suffix == ".bim" or rust_out.suffix == ".bim":
        left = json.loads(python_out.read_text(encoding="utf-8"))
        right = json.loads(rust_out.read_text(encoding="utf-8"))
    else:
        left = yaml.safe_load(python_out.read_text(encoding="utf-8"))
        right = yaml.safe_load(rust_out.read_text(encoding="utf-8"))
    assert left == right, f"{case['id']} output differs"


def _semantic_model(folder: Path) -> Path:
    matches = list(folder.glob("*.SemanticModel"))
    assert matches, f"no semantic model folder in {folder}"
    return matches[0]


def _reimport(python_bin, model: Path):
    completed = subprocess.run(
        [*python_bin, "import", "-q", "-i", str(model)],
        capture_output=True,
        text=True,
        check=False,
    )
    assert completed.returncode == 0, completed.stderr
    return yaml.safe_load(completed.stdout)


def _python_binary():
    local = PYTHON_ROOT / ".venv" / "bin" / "ossie-microsoft"
    if local.exists():
        return [str(local)]
    found = shutil.which("ossie-microsoft")
    if found:
        return [found]
    return ["uv", "run", "--directory", str(PYTHON_ROOT), "ossie-microsoft"]


def _rust_binary():
    configured = os.environ.get("OSSIE_MICROSOFT_RS")
    if configured:
        return [configured]
    candidate = (
        Path(__file__).resolve().parents[2] / "rust" / "target" / "debug" / "ossie-microsoft-rs"
    )
    if candidate.exists():
        return [str(candidate)]
    if os.environ.get("REQUIRE_PARITY") == "1":
        pytest.fail("Rust converter binary is required for parity")
    pytest.skip("Rust converter binary is not built")


def _tmdl_available() -> bool:
    if os.environ.get("REQUIRE_TMDL_PARITY") == "1":
        return True
    try:
        import pythonnet  # noqa: F401
    except ImportError:
        return False
    assemblies = Path(
        os.environ.get(
            "OSSIE_MICROSOFT_TOM_ASSEMBLIES",
            PYTHON_ROOT / ".tom" / "assemblies",
        )
    )
    return (assemblies / "Microsoft.AnalysisServices.Tabular.dll").is_file()
