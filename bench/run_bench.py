#!/usr/bin/env python3
"""Reproducible offline benchmark comparing markbrew vs Python microsoft/markitdown.

Uses only the Python standard library to synthesize zero-PII multi-format samples
under `.tmp/bench-samples/` alongside valid PDF fixtures from `tests/fixtures/pdf/`.
"""

from __future__ import annotations

import argparse
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import time
import zipfile


REPO_ROOT = Path(__file__).resolve().parent.parent
PDF_FIXTURES_DIR = REPO_ROOT / "tests" / "fixtures" / "pdf"
DEFAULT_SAMPLES_DIR = REPO_ROOT / ".tmp" / "bench-samples"


class PROCESS_MEMORY_COUNTERS(ctypes.Structure):
    _fields_ = [
        ("cb", wintypes.DWORD),
        ("PageFaultCount", wintypes.DWORD),
        ("PeakWorkingSetSize", ctypes.c_size_t),
        ("WorkingSetSize", ctypes.c_size_t),
        ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
        ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
        ("PagefileUsage", ctypes.c_size_t),
        ("PeakPagefileUsage", ctypes.c_size_t),
    ]


def get_peak_rss_bytes_windows(handle: int) -> int | None:
    counters = PROCESS_MEMORY_COUNTERS()
    counters.cb = ctypes.sizeof(counters)
    psapi = ctypes.windll.psapi
    psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD]
    psapi.GetProcessMemoryInfo.restype = wintypes.BOOL
    ok = psapi.GetProcessMemoryInfo(
        wintypes.HANDLE(handle),
        ctypes.byref(counters),
        counters.cb,
    )
    if not ok:
        kernel32 = ctypes.windll.kernel32
        kernel32.K32GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD]
        kernel32.K32GetProcessMemoryInfo.restype = wintypes.BOOL
        ok = kernel32.K32GetProcessMemoryInfo(
            wintypes.HANDLE(handle),
            ctypes.byref(counters),
            counters.cb,
        )
    if not ok:
        return None
    return int(counters.PeakWorkingSetSize)


def run_timed_with_rss(cmd: list[str]) -> dict:
    """Run a command with zero polling sleep overhead and read OS peak RSS."""
    start = time.perf_counter()
    proc = subprocess.Popen(
        cmd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    stdout_bytes, stderr_bytes = proc.communicate()
    elapsed_ms = (time.perf_counter() - start) * 1000.0

    peak_rss = None
    if os.name == "nt":
        try:
            peak_rss = get_peak_rss_bytes_windows(int(proc._handle))  # type: ignore[attr-defined]
        except Exception:
            peak_rss = None

    return {
        "returncode": proc.returncode,
        "elapsed_ms": elapsed_ms,
        "stdout_len": len(stdout_bytes),
        "stderr_len": len(stderr_bytes),
        "peak_rss_bytes": peak_rss,
    }


def create_minimal_docx(path: Path) -> None:
    paragraphs = [
        ("Heading1", "Architecture Review Summary"),
        ("Normal", "This synthetic DOCX fixture evaluates offline conversion throughput."),
        ("Normal", "中文排版测试：在 Rust 2024 下执行批处理与隐私脱敏。"),
        ("Heading2", "Key Metrics"),
    ] * 8

    body_xml = []
    for style, text in paragraphs:
        body_xml.append(
            f'<w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr>'
            f'<w:r><w:t>{text}</w:t></w:r></w:p>'
        )
    table_xml = (
        '<w:tbl>'
        '<w:tr><w:tc><w:p><w:r><w:t>Module</w:t></w:r></w:p></w:tc>'
        '<w:tc><w:p><w:r><w:t>Status</w:t></w:r></w:p></w:tc></w:tr>'
        '<w:tr><w:tc><w:p><w:r><w:t>markbrew-core</w:t></w:r></w:p></w:tc>'
        '<w:tc><w:p><w:r><w:t>Ready</w:t></w:r></w:p></w:tc></w:tr>'
        '</w:tbl>'
    )
    document_xml = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">'
        '<w:body>' + "".join(body_xml) + table_xml + '<w:sectPr/></w:body></w:document>'
    )
    content_types = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        '<Default Extension="xml" ContentType="application/xml"/>'
        '<Override PartName="/word/document.xml" '
        'ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>'
        '</Types>'
    )
    rels = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        '<Relationship Id="rId1" '
        'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" '
        'Target="word/document.xml"/>'
        '</Relationships>'
    )
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("[Content_Types].xml", content_types)
        zf.writestr("_rels/.rels", rels)
        zf.writestr("word/document.xml", document_xml)


