#![cfg(feature = "ocr")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_markbrew")
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/pdf")
        .join(name)
}

#[derive(Debug, Default)]
struct RecordedRequest {
    auth_header: Option<String>,
    body: String,
}

struct MockOcrServer {
    addr: String,
    calls: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockOcrServer {
    fn start(status: &'static str, response_body: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        listener
            .set_nonblocking(true)
            .expect("set nonblocking listener");
        let addr = format!("http://{}/v1", listener.local_addr().expect("local addr"));
        let calls = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let calls_bg = Arc::clone(&calls);
        let reqs_bg = Arc::clone(&requests);
        let stop_bg = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // Windows 上 accept 得到的 socket 可能继承监听端的 nonblocking 状态，必须切回阻塞避免误触发 RST
                        stream.set_nonblocking(false).ok();
                        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                        let (auth_header, body) = read_http_request(&mut stream);
                        calls_bg.fetch_add(1, Ordering::SeqCst);
                        reqs_bg
                            .lock()
                            .expect("lock reqs")
                            .push(RecordedRequest { auth_header, body });

                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                            response_body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            calls,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn recorded(&self) -> Vec<RecordedRequest> {
        let guard = self.requests.lock().expect("lock reqs");
        guard
            .iter()
            .map(|r| RecordedRequest {
                auth_header: r.auth_header.clone(),
                body: r.body.clone(),
            })
            .collect()
    }
}

impl Drop for MockOcrServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_http_request(stream: &mut impl Read) -> (Option<String>, String) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    let mut content_len = 0usize;

    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if header_end.is_none()
                    && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let headers_str = String::from_utf8_lossy(&buf[..pos]);
                    for line in headers_str.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse::<usize>().unwrap_or(0);
                        }
                    }
                }
                if let Some(end) = header_end
                    && buf.len() >= end + content_len
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }

    let end = header_end.unwrap_or(buf.len());
    let headers_str = String::from_utf8_lossy(&buf[..end]);
    let mut auth_header = None;
    for line in headers_str.lines() {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("authorization")
        {
            auth_header = Some(v.trim().to_string());
        }
    }
    let body = String::from_utf8_lossy(&buf[end..]).to_string();
    (auth_header, body)
}

/// 构造双页混合 PDF：第 1 页含纯文本层，第 2 页为无文本层纯图像（FlateDecode 2x2 RGB）。
fn build_mixed_two_page_pdf() -> Vec<u8> {
    let page1_stream = b"BT /F1 12 Tf 72 720 Td (Native text layer on page one with enough characters to skip OCR cleanly.) Tj ET";
    // 2x2 RGB 原始像素（12 字节）用未压缩 zlib stored block 封装（合法 FlateDecode）
    let mut zlib_img = vec![0x78, 0x01, 0x01, 0x0c, 0x00, 0xf3, 0xff];
    let pixels = [255u8, 255, 255, 0, 0, 0, 255, 255, 255, 0, 0, 0];
    zlib_img.extend_from_slice(&pixels);
    // zlib Adler-32 checksum for `pixels`
    let (mut s1, mut s2) = (1u32, 0u32);
    for &b in &pixels {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    zlib_img.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());

    let page2_stream = b"q 200 0 0 200 100 400 cm /Im1 Do Q";

    let mut pdf = Vec::new();
    let mut offsets = vec![0usize];
    let push_obj = |buf: &mut Vec<u8>, offs: &mut Vec<usize>, id: usize, body: &[u8]| {
        offs.push(buf.len());
        buf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        buf.extend_from_slice(body);
        buf.extend_from_slice(b"\nendobj\n");
    };

    pdf.extend_from_slice(b"%PDF-1.4\n");
    push_obj(
        &mut pdf,
        &mut offsets,
        1,
        b"<< /Type /Catalog /Pages 2 0 R >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        2,
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        3,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 6 0 R >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        4,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /XObject << /Im1 7 0 R >> >> /Contents 8 0 R >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        5,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    );
    let mut obj6 = format!("<< /Length {} >>\nstream\n", page1_stream.len()).into_bytes();
    obj6.extend_from_slice(page1_stream);
    obj6.extend_from_slice(b"\nendstream");
    push_obj(&mut pdf, &mut offsets, 6, &obj6);

    let mut obj7 = format!(
        "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>\nstream\n",
        zlib_img.len()
    )
    .into_bytes();
    obj7.extend_from_slice(&zlib_img);
    obj7.extend_from_slice(b"\nendstream");
    push_obj(&mut pdf, &mut offsets, 7, &obj7);

    let mut obj8 = format!("<< /Length {} >>\nstream\n", page2_stream.len()).into_bytes();
    obj8.extend_from_slice(page2_stream);
    obj8.extend_from_slice(b"\nendstream");
    push_obj(&mut pdf, &mut offsets, 8, &obj8);

    let xref_pos = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes());
    for off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn ocr_dry_run_estimates_without_calling_network() {
    let server = MockOcrServer::start(
        "200 OK",
        r#"{"choices":[{"message":{"content":"should not be called"}}]}"#,
    );
    let out = Command::new(bin_path())
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-dry-run",
            "--ocr-base-url",
            &server.addr,
        ])
        .output()
        .expect("run dry-run");

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("ocr_ready=1"), "stdout: {stdout}");
    assert!(stdout.contains("image/png"), "stdout: {stdout}");
    assert_eq!(server.call_count(), 0);
}

