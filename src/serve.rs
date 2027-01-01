use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tracing::{info, warn};

const MAX_REQUEST_BYTES: usize = 8192;
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONCURRENT_CONNECTIONS: usize = 64;

enum ResolveResult {
    File(PathBuf),
    Forbidden,
    NotFound,
}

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

fn has_dotfile_component(path: &Path) -> bool {
    path.components().any(|comp| match comp {
        Component::Normal(seg) => seg.to_string_lossy().starts_with('.'),
        _ => true,
    })
}

async fn resolve_safe_path(canon_root: &Path, path_only: &str) -> ResolveResult {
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
                // Do not expose dotfiles like .radar-manifest.json
                if seg.to_string_lossy().starts_with('.') {
                    return ResolveResult::Forbidden;
                }
                clean.push(seg);
            }
            _ => return ResolveResult::Forbidden,
        }
    }

    let mut candidate = canon_root.join(clean);
    let meta = match tokio::fs::metadata(&candidate).await {
        Ok(m) => m,
        Err(_) => return ResolveResult::NotFound,
    };
    if meta.is_dir() {
        candidate = candidate.join("index.html");
    }

    let canon_target = match tokio::fs::canonicalize(&candidate).await {
        Ok(p) => p,
        Err(err) if err.kind() == ErrorKind::NotFound => return ResolveResult::NotFound,
        Err(_) => return ResolveResult::Forbidden,
    };
    // Ensure symlinks cannot escape root or resolve to hidden dotfiles inside root.
    let Ok(rel_canon) = canon_target.strip_prefix(canon_root) else {
        return ResolveResult::Forbidden;
    };
    if rel_canon.as_os_str().is_empty() || has_dotfile_component(rel_canon) {
        return ResolveResult::Forbidden;
    }

    ResolveResult::File(canon_target)
}

async fn read_request_line(stream: &mut TcpStream) -> Option<String> {
    let mut buf = vec![0u8; MAX_REQUEST_BYTES];
    let mut total = 0usize;
    let read_fut = async {
        loop {
            if total >= buf.len() {
                break;
            }
            match stream.read(&mut buf[total..]).await {
                Ok(0) => break,
                Ok(n) => {
                    total += n;
                    if buf[..total].contains(&b'\n') {
                        break;
                    }
                }
                Err(_) => return None,
            }
        }
        if total == 0 {
            None
        } else {
            Some(String::from_utf8_lossy(&buf[..total]).into_owned())
        }
    };
    tokio::time::timeout(READ_TIMEOUT, read_fut).await.ok()?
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

async fn handle_connection(mut stream: TcpStream, canon_root: Arc<PathBuf>) {
    let Some(req_str) = read_request_line(&mut stream).await else {
        return;
    };
    let first_line = req_str.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let path_only = target.split('?').next().unwrap_or("/");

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

    if path_only == "/healthz" {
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

    let file_path = match resolve_safe_path(&canon_root, path_only).await {
        ResolveResult::File(p) => p,
        ResolveResult::Forbidden => {
            write_response(
                &mut stream,
                "403 Forbidden",
                "text/plain; charset=utf-8",
                b"Forbidden\n",
                head_only,
            )
            .await;
            return;
        }
        ResolveResult::NotFound => {
            write_response(
                &mut stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                b"Not Found\n",
                head_only,
            )
            .await;
            return;
        }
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
    let canon_root = Arc::new(tokio::fs::canonicalize(public_dir).await?);
    let listener = TcpListener::bind(&bind_addr).await?;
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));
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
                let Ok(permit) = Arc::clone(&semaphore).acquire_owned().await else {
                    break;
                };
                let root_clone = Arc::clone(&canon_root);
                tokio::spawn(async move {
                    let _permit = permit;
                    handle_connection(stream, root_clone).await;
                });
            }
            Err(err) => {
                warn!("Accept error on dashboard listener: {err}");
            }
        }
    }
    Ok(())
}
