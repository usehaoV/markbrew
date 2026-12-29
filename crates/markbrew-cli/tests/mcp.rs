#[cfg(feature = "mcp")]
use std::fs;
#[cfg(feature = "mcp")]
use std::io::{BufRead, BufReader, Write};
#[cfg(feature = "mcp")]
use std::path::PathBuf;
use std::process::Command;
#[cfg(feature = "mcp")]
use std::process::{ChildStdin, ChildStdout, Stdio};

#[cfg(feature = "mcp")]
use serde_json::{Value, json};

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_markbrew")
}

#[cfg(feature = "mcp")]
fn workspace_tmp_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.tmp/tests")
        .join(format!("{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test tmp dir");
    dir
}

#[cfg(not(feature = "mcp"))]
#[test]
fn mcp_subcommand_reports_disabled_feature() {
    let output = Command::new(bin_path())
        .arg("mcp")
        .output()
        .expect("run markbrew mcp without feature");
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("mcp"), "stderr: {stderr}");
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_stdio_end_to_end_and_path_guard() {
    let base = workspace_tmp_dir("mcp-e2e");
    let allowed = base.join("allowed");
    let sibling = base.join("allowed-secret");
    fs::create_dir_all(&allowed).expect("create allowed");
    fs::create_dir_all(&sibling).expect("create sibling");

    let sample_md = allowed.join("note.md");
    fs::write(
        &sample_md,
        "# 项目摘要\n\n用Rust开发工具, 访问[官网](https://example.com), 联系dev@example.com。\n\n请审阅 {{project_name}}。",
    )
    .expect("write sample md");
    fs::create_dir_all(allowed.join("ignored")).expect("create ignored");
    fs::write(allowed.join(".gitignore"), "ignored/\n").expect("write gitignore");
    fs::write(allowed.join("ignored/skip.md"), "should be ignored").expect("write skip md");
    fs::write(allowed.join("other.bin"), b"\x00\x01").expect("write unsupported");

    let secret_md = sibling.join("secret.md");
    fs::write(&secret_md, "# 机密\n\n不能被越权读取。").expect("write secret md");

    let mut child = Command::new(bin_path())
        .args(["mcp", "--allow-root", allowed.to_str().expect("utf8 path")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn markbrew mcp");

    let mut stdin = child.stdin.take().expect("take stdin");
    let stdout = child.stdout.take().expect("take stdout");
    let mut reader = BufReader::new(stdout);

    let send_msg = |w: &mut std::process::ChildStdin, val: &Value| {
        let line = serde_json::to_string(val).expect("serialize request");
        writeln!(w, "{line}").expect("write json-rpc line");
        w.flush().expect("flush stdin");
    };

    let read_response = |r: &mut BufReader<std::process::ChildStdout>| -> Value {
        let mut line = String::new();
        let n = r.read_line(&mut line).expect("read json-rpc line");
        assert!(n > 0, "unexpected EOF from MCP server stdout");
        serde_json::from_str(line.trim())
            .unwrap_or_else(|e| panic!("stdout 出现非 JSON-RPC 杂音: {e}; raw={line:?}"))
    };

    // 1. initialize 握手
    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "markbrew-test", "version": "0.1.0" }
            }
        }),
    );
    let init_resp = read_response(&mut reader);
    assert_eq!(init_resp["id"], 1);
    assert!(init_resp["error"].is_null(), "init error: {init_resp}");
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "markbrew");
    assert!(init_resp["result"]["capabilities"]["tools"].is_object());

    // 2. initialized notification
    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
    );

    // 3. tools/list 校验 4 个只读原子工具与 Schema
    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        }),
    );
    let list_resp = read_response(&mut reader);
    assert_eq!(list_resp["id"], 2);
    let tools = list_resp["result"]["tools"]
        .as_array()
        .expect("tools array");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(names.len(), 4, "tools: {names:?}");
    for expected in [
        "list_files",
        "convert_file",
        "convert_text",
        "analyze_markdown",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }
    for tool in tools {
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert!(tool["inputSchema"].is_object());
        let name = tool["name"].as_str().unwrap_or_default();
        if matches!(name, "convert_file" | "convert_text") {
            assert!(
                tool["inputSchema"]["properties"]
                    .get("chunk_context")
                    .is_some(),
                "missing chunk_context in {name} schema"
            );
        }
    }

    // 4. convert_file 正常转换（绝对路径 + 剥离外链 + 中文排版 + 脱敏）
    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "convert_file",
                "arguments": {
                    "path": sample_md.to_string_lossy(),
                    "strip_links": true,
                    "clean_cn": true,
                    "redact": true
                }
            }
        }),
    );
    let file_resp = read_response(&mut reader);
    assert_eq!(file_resp["id"], 3);
    assert_ne!(file_resp["result"]["isError"], true, "resp: {file_resp}");
    let text = file_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    assert!(text.contains("# 项目摘要"), "text: {text}");
    assert!(
        text.contains("用 Rust 开发工具，访问官网，联系 [REDACTED:EMAIL]"),
        "text: {text}"
    );
    assert!(!text.contains("https://example.com"), "text: {text}");

    // 5. convert_file 相对路径与越权拦截（同前缀兄弟目录与 `..` 穿越）
    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "convert_file",
                "arguments": {
                    "path": secret_md.to_string_lossy()
                }
            }
        }),
    );
    let deny_sibling = read_response(&mut reader);
    assert_eq!(deny_sibling["id"], 4);
    assert_eq!(deny_sibling["result"]["isError"], true);
    let deny_msg = deny_sibling["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(deny_msg.contains("越权"), "msg: {deny_msg}");

    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "convert_file",
                "arguments": {
                    "path": "../allowed-secret/secret.md"
                }
            }
        }),
    );
    let deny_traverse = read_response(&mut reader);
    assert_eq!(deny_traverse["id"], 5);
    assert_eq!(deny_traverse["result"]["isError"], true);

    // 6. convert_text 离线 HTML 转换
    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "convert_text",
                "arguments": {
                    "text": "<h2>标题</h2><p>访问<a href=\"https://example.org\">文档</a></p>",
                    "from": "html",
                    "strip_links": true
                }
            }
        }),
    );
    let text_resp = read_response(&mut reader);
    assert_eq!(text_resp["id"], 6);
    assert_ne!(text_resp["result"]["isError"], true);
    let converted = text_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(converted.contains("## 标题"), "converted: {converted}");
    assert!(
        !converted.contains("https://example.org"),
        "converted: {converted}"
    );

    // 7. analyze_markdown 脱敏风险与模板变量分析（绝不回显邮箱原文）
    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "analyze_markdown",
                "arguments": {
                    "path": "note.md"
                }
            }
        }),
    );
    let analyze_resp = read_response(&mut reader);
    assert_eq!(analyze_resp["id"], 7);
    assert_ne!(
        analyze_resp["result"]["isError"], true,
        "resp: {analyze_resp}"
    );
    let report_raw = analyze_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("analysis json");
    assert!(
        !report_raw.contains("dev@example.com"),
        "must not leak secret value"
    );
    let report: Value = serde_json::from_str(report_raw).expect("valid analysis json");
    assert_eq!(report["heading_count"], 1);
    assert_eq!(report["total_redaction_hits"], 1);
    assert_eq!(report["template_vars"], json!(["project_name"]));
    assert_eq!(report["outline"][0]["level"], 1);
    assert_eq!(report["outline"][0]["text"], "项目摘要");
    assert_eq!(report["sha256"].as_str().map(str::len), Some(64));
    assert!(report["estimated_tokens"].as_u64().unwrap_or(0) > 0);

    // 8. list_files 默认递归遵循 .gitignore，过滤不支持后缀，且拒绝越权子目录
    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "list_files",
                "arguments": {}
            }
        }),
    );
    let ls_resp = read_response(&mut reader);
    assert_eq!(ls_resp["id"], 8);
    assert_ne!(ls_resp["result"]["isError"], true, "ls_resp: {ls_resp}");
    let ls_val: Value = serde_json::from_str(
        ls_resp["result"]["content"][0]["text"]
            .as_str()
            .expect("list_files json"),
    )
    .expect("valid list_files json");
    let listed: Vec<&str> = ls_val["files"]
        .as_array()
        .expect("files array")
        .iter()
        .filter_map(|f| f["path"].as_str())
        .collect();
    assert_eq!(listed, vec!["note.md"]);

    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "list_files",
                "arguments": {
                    "subdir": "../allowed-secret"
                }
            }
        }),
    );
    let ls_deny = read_response(&mut reader);
    assert_eq!(ls_deny["id"], 9);
    assert_eq!(ls_deny["result"]["isError"], true);

    // 9. convert_text JSONL + chunk_context 透传与参数校验
    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "convert_text",
                "arguments": {
                    "text": "<h1>总览</h1><h2>第一部分</h2><p>用于验证 MCP 切块上下文注入与导航链。</p><h2>第二部分</h2><p>确认前后块 ID 和字符索引正确输出。</p>",
                    "from": "html",
                    "format": "jsonl",
                    "chunk_tokens": 30,
                    "chunk_context": true
                }
            }
        }),
    );
    let mcp_ctx_resp = read_response(&mut reader);
    assert_eq!(mcp_ctx_resp["id"], 10);
    assert_ne!(
        mcp_ctx_resp["result"]["isError"], true,
        "mcp_ctx_resp: {mcp_ctx_resp}"
    );
    let mcp_ctx_lines: Vec<Value> = mcp_ctx_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("jsonl text")
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid jsonl line"))
        .collect();
    assert!(mcp_ctx_lines.len() >= 2);
    assert_eq!(mcp_ctx_lines[0]["schema_version"], 1);
    assert_eq!(
        mcp_ctx_lines[0]["next_chunk_id"],
        mcp_ctx_lines[1]["chunk_id"]
    );
    assert_eq!(
        mcp_ctx_lines[1]["prev_chunk_id"],
        mcp_ctx_lines[0]["chunk_id"]
    );
    assert!(mcp_ctx_lines[0]["char_start"].as_u64().is_some());
    assert!(mcp_ctx_lines[0]["char_end"].as_u64() > mcp_ctx_lines[0]["char_start"].as_u64());
    assert!(
        mcp_ctx_lines[0]["content"]
            .as_str()
            .unwrap_or_default()
            .starts_with("[上下文：总览 > 第一部分]\n\n")
    );

    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "convert_text",
                "arguments": {
                    "text": "hello",
                    "chunk_context": true
                }
            }
        }),
    );
    let mcp_bad_ctx = read_response(&mut reader);
    assert_eq!(mcp_bad_ctx["id"], 11);
    assert_eq!(mcp_bad_ctx["result"]["isError"], true);

    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "convert_text",
                "arguments": {
                    "text": format!(
                        "<h1>章节</h1><p>{}</p><p>{}</p>",
                        "第一段用于测试 MCP 父子块切分。".repeat(8),
                        "第二段用于测试子块指向父块 ID。".repeat(8)
                    ),
                    "from": "html",
                    "format": "jsonl",
                    "chunk_tokens": 50,
                    "chunk_parent_tokens": 160
                }
            }
        }),
    );
    let mcp_pc_resp = read_response(&mut reader);
    assert_eq!(mcp_pc_resp["id"], 12);
    assert_ne!(
        mcp_pc_resp["result"]["isError"], true,
        "mcp_pc_resp: {mcp_pc_resp}"
    );
    let mcp_pc_lines: Vec<Value> = mcp_pc_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("jsonl text")
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid jsonl line"))
        .collect();
    assert!(mcp_pc_lines.iter().any(|v| v["chunk_level"] == "parent"));
    assert!(
        mcp_pc_lines
            .iter()
            .any(|v| v["chunk_level"] == "child" && v["parent_chunk_id"].as_str().is_some())
    );

    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "convert_text",
                "arguments": {
                    "text": "hello",
                    "chunk_tokens": 50,
                    "chunk_parent_tokens": 50
                }
            }
        }),
    );
    let mcp_bad_pc = read_response(&mut reader);
    assert_eq!(mcp_bad_pc["id"], 13);
    assert_eq!(mcp_bad_pc["result"]["isError"], true);

    drop(stdin);
    let output = child.wait_with_output().expect("wait mcp exit");
    assert!(
        output.status.success(),
        "mcp exit failed, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let _ = fs::remove_dir_all(&base);
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_without_allow_root_allows_text_but_rejects_file() {
    let mut child = Command::new(bin_path())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn markbrew mcp without allow-root");

    let mut stdin = child.stdin.take().expect("take stdin");
    let stdout = child.stdout.take().expect("take stdout");
    let mut reader = BufReader::new(stdout);

    let send_msg = |w: &mut std::process::ChildStdin, val: &Value| {
        let line = serde_json::to_string(val).expect("serialize request");
        writeln!(w, "{line}").expect("write json-rpc line");
        w.flush().expect("flush stdin");
    };
    let read_response = |r: &mut BufReader<std::process::ChildStdout>| -> Value {
        let mut line = String::new();
        let n = r.read_line(&mut line).expect("read json-rpc line");
        assert!(n > 0, "unexpected EOF");
        serde_json::from_str(line.trim()).expect("valid json-rpc line")
    };

    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "markbrew-test", "version": "0.1.0" }
            }
        }),
    );
    let _ = read_response(&mut reader);

    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
    );

    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "convert_file",
                "arguments": { "path": "README.md" }
            }
        }),
    );
    let file_resp = read_response(&mut reader);
    assert_eq!(file_resp["result"]["isError"], true);
    let msg = file_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(msg.contains("allow-root"), "msg: {msg}");

    send_msg(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "convert_text",
                "arguments": { "text": "hello,world\n1,2", "from": "csv" }
            }
        }),
    );
    let text_resp = read_response(&mut reader);
    assert_ne!(text_resp["result"]["isError"], true);
    assert!(
        text_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("| hello | world |")
    );

    drop(stdin);
    let output = child.wait_with_output().expect("wait mcp exit");
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("allow-root"),
        "expected warning on stderr: {stderr}"
    );
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_stdio_visibility_guard_and_fail_on_hidden() {
    let base = workspace_tmp_dir("mcp-visibility");
    let html_path = base.join("hidden.html");
    let html_content = "<html><body><p>PUBLIC_MCP</p><div hidden>MCP_CANARY</div></body></html>";
    fs::write(&html_path, html_content).expect("write hidden.html");

    let run_session = |extra_args: &[&str]| {
        let mut cmd = Command::new(bin_path());
        cmd.args(["mcp", "--allow-root", base.to_str().expect("utf8")])
            .args(extra_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("spawn mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        (child, stdin, BufReader::new(stdout))
    };
    let send = |w: &mut std::process::ChildStdin, val: &Value| {
        let line = serde_json::to_string(val).expect("json");
        writeln!(w, "{line}").expect("write");
        w.flush().expect("flush");
    };
    let recv = |r: &mut BufReader<std::process::ChildStdout>| -> Value {
        let mut line = String::new();
        let n = r.read_line(&mut line).expect("read");
        assert!(n > 0, "unexpected EOF");
        serde_json::from_str(line.trim()).expect("valid json-rpc")
    };
    let init = |stdin: &mut std::process::ChildStdin,
                reader: &mut BufReader<std::process::ChildStdout>| {
        send(
            stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": { "name": "markbrew-test", "version": "0.1.0" }
                }
            }),
        );
        let _ = recv(reader);
        send(
            stdin,
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        );
    };

    // 1. 默认服务端（未加 --allow-hidden-keep）
    let (mut child, mut stdin, mut reader) = run_session(&[]);
    init(&mut stdin, &mut reader);

    send(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "convert_file",
                "arguments": { "path": "hidden.html" }
            }
        }),
    );
    let iso_resp = recv(&mut reader);
    assert_ne!(iso_resp["result"]["isError"], true);
    let body = iso_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .replace("\\_", "_");
    assert!(body.contains("PUBLIC_MCP"), "body: {body}");
    assert!(!body.contains("MCP_CANARY"), "leaked canary: {body}");
    let warn_block = iso_resp["result"]["content"][1]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        warn_block.contains("[markbrew visibility]"),
        "warn_block: {warn_block}"
    );
    assert!(
        !warn_block.contains("MCP_CANARY"),
        "canary leaked in warning: {warn_block}"
    );

    send(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "convert_file",
                "arguments": { "path": "hidden.html", "hidden_policy": "keep" }
            }
        }),
    );
    let keep_denied = recv(&mut reader);
    assert_eq!(keep_denied["result"]["isError"], true);

    send(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "convert_file",
                "arguments": { "path": "hidden.html", "fail_on_hidden": true }
            }
        }),
    );
    let blocked = recv(&mut reader);
    assert_eq!(blocked["result"]["isError"], true);
    let blocked_text = blocked["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(!blocked_text.contains("MCP_CANARY"));
    let blocked_json: Value = serde_json::from_str(blocked_text).expect("compact json error");
    assert_eq!(blocked_json["error_code"], "hidden_content_blocked");
    assert_eq!(blocked_json["spec_items"], 1);

    drop(stdin);
    let _ = child.wait().expect("wait mcp exit");

    // 2. 服务端显式传 --allow-hidden-keep 时允许调用方传 keep
    let (mut child2, mut stdin2, mut reader2) = run_session(&["--allow-hidden-keep"]);
    init(&mut stdin2, &mut reader2);

    send(
        &mut stdin2,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "convert_text",
                "arguments": {
                    "text": html_content,
                    "from": "html",
                    "hidden_policy": "keep"
                }
            }
        }),
    );
    let keep_ok = recv(&mut reader2);
    assert_ne!(keep_ok["result"]["isError"], true);
    let keep_body = keep_ok["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .replace("\\_", "_");
    assert!(keep_body.contains("MCP_CANARY"), "keep_body: {keep_body}");

    drop(stdin2);
    let _ = child2.wait().expect("wait mcp2 exit");
    let _ = fs::remove_dir_all(&base);
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_stdio_docx_track_changes_accept_markup_and_validation() {
    let base = workspace_tmp_dir("mcp-track-changes");
    let docx_path = base.join("review.docx");
    let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:t>乙方</w:t></w:r>
      <w:del w:id="1" w:author="法务甲" w:date="2026-12-29T09:00:00Z">
        <w:r><w:delText>原句</w:delText></w:r>
      </w:del>
      <w:ins w:id="2" w:author="法务乙" w:date="2026-12-29T09:30:00Z">
        <w:r><w:t>新句 ops@example.com</w:t></w:r>
      </w:ins>
    </w:p>
  </w:body>
</w:document>"#;
    {
        let file = fs::File::create(&docx_path).expect("create docx");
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

    let mut child = Command::new(bin_path())
        .args([
            "mcp",
            "--allow-root",
            base.to_str().expect("utf8 root path"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn markbrew mcp");
    let mut stdin = child.stdin.take().expect("mcp stdin");
    let stdout = child.stdout.take().expect("mcp stdout");
    let mut reader = BufReader::new(stdout);

    let send = |tx: &mut ChildStdin, payload: &Value| {
        let line = serde_json::to_string(payload).expect("serialize rpc");
        writeln!(tx, "{line}").expect("write rpc");
        tx.flush().expect("flush rpc");
    };
    let recv = |rx: &mut BufReader<ChildStdout>| -> Value {
        let mut line = String::new();
        let n = rx.read_line(&mut line).expect("read rpc");
        assert!(n > 0, "unexpected EOF from mcp server");
        serde_json::from_str(&line).expect("parse rpc")
    };

    send(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "markbrew-track-test", "version": "0.1.0" }
            }
        }),
    );
    let _ = recv(&mut reader);
    send(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    );

    send(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "convert_file",
                "arguments": { "path": "review.docx" }
            }
        }),
    );
    let accept_resp = recv(&mut reader);
    assert_ne!(accept_resp["result"]["isError"], true);
    let accept_text = accept_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(accept_text.contains("乙方新句 ops@example.com"));
    assert!(!accept_text.contains("原句"));
    assert!(!accept_text.contains("{++"));

    send(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "convert_file",
                "arguments": {
                    "path": "review.docx",
                    "track_changes": "markup",
                    "clean_cn": true,
                    "redact": true
                }
            }
        }),
    );
    let markup_resp = recv(&mut reader);
    assert_ne!(markup_resp["result"]["isError"], true);
    let markup_text = markup_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        markup_text.contains("{--原句--}[法务甲，2026-12-29]"),
        "got: {markup_text}"
    );
    assert!(
        markup_text.contains("{++新句 [REDACTED:EMAIL]++}[法务乙，2026-12-29]"),
        "got: {markup_text}"
    );
    assert!(!markup_text.contains("ops@example.com"));

    send(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "convert_file",
                "arguments": { "path": "review.docx", "track_changes": "invalid" }
            }
        }),
    );
    let bad_resp = recv(&mut reader);
    assert_eq!(bad_resp["result"]["isError"], true);

    drop(stdin);
    let _ = child.wait().expect("wait mcp exit");
    let _ = fs::remove_dir_all(&base);
}