#[test]
fn ocr_scanned_pdf_supports_cache_no_cache_auth_prompt_and_json_meta() {
    let server = MockOcrServer::start(
        "200 OK",
        r#"{"choices":[{"message":{"content":"```markdown\n# 扫描页标题\n\n识别出的正文内容。\n```"}}]}"#,
    );
    let tmp = std::env::temp_dir().join(format!("markbrew_ocr_it_{}", std::process::id()));
    let cache_dir = tmp.join("cache");
    let _ = std::fs::remove_dir_all(&tmp);

    // 1. 首次调用：触发 1 次 mock 请求，写入缓存，输出纯净 Markdown（无 HTML 注释）
    let out1 = Command::new(bin_path())
        .env("TEST_MARKBREW_OCR_KEY", "sk-mock-secret")
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-provider",
            "openai-compat",
            "--ocr-base-url",
            &server.addr,
            "--ocr-model",
            "mock-vlm",
            "--ocr-api-key-env",
            "TEST_MARKBREW_OCR_KEY",
            "--ocr-prompt",
            "CUSTOM_PROMPT_TOKEN",
            "--ocr-cache-dir",
            cache_dir.to_str().expect("utf8 cache"),
            "--format",
            "json",
        ])
        .output()
        .expect("run ocr 1");

    assert!(
        out1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    assert_eq!(server.call_count(), 1);
    let reqs = server.recorded();
    assert_eq!(
        reqs[0].auth_header.as_deref(),
        Some("Bearer sk-mock-secret")
    );
    assert!(reqs[0].body.contains("CUSTOM_PROMPT_TOKEN"));
    assert!(reqs[0].body.contains("data:image/png;base64,"));

    let json: serde_json::Value = serde_json::from_slice(&out1.stdout).expect("valid json");
    assert_eq!(json["meta"]["ocr_pages"], serde_json::json!([1]));
    let md_out = json["markdown"].as_str().unwrap_or("");
    assert!(md_out.contains("扫描页标题"));
    assert!(md_out.contains("识别出的正文内容。"));
    assert!(!md_out.contains("<!-- ocr"));

    // 2. 同参数二次调用：命中缓存，不新增请求
    let out2 = Command::new(bin_path())
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-provider",
            "openai-compat",
            "--ocr-base-url",
            &server.addr,
            "--ocr-model",
            "mock-vlm",
            "--ocr-api-key-env",
            "UNSET_MARKBREW_OCR_KEY",
            "--ocr-cache-dir",
            cache_dir.to_str().expect("utf8 cache"),
        ])
        .output()
        .expect("run ocr 2");
    assert!(out2.status.success());
    assert_eq!(server.call_count(), 1);
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(stdout2.contains("扫描页标题"));
    assert!(!stdout2.contains("<!-- ocr"));

    // 3. --no-ocr-cache 且未设 Key：再次发请求且无 Authorization 头
    let out3 = Command::new(bin_path())
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-provider",
            "openai-compat",
            "--ocr-base-url",
            &server.addr,
            "--ocr-model",
            "mock-vlm",
            "--ocr-api-key-env",
            "UNSET_MARKBREW_OCR_KEY",
            "--no-ocr-cache",
        ])
        .output()
        .expect("run ocr 3");
    assert!(out3.status.success());
    assert_eq!(server.call_count(), 2);
    assert_eq!(server.recorded()[1].auth_header, None);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ocr_mixed_pdf_only_calls_provider_for_scanned_page() {
    let server = MockOcrServer::start(
        "200 OK",
        r#"{"choices":[{"message":{"content":"OCR text for page two."}}]}"#,
    );
    let tmp = std::env::temp_dir().join(format!("markbrew_ocr_mixed_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("mkdir");
    let pdf_path = tmp.join("mixed.pdf");
    std::fs::write(&pdf_path, build_mixed_two_page_pdf()).expect("write mixed pdf");

    let out = Command::new(bin_path())
        .args([
            pdf_path.to_str().expect("utf8 path"),
            "--ocr-provider",
            "openai-compat",
            "--ocr-base-url",
            &server.addr,
            "--ocr-model",
            "mock-vlm",
            "--no-ocr-cache",
            "--format",
            "json",
        ])
        .output()
        .expect("run mixed ocr");

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(server.call_count(), 1);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("valid json");
    assert_eq!(json["meta"]["ocr_pages"], serde_json::json!([2]));
    let md = json["markdown"].as_str().unwrap_or("");
    let p1_pos = md
        .find("Native text layer on page one")
        .expect("page 1 text");
    let p2_pos = md.find("OCR text for page two.").expect("page 2 ocr text");
    assert!(p1_pos < p2_pos, "page order mismatch: {md}");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ocr_guards_enforce_http_scheme_max_pages_and_fail_fast_on_500() {
    // 1. 公网明文 HTTP 拒绝（退出码 2）
    let out_http = Command::new(bin_path())
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-provider",
            "openai-compat",
            "--ocr-base-url",
            "http://api.example.com/v1",
            "--ocr-model",
            "mock-vlm",
        ])
        .output()
        .expect("run http guard");
    assert_eq!(out_http.status.code(), Some(2));

    // 2. --ocr-max-pages 0 拒绝（退出码 2）
    let out_max = Command::new(bin_path())
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-provider",
            "openai-compat",
            "--ocr-base-url",
            "http://127.0.0.1:9/v1",
            "--ocr-model",
            "mock-vlm",
            "--ocr-max-pages",
            "0",
        ])
        .output()
        .expect("run max pages guard");
    assert_eq!(out_max.status.code(), Some(2));

    // 3. HTTP 500 fail-fast（非零退出）
    let server_500 = MockOcrServer::start("500 Internal Server Error", r#"{"error":"boom"}"#);
    let out_500 = Command::new(bin_path())
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-provider",
            "openai-compat",
            "--ocr-base-url",
            &server_500.addr,
            "--ocr-model",
            "mock-vlm",
            "--no-ocr-cache",
        ])
        .output()
        .expect("run 500 fail-fast");
    assert!(!out_500.status.success());
    assert_eq!(server_500.call_count(), 1);
}

