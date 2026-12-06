//! End-to-end print-mode tests against a fake MiMo server.

use std::process::{Command, Output};

use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// A bash tool call with id `call_{n}` running `exit {n}`, so each `n` is a distinct call.
fn failing_bash_call(n: u32) -> String {
    format!(
        r#"data: {{"choices":[{{"index":0,"delta":{{"role":"assistant","tool_calls":[{{"index":0,"id":"call_{n}","type":"function","function":{{"name":"bash","arguments":"{{\"command\":\"exit {n}\"}}"}}}}]}},"finish_reason":null}}]}}

data: {{"choices":[{{"index":0,"delta":{{}},"finish_reason":"tool_calls"}}]}}

data: [DONE]

"#
    )
}

const FINAL_ANSWER: &str = r#"data: {"choices":[{"index":0,"delta":{"role":"assistant","content":"done"},"finish_reason":null}]}

data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}

data: [DONE]

"#;

const EMPTY_ANSWER: &str = r#"data: {"choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":"stop"}]}

data: [DONE]

"#;

async fn read_request(stream: &mut TcpStream) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = stream.read(&mut chunk).await.expect("read request");
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        let Some(header_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let headers = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
        let content_length = headers
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0);
        if buf.len() >= header_end + 4 + content_length {
            return;
        }
    }
}

async fn serve(listener: TcpListener, bodies: Vec<String>) {
    for body in bodies {
        let (mut stream, _) = listener.accept().await.expect("accept");
        read_request(&mut stream).await;
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{body}"
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write response");
        stream.shutdown().await.expect("shutdown");
    }
}

async fn run_prompt(bodies: Vec<String>, config: Option<&str>) -> Output {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base_url = format!("http://{}", listener.local_addr().expect("addr"));
    let server = tokio::spawn(serve(listener, bodies));

    let home = TempDir::new().expect("home dir");
    if let Some(config) = config {
        let michin_dir = home.path().join(".michin");
        std::fs::create_dir_all(&michin_dir).expect("create .michin");
        std::fs::write(michin_dir.join("config.toml"), config).expect("write config.toml");
    }
    let work = TempDir::new().expect("work dir");
    let output = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_michin"))
            .env("HOME", home.path())
            .env("MIMO_API_KEY", "test-key")
            .env("MIMO_BASE_URL", &base_url)
            .arg("-m")
            .arg("mimo-v2.6-pro")
            .arg("-C")
            .arg(work.path())
            .arg("prompt")
            .arg("run the failing command")
            .output()
            .expect("run michin")
    })
    .await
    .expect("join");
    server.abort();
    output
}

#[tokio::test]
async fn prompt_exits_zero_after_recovered_tool_error() {
    let output = run_prompt(vec![failing_bash_call(3), FINAL_ANSWER.into()], None).await;

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("[tool:bash] error"), "stderr: {stderr}");
    assert!(
        output.status.success(),
        "status: {}\nstderr: {stderr}",
        output.status
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "done");
}

#[tokio::test]
async fn prompt_exits_non_zero_when_model_only_returns_empty_responses() {
    let output = run_prompt(vec![EMPTY_ANSWER.into(); 3], None).await;

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "stderr: {stderr}");
    assert!(stderr.contains("NoopAfterRetry"), "stderr: {stderr}");
}

#[tokio::test]
async fn prompt_exits_non_zero_and_names_limit_at_max_tool_rounds() {
    let bodies = (1..=3).map(failing_bash_call).collect();
    let output = run_prompt(bodies, Some("[agent]\nmax_tool_rounds = 2\n")).await;

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "stderr: {stderr}");
    assert_eq!(
        stderr.matches("[tool:bash] error").count(),
        2,
        "stderr: {stderr}"
    );
    assert!(stderr.contains("MaxToolRounds"), "stderr: {stderr}");
    assert!(stderr.contains("limit 2 rounds"), "stderr: {stderr}");
}

#[tokio::test]
async fn prompt_exits_non_zero_when_repeat_guard_stops_turn() {
    let bodies = vec![failing_bash_call(1); 3];
    let output = run_prompt(bodies, Some("[agent]\nmax_same_tool_call_repeats = 1\n")).await;

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "stderr: {stderr}");
    assert_eq!(
        stderr.matches("[tool:bash] error").count(),
        1,
        "stderr: {stderr}"
    );
    assert!(stderr.contains("RepeatedToolCalls"), "stderr: {stderr}");
}
