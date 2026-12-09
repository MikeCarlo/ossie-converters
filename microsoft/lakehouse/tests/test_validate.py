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
import shutil
import subprocess
import sys
import tomllib
import zipfile
from pathlib import Path

from ossie_fabric import _ossie
from ossie_fabric.cli import main

ROOT = Path(__file__).resolve().parents[3]
FABRIC = Path(__file__).resolve().parents[1]
FIXTURE = Path(__file__).parent / "fixtures" / "sales.fabric.yaml"
VALIDATE = ROOT / "ossie" / "validation" / "validate.py"
LATEST = Path("/tmp/apache-ossie/validation/validate.py")
_VENDORED = (
    "validation/validate.py",
    "core-spec/ossie-schema.json",
    "python/src/ossie/_loading.py",
    "LICENSE",
    "NOTICE",
)


def _validate(path: Path, script: Path) -> None:
    result = subprocess.run([sys.executable, str(script), str(path)], check=False, capture_output=True, text=True)
    assert result.returncode == 0, result.stdout + result.stderr


def _clear_validator_cache() -> None:
    _ossie._validator.cache_clear()
    _ossie._schema.cache_clear()


def test_validator_dependencies_are_runtime():
    project = tomllib.loads((FABRIC / "pyproject.toml").read_text(encoding="utf-8"))
    deps = "\n".join(project["project"]["dependencies"])
    assert "jsonschema>=4.26.0" in deps
    assert "sqlglot>=30.29.0" in deps


def test_import_validates(tmp_path: Path):
    if not VALIDATE.is_file():
        raise AssertionError(f"Ossie validator is not checked out at {VALIDATE}")
    ossie = tmp_path / "sales.ossie.yaml"
    assert main(["import", "-i", str(FIXTURE), "-o", str(ossie)]) == 0
    _validate(ossie, VALIDATE)
    if LATEST.is_file():
        _validate(ossie, LATEST)


def test_import_runs_the_submodule_validator_before_writing(monkeypatch, tmp_path: Path):
    if not VALIDATE.is_file():
        raise AssertionError(f"Ossie validator is not checked out at {VALIDATE}")
    _clear_validator_cache()
    module = _ossie._validator()
    assert Path(module.__file__).resolve() == VALIDATE.resolve()
    dest = tmp_path / "sales.ossie.yaml"
    calls: list[dict[str, object]] = []
    original = module.validate_document

    def wrapped(data, schema, *args, **kwargs):
        assert not dest.exists()
        calls.append(data)
        return original(data, schema, *args, **kwargs)

    monkeypatch.setattr(module, "validate_document", wrapped)
    assert main(["import", "-i", str(FIXTURE), "-o", str(dest)]) == 0
    assert len(calls) == 1
    assert calls[0]["name"] == "sales_gold"
    assert calls[0]["version"] == "0.3.0.dev0"
    assert dest.is_file()


def test_invalid_document_is_rejected_and_not_written(monkeypatch, tmp_path: Path, capsys):
    def fake(document, **kwargs):
        return {"version": "0.3.0.dev0", "name": "broken", "datasets": []}, []

    monkeypatch.setattr("ossie_fabric.cli.import_connection", fake)
    kept = tmp_path / "nested" / "out.ossie.yaml"
    kept.parent.mkdir()
    kept.write_text("previous\n", encoding="utf-8")
    fresh = tmp_path / "missing" / "out.ossie.yaml"
    assert main(["import", "-i", str(FIXTURE), "-o", str(kept)]) == 1
    assert main(["import", "-i", str(FIXTURE), "-o", str(fresh)]) == 1
    captured = capsys.readouterr()
    assert captured.out == ""
    assert "the imported model is not a valid Ossie model" in captured.err
    assert "[Schema]" in captured.err
    assert "datasets" in captured.err
    assert kept.read_text(encoding="utf-8") == "previous\n"
    assert not fresh.parent.exists()


def test_missing_validator_does_not_write(monkeypatch, tmp_path: Path, capsys):
    monkeypatch.setattr("ossie_fabric._ossie._candidate_roots", lambda: [])
    _clear_validator_cache()
    dest = tmp_path / "out.ossie.yaml"
    try:
        assert main(["import", "-i", str(FIXTURE), "-o", str(dest)]) == 1
    finally:
        _clear_validator_cache()
    assert not dest.exists()
    assert "OSSIE_REPO" in capsys.readouterr().err