fn compile_fake_ocr_cli(dir: &std::path::Path) -> PathBuf {
    let src_path = dir.join("fake_ocr.rs");
    let exe_name = if cfg!(windows) {
        "fake_ocr.exe"
    } else {
        "fake_ocr"
    };
    let exe_path = dir.join(exe_name);
    let src = r##"
use std::env;
use std::fs;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--fail") {
        eprintln!("simulated cli ocr failure");
        std::process::exit(7);
    }
    let input = env::var("MARKBREW_OCR_INPUT").unwrap_or_default();
    let page = env::var("MARKBREW_OCR_PAGE").unwrap_or_default();
    let mime = env::var("MARKBREW_OCR_MIME").unwrap_or_default();
    let bytes = fs::read(&input).expect("read temp image");
    let is_png = bytes.starts_with(b"\x89PNG\r\n\x1a\n");
    if let Some(counter_path) = args.iter().find_map(|a| a.strip_prefix("--count=")) {
        let prev: usize = fs::read_to_string(counter_path)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        fs::write(counter_path, (prev + 1).to_string()).expect("write count");
    }
    println!("# Fake CLI Page {page}");
    println!();
    println!("mime={mime} png={is_png} args={}", args.join("|"));
}
"##;
    std::fs::write(&src_path, src).expect("write fake cli source");
    let status = Command::new("rustc")
        .args([
            src_path.to_str().expect("utf8 src"),
            "-o",
            exe_path.to_str().expect("utf8 exe"),
        ])
        .status()
        .expect("run rustc");
    assert!(status.success(), "rustc failed to compile fake_ocr");
    exe_path
}

