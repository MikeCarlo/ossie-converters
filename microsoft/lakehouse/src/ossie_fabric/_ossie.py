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

"""Load the Ossie validator from the pinned submodule.

The package reuses ``validation/validate.py`` instead of re-implementing Ossie's checks.
The validator comes from ``$OSSIE_REPO``, the installed bundle, or the source checkout.
"""

from __future__ import annotations

import importlib.util
import os
import sys
from collections.abc import Mapping
from functools import cache
from pathlib import Path
from types import ModuleType
from typing import Any

from ossie_fabric.errors import ConversionError


def _candidate_roots() -> list[Path]:
    """Checkout roots, in the order the Databricks converter searches."""
    here = Path(__file__).resolve()
    roots: list[Path] = []
    override = os.environ.get("OSSIE_REPO")
    if override:
        roots.append(Path(override))
    roots.append(here.parent / "_vendor" / "ossie")
    parents = here.parents
    # microsoft/lakehouse/src/ossie_fabric/_ossie.py -> repository root
    if len(parents) > 4:
        roots.append(parents[4] / "ossie")
    return roots


@cache
def _validator() -> ModuleType:
    for root in _candidate_roots():
        script = root / "validation" / "validate.py"
        if not script.is_file():
            continue
        spec = importlib.util.spec_from_file_location("ossie_fabric_validate", script)
        if spec is None or spec.loader is None:
            continue
        module = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = module
        spec.loader.exec_module(module)
        return module
    raise ConversionError(
        "cannot find an apache/ossie checkout: set OSSIE_REPO to its root directory"
    )


@cache
def _schema() -> dict[str, Any]:
    module = _validator()
    schema = module.load_schema_or_report(module.default_schema_path())
    if schema is None:
        raise ConversionError("the Ossie checkout has no readable core-spec/ossie-schema.json")
    return schema


def validate(model: Mapping[str, Any]) -> list[str]:
    """The errors that the Ossie validator reports for ``model``. Its warnings are left out."""
    module = _validator()
    return [
        str(error)
        for error in module.validate_document(dict(model), _schema())
        if not isinstance(error, module.ValidationWarning)
    ]


def check(model: Mapping[str, Any], what: str) -> None:
    """Raise ``ConversionError`` when ``model`` fails the Ossie validator."""
    errors = validate(model)
    if errors:
        raise ConversionError(f"{what} is not a valid Ossie model:\n  " + "\n  ".join(errors))