def test_ossie_repo_overrides_the_checkout(monkeypatch, tmp_path: Path):
    if not VALIDATE.is_file():
        raise AssertionError(f"Ossie validator is not checked out at {VALIDATE}")
    vendor = tmp_path / "ossie"
    for relative in _VENDORED:
        target = vendor / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / "ossie" / relative, target)
    monkeypatch.setenv("OSSIE_REPO", str(vendor))
    _clear_validator_cache()
    try:
        module = _ossie._validator()
        assert Path(module.__file__).resolve() == (vendor / "validation" / "validate.py").resolve()
        schema = Path(module.default_schema_path()).resolve()
        assert schema == (vendor / "core-spec" / "ossie-schema.json").resolve()
    finally:
        _clear_validator_cache()


def test_installed_wheel_validates_outside_the_checkout(tmp_path: Path):
    if not VALIDATE.is_file():
        raise AssertionError(f"Ossie validator is not checked out at {VALIDATE}")
    wheel_dir = tmp_path / "dist"
    build = subprocess.run(
        ["uv", "build", "--wheel", "--out-dir", str(wheel_dir)],
        cwd=FABRIC,
        check=False,
        capture_output=True,
        text=True,
    )
    assert build.returncode == 0, build.stdout + build.stderr
    wheel = next(wheel_dir.glob("*.whl"))
    with zipfile.ZipFile(wheel) as archive:
        names = set(archive.namelist())
    for relative in (
        "ossie_fabric/_vendor/ossie/validation/validate.py",
        "ossie_fabric/_vendor/ossie/core-spec/ossie-schema.json",
        "ossie_fabric/_vendor/ossie/python/src/ossie/_loading.py",
    ):
        assert relative in names

    venv = tmp_path / "venv"
    created = subprocess.run(
        ["uv", "venv", "--python", sys.executable, str(venv)],
        check=False,
        capture_output=True,
        text=True,
    )
    assert created.returncode == 0, created.stdout + created.stderr
    python = venv / "bin" / "python"
    installed = subprocess.run(
        ["uv", "pip", "install", "--python", str(python), str(wheel)],
        check=False,
        capture_output=True,
        text=True,
    )
    assert installed.returncode == 0, installed.stdout + installed.stderr

    script = tmp_path / "check_install.py"
    script.write_text(
        """
import sys
from pathlib import Path

fixture, valid_out, invalid_out, checkout = sys.argv[1:]
from ossie_fabric import _ossie
from ossie_fabric.cli import main

module = _ossie._validator()
validator = Path(module.__file__).resolve()
schema = Path(module.default_schema_path()).resolve()
if validator == Path(checkout).resolve():
    sys.exit("loaded the checkout validator")
if "_vendor" not in validator.parts or validator.name != "validate.py":
    sys.exit(f"validator is not the bundled copy: {validator}")
expected_schema = validator.parent.parent / "core-spec" / "ossie-schema.json"
if schema != expected_schema:
    sys.exit(f"schema is {schema}, expected {expected_schema}")
if main(["import", "-i", fixture, "-o", valid_out]) != 0:
    sys.exit("valid import failed")
if not Path(valid_out).is_file():
    sys.exit("valid import wrote nothing")

import ossie_fabric.cli as cli

def fake(document, **kwargs):
    return {"version": "0.3.0.dev0", "name": "broken", "datasets": []}, []

cli.import_connection = fake
code = main(["import", "-i", fixture, "-o", invalid_out])
if code != 1:
    sys.exit(f"invalid import exited {code}")
if Path(invalid_out).exists():
    sys.exit("invalid import wrote the output file")
print(validator)
""".lstrip(),
        encoding="utf-8",
    )
    env = os.environ.copy()
    for key in ("OSSIE_REPO", "OSSIE_SCHEMA", "PYTHONPATH", "VIRTUAL_ENV"):
        env.pop(key, None)
    valid_out = tmp_path / "sales.ossie.yaml"
    invalid_out = tmp_path / "invalid.ossie.yaml"
    result = subprocess.run(
        [str(python), str(script), str(FIXTURE), str(valid_out), str(invalid_out), str(VALIDATE)],
        cwd=tmp_path,
        env=env,
        check=False,
        capture_output=True,
        text=True,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "_vendor" in result.stdout
    assert "not a valid Ossie model" in result.stderr
    assert "[Schema]" in result.stderr
    assert valid_out.is_file()
    assert not invalid_out.exists()