def create_minimal_xlsx(path: Path) -> None:
    rows = ['<row r="1"><c r="A1" t="inlineStr"><is><t>Quarter</t></is></c>'
            '<c r="B1" t="inlineStr"><is><t>Revenue</t></is></c>'
            '<c r="C1" t="inlineStr"><is><t>Region</t></is></c></row>']
    for i in range(2, 102):
        rows.append(
            f'<row r="{i}">'
            f'<c r="A{i}" t="inlineStr"><is><t>Q{(i % 4) + 1}</t></is></c>'
            f'<c r="B{i}"><v>{i * 1250}</v></c>'
            f'<c r="C{i}" t="inlineStr"><is><t>Region-{i % 5}</t></is></c>'
            '</row>'
        )
    sheet_xml = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
        '<sheetData>' + "".join(rows) + '</sheetData></worksheet>'
    )
    workbook_xml = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" '
        'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">'
        '<sheets><sheet name="Summary" sheetId="1" r:id="rId1"/></sheets></workbook>'
    )
    wb_rels = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        '<Relationship Id="rId1" '
        'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" '
        'Target="worksheets/sheet1.xml"/>'
        '</Relationships>'
    )
    rels = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        '<Relationship Id="rId1" '
        'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" '
        'Target="xl/workbook.xml"/>'
        '</Relationships>'
    )
    content_types = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        '<Default Extension="xml" ContentType="application/xml"/>'
        '<Override PartName="/xl/workbook.xml" '
        'ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>'
        '<Override PartName="/xl/worksheets/sheet1.xml" '
        'ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>'
        '</Types>'
    )
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("[Content_Types].xml", content_types)
        zf.writestr("_rels/.rels", rels)
        zf.writestr("xl/workbook.xml", workbook_xml)
        zf.writestr("xl/_rels/workbook.xml.rels", wb_rels)
        zf.writestr("xl/worksheets/sheet1.xml", sheet_xml)


