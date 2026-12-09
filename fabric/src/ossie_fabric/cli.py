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

"""ossie-fabric import -o OUTPUT [-i FILE | --workspace-id ID --lakehouse-id ID | --lakehouse-url URL]

``import`` writes one Ossie YAML or JSON document from a connection file, ids, or a portal URL.
The document is checked with the pinned Ossie validator before that file is written.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

from ossie_fabric._ossie import check
from ossie_fabric.auth import AUTH_MODES
from ossie_fabric.convert import import_connection
from ossie_fabric.describe import describe_file_to_document, is_describe_file
from ossie_fabric.errors import ConversionError
from ossie_fabric.http import redact
from ossie_fabric.lakehouse_url import parse_lakehouse_url
from ossie_fabric.load import dump_document, parse_text
from ossie_fabric.notices import Notice


class ExitError(Exception):
    """Usage or I/O failure with a process exit code."""

    def __init__(self, code: int, message: str) -> None:
        super().__init__(message)
        self.code = code
        self.message = message


class _Parser(argparse.ArgumentParser):
    def error(self, message: str) -> None:
        raise ExitError(2, f"{self.prog}: error: {message}\n{self.format_usage()}")


def _add_common_flags(parser: argparse.ArgumentParser, suppress: bool) -> None:
    default: bool | object = argparse.SUPPRESS if suppress else False
    parser.add_argument(
        "--strict",
        action="store_true",
        default=default,
        help="exit 1 when any conversion notice was produced",
    )
    parser.add_argument(
        "-q",
        "--quiet",
        action="store_true",
        default=default,
        help="suppress conversion notices (errors are still printed)",
    )


def _parser() -> argparse.ArgumentParser:
    common = argparse.ArgumentParser(add_help=False)
    _add_common_flags(common, suppress=True)
    parser = _Parser(
        prog="ossie-fabric",
        description="Import a Microsoft Fabric lakehouse as an Apache Ossie semantic model.",
    )
    _add_common_flags(parser, suppress=False)
    sub = parser.add_subparsers(dest="command", required=True)
    importer = sub.add_parser(
        "import",
        parents=[common],
        help="Fabric connection file -> Apache Ossie document",
    )
    importer.add_argument(
        "-i",
        "--input",
        help="Fabric connection YAML or JSON. Optional when ids or --lakehouse-url are set",
    )
    importer.add_argument("-o", "--output", required=True, help="Ossie YAML or JSON output file")
    importer.add_argument("--workspace-id", help="Fabric workspace id (GUID)")
    importer.add_argument("--lakehouse-id", help="Fabric lakehouse id (GUID)")
    importer.add_argument(
        "--table",
        help="Table name when a DESCRIBE result file does not include one",
    )
    importer.add_argument(
        "--schema",
        help="Schema for a DESCRIBE result file (default dbo, or the schema in the file)",
    )
    importer.add_argument(
        "--lakehouse-url",
        help=(
            "Fabric or Power BI lakehouse URL. "
            "Workspace and lakehouse ids are read from /groups/{id}/lakehouses/{id}"
        ),
    )
    importer.add_argument(
        "--auth",
        choices=AUTH_MODES,
        help=(
            "Entra auth mode (default: auto, or the connection file's auth field). "
            "auto uses a non-interactive identity when its environment is set, and a user "
            "sign-in only in an interactive terminal that is not CI"
        ),
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = _parser()
    try:
        args = parser.parse_args(argv)
    except ExitError as exc:
        print(exc.message, file=sys.stderr)
        return exc.code
    except SystemExit as exc:
        code = exc.code
        if code is None:
            return 0
        return code if isinstance(code, int) else 1
    try:
        notices = _run(args)
    except ExitError as exc:
        print(exc.message, file=sys.stderr)
        return exc.code
    except ConversionError as exc:
        print(f"Conversion failed: {redact(str(exc))}", file=sys.stderr)
        return 1
    except Exception as exc:
        print(f"Conversion failed: {redact(str(exc))}", file=sys.stderr)
        return 1
    _emit_notices(notices, quiet=bool(args.quiet))
    if args.strict and notices:
        return 1
    return 0


def _run(args: argparse.Namespace) -> list[Notice]:
    if args.command != "import":
        raise ExitError(2, f"Unknown command '{args.command}'.")
    dest = Path(args.output)
    document = _connection_document(args)
    result, notices = import_connection(document, auth=getattr(args, "auth", None))
    check(result, "the imported model")
    try:
        payload = dump_document(result, dest)
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(payload, encoding="utf-8", newline="\n")
    except OSError as exc:
        raise ExitError(1, f"Cannot write output file '{dest}': {exc.strerror or exc}") from exc
    return notices


def _connection_document(args: argparse.Namespace) -> dict[str, object]:
    """Build the connection mapping from -i, ids, and --lakehouse-url."""
    workspace_id = _clean(args.workspace_id)
    lakehouse_id = _clean(args.lakehouse_id)
    if bool(workspace_id) != bool(lakehouse_id) and not args.lakehouse_url and not args.input:
        raise ExitError(
            2,
            "Pass both --workspace-id and --lakehouse-id, or pass --lakehouse-url.",
        )
    if args.lakehouse_url:
        try:
            url_workspace, url_lakehouse = parse_lakehouse_url(args.lakehouse_url)
        except ConversionError as exc:
            raise ExitError(2, str(exc)) from exc
        workspace_id = _same_id("workspace", workspace_id, url_workspace, "--workspace-id", "--lakehouse-url")
        lakehouse_id = _same_id("lakehouse", lakehouse_id, url_lakehouse, "--lakehouse-id", "--lakehouse-url")
    document: dict[str, object] = {}
    if args.input and not Path(args.input).exists():
        raise ExitError(1, f"Cannot read input file '{args.input}'")
    if args.input and is_describe_file(Path(args.input)):
        try:
            document = describe_file_to_document(
                Path(args.input),
                table=_clean(getattr(args, "table", None)),
                schema=_clean(getattr(args, "schema", None)),
            )
        except ConversionError as exc:
            raise ExitError(2, str(exc)) from exc
        except OSError as exc:
            raise ExitError(1, f"Cannot read input file '{args.input}': {exc.strerror or exc}") from exc
    elif args.input:
        if _clean(getattr(args, "table", None)) or _clean(getattr(args, "schema", None)):
            raise ExitError(2, "--table and --schema apply to a DESCRIBE export, not a connection file.")
        document = _read_connection_file(args.input)
    elif _clean(getattr(args, "table", None)) or _clean(getattr(args, "schema", None)):
        raise ExitError(2, "--table and --schema require a DESCRIBE file passed with -i.")
    elif not workspace_id or not lakehouse_id:
        raise ExitError(
            2,
            "Pass -i, or both --workspace-id and --lakehouse-id, or --lakehouse-url.",
        )
    if workspace_id or lakehouse_id:
        _reject_id_conflict(document, "workspace_id", workspace_id, "workspace id")
        _reject_id_conflict(document, "lakehouse_id", lakehouse_id, "lakehouse id")
        catalog = document.get("catalog")
        if isinstance(catalog, dict):
            _reject_nested_id(catalog.get("workspace"), "id", workspace_id, "catalog workspace id")
            _reject_nested_id(catalog.get("lakehouse"), "id", lakehouse_id, "catalog lakehouse id")
        if workspace_id:
            document["workspace_id"] = workspace_id
        if lakehouse_id:
            document["lakehouse_id"] = lakehouse_id
    if "api" not in document:
        document["api"] = "fabric-lakehouse"
    return document


def _read_connection_file(path_text: str) -> dict[str, object]:
    source = Path(path_text)
    if not source.exists():
        raise ExitError(1, f"Cannot read input file '{source}'")
    if not source.is_file():
        raise ExitError(1, f"Cannot read input file '{source}': not a file")
    try:
        text = source.read_text(encoding="utf-8-sig")
    except OSError as exc:
        raise ExitError(1, f"Cannot read input file '{source}': {exc.strerror or exc}") from exc
    loaded = parse_text(text, source)
    if not isinstance(loaded, dict):
        raise ExitError(1, "Fabric connection document must be a mapping")
    return loaded


def _same_id(kind: str, explicit: str | None, parsed: str, flag: str, url_flag: str) -> str:
    if explicit and explicit.lower() != parsed.lower():
        raise ExitError(
            2,
            f"{kind.capitalize()} id {explicit} from {flag} does not match {parsed} from {url_flag}.",
        )
    return explicit or parsed


def _reject_id_conflict(document: dict[str, object], key: str, given: str | None, label: str) -> None:
    current = document.get(key)
    if given and isinstance(current, str) and current.strip() and current.strip().lower() != given.lower():
        raise ExitError(2, f"{label.capitalize()} {current.strip()} in -i does not match {given}.")


def _reject_nested_id(node: object, key: str, given: str | None, label: str) -> None:
    if not given or not isinstance(node, dict):
        return
    current = node.get(key)
    if isinstance(current, str) and current.strip() and current.strip().lower() != given.lower():
        raise ExitError(2, f"{label.capitalize()} {current.strip()} in -i does not match {given}.")


def _clean(value: str | None) -> str | None:
    if value is None:
        return None
    stripped = value.strip()
    return stripped or None


def _emit_notices(notices: list[Notice], *, quiet: bool) -> None:
    if quiet or not notices:
        return
    print(f"Conversion notices ({len(notices)}):", file=sys.stderr)
    for item in notices:
        print(f"  {item}", file=sys.stderr)


if __name__ == "__main__":
    sys.exit(main())
