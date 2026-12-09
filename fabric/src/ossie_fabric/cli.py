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

"""ossie-fabric import|export -i INPUT -o OUTPUT

``import`` reads a Fabric connection file and writes one Ossie YAML (or JSON) document.
``export`` reads an Ossie document and writes a connection snapshot. It does not call Fabric.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

from ossie_fabric.auth import AUTH_MODES
from ossie_fabric.convert import export_model, import_connection
from ossie_fabric.errors import ConversionError
from ossie_fabric.http import redact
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
        description=(
            "Convert a Microsoft Fabric lakehouse into an Apache Ossie semantic model, "
            "or write an Ossie model back to a Fabric connection snapshot."
        ),
    )
    _add_common_flags(parser, suppress=False)
    sub = parser.add_subparsers(dest="command", required=True)
    importer = sub.add_parser(
        "import",
        parents=[common],
        help="Fabric connection file -> Apache Ossie document",
    )
    importer.add_argument("-i", "--input", required=True, help="Fabric connection YAML or JSON")
    importer.add_argument("-o", "--output", required=True, help="Ossie YAML or JSON output file")
    importer.add_argument(
        "--auth",
        choices=AUTH_MODES,
        help=(
            "Entra auth mode (default: auto, or the connection file's auth field). "
            "auto uses a non-interactive identity when its environment is set, and a user "
            "sign-in only in an interactive terminal that is not CI"
        ),
    )
    exporter = sub.add_parser(
        "export",
        parents=[common],
        help="Apache Ossie document -> Fabric connection snapshot",
    )
    exporter.add_argument("-i", "--input", required=True, help="Ossie YAML or JSON")
    exporter.add_argument("-o", "--output", required=True, help="Fabric connection YAML or JSON")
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
    source = Path(args.input)
    dest = Path(args.output)
    if not source.exists():
        raise ExitError(1, f"Cannot read input file '{source}'")
    if not source.is_file():
        raise ExitError(1, f"Cannot read input file '{source}': not a file")
    try:
        text = source.read_text(encoding="utf-8-sig")
    except OSError as exc:
        raise ExitError(1, f"Cannot read input file '{source}': {exc.strerror or exc}") from exc
    document = parse_text(text, source)
    if args.command == "import":
        result, notices = import_connection(document, auth=getattr(args, "auth", None))
    elif args.command == "export":
        result, notices = export_model(document)
    else:
        raise ExitError(2, f"Unknown command '{args.command}'.")
    try:
        payload = dump_document(result, dest)
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(payload, encoding="utf-8", newline="\n")
    except OSError as exc:
        raise ExitError(1, f"Cannot write output file '{dest}': {exc.strerror or exc}") from exc
    return notices


def _emit_notices(notices: list[Notice], *, quiet: bool) -> None:
    if quiet or not notices:
        return
    print(f"Conversion notices ({len(notices)}):", file=sys.stderr)
    for item in notices:
        print(f"  {item}", file=sys.stderr)


if __name__ == "__main__":
    sys.exit(main())