def create_minimal_pptx(path: Path) -> None:
    content_types_overrides = [
        '<Override PartName="/ppt/presentation.xml" '
        'ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>',
        '<Override PartName="/ppt/slideMasters/slideMaster1.xml" '
        'ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/>',
        '<Override PartName="/ppt/slideLayouts/slideLayout1.xml" '
        'ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/>',
        '<Override PartName="/ppt/theme/theme1.xml" '
        'ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>',
    ]
    pres_rels = [
        '<Relationship Id="rId100" '
        'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" '
        'Target="slideMasters/slideMaster1.xml"/>',
        '<Relationship Id="rId101" '
        'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" '
        'Target="theme/theme1.xml"/>',
    ]
    sld_ids = []
    slides: list[tuple[str, str]] = []
    for idx in range(1, 6):
        rid = f"rId{idx}"
        sld_ids.append(f'<p:sldId id="{255 + idx}" r:id="{rid}"/>')
        pres_rels.append(
            f'<Relationship Id="{rid}" '
            'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" '
            f'Target="slides/slide{idx}.xml"/>'
        )
        content_types_overrides.append(
            f'<Override PartName="/ppt/slides/slide{idx}.xml" '
            'ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>'
        )
        slide_xml = (
            '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
            '<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" '
            'xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">'
            '<p:cSld><p:spTree>'
            '<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>'
            '<p:grpSpPr/>'
            '<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/><p:cNvSpPr/>'
            '<p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr>'
            '<p:spPr><a:xfrm><a:off x="457200" y="274638"/><a:ext cx="8229600" cy="1143000"/></a:xfrm>'
            '<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr>'
            f'<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Slide {idx}: Offline Pipeline</a:t></a:r></a:p></p:txBody></p:sp>'
            '<p:sp><p:nvSpPr><p:cNvPr id="3" name="Body"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr>'
            '<p:spPr><a:xfrm><a:off x="457200" y="1600200"/><a:ext cx="8229600" cy="4525963"/></a:xfrm>'
            '<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr>'
            f'<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>第 {idx} 页内容：纯 Rust 单二进制转换引擎。</a:t></a:r></a:p></p:txBody></p:sp>'
            '</p:spTree></p:cSld></p:sld>'
        )
        slide_rels_xml = (
            '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
            '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
            '<Relationship Id="rId1" '
            'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" '
            'Target="../slideLayouts/slideLayout1.xml"/>'
            '</Relationships>'
        )
        slides.append((f"ppt/slides/slide{idx}.xml", slide_xml))
        slides.append((f"ppt/slides/_rels/slide{idx}.xml.rels", slide_rels_xml))

    slide_master_xml = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<p:sldMaster xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" '
        'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" '
        'xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">'
        '<p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>'
        '<p:grpSpPr/></p:spTree></p:cSld>'
        '<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" '
        'accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>'
        '<p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst>'
        '<p:txStyles/></p:sldMaster>'
    )
    slide_master_rels_xml = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        '<Relationship Id="rId1" '
        'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" '
        'Target="../slideLayouts/slideLayout1.xml"/>'
        '<Relationship Id="rId2" '
        'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" '
        'Target="../theme/theme1.xml"/>'
        '</Relationships>'
    )
    slide_layout_xml = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<p:sldLayout xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" '
        'xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" type="blank">'
        '<p:cSld name="Blank"><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>'
        '<p:grpSpPr/></p:spTree></p:cSld></p:sldLayout>'
    )
    slide_layout_rels_xml = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        '<Relationship Id="rId1" '
        'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" '
        'Target="../slideMasters/slideMaster1.xml"/>'
        '</Relationships>'
    )
    theme_xml = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Minimal">'
        '<a:themeElements>'
        '<a:clrScheme name="Minimal"><a:dk1><a:srgbClr val="000000"/></a:dk1><a:lt1><a:srgbClr val="FFFFFF"/></a:lt1>'
        '<a:dk2><a:srgbClr val="000000"/></a:dk2><a:lt2><a:srgbClr val="FFFFFF"/></a:lt2>'
        '<a:accent1><a:srgbClr val="4F81BD"/></a:accent1><a:accent2><a:srgbClr val="C0504D"/></a:accent2>'
        '<a:accent3><a:srgbClr val="9BBB59"/></a:accent3><a:accent4><a:srgbClr val="8064A2"/></a:accent4>'
        '<a:accent5><a:srgbClr val="4BACC6"/></a:accent5><a:accent6><a:srgbClr val="F79646"/></a:accent6>'
        '<a:hlink><a:srgbClr val="0000FF"/></a:hlink><a:folHlink><a:srgbClr val="800080"/></a:folHlink></a:clrScheme>'
        '<a:fontScheme name="Minimal"><a:majorFont><a:latin typeface="Calibri"/></a:majorFont>'
        '<a:minorFont><a:latin typeface="Calibri"/></a:minorFont></a:fontScheme>'
        '<a:fmtScheme name="Minimal"><a:fillStyleLst><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill></a:fillStyleLst>'
        '<a:lnStyleLst><a:ln w="9525"><a:solidFill><a:srgbClr val="000000"/></a:solidFill></a:ln></a:lnStyleLst>'
        '<a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>'
        '<a:bgFillStyleLst><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme>'
        '</a:themeElements></a:theme>'
    )
    presentation_xml = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" '
        'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" '
        'xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">'
        '<p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId100"/></p:sldMasterIdLst>'
        '<p:sldIdLst>' + "".join(sld_ids) + '</p:sldIdLst></p:presentation>'
    )
    pres_rels_xml = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        + "".join(pres_rels)
        + '</Relationships>'
    )
    rels = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        '<Relationship Id="rId1" '
        'Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" '
        'Target="ppt/presentation.xml"/>'
        '</Relationships>'
    )
    content_types = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        '<Default Extension="xml" ContentType="application/xml"/>'
        + "".join(content_types_overrides)
        + '</Types>'
    )
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("[Content_Types].xml", content_types)
        zf.writestr("_rels/.rels", rels)
        zf.writestr("ppt/presentation.xml", presentation_xml)
        zf.writestr("ppt/_rels/presentation.xml.rels", pres_rels_xml)
        zf.writestr("ppt/slideMasters/slideMaster1.xml", slide_master_xml)
        zf.writestr("ppt/slideMasters/_rels/slideMaster1.xml.rels", slide_master_rels_xml)
        zf.writestr("ppt/slideLayouts/slideLayout1.xml", slide_layout_xml)
        zf.writestr("ppt/slideLayouts/_rels/slideLayout1.xml.rels", slide_layout_rels_xml)
        zf.writestr("ppt/theme/theme1.xml", theme_xml)
        for name, xml in slides:
            zf.writestr(name, xml)


