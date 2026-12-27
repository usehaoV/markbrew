#!/usr/bin/env python3
"""Generate 10 synthetic, privacy-safe EN/CN PDF fixtures for markbrew tests.

Uses only the Python standard library plus a local Chromium/Edge binary
(headless print-to-pdf) so the resulting PDFs carry real embedded TrueType
subset fonts, CIDFont/ToUnicode CMaps, multi-column coordinates, URI link
annotations, tables, multi-page layouts, and an image-only scan page.
"""

from __future__ import annotations

import base64
import os
import shutil
import struct
import subprocess
import tempfile
import zlib
from pathlib import Path

FIXTURE_DIR = Path(__file__).resolve().parent


def find_browser() -> str:
    candidates = [
        shutil.which("msedge"),
        shutil.which("chrome"),
        shutil.which("chromium"),
        shutil.which("google-chrome"),
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ]
    for path in candidates:
        if path and Path(path).is_file():
            return path
    raise RuntimeError("No Chromium/Edge executable found to render PDF fixtures.")


def make_synthetic_scan_png(width: int = 320, height: int = 180) -> bytes:
    """Create a tiny valid RGB PNG image (no text layer, simulates a scanned page)."""
    raw = bytearray()
    for y in range(height):
        raw.append(0)  # filter type 0
        for x in range(width):
            # Subtle horizontal "text-like" dark bands on light paper background.
            in_band = (24 <= y <= 34 or 54 <= y <= 62 or 82 <= y <= 90) and (24 <= x <= width - 24)
            if in_band and ((x // 6) % 5 != 0):
                raw.extend((45, 52, 60))
            else:
                raw.extend((248, 248, 245))

    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    idat = zlib.compress(bytes(raw), level=6)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", idat)
        + chunk(b"IEND", b"")
    )


BASE_CSS = """
@page { size: A4; margin: 18mm; }
body {
  font-family: "Microsoft YaHei", "PingFang SC", "Noto Sans CJK SC", "SimSun", Arial, sans-serif;
  font-size: 11pt;
  line-height: 1.65;
  color: #111;
}
h1 { font-size: 20pt; margin: 0 0 10pt; }
h2 { font-size: 14pt; margin: 14pt 0 6pt; }
h3 { font-size: 12pt; margin: 10pt 0 4pt; }
p { margin: 0 0 8pt; }
ul, ol { margin: 4pt 0 10pt 18pt; }
pre { background: #f4f4f6; padding: 8pt; font-family: Consolas, monospace; font-size: 9.5pt; }
table { width: 100%; border-collapse: collapse; margin: 10pt 0; }
th, td { border: 1px solid #444; padding: 6pt 8pt; text-align: left; }
th { background: #efefef; }
"""


def html_doc(title: str, body: str, extra_css: str = "") -> str:
    return f"""<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<title>{title}</title>
<style>{BASE_CSS}\n{extra_css}</style>
</head>
<body>{body}</body>
</html>
"""


def build_fixtures() -> dict[str, str]:
    scan_b64 = base64.b64encode(make_synthetic_scan_png()).decode("ascii")

    long_sections = []
    for i in range(1, 13):
        long_sections.append(
            f"""
            <section style="page-break-before: {'always' if i > 1 else 'auto'};">
              <h2>第 {i} 章：离线萃取管线阶段 {i} (Section {i})</h2>
              <p>本章节用于评估多页中英文混合文档在纯 Rust 解析引擎下的连续提取速度与稳定性。第 {i} 页包含结构化标题、指标说明与边界校验记录。</p>
              <p>Chapter {i} verifies deterministic pagination, UTF-8 preservation, and low memory overhead across multi-page technical specifications with Token budget tracking.</p>
              <ul>
                <li>批次编号：BATCH-{i:02d}</li>
                <li>吞吐目标：每页耗时低于 10 ms，且不产生乱码或截断。</li>
                <li>校验标记：PAGE_MARKER_{i:02d}</li>
              </ul>
            </section>
            """
        )

    return {
        "01_en_basic.pdf": html_doc(
            "English Technical Overview",
            """
            <h1>Markbrew Offline Pipeline Overview</h1>
            <p>Markbrew converts structured office files and text-layer PDF documents into clean Markdown tailored for Large Language Models.</p>
            <h2>Core Design Principles</h2>
            <ul>
              <li>Zero Python and zero ONNX runtime dependencies.</li>
              <li>Unified Document IR separating parsing from rendering.</li>
              <li>Predictable exit codes for automated shell pipelines.</li>
            </ul>
            <h2>Quick Example</h2>
            <pre>markbrew report.pdf --cn-format --tokens</pre>
            """,
        ),
        "02_cn_plain.pdf": html_doc(
            "中文架构说明书",
            """
            <h1>离线文档萃取系统说明书</h1>
            <p>本系统面向大模型知识库与智能体协作场景，能够在无网络环境下将多类办公文档稳定转换为结构清晰的纯净文本。</p>
            <h2>核心处理流程</h2>
            <h3>一、格式探测与安全校验</h3>
            <p>读取文件头部魔数并校验解压上限，拦截异常压缩包与超深递归结构，避免资源耗尽。</p>
            <h3>二、中文排版与隐私净化</h3>
            <p>自动规范中英文混排间距、统一中文全角标点，并对常见手机号、邮箱与访问密钥执行脱敏替换。</p>
            """,
        ),
        "03_cn_en_mixed.pdf": html_doc(
            "中英混排技术纪要",
            """
            <h1>Rust 2024 文档管线性能报告</h1>
            <p>在 Windows x86_64 环境下，默认编译产物大小约 9.07 MiB，精简模式仅 2.37 MiB，可实现毫秒级冷启动。</p>
            <h2>关键指标</h2>
            <p>测试样本包含 2026 年 Q1 架构评审文档，集成 tiktoken-rs 计算 cl100k_base Token 数量，并保留标准 UTF-8 编码。</p>
            <p>示例联系信息：dev@example.com，测试号码：13800138000，项目参考地址：https://example.org/markbrew 。</p>
            """,
        ),
        "04_two_column_cn.pdf": html_doc(
            "中文双栏研报",
            """
            <h1>双栏中文排版阅读顺序测试</h1>
            <div class="cols">
              <div class="col">
                <h2>左栏核心观点</h2>
                <p>左栏起点：多栏排版常见于中文期刊、行业研报与白皮书。</p>
                <p>如果解析器仅按物理纵坐标逐行扫描，就会把左栏第一句和右栏第一句错误拼在一起，彻底破坏语义。</p>
                <p>左栏终点：优秀的版面算法应当先完整输出左侧栏目的全部段落。</p>
              </div>
              <div class="col">
                <h2>右栏补充论证</h2>
                <p>右栏起点：在左侧栏全部结束之后，再开始连续输出右侧栏内容。</p>
                <p>这样大模型在阅读分段摘要时，上下文因果链条才能保持连贯，不会出现错行干扰。</p>
                <p>右栏终点：双栏阅读顺序验证完成。</p>
              </div>
            </div>
            """,
            extra_css=".cols { display: flex; gap: 24pt; } .col { flex: 1; }",
        ),
        "05_two_column_en.pdf": html_doc(
            "Two-Column English Paper",
            """
            <h1>Layout Ordering Benchmark for Multi-Column PDFs</h1>
            <div class="cols">
              <div class="col">
                <h2>1. Introduction</h2>
                <p>LEFT_COL_START Academic papers frequently adopt a two-column grid to improve print density.</p>
                <p>Naive text extractors merge horizontally adjacent spans across the gutter, corrupting downstream retrieval.</p>
                <p>LEFT_COL_END Every sentence in the left column must appear before the right column begins.</p>
              </div>
              <div class="col">
                <h2>2. Methodology</h2>
                <p>RIGHT_COL_START Projection-based partitioning separates columns along vertical whitespace channels.</p>
                <p>Once segmented, each column is emitted top-to-bottom in natural reading order.</p>
                <p>RIGHT_COL_END Column order verification concludes here.</p>
              </div>
            </div>
            """,
            extra_css=".cols { display: flex; gap: 24pt; } .col { flex: 1; }",
        ),
        "06_table_financial.pdf": html_doc(
            "季度数据报表",
            """
            <h1>2026 年示例产品线季度报表</h1>
            <p>下表为脱敏合成数据，用于验证表格行列提取与对齐还原能力。</p>
            <table>
              <thead>
                <tr><th>产品模块</th><th>季度</th><th>活跃调用量</th><th>同比增速</th></tr>
              </thead>
              <tbody>
                <tr><td>Core Parser</td><td>Q1</td><td>128,400</td><td>+42.5%</td></tr>
                <tr><td>MCP Server</td><td>Q1</td><td>94,200</td><td>+118.0%</td></tr>
                <tr><td>Batch CLI</td><td>Q1</td><td>63,500</td><td>+31.2%</td></tr>
              </tbody>
            </table>
            """,
        ),
        "07_links_and_lists.pdf": html_doc(
            "外链与嵌套列表样本",
            """
            <h1>生态文档与参考链接</h1>
            <p>查阅核心规范请访问 <a href="https://example.org/spec">官方协议文档</a>，更多示例见 <a href="https://example.org/guides">集成指南</a>。</p>
            <h2>适配清单</h2>
            <ol>
              <li>命令行管道
                <ul>
                  <li>支持标准输入与输出重定向</li>
                  <li>支持多格式并发目录批处理</li>
                </ul>
              </li>
              <li>智能体协议服务
                <ul>
                  <li>仅在标准输出发送协议帧</li>
                  <li>强制根目录白名单访问控制</li>
                </ul>
              </li>
            </ol>
            """,
        ),
        "08_multipage_long.pdf": html_doc(
            "十二页中英文长文档",
            "<h1>Markbrew 多页长文档压测样本</h1>" + "\n".join(long_sections),
        ),
        "09_scanned_image_only.pdf": html_doc(
            "纯扫描图像样本",
            f"""
            <div style="text-align:center; padding-top: 20mm;">
              <img src="data:image/png;base64,{scan_b64}" style="width: 150mm; height: auto;" alt="" />
            </div>
            """,
        ),
        "11_slide_deck_cn.pdf": """<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<title>合成幻灯片排版样本</title>
<style>
@page { size: 297mm 167mm; margin: 12mm; }
body {
  font-family: "Microsoft YaHei", "PingFang SC", "Noto Sans CJK SC", Arial, sans-serif;
  font-size: 11pt;
  line-height: 1.5;
  color: #1a1a1a;
  margin: 0;
}
.slide { position: relative; height: 140mm; box-sizing: border-box; page-break-after: always; }
.slide:last-child { page-break-after: auto; }
.running-header { font-size: 9pt; color: #666; border-bottom: 1px solid #ddd; padding-bottom: 3pt; margin-bottom: 10pt; }
.footer-num { position: absolute; bottom: 0; right: 4mm; font-family: Consolas, "Courier New", monospace; font-size: 10pt; color: #555; }
.footer-num-center { position: absolute; bottom: 0; left: 0; right: 0; text-align: center; font-family: Consolas, "Courier New", monospace; font-size: 10pt; color: #555; }
h1 { font-size: 20pt; margin: 0 0 10pt; }
h2 { font-size: 13pt; margin: 0 0 6pt; }
.cards { display: flex; gap: 10mm; margin-top: 8pt; }
.card { flex: 1; border: 1px solid #cbd5e1; border-radius: 4pt; padding: 8pt 10pt; background: #f8fafc; }
.card .badge { font-size: 10pt; color: #334155; font-weight: bold; }
table.plain { width: 100%; border-collapse: collapse; margin-top: 8pt; }
table.plain th { text-align: left; border-bottom: 1.5px solid #334155; padding: 6pt 8pt; background: #f1f5f9; }
table.plain td { border-bottom: 1px solid #e2e8f0; padding: 6pt 8pt; vertical-align: top; }
.code-sample { font-family: Consolas, monospace; font-size: 10pt; background: #f1f5f9; padding: 6pt 8pt; }
</style>
</head>
<body>
<section class="slide">
  <div class="running-header">离线文档转换管线 -- 合成演示稿</div>
  <h1>核心架构与三项原则</h1>
  <div class="cards">
    <div class="card"><div class="badge">01</div><h2>单二进制部署</h2><p>无需 Python 与重型运行时，开箱即可离线转换文档。</p></div>
    <div class="card"><div class="badge">02</div><h2>统一语义中间层</h2><p>所有解析器输出 Document IR，再交由净化管道处理。</p></div>
    <div class="card"><div class="badge">03</div><h2>安全边界护栏</h2><p>强制魔数校验、解压上限与目录白名单控制。</p></div>
  </div>
  <div class="footer-num">1</div>
</section>
<section class="slide">
  <div class="running-header">离线文档转换管线 -- 合成演示稿</div>
  <h1>功能模块清单</h1>
  <table class="plain">
    <thead><tr><th style="width:12%;">序号</th><th style="width:24%;">模块名称</th><th style="width:30%;">输入输出</th><th style="width:34%;">备注说明</th></tr></thead>
    <tbody>
      <tr><td>1</td><td>格式嗅探器</td><td>字节流 -&gt; FormatKind</td><td>优先检查魔数，再结合扩展名兜底识别。</td></tr>
      <tr><td>2</td><td>中文排版净化</td><td>Document IR -&gt; IR</td><td>规范中英间距、破折号与中文标点。</td></tr>
      <tr><td>3</td><td>隐私脱敏扫描</td><td>文本 -&gt; 脱敏文本</td><td>单遍扫描邮箱、手机号与常见密钥特征，避免正则回溯导致性能抖动。</td></tr>
    </tbody>
  </table>
  <div class="footer-num-center">2 / 3</div>
</section>
<section class="slide">
  <div class="running-header">离线文档转换管线 -- 合成演示稿</div>
  <h1>命令行示例与验证</h1>
  <p>在日常工作中可直接调用命令行完成批量转换与统计：</p>
  <pre class="code-sample">markbrew report.pdf --clean-cn --redact --tokens</pre>
  <p>这是一个结尾验证段落。</p>
  <div class="footer-num">    3</div>
</section>
</body>
</html>""",
    }


def main() -> None:
    browser = find_browser()
    fixtures = build_fixtures()

    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        for filename, html in fixtures.items():
            html_path = tmp_dir / f"{filename}.html"
            pdf_path = FIXTURE_DIR / filename
            html_path.write_text(html, encoding="utf-8")

            cmd = [
                browser,
                "--headless=new",
                "--disable-gpu",
                "--no-sandbox",
                "--no-pdf-header-footer",
                f"--print-to-pdf={pdf_path}",
                html_path.as_uri(),
            ]
            result = subprocess.run(cmd, capture_output=True, text=True, check=False)
            if result.returncode != 0 or not pdf_path.is_file():
                raise RuntimeError(
                    f"Failed to render {filename}: rc={result.returncode}, stderr={result.stderr}"
                )
            print(f"generated {filename} ({pdf_path.stat().st_size} bytes)")

    corrupted = FIXTURE_DIR / "10_corrupted_truncated.pdf"
    corrupted.write_bytes(
        b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Truncated"
    )
    print(f"generated {corrupted.name} ({corrupted.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