#[test]
fn ocr_cmd_runs_without_shell_supports_placeholders_cache_and_fail_fast() {
    let tmp = std::env::temp_dir().join(format!("markbrew_ocr_cmd_it_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("mkdir");
    let fake_cli = compile_fake_ocr_cli(&tmp);
    let cache_dir = tmp.join("cache");
    let count_file = tmp.join("calls.txt");
    let count_arg = format!("--count={}", count_file.display());

    // 1. 未传 --ocr-provider 时拒绝隐式启用
    let out_guard = Command::new(bin_path())
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-cmd",
            fake_cli.to_str().expect("utf8 exe"),
        ])
        .output()
        .expect("run cmd guard");
    assert_eq!(out_guard.status.code(), Some(2));

    // 2. 首次执行：带占位符与连字符参数（-l），验证输出纯净 Markdown 与 JSON ocr_pages
    let out1 = Command::new(bin_path())
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-provider",
            "cmd",
            "--ocr-cmd",
            fake_cli.to_str().expect("utf8 exe"),
            "--ocr-cmd-arg",
            "-l",
            "--ocr-cmd-arg",
            "chi_sim",
            "--ocr-cmd-arg",
            "{input}",
            "--ocr-cmd-arg",
            "p={page}",
            "--ocr-cmd-arg",
            &count_arg,
            "--ocr-cache-dir",
            cache_dir.to_str().expect("utf8 cache"),
            "--format",
            "json",
        ])
        .output()
        .expect("run cmd ocr 1");
    assert!(
        out1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out1.stdout).expect("valid json");
    assert_eq!(json["meta"]["ocr_pages"], serde_json::json!([1]));
    let md = json["markdown"].as_str().unwrap_or("");
    assert!(md.contains("Fake CLI Page 1"), "md: {md}");
    assert!(md.contains("mime=image/png png=true"), "md: {md}");
    assert!(md.contains("-l|chi_sim|"), "md: {md}");
    assert!(md.contains("p=1"), "md: {md}");
    assert_eq!(std::fs::read_to_string(&count_file).unwrap().trim(), "1");

    // 3. 相同参数二次执行命中缓存，不重复启动子进程
    let out2 = Command::new(bin_path())
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-provider",
            "cmd",
            "--ocr-cmd",
            fake_cli.to_str().expect("utf8 exe"),
            "--ocr-cmd-arg",
            "-l",
            "--ocr-cmd-arg",
            "chi_sim",
            "--ocr-cmd-arg",
            "{input}",
            "--ocr-cmd-arg",
            "p={page}",
            "--ocr-cmd-arg",
            &count_arg,
            "--ocr-cache-dir",
            cache_dir.to_str().expect("utf8 cache"),
        ])
        .output()
        .expect("run cmd ocr 2");
    assert!(out2.status.success());
    assert_eq!(std::fs::read_to_string(&count_file).unwrap().trim(), "1");

    // 4. 变更参数（chi_sim -> eng）不串缓存，重新调用子进程
    let out3 = Command::new(bin_path())
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-provider",
            "cmd",
            "--ocr-cmd",
            fake_cli.to_str().expect("utf8 exe"),
            "--ocr-cmd-arg",
            "-l",
            "--ocr-cmd-arg",
            "eng",
            "--ocr-cmd-arg",
            "{input}",
            "--ocr-cmd-arg",
            &count_arg,
            "--ocr-cache-dir",
            cache_dir.to_str().expect("utf8 cache"),
        ])
        .output()
        .expect("run cmd ocr 3");
    assert!(out3.status.success());
    assert_eq!(std::fs::read_to_string(&count_file).unwrap().trim(), "2");

    // 5. 子进程返回非零退出码时 fail-fast 并携带 stderr 诊断
    let out_fail = Command::new(bin_path())
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-provider",
            "cmd",
            "--ocr-cmd",
            fake_cli.to_str().expect("utf8 exe"),
            "--ocr-cmd-arg",
            "--fail",
            "--no-ocr-cache",
        ])
        .output()
        .expect("run cmd ocr fail");
    assert!(!out_fail.status.success());
    let stderr_fail = String::from_utf8_lossy(&out_fail.stderr);
    assert!(
        stderr_fail.contains("simulated cli ocr failure"),
        "stderr: {stderr_fail}"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

fn build_mineru_result_zip(md_content: &str) -> Vec<u8> {
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;

    let mut buf = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(Cursor::new(&mut buf));
        writer
            .start_file("full.md", SimpleFileOptions::default())
            .expect("start full.md");
        writer.write_all(md_content.as_bytes()).expect("write md");
        writer.finish().expect("finish zip");
    }
    buf
}

