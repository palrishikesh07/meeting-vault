use std::path::PathBuf;
use std::sync::Arc;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

use crate::config::AppSettings;

pub struct MediaServerInfo {
    pub port: u16,
    pub token: String,
}

pub async fn start_media_server(settings: Arc<Mutex<AppSettings>>) -> std::io::Result<MediaServerInfo> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let token = generate_token();
    let expected_token = token.clone();

    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let s = Arc::clone(&settings);
                    let tok = expected_token.clone();
                    tokio::spawn(async move {
                        let _ = handle_connection(stream, s, &tok).await;
                    });
                }
                Err(e) => {
                    tracing::warn!("Media server accept error: {e}");
                    break;
                }
            }
        }
    });

    Ok(MediaServerInfo { port, token })
}

fn generate_token() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    format!("{:016x}{:08x}", now ^ 0x9e3779b97f4a7c15, pid)
}

async fn handle_connection(
    mut stream: TcpStream,
    settings: Arc<Mutex<AppSettings>>,
    expected_token: &str,
) -> std::io::Result<()> {
    let mut header_buf = vec![0u8; 8192];
    let n = stream.read(&mut header_buf).await?;
    if n == 0 {
        return Ok(());
    }

    let req = String::from_utf8_lossy(&header_buf[..n]);
    let mut lines = req.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");

    if method != "GET" && method != "HEAD" {
        stream
            .write_all(b"HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(());
    }

    let (path_part, query_part) = target.split_once('?').unwrap_or((target, ""));
    let mut req_token = "";
    for kv in query_part.split('&') {
        if let Some((k, v)) = kv.split_once('=') {
            if k == "token" {
                req_token = v;
            }
        }
    }

    if req_token != expected_token {
        stream
            .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(());
    }

    let Some(encoded_id) = path_part.strip_prefix("/video/") else {
        stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(());
    };

    let session_id = percent_decode(encoded_id);
    if session_id.is_empty()
        || session_id.contains("..")
        || session_id.contains('/')
        || session_id.contains('\\')
    {
        stream
            .write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(());
    }

    let output_dir = { settings.lock().await.output_dir.clone() };
    let session_dir = PathBuf::from(output_dir).join(&session_id);
    let recording_mp4 = session_dir.join("recording.mp4");
    let separate_mp4 = session_dir.join("video.mp4");
    let video_path = if recording_mp4.exists() {
        recording_mp4
    } else if separate_mp4.exists() {
        separate_mp4
    } else {
        stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(());
    };

    let mut file = File::open(&video_path).await?;
    let total_len = file.metadata().await?.len();
    if total_len == 0 {
        stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(());
    }

    let range_header = lines
        .find_map(|line| {
            let (name, val) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("range") {
                Some(val.trim().to_string())
            } else {
                None
            }
        });

    let (status_line, start, end) = if let Some(range_val) = range_header {
        if let Some((s, e)) = parse_byte_range(&range_val, total_len) {
            ("HTTP/1.1 206 Partial Content", s, e)
        } else {
            let hdr = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total_len}\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(hdr.as_bytes()).await?;
            return Ok(());
        }
    } else {
        ("HTTP/1.1 200 OK", 0, total_len - 1)
    };

    let content_len = end - start + 1;
    let mut headers = format!(
        "{status_line}\r\n\
         Content-Type: video/mp4\r\n\
         Accept-Ranges: bytes\r\n\
         Content-Length: {content_len}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n"
    );
    if status_line.starts_with("HTTP/1.1 206") {
        headers.push_str(&format!("Content-Range: bytes {start}-{end}/{total_len}\r\n"));
    }
    headers.push_str("\r\n");

    stream.write_all(headers.as_bytes()).await?;
    if method == "HEAD" {
        return Ok(());
    }

    file.seek(SeekFrom::Start(start)).await?;
    let mut remaining = content_len;
    let mut buf = vec![0u8; 64 * 1024];
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        let read_n = file.read(&mut buf[..to_read]).await?;
        if read_n == 0 {
            break;
        }
        stream.write_all(&buf[..read_n]).await?;
        remaining -= read_n as u64;
    }
    stream.flush().await?;
    Ok(())
}

fn parse_byte_range(header: &str, total_len: u64) -> Option<(u64, u64)> {
    let spec = header.strip_prefix("bytes=")?;
    let first_range = spec.split(',').next()?.trim();
    let (start_str, end_str) = first_range.split_once('-')?;

    if start_str.is_empty() {
        let suffix: u64 = end_str.parse().ok()?;
        if suffix == 0 || total_len == 0 {
            return None;
        }
        let start = total_len.saturating_sub(suffix);
        return Some((start, total_len - 1));
    }

    let start: u64 = start_str.parse().ok()?;
    if start >= total_len {
        return None;
    }
    let end = if end_str.is_empty() {
        total_len - 1
    } else {
        end_str.parse::<u64>().ok()?.min(total_len - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

fn percent_decode(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_http_byte_ranges() {
        assert_eq!(parse_byte_range("bytes=0-1023", 5000), Some((0, 1023)));
        assert_eq!(parse_byte_range("bytes=100-", 5000), Some((100, 4999)));
        assert_eq!(parse_byte_range("bytes=-500", 5000), Some((4500, 4999)));
        assert_eq!(parse_byte_range("bytes=6000-", 5000), None);
    }

    #[test]
    fn decodes_percent_encoded_session_ids() {
        assert_eq!(percent_decode("2026-12-07%20Interview"), "2026-12-07 Interview");
    }
}
