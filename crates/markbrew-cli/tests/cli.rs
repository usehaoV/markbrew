use std::io::Write;
use std::process::{Command, Stdio};

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_markbrew")
}

#[test]
fn cli_converts_html_via_stdin_with_pipeline_flags() {
    let html = "<h1>测试标题</h1><p>用Rust访问<a href=\"https://example.com\">文档</a>, 邮箱dev@example.com即可!</p>";
    let mut cmd = Command::new(bin_path());
    cmd.args(["-", "--strip-links", "--clean-cn", "--redact"]);
    if cfg!(feature = "tokens") {
        cmd.arg("--tokens");
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn markbrew");

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(html.as_bytes())
        .expect("write stdin");

    let output = child.wait_with_output().expect("wait markbrew");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("# 测试标题"));
    assert!(stdout.contains("用 Rust 访问文档，邮箱 [REDACTED:EMAIL] 即可！"));
    assert!(!stdout.contains("https://example.com"));
    assert!(stderr.contains("redacted 1 item(s)"));
    if cfg!(feature = "tokens") {
        assert!(stderr.contains("tokens="));
    }
}

fn pdf_fixture(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/pdf")
        .join(name)
}

#[test]
fn cli_converts_pdf_fixtures_and_enforces_exit_codes() {
    let mixed_pdf = pdf_fixture("03_cn_en_mixed.pdf");
    let scanned_pdf = pdf_fixture("09_scanned_image_only.pdf");
    let corrupted_pdf = pdf_fixture("10_corrupted_truncated.pdf");

    if !cfg!(feature = "pdf") {
        let output = Command::new(bin_path())
            .arg(&mixed_pdf)
            .output()
            .expect("run markbrew without pdf feature");
        assert_eq!(output.status.code(), Some(3));
        return;
    }

    // 1. 中英混排 PDF + 中文排版净化 + 脱敏联动
    let out_mixed = Command::new(bin_path())
        .args([
            mixed_pdf.to_str().expect("utf8 path"),
            "--clean-cn",
            "--redact",
        ])
        .output()
        .expect("run markbrew on mixed pdf");
    assert!(
        out_mixed.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_mixed.stderr)
    );
    let stdout = String::from_utf8_lossy(&out_mixed.stdout);
    assert!(stdout.contains("Rust 2024 文档管线性能报告"));
    assert!(stdout.contains("[REDACTED:EMAIL]"));
    assert!(stdout.contains("[REDACTED:PHONE]"));

    // 2. 外链剥离联动
    let links_pdf = pdf_fixture("07_links_and_lists.pdf");
    let out_stripped = Command::new(bin_path())
        .args([links_pdf.to_str().expect("utf8 path"), "--strip-links"])
        .output()
        .expect("run markbrew on links pdf");
    assert!(out_stripped.status.success());
    let stripped_stdout = String::from_utf8_lossy(&out_stripped.stdout);
    assert!(stripped_stdout.contains("官方协议文档"));
    assert!(!stripped_stdout.contains("https://example.org/spec"));

    // 3. 纯扫描无文本层 PDF 必须返回退出码 4 并提示 OCR
    let out_scan = Command::new(bin_path())
        .arg(&scanned_pdf)
        .output()
        .expect("run markbrew on scanned pdf");
    assert_eq!(out_scan.status.code(), Some(4));
    let scan_stderr = String::from_utf8_lossy(&out_scan.stderr);
    assert!(scan_stderr.contains("OCR"), "stderr: {scan_stderr}");

    // 4. 损坏截断 PDF 必须返回退出码 2
    let out_corrupt = Command::new(bin_path())
        .arg(&corrupted_pdf)
        .output()
        .expect("run markbrew on corrupted pdf");
    assert_eq!(out_corrupt.status.code(), Some(2));
}