fn read_http_request_raw(stream: &mut impl Read) -> (String, String, Option<String>, Vec<u8>) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    let mut content_len = 0usize;

    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if header_end.is_none()
                    && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let headers_str = String::from_utf8_lossy(&buf[..pos]);
                    for line in headers_str.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse::<usize>().unwrap_or(0);
                        }
                    }
                }
                if let Some(end) = header_end
                    && buf.len() >= end + content_len
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }

    let end = header_end.unwrap_or(buf.len());
    let headers_str = String::from_utf8_lossy(&buf[..end]);
    let mut first_line = headers_str.lines();
    let req_line = first_line.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let mut auth = None;
    for line in first_line {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("authorization")
        {
            auth = Some(v.trim().to_string());
        }
    }
    let body = buf[end..].to_vec();
    (method, path, auth, body)
}

#[test]
fn ocr_mineru_v4_async_upload_poll_zip_extract_and_cache() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock mineru");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let base_url = format!("http://{addr}/api/v4");
    let upload_url = format!("http://{addr}/oss/upload.png?sig=abc");
    let zip_url = format!("http://{addr}/cdn/result.zip");
    let zip_bytes = build_mineru_result_zip("# MinerU 公式页\n\n质能方程：$E=mc^2$");

    type HttpTrace = Arc<Mutex<Vec<(String, String, Option<String>)>>>;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let trace: HttpTrace = Arc::new(Mutex::new(Vec::new()));
    let trace_bg = Arc::clone(&trace);
    let put_bytes_seen: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let put_bg = Arc::clone(&put_bytes_seen);
    let poll_count = Arc::new(AtomicUsize::new(0));
    let poll_bg = Arc::clone(&poll_count);

    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).ok();
                    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                    let (method, path, auth, body) = read_http_request_raw(&mut stream);
                    trace_bg
                        .lock()
                        .expect("trace lock")
                        .push((method.clone(), path.clone(), auth));

                    let (status, content_type, resp_body): (&str, &str, Vec<u8>) = if method
                        == "POST"
                        && path == "/api/v4/file-urls/batch"
                    {
                        (
                                "200 OK",
                                "application/json",
                                format!(
                                    r#"{{"code":0,"msg":"ok","data":{{"batch_id":"b-42","file_urls":["{upload_url}"]}}}}"#
                                )
                                .into_bytes(),
                            )
                    } else if method == "PUT" && path.starts_with("/oss/upload.png") {
                        *put_bg.lock().expect("put lock") = body;
                        ("200 OK", "text/plain", Vec::new())
                    } else if method == "GET" && path == "/api/v4/extract-results/batch/b-42" {
                        let n = poll_bg.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            (
                                    "200 OK",
                                    "application/json",
                                    br#"{"code":0,"msg":"ok","data":{"extract_result":[{"state":"running"}]}}"#
                                        .to_vec(),
                                )
                        } else {
                            (
                                    "200 OK",
                                    "application/json",
                                    format!(
                                        r#"{{"code":0,"msg":"ok","data":{{"extract_result":[{{"state":"done","full_zip_url":"{zip_url}"}}]}}}}"#
                                    )
                                    .into_bytes(),
                                )
                        }
                    } else if method == "GET" && path == "/cdn/result.zip" {
                        ("200 OK", "application/zip", zip_bytes.clone())
                    } else {
                        ("404 Not Found", "text/plain", b"not found".to_vec())
                    };

                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp_body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&resp_body);
                    let _ = stream.flush();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let tmp = std::env::temp_dir().join(format!("markbrew_ocr_mineru_it_{}", std::process::id()));
    let cache_dir = tmp.join("cache");
    let _ = std::fs::remove_dir_all(&tmp);

    let out1 = Command::new(bin_path())
        .env("MINERU_API_KEY", "sk-mineru-test")
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-provider",
            "mineru",
            "--ocr-base-url",
            &base_url,
            "--ocr-model",
            "vlm",
            "--ocr-cache-dir",
            cache_dir.to_str().expect("utf8 cache"),
            "--format",
            "json",
        ])
        .output()
        .expect("run mineru ocr 1");

    assert!(
        out1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out1.stdout).expect("valid json");
    assert_eq!(json["meta"]["ocr_pages"], serde_json::json!([1]));
    let md = json["markdown"].as_str().unwrap_or("");
    assert!(md.contains("MinerU 公式页"), "md: {md}");
    assert!(md.contains("$E=mc^2$"), "md: {md}");

    // 校验 4 步协议与 Authorization 隔离（预签名 PUT 与结果 ZIP 下载严禁携带 API Key）
    let seen = trace.lock().expect("trace lock").clone();
    assert_eq!(seen.len(), 5, "trace: {seen:?}");
    assert_eq!(seen[0].0, "POST");
    assert_eq!(seen[0].2.as_deref(), Some("Bearer sk-mineru-test"));
    assert_eq!(seen[1].0, "PUT");
    assert_eq!(seen[1].2, None, "presigned PUT must not carry auth header");
    assert_eq!(seen[2].0, "GET");
    assert_eq!(seen[2].2.as_deref(), Some("Bearer sk-mineru-test"));
    assert_eq!(seen[3].0, "GET");
    assert_eq!(seen[4].0, "GET");
    assert_eq!(seen[4].1, "/cdn/result.zip");
    assert_eq!(
        seen[4].2, None,
        "zip CDN download must not carry auth header"
    );
    assert!(
        put_bytes_seen
            .lock()
            .expect("put lock")
            .starts_with(b"\x89PNG\r\n\x1a\n")
    );

    // 二次调用命中本地缓存，不再产生任何新请求
    let out2 = Command::new(bin_path())
        .args([
            fixture_path("09_scanned_image_only.pdf")
                .to_str()
                .expect("utf8 path"),
            "--ocr-provider",
            "mineru",
            "--ocr-base-url",
            &base_url,
            "--ocr-model",
            "vlm",
            "--ocr-cache-dir",
            cache_dir.to_str().expect("utf8 cache"),
        ])
        .output()
        .expect("run mineru ocr 2");
    assert!(out2.status.success());
    assert_eq!(trace.lock().expect("trace lock").len(), 5);

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
    let _ = std::fs::remove_dir_all(&tmp);
}
