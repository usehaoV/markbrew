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

    // 4. --chunk-context 单独使用（无 --chunk-tokens / --preset rag）必须返回退出码 2
    let bad_ctx = Command::new(bin_path())
        .args(["-", "--chunk-context"])
        .output()
        .expect("run chunk-context without chunk-tokens");
    assert_eq!(bad_ctx.status.code(), Some(2));

    // 5. JSONL + --chunk-context 注入标题面包屑并输出前后链与字符偏移（schema_version = 1）
    let mut child_ctx = Command::new(bin_path())
        .args([
            "-",
            "--format",
            "jsonl",
            "--chunk-tokens",
            "60",
            "--chunk-context",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn markbrew jsonl context");
    child_ctx
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(html.as_bytes())
        .expect("write html");
    let out_ctx = child_ctx
        .wait_with_output()
        .expect("wait markbrew jsonl ctx");
    assert!(
        out_ctx.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_ctx.stderr)
    );
    let ctx_lines: Vec<serde_json::Value> = String::from_utf8_lossy(&out_ctx.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid jsonl line"))
        .collect();
    assert!(ctx_lines.len() >= 2);
    assert_eq!(ctx_lines[0]["schema_version"], 1);
    assert!(ctx_lines[0].get("prev_chunk_id").is_none());
    assert_eq!(ctx_lines[0]["next_chunk_id"], ctx_lines[1]["chunk_id"]);
    assert_eq!(ctx_lines[1]["prev_chunk_id"], ctx_lines[0]["chunk_id"]);
    assert!(ctx_lines[0]["char_start"].as_u64().is_some());
    assert!(ctx_lines[0]["char_end"].as_u64() > ctx_lines[0]["char_start"].as_u64());
    assert!(
        ctx_lines[0]["content"]
            .as_str()
            .is_some_and(|c| c.starts_with("[上下文：总览 > 架构设计]\n\n"))
    );

    // 6. --preset rag 默认不自动注入上下文头；显式叠加 --chunk-context 时生效
    let mut child_rag = Command::new(bin_path())
        .args(["-", "--format", "jsonl", "--preset", "rag"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn markbrew rag");
    child_rag
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(html.as_bytes())
        .expect("write html");
    let out_rag = child_rag.wait_with_output().expect("wait markbrew rag");
    assert!(out_rag.status.success());
    let rag_first: serde_json::Value = serde_json::from_str(
        String::from_utf8_lossy(&out_rag.stdout)
            .lines()
            .next()
            .expect("line"),
    )
    .expect("valid jsonl");
    assert!(
        !rag_first["content"]
            .as_str()
            .unwrap_or_default()
            .contains("[上下文："),
        "rag preset must keep chunk-context off by default"
    );

    let mut child_rag_ctx = Command::new(bin_path())
        .args([
            "-",
            "--format",
            "jsonl",
            "--preset",
            "rag",
            "--chunk-context",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn markbrew rag ctx");
    child_rag_ctx
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(html.as_bytes())
        .expect("write html");
    let out_rag_ctx = child_rag_ctx
        .wait_with_output()
        .expect("wait markbrew rag ctx");
    assert!(out_rag_ctx.status.success());
    let rag_ctx_first: serde_json::Value = serde_json::from_str(
        String::from_utf8_lossy(&out_rag_ctx.stdout)
            .lines()
            .next()
            .expect("line"),
    )
    .expect("valid jsonl");
    assert!(
        rag_ctx_first["content"]
            .as_str()
            .unwrap_or_default()
            .starts_with("[上下文：")
    );

    // 7. --chunk-parent-tokens 单独使用或 <= --chunk-tokens 返回退出码 2
    let bad_parent_only = Command::new(bin_path())
        .args(["-", "--chunk-parent-tokens", "120"])
        .output()
        .expect("run chunk-parent-tokens without chunk-tokens");
    assert_eq!(bad_parent_only.status.code(), Some(2));

    let bad_parent_le = Command::new(bin_path())
        .args(["-", "--chunk-tokens", "40", "--chunk-parent-tokens", "40"])
        .output()
        .expect("run chunk-parent-tokens <= chunk-tokens");
    assert_eq!(bad_parent_le.status.code(), Some(2));

    // 8. JSONL 父子块输出：保持 schema_version = 1，含 chunk_level / parent_chunk_id 与同层导航链
    let long_html = format!(
        "<h1>总览</h1><p>{}</p><h2>明细</h2><p>{}</p>",
        "第一段用于验证父子块切分与同层导航链。".repeat(8),
        "第二段用于验证子块引用父块哈希标识。".repeat(8),
    );
    let mut child_pc = Command::new(bin_path())
        .args([
            "-",
            "--format",
            "jsonl",
            "--from",
            "html",
            "--chunk-tokens",
            "50",
            "--chunk-parent-tokens",
            "160",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn markbrew parent-child");
    child_pc
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(long_html.as_bytes())
        .expect("write long_html");
    let out_pc = child_pc.wait_with_output().expect("wait parent-child");
    assert!(
        out_pc.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_pc.stderr)
    );
    let pc_lines: Vec<serde_json::Value> = String::from_utf8_lossy(&out_pc.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid jsonl"))
        .collect();
    let parents: Vec<&serde_json::Value> = pc_lines
        .iter()
        .filter(|v| v["chunk_level"] == "parent")
        .collect();
    let children: Vec<&serde_json::Value> = pc_lines
        .iter()
        .filter(|v| v["chunk_level"] == "child")
        .collect();
    assert!(parents.len() >= 2);
    assert!(children.len() > parents.len());
    assert_eq!(pc_lines[0]["schema_version"], 1);
    assert_eq!(parents[0]["next_chunk_id"], parents[1]["chunk_id"]);
    assert_eq!(children[0]["parent_chunk_id"], parents[0]["chunk_id"]);
    assert_eq!(children[0]["next_chunk_id"], children[1]["chunk_id"]);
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
    assert!(rtf_stdout.contains("Markbrew RTF 离线测试"));
    assert!(!rtf_stdout.contains('\t'));
    assert!(rtf_stdout.contains("中文测试"));
    assert!(rtf_stdout.contains("[REDACTED:EMAIL]"));
    assert!(!rtf_stdout.contains("SimSun"));
    assert!(!rtf_stdout.contains("IgnoreGen"));

    // 13. IPYNB：保留 Markdown / 代码 / 精简输出、跳过 base64 图片提示并剥离 traceback ANSI
    let ipynb_out = Command::new(bin_path())
        .args([
            dir.join("sample.ipynb").to_str().expect("utf8 path"),
            "--frontmatter",
            "--redact",
        ])
        .output()
        .expect("run markbrew on sample.ipynb");
    assert!(
        ipynb_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ipynb_out.stderr)
    );
    let ipynb_stdout = String::from_utf8_lossy(&ipynb_out.stdout);
    assert!(ipynb_stdout.contains("format: IPYNB"));
    assert!(ipynb_stdout.contains("title: \"Markbrew Demo Notebook\""));
    assert!(ipynb_stdout.contains("# Markbrew Notebook 样本"));
    assert!(ipynb_stdout.contains("In [1]:"));
    assert!(ipynb_stdout.contains("```python"));
    assert!(ipynb_stdout.contains("<Figure size 640x480 with 1 Axes>"));
    assert!(!ipynb_stdout.contains("iVBORw0KGgo"));
    assert!(ipynb_stdout.contains("已跳过 1 个图片"));
    assert!(ipynb_stdout.contains("ValueError: bad input"));
    assert!(!ipynb_stdout.contains('\x1b'));
    assert!(ipynb_stdout.contains("[REDACTED:EMAIL]"));

    // 14. YAML：保真规范化并保留 yaml 围栏
    let yaml_out = Command::new(bin_path())
        .args([
            dir.join("sample.yaml").to_str().expect("utf8 path"),
            "--frontmatter",
            "--redact",
        ])
        .output()
        .expect("run markbrew on sample.yaml");
    assert!(
        yaml_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&yaml_out.stderr)
    );
    let yaml_stdout = String::from_utf8_lossy(&yaml_out.stdout);
    assert!(yaml_stdout.contains("format: YAML"));
    assert!(yaml_stdout.contains("```yaml"));
    assert!(yaml_stdout.contains("name: markbrew\n"));
    assert!(yaml_stdout.contains("[REDACTED:EMAIL]"));

    // 15. TOML：保真规范化、多行字符串内方括号不误报
    let toml_out = Command::new(bin_path())
        .args([
            dir.join("sample.toml").to_str().expect("utf8 path"),
            "--frontmatter",
            "--redact",
        ])
        .output()
        .expect("run markbrew on sample.toml");
    assert!(
        toml_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&toml_out.stderr)
    );
    let toml_stdout = String::from_utf8_lossy(&toml_out.stdout);
    assert!(toml_stdout.contains("format: TOML"));
    assert!(toml_stdout.contains("```toml"));
    assert!(toml_stdout.contains("[package]\nname = \"markbrew\""));
    assert!(toml_stdout.contains("[REDACTED:EMAIL]"));
    assert!(!String::from_utf8_lossy(&toml_out.stderr).contains("未闭合"));

    // 16. LOG：去 ANSI、折叠连续重复行、保留脱敏能力
    let log_out = Command::new(bin_path())
        .args([
            dir.join("sample.log").to_str().expect("utf8 path"),
            "--frontmatter",
            "--redact",
        ])
        .output()
        .expect("run markbrew on sample.log");
    assert!(
        log_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&log_out.stderr)
    );
    let log_stdout = String::from_utf8_lossy(&log_out.stdout);
    assert!(log_stdout.contains("format: LOG"));
    assert!(log_stdout.contains("```log"));
    assert!(!log_stdout.contains('\x1b'));
    assert!(log_stdout.contains("[... repeated 2 more times]"));
    assert!(log_stdout.contains("INFO done"));
    assert!(log_stdout.contains("[REDACTED:EMAIL]"));
}

#[test]
fn cli_generates_shell_completions_for_supported_shells() {
    for shell in ["bash", "elvish", "fish", "powershell", "zsh"] {
        let out = Command::new(bin_path())
            .args(["completions", shell])
            .output()
            .expect("run markbrew completions");
        assert!(
            out.status.success(),
            "shell={shell} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("markbrew"),
            "shell={shell} missing bin name"
        );
    }
}

#[test]
fn cli_applies_presets_with_additive_flags_and_chunk_override() {
    let html = "<h1>标题</h1><p>用Rust访问<a href=\"https://example.com\">文档</a>, 邮箱dev@example.com即可!</p>";

    // 1. llm 预设：剥离外链 + 中文净化（不脱敏、不加 frontmatter）
    let mut llm_child = Command::new(bin_path())
        .args(["-", "--preset", "llm"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn llm preset");
    llm_child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(html.as_bytes())
        .expect("write");
    let llm_out = llm_child.wait_with_output().expect("wait llm");
    assert!(llm_out.status.success());
    let llm_stdout = String::from_utf8_lossy(&llm_out.stdout);
    assert!(llm_stdout.contains("用 Rust 访问文档，邮箱 dev@example.com 即可！"));
    assert!(!llm_stdout.contains("https://example.com"));
    assert!(!llm_stdout.starts_with("---\n"));

    // 2. safe 预设：在 llm 基础上自动脱敏
    let mut safe_child = Command::new(bin_path())
        .args(["-", "--preset", "safe"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn safe preset");
    safe_child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(html.as_bytes())
        .expect("write");
    let safe_out = safe_child.wait_with_output().expect("wait safe");
    assert!(safe_out.status.success());
    let safe_stdout = String::from_utf8_lossy(&safe_out.stdout);
    assert!(safe_stdout.contains("[REDACTED:EMAIL]"));

    // 3. rag 预设：启用 frontmatter + 默认 512/64 切块；覆盖 `--chunk-tokens 32` 不触发 64>=32 冲突
    let mut rag_child = Command::new(bin_path())
        .args(["-", "--preset", "rag", "--format", "json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rag preset");
    rag_child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(html.as_bytes())
        .expect("write");
    let rag_out = rag_child.wait_with_output().expect("wait rag");
    assert!(
        rag_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&rag_out.stderr)
    );
    let rag_stderr = String::from_utf8_lossy(&rag_out.stderr);
    assert!(rag_stderr.contains("max=512 overlap=64"));
    let rag_json: serde_json::Value = serde_json::from_slice(&rag_out.stdout).expect("valid json");
    assert!(rag_json["chunks"].is_array());

    let mut rag_small_child = Command::new(bin_path())
        .args(["-", "--preset", "rag", "--chunk-tokens", "32", "--redact"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rag override");
    rag_small_child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(html.as_bytes())
        .expect("write");
    let rag_small_out = rag_small_child.wait_with_output().expect("wait rag small");
    assert!(
        rag_small_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&rag_small_out.stderr)
    );
    assert!(String::from_utf8_lossy(&rag_small_out.stderr).contains("max=32 overlap=0"));
    assert!(String::from_utf8_lossy(&rag_small_out.stdout).starts_with("---\n"));
    assert!(String::from_utf8_lossy(&rag_small_out.stdout).contains("[REDACTED:EMAIL]"));
}

#[test]
fn cli_inspect_handles_light_deep_json_and_error_guards() {
    let docs_dir =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/docs");

    // 1. 轻量检查 DOCX（文本输出）
    let docx_out = Command::new(bin_path())
        .args([
            "inspect",
            docs_dir.join("sample.docx").to_str().expect("utf8 path"),
        ])
        .output()
        .expect("run inspect on docx");
    assert!(
        docx_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&docx_out.stderr)
    );
    let docx_stdout = String::from_utf8_lossy(&docx_out.stdout);
    assert!(docx_stdout.contains("format: DOCX"));
    assert!(docx_stdout.contains("supported: true"));
    assert!(docx_stdout.contains("zip: entries="));

    // 2. stdin --deep --redact --format json（不回显敏感原文）
    let md = "# 主标题\n\n联系邮箱 dev@example.com。\n\n## 次级标题\n";
    let mut deep_child = Command::new(bin_path())
        .args(["inspect", "-", "--deep", "--redact", "--format", "json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn inspect deep");
    deep_child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(md.as_bytes())
        .expect("write");
    let deep_out = deep_child.wait_with_output().expect("wait inspect deep");
    assert!(
        deep_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&deep_out.stderr)
    );
    let deep_raw = String::from_utf8_lossy(&deep_out.stdout);
    assert!(!deep_raw.contains("dev@example.com"));
    let deep_json: serde_json::Value = serde_json::from_str(&deep_raw).expect("valid inspect json");
    assert_eq!(deep_json["supported"], true);
    assert_eq!(
        deep_json["deep"]["outline"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(deep_json["deep"]["redaction"]["total_redactions"], 1);
    if cfg!(feature = "tokens") {
        assert!(
            deep_json["deep"]["tokens"]["token_count"]
                .as_u64()
                .unwrap_or(0)
                > 0
        );
    } else {
        assert!(deep_json["deep"].get("tokens").is_none());
    }

    // 3. 参数与目录护栏（退出码 2）
    let bad_redact = Command::new(bin_path())
        .args(["inspect", "-", "--redact"])
        .output()
        .expect("run inspect --redact without --deep");
    assert_eq!(bad_redact.status.code(), Some(2));

    let bad_dir = Command::new(bin_path())
        .args(["inspect", docs_dir.to_str().expect("utf8 path")])
        .output()
        .expect("run inspect on directory");
    assert_eq!(bad_dir.status.code(), Some(2));

    // 4. PDF 诊断成功始终返回退出码 0
    let scanned_pdf = pdf_fixture("09_scanned_image_only.pdf");
    let pdf_out = Command::new(bin_path())
        .args([
            "inspect",
            scanned_pdf.to_str().expect("utf8 path"),
            "--format",
            "json",
        ])
        .output()
        .expect("run inspect on scanned pdf");
    assert_eq!(pdf_out.status.code(), Some(0));
    let pdf_json: serde_json::Value = serde_json::from_slice(&pdf_out.stdout).expect("valid json");
    if cfg!(feature = "pdf") {
        assert_eq!(pdf_json["supported"], true);
        assert_eq!(pdf_json["needs_ocr"], true);
        assert_eq!(pdf_json["pdf"]["text_layer_detected"], false);
    } else {
        assert_eq!(pdf_json["feature_enabled"], false);
        assert_eq!(pdf_json["supported"], false);
    }
}

#[test]
fn cli_batch_dry_run_previews_without_creating_output_dir_and_rejects_single_file() {
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let docs_dir = manifest_dir.join("../../tests/fixtures/docs");
    let non_existent_out = manifest_dir
        .join("../../.tmp")
        .join(format!("dry-run-check-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&non_existent_out);

    let out = Command::new(bin_path())
        .args([
            docs_dir.to_str().expect("utf8 path"),
            "--output-dir",
            non_existent_out.to_str().expect("utf8 path"),
            "--glob",
            "*.json",
            "--dry-run",
        ])
        .output()
        .expect("run batch dry-run");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !non_existent_out.exists(),
        "dry-run must not create out dir"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stdout.contains("sample.json ->"));
    assert!(stdout.contains("sample.md"));
    assert!(stderr.contains("dry-run: planned=1"));

    // 单文件使用 --dry-run 必须返回退出码 2
    let single_err = Command::new(bin_path())
        .args([
            docs_dir.join("sample.json").to_str().expect("utf8 path"),
            "--dry-run",
        ])
        .output()
        .expect("run single-file dry-run");
    assert_eq!(single_err.status.code(), Some(2));

    // completions --help 包含各 Shell 启用示例
    let comp_help = Command::new(bin_path())
        .args(["completions", "--help"])
        .output()
        .expect("run completions --help");
    assert!(comp_help.status.success());
    let help_text = String::from_utf8_lossy(&comp_help.stdout);
    assert!(help_text.contains("Invoke-Expression"));
    assert!(help_text.contains("bash-completion"));
    assert!(help_text.contains("fish/completions"));
    assert!(help_text.contains("_markbrew"));
}

#[test]
fn cli_html_visibility_policies_inspect_security_and_batch_exit_codes() {
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let tmp_dir = manifest_dir
        .join("../../.tmp/tests")
        .join(format!("a2-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("create tmp dir");

    let html_path = tmp_dir.join("hidden.html");
    let html_content = "<html><body><p>PUBLIC_BODY</p><div hidden>SECRET_CANARY owner@example.com</div></body></html>";
    std::fs::write(&html_path, html_content).expect("write html");
    let html_arg = html_path.to_str().expect("utf8 path");

    // 1. 默认 isolate：隔离隐藏内容并向 stderr 输出摘要（不含原文）
    let out_iso = Command::new(bin_path())
        .arg(html_arg)
        .output()
        .expect("run default isolate");
    assert!(out_iso.status.success());
    let iso_stdout = String::from_utf8_lossy(&out_iso.stdout).replace("\\_", "_");
    let iso_stderr = String::from_utf8_lossy(&out_iso.stderr);
    assert!(iso_stdout.contains("PUBLIC_BODY"), "got: {iso_stdout}");
    assert!(!iso_stdout.contains("SECRET_CANARY"));
    assert!(!iso_stderr.contains("SECRET_CANARY"));
    assert!(iso_stderr.contains("hidden:"));

    // 2. --hidden-policy keep：恢复全量输出
    let out_keep = Command::new(bin_path())
        .args([html_arg, "--hidden-policy", "keep"])
        .output()
        .expect("run keep policy");
    assert!(out_keep.status.success());
    let keep_stdout = String::from_utf8_lossy(&out_keep.stdout).replace("\\_", "_");
    assert!(keep_stdout.contains("SECRET_CANARY"), "got: {keep_stdout}");

    // 3. --fail-on-hidden：触发退出码 5，错误输出不含原文
    let out_fail = Command::new(bin_path())
        .args([html_arg, "--fail-on-hidden"])
        .output()
        .expect("run fail-on-hidden");
    assert_eq!(out_fail.status.code(), Some(5));
    let fail_stderr = String::from_utf8_lossy(&out_fail.stderr);
    assert!(!fail_stderr.contains("SECRET_CANARY"));

    // 4. --show-hidden --redact --format json：preview 必须脱敏且正文不含原文
    let out_json = Command::new(bin_path())
        .args([html_arg, "--show-hidden", "--redact", "--format", "json"])
        .output()
        .expect("run json show-hidden redact");
    assert!(out_json.status.success());
    let val: serde_json::Value = serde_json::from_slice(&out_json.stdout).expect("valid json");
    assert!(
        !val["markdown"]
            .as_str()
            .expect("markdown")
            .replace("\\_", "_")
            .contains("SECRET_CANARY")
    );
    assert_eq!(val["report"]["hidden"]["isolated_items"], 1);
    let preview = val["report"]["hidden"]["findings"][0]["preview"]
        .as_str()
        .expect("preview");
    assert!(preview.contains("[REDACTED:EMAIL]"));
    assert!(!preview.contains("owner@example.com"));

    // 5. inspect --security 默认退出 0；--fail-on-hidden 输出 JSON 并退出 5；--show-hidden 单独用退出 2
    let insp_ok = Command::new(bin_path())
        .args(["inspect", html_arg, "--security", "--format", "json"])
        .output()
        .expect("run inspect --security");
    assert_eq!(insp_ok.status.code(), Some(0));
    let insp_json: serde_json::Value = serde_json::from_slice(&insp_ok.stdout).expect("json");
    assert_eq!(insp_json["security"]["full_scan"], true);
    assert_eq!(insp_json["security"]["hidden"]["spec_detected_items"], 1);

    let insp_fail = Command::new(bin_path())
        .args([
            "inspect",
            html_arg,
            "--security",
            "--fail-on-hidden",
            "--show-hidden",
            "--redact",
            "--format",
            "json",
        ])
        .output()
        .expect("run inspect --security --fail-on-hidden");
    assert_eq!(insp_fail.status.code(), Some(5));
    let insp_fail_json: serde_json::Value =
        serde_json::from_slice(&insp_fail.stdout).expect("stdout json on exit 5");
    assert_eq!(insp_fail_json["security"]["full_scan"], true);
    let insp_preview = insp_fail_json["security"]["hidden"]["findings"][0]["preview"]
        .as_str()
        .expect("inspect preview");
    assert!(insp_preview.contains("[REDACTED:EMAIL]"));
    assert!(!insp_preview.contains("owner@example.com"));

    let insp_bad = Command::new(bin_path())
        .args(["inspect", html_arg, "--show-hidden"])
        .output()
        .expect("run inspect --show-hidden without --security");
    assert_eq!(insp_bad.status.code(), Some(2));

    // 6. batch 退出码：全隐藏拦截返回 5，混合失败返回 1，且失败文件不产出脏输出
    let batch_all_hidden = tmp_dir.join("batch_all_hidden");
    let batch_out1 = tmp_dir.join("batch_out1");
    std::fs::create_dir_all(&batch_all_hidden).expect("create batch_all_hidden");
    std::fs::write(batch_all_hidden.join("a.html"), html_content).expect("write a.html");
    let b1 = Command::new(bin_path())
        .args([
            batch_all_hidden.to_str().expect("utf8"),
            "--output-dir",
            batch_out1.to_str().expect("utf8"),
            "--fail-on-hidden",
        ])
        .output()
        .expect("run batch all hidden");
    assert_eq!(b1.status.code(), Some(5));
    assert!(!batch_out1.join("a.md").exists());

    let batch_mixed = tmp_dir.join("batch_mixed");
    let batch_out2 = tmp_dir.join("batch_out2");
    std::fs::create_dir_all(&batch_mixed).expect("create batch_mixed");
    std::fs::write(batch_mixed.join("a.html"), html_content).expect("write a.html");
    std::fs::write(batch_mixed.join("bad.docx"), b"not a zip").expect("write bad.docx");
    let b2 = Command::new(bin_path())
        .args([
            batch_mixed.to_str().expect("utf8"),
            "--output-dir",
            batch_out2.to_str().expect("utf8"),
            "--fail-on-hidden",
        ])
        .output()
        .expect("run batch mixed");
    assert_eq!(b2.status.code(), Some(1));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

fn write_synthetic_track_changes_docx(path: &std::path::Path) {
    use std::io::Write;
    let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:t>甲方</w:t></w:r>
      <w:del w:id="1" w:author="法务A" w:date="2026-12-29T10:00:00Z">
        <w:r><w:delText>旧条款</w:delText></w:r>
      </w:del>
      <w:ins w:id="2" w:author="法务B" w:date="2026-12-29T11:00:00Z">
        <w:r><w:t>新条款 ops@example.com</w:t></w:r>
      </w:ins>
    </w:p>
  </w:body>
</w:document>"#;
    let file = std::fs::File::create(path).expect("create synthetic docx");
    let mut writer = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default();
    writer
        .start_file("word/document.xml", opts)
        .expect("start document.xml");
    writer
        .write_all(doc_xml.as_bytes())
        .expect("write document.xml");
    writer.finish().expect("finish zip");
}

#[test]
fn cli_docx_track_changes_accept_and_markup_modes() {
    let tmp_dir = temp_test_dir("cli-track-changes");
    let docx_path = tmp_dir.join("track.docx");
    write_synthetic_track_changes_docx(&docx_path);

    let accept_out = Command::new(bin_path())
        .args([docx_path.to_str().expect("utf8")])
        .output()
        .expect("run default accept mode");
    assert!(accept_out.status.success());
    let accept_md = String::from_utf8_lossy(&accept_out.stdout);
    assert!(accept_md.contains("甲方新条款 ops@example.com"));
    assert!(!accept_md.contains("旧条款"));
    assert!(!accept_md.contains("{++"));
    assert!(!accept_md.contains("{--"));

    let markup_out = Command::new(bin_path())
        .args([
            docx_path.to_str().expect("utf8"),
            "--track-changes",
            "markup",
            "--clean-cn",
            "--redact",
        ])
        .output()
        .expect("run markup mode");
    assert!(
        markup_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&markup_out.stderr)
    );
    let markup_md = String::from_utf8_lossy(&markup_out.stdout);
    assert!(
        markup_md.contains("{--旧条款--}[法务 A, 2026-12-29]"),
        "md: {markup_md}"
    );
    assert!(
        markup_md.contains("{++新条款 [REDACTED:EMAIL]++}[法务 B, 2026-12-29]"),
        "md: {markup_md}"
    );
    assert!(!markup_md.contains("ops@example.com"));

    let invalid_out = Command::new(bin_path())
        .args([
            docx_path.to_str().expect("utf8"),
            "--track-changes",
            "bogus",
        ])
        .output()
        .expect("run invalid track-changes mode");
    assert_eq!(invalid_out.status.code(), Some(2));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