#[test]
fn cli_returns_exit_code_1_for_spoofed_docx() {
    let dir = std::env::temp_dir().join("markbrew-cli-test");
    let _ = std::fs::create_dir_all(&dir);
    let docx_path = dir.join("fake.docx");
    std::fs::write(&docx_path, b"not a zip archive").expect("write fake docx");

    let output = Command::new(bin_path())
        .arg(&docx_path)
        .output()
        .expect("run markbrew");

    let _ = std::fs::remove_file(&docx_path);
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn cli_converts_pptx_file_with_clean_cn_and_redact() {
    use std::io::Cursor;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    let pres_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst>
</p:presentation>"#;
    let pres_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
    let slide1_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree>
    <p:sp>
      <p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr>
      <p:txBody><a:p><a:r><a:t>发布计划</a:t></a:r></a:p></p:txBody>
    </p:sp>
    <p:sp>
      <p:nvSpPr><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr>
      <p:txBody><a:p><a:r><a:t>用Rust发布, 联系dev@example.com即可!</a:t></a:r></a:p></p:txBody>
    </p:sp>
  </p:spTree></p:cSld>
</p:sld>"#
        .as_bytes();

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in [
            ("ppt/presentation.xml", pres_xml.as_slice()),
            ("ppt/_rels/presentation.xml.rels", pres_rels.as_slice()),
            ("ppt/slides/slide1.xml", slide1_xml),
        ] {
            writer.start_file(name, opts).expect("start entry");
            writer.write_all(data).expect("write entry");
        }
        writer.finish().expect("finish zip");
    }

    let dir = std::env::temp_dir().join("markbrew-cli-test");
    let _ = std::fs::create_dir_all(&dir);
    let pptx_path = dir.join("deck.pptx");
    std::fs::write(&pptx_path, cursor.into_inner()).expect("write temp pptx");

    let output = Command::new(bin_path())
        .args([
            pptx_path.to_str().expect("utf8 path"),
            "--clean-cn",
            "--redact",
        ])
        .output()
        .expect("run markbrew on pptx");

    let _ = std::fs::remove_file(&pptx_path);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("## Slide 1: 发布计划"));
    assert!(stdout.contains("用 Rust 发布，联系 [REDACTED:EMAIL] 即可！"));
}