def prepare_samples(samples_dir: Path) -> list[Path]:
    if samples_dir.exists():
        shutil.rmtree(samples_dir)
    samples_dir.mkdir(parents=True, exist_ok=True)

    create_minimal_docx(samples_dir / "sample.docx")
    create_minimal_xlsx(samples_dir / "sample.xlsx")
    create_minimal_pptx(samples_dir / "sample.pptx")

    section = (
        "<section><h1>LLM Document Pipeline</h1>"
        "<p>Pure Rust conversion with <a href='https://example.org'>reference link</a>.</p>"
        "<table><tr><th>Item</th><th>Value</th></tr><tr><td>Mode</td><td>Offline</td></tr></table>"
        "</section>"
    )
    html = (
        "<!doctype html><html><head><title>Sample</title>"
        "<script>console.log('noise')</script><style>body{color:red}</style></head>"
        f"<body>{section * 10}</body></html>"
    )
    (samples_dir / "sample.html").write_text(html, encoding="utf-8")

    csv_lines = ["id,name,region,score"]
    for i in range(1, 201):
        csv_lines.append(f"{i},item_{i},region_{i % 4},{(i * 7) % 100}")
    (samples_dir / "sample.csv").write_text("\n".join(csv_lines) + "\n", encoding="utf-8")

    txt = (
        "# Benchmark Notes\n\n"
        "用 Rust 构建离线转换管道，避免拉起重量级运行时。\n"
        "Contact placeholder: user@example.org\n\n"
    ) * 50
    (samples_dir / "sample.txt").write_text(txt, encoding="utf-8")

    for pdf in sorted(PDF_FIXTURES_DIR.glob("*.pdf")):
        if pdf.name.startswith("09_") or pdf.name.startswith("10_"):
            continue
        shutil.copy2(pdf, samples_dir / pdf.name)

    return sorted(samples_dir.iterdir())


