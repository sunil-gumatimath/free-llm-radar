use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tracing::{info, warn};

const MAX_REQUEST_BYTES: usize = 8192;

fn content_type_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" | "htm" => "text/html; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "xml" => "application/rss+xml; charset=utf-8",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "css" => "text/css; charset=utf-8",
        "js" => "application/javascript; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    }
}

fn resolve_safe_path(root: &Path, url_path: &str) -> Option<PathBuf> {
    let path_only = url_path.split('?').next().unwrap_or("/");
    let trimmed = path_only.trim_start_matches('/');
    let rel = if trimmed.is_empty() {
        "index.html"
    } else {
        trimmed
    };

    let mut clean = PathBuf::new();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                // Do not expose dotfiles like .radar-manifest.json
                if s.starts_with('.') {
                    return None;
                }
                clean.push(seg);
            }
            _ => return None,
        }
    }

    let candidate = root.join(clean);
    if candidate.is_dir() {
        Some(candidate.join("index.html"))
    } else {
        Some(candidate)
    }
}

async fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    head_only: bool,
) {
    let header = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-cache\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    if stream.write_all(header.as_bytes()).await.is_ok() && !head_only {
        let _ = stream.write_all(body).await;
    }
    let _ = stream.shutdown().await;
}

async fn handle_connection(mut stream: TcpStream, root: Arc<PathBuf>) {
    let mut buf = vec![0u8; MAX_REQUEST_BYTES];
    let n = match stream.read(&mut buf).await {
        Ok(0) | Err(_) => return,
        Ok(n) => n,
    };
    let req_str = String::from_utf8_lossy(&buf[..n]);
    let first_line = req_str.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");

    if method != "GET" && method != "HEAD" {
        write_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            b"Method Not Allowed\n",
            false,
        )
        .await;
        return;
    }
    let head_only = method == "HEAD";

    if target == "/healthz" {
        write_response(
            &mut stream,
            "200 OK",
            "application/json; charset=utf-8",
            br#"{"ok":true}"#,
            head_only,
        )
        .await;
        return;
    }

    let Some(file_path) = resolve_safe_path(&root, target) else {
        write_response(
            &mut stream,
            "403 Forbidden",
            "text/plain; charset=utf-8",
            b"Forbidden\n",
            head_only,
        )
        .await;
        return;
    };

    match tokio::fs::read(&file_path).await {
        Ok(bytes) => {
            let ct = content_type_for(&file_path);
            write_response(&mut stream, "200 OK", ct, &bytes, head_only).await;
        }
        Err(_) => {
            write_response(
                &mut stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                b"Not Found\n",
                head_only,
            )
            .await;
        }
    }
}

pub async fn serve_dashboard(public_dir: &Path, host: &str, port: u16) -> Result<()> {
    let bind_addr = format!("{host}:{port}");
    let listener = TcpListener::bind(&bind_addr).await?;
    let root = Arc::new(public_dir.to_path_buf());
    info!(
        "Serving free-llm-radar dashboard from {} on http://{bind_addr}",
        public_dir.display()
    );
    println!(
        "Serving free-llm-radar dashboard from {} on http://{bind_addr}",
        public_dir.display()
    );

    loop {
        match listener.accept().await {
            Ok((stream, _peer)) => {
                let root_clone = Arc::clone(&root);
                tokio::spawn(async move {
                    handle_connection(stream, root_clone).await;
                });
            }
            Err(err) => {
                warn!("Accept error on dashboard listener: {err}");
            }
        }
    }
}