fn temp_test_dir(case_name: &str) -> std::path::PathBuf {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.tmp/tests")
        .join(case_name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

#[test]
fn cli_outputs_json_and_jsonl_with_semantic_chunking() {
    let html = concat!(
        "<h1>总览</h1>",
        "<h2>架构设计</h2>",
        "<p>第一段说明 markbrew 在纯离线环境下执行文档解析、语义清洗与结构化切块。</p>",
        "<p>第二段补充代码块与表格保护机制，避免检索阶段出现残缺上下文。</p>",
        "<h2>性能指标</h2>",
        "<p>第三段描述批处理吞吐与单二进制冷启动目标。</p>"
    );

    // 1. JSON + 语义切块 + overlap
    let mut child = Command::new(bin_path())
        .args([
            "-",
            "--format",
            "json",
            "--chunk-tokens",
            "60",
            "--chunk-overlap",
            "15",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn markbrew json");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(html.as_bytes())
        .expect("write html");
    let out_json = child.wait_with_output().expect("wait markbrew json");
    assert!(
        out_json.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_json.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&out_json.stdout).expect("valid json stdout");
    assert_eq!(parsed["meta"]["format"], "HTML");
    assert!(
        parsed["markdown"]
            .as_str()
            .is_some_and(|m| m.contains("# 总览"))
    );
    let chunks = parsed["chunks"].as_array().expect("chunks array");
    assert!(
        chunks.len() >= 2,
        "expected >= 2 chunks, got {}",
        chunks.len()
    );
    assert_eq!(chunks[0]["heading_path"][0], "总览");
    assert_eq!(chunks[0]["heading_path"][1], "架构设计");

    // 2. JSONL + 语义切块
    let mut child_jsonl = Command::new(bin_path())
        .args(["-", "--format", "jsonl", "--chunk-tokens", "60"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn markbrew jsonl");
    child_jsonl
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(html.as_bytes())
        .expect("write html");
    let out_jsonl = child_jsonl.wait_with_output().expect("wait markbrew jsonl");
    assert!(
        out_jsonl.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_jsonl.stderr)
    );
    let stdout_jsonl = String::from_utf8_lossy(&out_jsonl.stdout);
    let lines: Vec<&str> = stdout_jsonl.lines().collect();
    assert!(lines.len() >= 2);
    for (idx, line) in lines.iter().enumerate() {
        let item: serde_json::Value = serde_json::from_str(line).expect("valid jsonl line");
        assert_eq!(item["chunk_index"], idx);
        assert_eq!(item["chunk_count"], lines.len());
        assert_eq!(item["format"], "HTML");
    }

    // 3. 非法 overlap >= chunk_tokens 必须返回退出码 2
    let bad = Command::new(bin_path())
        .args(["-", "--chunk-tokens", "40", "--chunk-overlap", "40"])
        .output()
        .expect("run invalid overlap");
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn cli_batch_directory_mirrors_structure_honors_gitignore_and_glob() {
    let root = temp_test_dir("batch-mirror");
    let input_dir = root.join("src");
    let out_dir = root.join("out");
    let glob_out_dir = root.join("out-glob");

    std::fs::create_dir_all(input_dir.join("docs")).expect("mkdir docs");
    std::fs::create_dir_all(input_dir.join("notes")).expect("mkdir notes");
    std::fs::create_dir_all(input_dir.join("ignored")).expect("mkdir ignored");
    std::fs::create_dir_all(input_dir.join("same")).expect("mkdir same");

    std::fs::write(input_dir.join(".gitignore"), "ignored/\n").expect("write gitignore");
    std::fs::write(
        input_dir.join("docs/guide.html"),
        "<h1>指南</h1><p>用Rust写文档, 极快!</p>",
    )
    .expect("write guide.html");
    std::fs::write(input_dir.join("notes/data.csv"), "name,score\nalpha,98\n")
        .expect("write data.csv");
    std::fs::write(input_dir.join("ignored/secret.txt"), "should be ignored")
        .expect("write ignored");
    std::fs::write(input_dir.join("raw.bin"), [0u8, 1, 2, 3]).expect("write raw.bin");
    std::fs::write(input_dir.join("same/item.txt"), "来自文本文件").expect("write item.txt");
    std::fs::write(input_dir.join("same/item.html"), "<p>来自网页文件</p>")
        .expect("write item.html");

    // 1. 直接传目录但不指定 --output-dir 且非 jsonl 必须被安全护栏拦截（退出码 2）
    let rejected = Command::new(bin_path())
        .arg(&input_dir)
        .output()
        .expect("run dir without output-dir");
    assert_eq!(rejected.status.code(), Some(2));

    // 2. 镜像目录落盘 + 遵循 .gitignore + 同名防覆盖冲突重命名 + 跳过不支持扩展名
    let mirror = Command::new(bin_path())
        .args([
            input_dir.to_str().expect("utf8 input"),
            "--output-dir",
            out_dir.to_str().expect("utf8 out"),
            "--clean-cn",
        ])
        .output()
        .expect("run batch mirror");
    assert!(
        mirror.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&mirror.stderr)
    );
    let mirror_stderr = String::from_utf8_lossy(&mirror.stderr);
    assert!(
        mirror_stderr.contains("converted=4"),
        "stderr: {mirror_stderr}"
    );
    assert!(
        mirror_stderr.contains("skipped=1"),
        "stderr: {mirror_stderr}"
    );

    let guide_md = std::fs::read_to_string(out_dir.join("docs/guide.md")).expect("read guide.md");
    assert!(
        guide_md.contains("用 Rust 写文档，极快！"),
        "actual: {guide_md}"
    );
    let data_md = std::fs::read_to_string(out_dir.join("notes/data.md")).expect("read data.md");
    assert!(data_md.contains("| name | score |"));
    assert!(!out_dir.join("ignored/secret.md").exists());
    assert!(out_dir.join("same/item.txt.md").exists());
    assert!(out_dir.join("same/item.html.md").exists());

    // 3. --glob 过滤仅处理 docs/**
    let globbed = Command::new(bin_path())
        .args([
            input_dir.to_str().expect("utf8 input"),
            "--output-dir",
            glob_out_dir.to_str().expect("utf8 glob out"),
            "--glob",
            "docs/**",
        ])
        .output()
        .expect("run batch glob");
    assert!(
        globbed.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&globbed.stderr)
    );
    assert!(glob_out_dir.join("docs/guide.md").exists());
    assert!(!glob_out_dir.join("notes/data.md").exists());

    // 通过后自动清理本次新建临时测试目录
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cli_batch_directory_streams_jsonl_and_enforces_fault_tolerance() {
    let root = temp_test_dir("batch-jsonl");
    let healthy_dir = root.join("healthy");
    let mixed_dir = root.join("mixed");
    std::fs::create_dir_all(&healthy_dir).expect("mkdir healthy");
    std::fs::create_dir_all(&mixed_dir).expect("mkdir mixed");

    std::fs::write(
        healthy_dir.join("a.html"),
        "<h1>第一篇</h1><p>正常文档内容。</p>",
    )
    .expect("write a.html");
    std::fs::write(healthy_dir.join("b.txt"), "第二篇纯文本内容。").expect("write b.txt");

    // 1. 纯健康目录流式输出 JSONL 至 stdout（退出码 0，确定性排序且 source 为干净相对路径）
    let ok_stream = Command::new(bin_path())
        .args([
            healthy_dir.to_str().expect("utf8 healthy"),
            "--format",
            "jsonl",
            "--chunk-tokens",
            "80",
        ])
        .output()
        .expect("run healthy jsonl batch");
    assert!(
        ok_stream.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ok_stream.stderr)
    );
    let ok_stdout = String::from_utf8_lossy(&ok_stream.stdout);
    let ok_lines: Vec<serde_json::Value> = ok_stdout
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid jsonl line"))
        .collect();
    assert_eq!(ok_lines.len(), 2);
    assert_eq!(ok_lines[0]["source"], "a.html");
    assert_eq!(ok_lines[1]["source"], "b.txt");

    // 2. 含损坏文件目录：默认容错仍输出其余成功项，最终返回退出码 1
    std::fs::write(mixed_dir.join("01_ok.txt"), "健康文件一").expect("write 01_ok");
    std::fs::write(mixed_dir.join("02_bad.docx"), b"not a valid zip").expect("write 02_bad");
    std::fs::write(mixed_dir.join("03_ok.txt"), "健康文件二").expect("write 03_ok");

    let tolerant = Command::new(bin_path())
        .args([mixed_dir.to_str().expect("utf8 mixed"), "--format", "jsonl"])
        .output()
        .expect("run tolerant batch");
    assert_eq!(tolerant.status.code(), Some(1));
    let tol_stdout = String::from_utf8_lossy(&tolerant.stdout);
    let tol_stderr = String::from_utf8_lossy(&tolerant.stderr);
    assert_eq!(tol_stdout.lines().count(), 2);
    assert!(tol_stderr.contains("converted=2"), "stderr: {tol_stderr}");
    assert!(tol_stderr.contains("failed=1"), "stderr: {tol_stderr}");

    // 3. --fail-fast 立即中止并返回非 0
    let fast_fail = Command::new(bin_path())
        .args([
            mixed_dir.to_str().expect("utf8 mixed"),
            "--format",
            "jsonl",
            "--fail-fast",
        ])
        .output()
        .expect("run fail-fast batch");
    assert!(!fast_fail.status.success());

    // 通过后自动清理本次新建临时测试目录
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cli_supports_frontmatter_and_pdf_pages_selection() {
    let html =
        "<html><head><title>季度报告</title></head><body><h1>正文</h1><p>Hello</p></body></html>";

    // 1. 默认不输出 frontmatter，显式 --frontmatter 输出 YAML 头与 sha256
    let mut child_default = Command::new(bin_path())
        .args(["-", "--from", "html"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn html default");
    child_default
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(html.as_bytes())
        .expect("write html");
    let out_default = child_default.wait_with_output().expect("wait html default");
    assert!(out_default.status.success());
    assert!(
        !String::from_utf8_lossy(&out_default.stdout).starts_with("---\n"),
        "default markdown must omit frontmatter"
    );

    let mut child_fm = Command::new(bin_path())
        .args(["-", "--from", "html", "--frontmatter"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn html frontmatter");
    child_fm
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(html.as_bytes())
        .expect("write html");
    let out_fm = child_fm.wait_with_output().expect("wait html frontmatter");
    assert!(out_fm.status.success());
    let fm_stdout = String::from_utf8_lossy(&out_fm.stdout);
    assert!(fm_stdout.starts_with("---\n"));
    assert!(fm_stdout.contains("title: \"季度报告\""));
    assert!(fm_stdout.contains("sha256: \""));

    // 2. 非法 --pages 返回退出码 2
    let mut bad_pages = Command::new(bin_path())
        .args(["-", "--from", "html", "--pages", "5-2"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn bad pages");
    bad_pages
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"<p>x</p>")
        .expect("write html");
    let bad_out = bad_pages.wait_with_output().expect("wait bad pages");
    assert_eq!(bad_out.status.code(), Some(2));

    // 3. PDF --pages 按页提取（仅默认启用 pdf feature 时验证）
    #[cfg(feature = "pdf")]
    {
        let pdf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/pdf/08_multipage_long.pdf");
        let out_pdf = Command::new(bin_path())
            .args([
                pdf_path.to_str().expect("utf8 pdf path"),
                "--pages",
                "1,12",
                "--frontmatter",
            ])
            .output()
            .expect("run pdf pages");
        assert!(
            out_pdf.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out_pdf.stderr)
        );
        let stdout = String::from_utf8_lossy(&out_pdf.stdout);
        assert!(stdout.contains("page_count: 12"));
        assert!(stdout.contains("PAGE_MARKER_01"));
        assert!(stdout.contains("PAGE_MARKER_12"));
        assert!(!stdout.contains("PAGE_MARKER_05"));
    }
}

#[test]
fn cli_converts_office_and_text_fixtures() {
    let dir =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/docs");

    // 1. DOCX：元数据 frontmatter + 中文排版 + 脱敏 + 外链剥离 + 表格
    let docx_out = Command::new(bin_path())
        .args([
            dir.join("sample.docx").to_str().expect("utf8 path"),
            "--frontmatter",
            "--strip-links",
            "--clean-cn",
            "--redact",
        ])
        .output()
        .expect("run markbrew on sample.docx");
    assert!(
        docx_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&docx_out.stderr)
    );
    let docx_stdout = String::from_utf8_lossy(&docx_out.stdout);
    assert!(docx_stdout.contains("title: \"产品说明文档\""));
    assert!(docx_stdout.contains("author: \"markbrew-fixture\""));
    assert!(docx_stdout.contains("# 离线转换说明"));
    assert!(docx_stdout.contains("[REDACTED:EMAIL]"));
    assert!(!docx_stdout.contains("https://example.org/docs"));
    assert!(docx_stdout.contains("| DOCX | 已支持 |"));

    // 2. XLSX：工作表分节与表格提取
    let xlsx_out = Command::new(bin_path())
        .args([
            dir.join("sample.xlsx").to_str().expect("utf8 path"),
            "--frontmatter",
        ])
        .output()
        .expect("run markbrew on sample.xlsx");
    assert!(xlsx_out.status.success());
    let xlsx_stdout = String::from_utf8_lossy(&xlsx_out.stdout);
    assert!(xlsx_stdout.contains("title: \"指标汇总表\""));
    assert!(xlsx_stdout.contains("汇总"));
    assert!(xlsx_stdout.contains("| parsers | 7 |"));

    // 3. PPTX：标题、正文、备注与元数据
    let pptx_out = Command::new(bin_path())
        .args([
            dir.join("sample.pptx").to_str().expect("utf8 path"),
            "--frontmatter",
            "--clean-cn",
        ])
        .output()
        .expect("run markbrew on sample.pptx");
    assert!(pptx_out.status.success());
    let pptx_stdout = String::from_utf8_lossy(&pptx_out.stdout);
    assert!(pptx_stdout.contains("title: \"架构演示稿\""));
    assert!(pptx_stdout.contains("核心管线设计"));
    assert!(pptx_stdout.contains("纯 Rust 单二进制离线转换"));
    assert!(pptx_stdout.contains("强调零 Python 依赖"));

    // 4. HTML：元数据 + 链接剥离 + 脱敏
    let html_out = Command::new(bin_path())
        .args([
            dir.join("sample.html").to_str().expect("utf8 path"),
            "--frontmatter",
            "--strip-links",
            "--clean-cn",
            "--redact",
        ])
        .output()
        .expect("run markbrew on sample.html");
    assert!(html_out.status.success());
    let html_stdout = String::from_utf8_lossy(&html_out.stdout);
    assert!(html_stdout.contains("title: \"网页样本\""));
    assert!(html_stdout.contains("author: \"markbrew-fixture\""));
    assert!(html_stdout.contains("[REDACTED:EMAIL]"));
    assert!(!html_stdout.contains("https://example.org/guide"));

    // 5. CSV：表格输出
    let csv_out = Command::new(bin_path())
        .arg(dir.join("sample.csv"))
        .output()
        .expect("run markbrew on sample.csv");
    assert!(csv_out.status.success());
    let csv_stdout = String::from_utf8_lossy(&csv_out.stdout);
    assert!(csv_stdout.contains("| docx | true | default |"));

    // 6. GBK 文本：自动编码检测无乱码
    let gbk_out = Command::new(bin_path())
        .arg(dir.join("sample_gbk.txt"))
        .output()
        .expect("run markbrew on sample_gbk.txt");
    assert!(
        gbk_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&gbk_out.stderr)
    );
    let gbk_stdout = String::from_utf8_lossy(&gbk_out.stdout);
    assert!(gbk_stdout.contains("GBK中文测试：离线转换工具正常运行。"));

    // 7. JSON：对象展开 + 数组表格 + 列表
    let json_out = Command::new(bin_path())
        .args([
            dir.join("sample.json").to_str().expect("utf8 path"),
            "--frontmatter",
            "--clean-cn",
        ])
        .output()
        .expect("run markbrew on sample.json");
    assert!(
        json_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let json_stdout = String::from_utf8_lossy(&json_out.stdout);
    assert!(json_stdout.contains("format: JSON"));
    assert!(json_stdout.contains("## modules"));
    assert!(json_stdout.contains("| name | role |"));
    assert!(json_stdout.contains("| core | parser |"));
    assert!(json_stdout.contains("- rust"));

    // 8. XML：剥离注释与声明 + 脱敏 + 保真代码块
    let xml_out = Command::new(bin_path())
        .args([
            dir.join("sample.xml").to_str().expect("utf8 path"),
            "--frontmatter",
            "--redact",
            "--clean-cn",
        ])
        .output()
        .expect("run markbrew on sample.xml");
    assert!(
        xml_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&xml_out.stderr)
    );
    let xml_stdout = String::from_utf8_lossy(&xml_out.stdout);
    assert!(xml_stdout.contains("format: XML"));
    assert!(xml_stdout.contains("```xml"));
    assert!(!xml_stdout.contains("synthetic fixture comment"));
    assert!(!xml_stdout.contains("<?xml"));
    assert!(xml_stdout.contains("[REDACTED:EMAIL]"));
    assert!(xml_stdout.contains("<flag enabled=\"true\" />"));

    // 9. EPUB：按 OPF spine 顺序解析、元数据与章节分节
    let epub_out = Command::new(bin_path())
        .args([
            dir.join("sample.epub").to_str().expect("utf8 path"),
            "--frontmatter",
            "--redact",
        ])
        .output()
        .expect("run markbrew on sample.epub");
    assert!(
        epub_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&epub_out.stderr)
    );
    let epub_stdout = String::from_utf8_lossy(&epub_out.stdout);
    assert!(epub_stdout.contains("format: EPUB"));
    assert!(epub_stdout.contains("title: \"电子书样本\""));
    assert!(epub_stdout.contains("author: \"markbrew-fixture\""));
    assert!(epub_stdout.contains("[REDACTED:EMAIL]"));
    let pos_ch1 = epub_stdout
        .find("纯 Rust 离线解析电子书")
        .expect("ch1 body");
    let pos_ch2 = epub_stdout.find("获取帮助").expect("ch2 body");
    assert!(pos_ch1 < pos_ch2);

    // 10. ODT：元数据、标题、外链剥离、列表与表格
    let odt_out = Command::new(bin_path())
        .args([
            dir.join("sample.odt").to_str().expect("utf8 path"),
            "--frontmatter",
            "--strip-links",
        ])
        .output()
        .expect("run markbrew on sample.odt");
    assert!(
        odt_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&odt_out.stderr)
    );
    let odt_stdout = String::from_utf8_lossy(&odt_out.stdout);
    assert!(odt_stdout.contains("format: ODT"));
    assert!(odt_stdout.contains("title: \"开放文档样本\""));
    assert!(odt_stdout.contains("author: \"markbrew-fixture\""));
    assert!(odt_stdout.contains("# ODT 说明"));
    assert!(odt_stdout.contains("手册链接"));
    assert!(!odt_stdout.contains("https://example.org/odt"));
    assert!(odt_stdout.contains("- 离线解析"));
    assert!(odt_stdout.contains("| ODT | 通过 |"));

    // 11. EML：邮件头解码、优先纯文本正文、脱敏与附件清单
    let eml_out = Command::new(bin_path())
        .args([
            dir.join("sample.eml").to_str().expect("utf8 path"),
            "--frontmatter",
            "--redact",
        ])
        .output()
        .expect("run markbrew on sample.eml");
    assert!(
        eml_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&eml_out.stderr)
    );
    let eml_stdout = String::from_utf8_lossy(&eml_out.stdout);
    assert!(eml_stdout.contains("format: EML"));
    assert!(eml_stdout.contains("title: \"Markbrew 邮件样本\""));
    assert!(eml_stdout.contains("author: \"markbrew-fixture <sender@example.com>\""));
    assert!(eml_stdout.contains("这是一封合成测试邮件"));
    assert!(eml_stdout.contains("[REDACTED:EMAIL]"));
    assert!(!eml_stdout.contains("HTML alternative should not override plain text"));
    assert!(eml_stdout.contains("## Attachments"));
    assert!(eml_stdout.contains("summary.pdf (application/pdf, 9 B)"));

    // 12. RTF：info 元数据、GBK 十六进制与 \uN 负数解码、噪音组跳过与脱敏
    let rtf_out = Command::new(bin_path())
        .args([
            dir.join("sample.rtf").to_str().expect("utf8 path"),
            "--frontmatter",
            "--redact",
        ])
        .output()
        .expect("run markbrew on sample.rtf");
    assert!(
        rtf_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&rtf_out.stderr)
    );
    let rtf_stdout = String::from_utf8_lossy(&rtf_out.stdout);
    assert!(rtf_stdout.contains("format: RTF"));
    assert!(rtf_stdout.contains("title: \"RTF 样本\""));
    assert!(rtf_stdout.contains("author: \"markbrew-fixture\""));
    assert!(rtf_stdout.contains("Markbrew RTF"));
    assert!(rtf_stdout.contains("中文测试"));
    assert!(rtf_stdout.contains("[REDACTED:EMAIL]"));
    assert!(!rtf_stdout.contains("SimSun"));
    assert!(!rtf_stdout.contains("IgnoreGen"));
}