def dir_size_bytes(path: Path) -> int:
    total = 0
    for root, _, files in os.walk(path):
        for fname in files:
            fpath = os.path.join(root, fname)
            try:
                total += os.path.getsize(fpath)
            except OSError:
                pass
    return total


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--markbrew", required=True, help="Path to default markbrew binary")
    parser.add_argument("--markbrew-slim", help="Path to slim markbrew binary")
    parser.add_argument("--markitdown-python", required=True, help="Python executable with markitdown installed")
    parser.add_argument("--markitdown-cli", required=True, help="markitdown CLI executable")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--cold-runs", type=int, default=7)
    parser.add_argument("--out-json", required=True)
    args = parser.parse_args()

    samples = prepare_samples(DEFAULT_SAMPLES_DIR)
    markbrew_bin = str(Path(args.markbrew).resolve())
    markitdown_bin = str(Path(args.markitdown_cli).resolve())
    markitdown_py = str(Path(args.markitdown_python).resolve())

    # 1. Sizes
    site_packages = Path(markitdown_py).resolve().parent.parent / "Lib" / "site-packages"
    if not site_packages.exists():
        # Unix fallback
        matches = list((Path(markitdown_py).resolve().parent.parent / "lib").glob("python*/site-packages"))
        site_packages = matches[0] if matches else Path(markitdown_py).resolve().parent.parent

    sizes = {
        "markbrew_default_bytes": os.path.getsize(markbrew_bin),
        "markbrew_slim_bytes": os.path.getsize(args.markbrew_slim) if args.markbrew_slim else None,
        "markitdown_site_packages_bytes": dir_size_bytes(site_packages),
        "markitdown_venv_total_bytes": dir_size_bytes(Path(markitdown_py).resolve().parent.parent),
    }

    # 2. Cold start (--help)
    mb_cold = [run_timed_with_rss([markbrew_bin, "--help"]) for _ in range(args.cold_runs)]
    md_cold = [run_timed_with_rss([markitdown_bin, "--help"]) for _ in range(args.cold_runs)]

    # 3. Per-file conversion (median of args.runs)
    per_file = []
    for sample in samples:
        mb_runs = [run_timed_with_rss([markbrew_bin, str(sample)]) for _ in range(args.runs)]
        md_runs = [run_timed_with_rss([markitdown_bin, str(sample)]) for _ in range(args.runs)]

        mb_ok = all(r["returncode"] == 0 for r in mb_runs)
        md_ok = all(r["returncode"] == 0 for r in md_runs)
        mb_rss = [r["peak_rss_bytes"] for r in mb_runs if r["peak_rss_bytes"]]
        md_rss = [r["peak_rss_bytes"] for r in md_runs if r["peak_rss_bytes"]]

        per_file.append(
            {
                "file": sample.name,
                "size_bytes": sample.stat().st_size,
                "markbrew": {
                    "ok": mb_ok,
                    "median_ms": round(statistics.median(r["elapsed_ms"] for r in mb_runs), 2),
                    "peak_rss_mib": round(max(mb_rss) / 1048576, 2) if mb_rss else None,
                    "stdout_len": mb_runs[0]["stdout_len"],
                },
                "markitdown_cli": {
                    "ok": md_ok,
                    "median_ms": round(statistics.median(r["elapsed_ms"] for r in md_runs), 2),
                    "peak_rss_mib": round(max(md_rss) / 1048576, 2) if md_rss else None,
                    "stdout_len": md_runs[0]["stdout_len"],
                },
            }
        )

    # 4. Warm batch throughput (14 files)
    batch_out = REPO_ROOT / ".tmp" / "bench-batch-out"
    if batch_out.exists():
        shutil.rmtree(batch_out)
    mb_batch = run_timed_with_rss(
        [markbrew_bin, str(DEFAULT_SAMPLES_DIR), "--output-dir", str(batch_out)]
    )
    shutil.rmtree(batch_out, ignore_errors=True)

    warm_script = (
        "import ctypes, json, os, sys, time\n"
        "from pathlib import Path\n"
        "from markitdown import MarkItDown\n"
        "t0 = time.perf_counter()\n"
        "md = MarkItDown()\n"
        "t_init = (time.perf_counter() - t0) * 1000.0\n"
        "t1 = time.perf_counter()\n"
        "ok = 0\n"
        "failed = []\n"
        "for p in sorted(Path(sys.argv[1]).iterdir()):\n"
        "    try:\n"
        "        res = md.convert(str(p))\n"
        "        if res.text_content is not None:\n"
        "            ok += 1\n"
        "    except Exception as exc:\n"
        "        failed.append(f'{p.name}: {exc}')\n"
        "t_conv = (time.perf_counter() - t1) * 1000.0\n"
        "peak_mib = None\n"
        "if os.name == 'nt':\n"
        "    from ctypes import wintypes\n"
        "    class PMC(ctypes.Structure):\n"
        "        _fields_ = [('cb', wintypes.DWORD), ('pfc', wintypes.DWORD), ('peak_ws', ctypes.c_size_t), ('ws', ctypes.c_size_t), ('qp1', ctypes.c_size_t), ('qp2', ctypes.c_size_t), ('qn1', ctypes.c_size_t), ('qn2', ctypes.c_size_t), ('pf', ctypes.c_size_t), ('ppf', ctypes.c_size_t)]\n"
        "    pmc = PMC(); pmc.cb = ctypes.sizeof(pmc)\n"
        "    k32 = ctypes.windll.kernel32\n"
        "    k32.GetCurrentProcess.restype = wintypes.HANDLE\n"
        "    ps = ctypes.windll.psapi\n"
        "    ps.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD]\n"
        "    ps.GetProcessMemoryInfo.restype = wintypes.BOOL\n"
        "    if ps.GetProcessMemoryInfo(k32.GetCurrentProcess(), ctypes.byref(pmc), pmc.cb):\n"
        "        peak_mib = round(pmc.peak_ws / 1048576, 2)\n"
        "print(json.dumps({'init_ms': round(t_init, 2), 'convert_ms': round(t_conv, 2), 'total_ms': round(t_init + t_conv, 2), 'count': ok, 'failed': failed, 'peak_rss_mib': peak_mib}))\n"
    )
    md_warm_start = time.perf_counter()
    md_warm_proc = subprocess.run(
        [markitdown_py, "-c", warm_script, str(DEFAULT_SAMPLES_DIR)],
        capture_output=True,
        text=True,
    )
    if md_warm_proc.returncode != 0:
        raise RuntimeError(f"markitdown warm batch failed: {md_warm_proc.stderr}")
    md_warm_wall_ms = round((time.perf_counter() - md_warm_start) * 1000.0, 2)
    md_warm = json.loads(md_warm_proc.stdout.strip())
    md_warm["process_wall_ms"] = md_warm_wall_ms

    # Get versions
    mb_ver = subprocess.run([markbrew_bin, "--version"], capture_output=True, text=True).stdout.strip()
    md_ver = subprocess.run(
        [markitdown_py, "-c", "import importlib.metadata; print(importlib.metadata.version('markitdown'))"],
        capture_output=True,
        text=True,
    ).stdout.strip()

    result = {
        "env": {
            "platform": platform.platform(),
            "python": sys.version.split()[0],
            "cpu_count": os.cpu_count(),
            "markbrew_version": mb_ver,
            "markitdown_version": md_ver,
            "sample_count": len(samples),
            "runs_per_file": args.runs,
            "cold_runs": args.cold_runs,
        },
        "sizes": sizes,
        "cold_start_ms": {
            "markbrew_median": round(statistics.median(r["elapsed_ms"] for r in mb_cold), 2),
            "markitdown_cli_median": round(statistics.median(r["elapsed_ms"] for r in md_cold), 2),
        },
        "per_file": per_file,
        "batch": {
            "markbrew_dir_ms": round(mb_batch["elapsed_ms"], 2),
            "markbrew_dir_ok": mb_batch["returncode"] == 0,
            "markbrew_dir_peak_rss_mib": round(mb_batch["peak_rss_bytes"] / 1048576, 2)
            if mb_batch["peak_rss_bytes"]
            else None,
            "markitdown_warm_python": md_warm,
        },
    }

    out_path = Path(args.out_json)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"Wrote benchmark results to {out_path}")


if __name__ == "__main__":
    main()
