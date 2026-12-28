#!/usr/bin/env python3
"""Build a platform-specific MCP Bundle (.mcpb) archive for markbrew.

Uses only the Python standard library and targets MCPB manifest schema v0.4.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import sys
import zipfile


def target_to_platform(target: str) -> str:
    lower = target.lower()
    if "apple-darwin" in lower or "darwin" in lower:
        return "darwin"
    if "windows" in lower or "msvc" in lower or "mingw" in lower:
        return "win32"
    if "linux" in lower:
        return "linux"
    raise ValueError(f"Unsupported target triple for MCPB platform mapping: {target}")


def build_manifest(
    version: str,
    target: str,
    bin_name: str,
    license_id: str,
    repo_url: str,
) -> dict:
    platform = target_to_platform(target)
    entry_point = f"server/{bin_name}"
    return {
        "$schema": "https://raw.githubusercontent.com/modelcontextprotocol/mcpb/main/schemas/mcpb-manifest-v0.4.schema.json",
        "manifest_version": "0.4",
        "name": "markbrew",
        "display_name": "markbrew",
        "version": version,
        "description": "Pure-Rust offline document-to-Markdown MCP server with hidden-content isolation.",
        "author": {
            "name": "markbrew contributors",
            "url": repo_url,
        },
        "repository": {
            "type": "git",
            "url": repo_url,
        },
        "homepage": repo_url,
        "license": license_id,
        "compatibility": {
            "platforms": [platform],
        },
        "server": {
            "type": "binary",
            "entry_point": entry_point,
            "mcp_config": {
                "command": f"${{__dirname}}/{entry_point}",
                "args": ["mcp"],
            },
        },
    }


def add_bytes_with_mode(
    zf: zipfile.ZipFile,
    arcname: str,
    data: bytes,
    mode: int,
) -> None:
    info = zipfile.ZipInfo(arcname)
    info.compress_type = zipfile.ZIP_DEFLATED
    info.external_attr = mode << 16
    zf.writestr(info, data)


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser(description="Build a markbrew .mcpb archive.")
    parser.add_argument("--binary", required=True, help="Path to compiled markbrew binary.")
    parser.add_argument("--version", required=True, help="SemVer string without leading 'v'.")
    parser.add_argument("--target", required=True, help="Rust target triple.")
    parser.add_argument("--out-dir", required=True, help="Directory to write the .mcpb archive.")
    parser.add_argument(
        "--license-id",
        default="LicenseRef-MITNC-1.1",
        help="License string placed in manifest.json.",
    )
    parser.add_argument(
        "--repo-url",
        default="https://github.com/usehaoV/markbrew",
        help="Repository URL placed in manifest.json.",
    )
    parser.add_argument(
        "--repo-root",
        default=str(pathlib.Path(__file__).resolve().parent.parent),
        help="Repository root containing LICENSE, README.md, README.en.md.",
    )
    args = parser.parse_args()

    version = args.version.removeprefix("v").strip()
    if not version:
        print("error: --version must not be empty", file=sys.stderr)
        return 1

    bin_path = pathlib.Path(args.binary)
    if not bin_path.is_file():
        print(f"error: binary not found: {bin_path}", file=sys.stderr)
        return 1

    repo_root = pathlib.Path(args.repo_root)
    out_dir = pathlib.Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    platform = target_to_platform(args.target)
    bin_name = "markbrew.exe" if platform == "win32" else "markbrew"
    archive_name = f"markbrew-mcp-v{version}-{args.target}.mcpb"
    archive_path = out_dir / archive_name

    manifest = build_manifest(
        version=version,
        target=args.target,
        bin_name=bin_name,
        license_id=args.license_id,
        repo_url=args.repo_url,
    )
    manifest_bytes = (json.dumps(manifest, indent=2, ensure_ascii=False) + "\n").encode("utf-8")

    with zipfile.ZipFile(archive_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        add_bytes_with_mode(zf, "manifest.json", manifest_bytes, 0o100644)
        bin_mode = 0o100644 if platform == "win32" else 0o100755
        add_bytes_with_mode(zf, f"server/{bin_name}", bin_path.read_bytes(), bin_mode)

        for doc_name in ("LICENSE", "README.md", "README.en.md"):
            doc_path = repo_root / doc_name
            if not doc_path.is_file():
                print(f"error: required bundle file not found: {doc_path}", file=sys.stderr)
                return 1
            add_bytes_with_mode(zf, doc_name, doc_path.read_bytes(), 0o100644)

    digest = sha256_file(archive_path)
    print(f"wrote {archive_path} (sha256={digest})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
