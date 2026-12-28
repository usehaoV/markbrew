#!/usr/bin/env python3
"""Generate MCP Registry server.json from built .mcpb release assets.

Uses only the Python standard library and targets MCP Registry schema 2025-12-11.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import sys


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def build_server_json(
    version: str,
    mcpb_files: list[pathlib.Path],
    repo: str,
    server_name: str,
) -> dict:
    repo_url = f"https://github.com/{repo}"
    packages = []
    for path in sorted(mcpb_files, key=lambda p: p.name):
        identifier = f"{repo_url}/releases/download/v{version}/{path.name}"
        if "mcp" not in identifier.lower():
            raise ValueError(f"MCP Registry identifier must contain 'mcp': {identifier}")
        packages.append(
            {
                "registryType": "mcpb",
                "identifier": identifier,
                "fileSha256": sha256_file(path),
                "version": version,
                "transport": {
                    "type": "stdio",
                },
            }
        )

    return {
        "$schema": "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json",
        "name": server_name,
        "description": "Pure-Rust offline document-to-Markdown MCP server with hidden-content isolation.",
        "repository": {
            "url": repo_url,
            "source": "github",
        },
        "version": version,
        "packages": packages,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate MCP Registry server.json.")
    parser.add_argument("--version", required=True, help="SemVer string without leading 'v'.")
    parser.add_argument("--dist-dir", required=True, help="Directory containing .mcpb archives.")
    parser.add_argument("--out", required=True, help="Output path for server.json.")
    parser.add_argument("--repo", default="usehaoV/markbrew", help="GitHub owner/repo.")
    parser.add_argument(
        "--server-name",
        default="io.github.usehaoV/markbrew",
        help="MCP Registry server name.",
    )
    args = parser.parse_args()

    version = args.version.removeprefix("v").strip()
    if not version:
        print("error: --version must not be empty", file=sys.stderr)
        return 1

    dist_dir = pathlib.Path(args.dist_dir)
    pattern = f"markbrew-mcp-v{version}-*.mcpb"
    mcpb_files = sorted(dist_dir.glob(pattern))
    if not mcpb_files:
        print(f"error: no MCPB archives matching {pattern} in {dist_dir}", file=sys.stderr)
        return 1

    server_doc = build_server_json(
        version=version,
        mcpb_files=mcpb_files,
        repo=args.repo,
        server_name=args.server_name,
    )
    out_path = pathlib.Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(server_doc, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {out_path} with {len(mcpb_files)} mcpb package(s)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
