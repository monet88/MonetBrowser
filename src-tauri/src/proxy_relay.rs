use crate::space::proxy::{ProxyEntry, ProxyKind};
use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use zeroize::Zeroizing;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const HEAD_READ_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_HEAD_BYTES: usize = 64 * 1024;

enum UpstreamStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for UpstreamStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            UpstreamStream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            UpstreamStream::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for UpstreamStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            UpstreamStream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            UpstreamStream::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            UpstreamStream::Plain(s) => Pin::new(s).poll_flush(cx),
            UpstreamStream::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            UpstreamStream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            UpstreamStream::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

pub struct ProxyRelayHandle {
    local_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
}

impl ProxyRelayHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn port(&self) -> u16 {
        self.local_addr.port()
    }

    pub fn proxy_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.local_addr.port())
    }

    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for ProxyRelayHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct ProxyRelay;

impl ProxyRelay {
    pub async fn start(proxy: &ProxyEntry) -> Result<ProxyRelayHandle> {
        Self::start_with_tls(proxy, outer_tls()).await
    }

    async fn start_with_tls(
        proxy: &ProxyEntry,
        tls_cfg: Arc<rustls::ClientConfig>,
    ) -> Result<ProxyRelayHandle> {
        if !matches!(proxy.kind, ProxyKind::Http | ProxyKind::Https) {
            anyhow::bail!("proxy relay only supports HTTP and HTTPS proxies");
        }
        if proxy.host.trim().is_empty() || proxy.port == 0 {
            anyhow::bail!("proxy has invalid host or port");
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("bind loopback proxy relay")?;
        let local_addr = listener
            .local_addr()
            .context("read loopback proxy relay address")?;

        let creds = Zeroizing::new(format!("{}:{}", proxy.username, proxy.password));
        let auth_header = Zeroizing::new(format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(creds.as_bytes())
        ));
        let cfg = Arc::new(RelayConfig {
            upstream_host: proxy.host.trim().to_string(),
            upstream_port: proxy.port,
            upstream_tls: matches!(proxy.kind, ProxyKind::Https),
            auth_header,
            tls_cfg,
        });

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let (client, _) = match accepted {
                            Ok(pair) => pair,
                            Err(e) => {
                                eprintln!("[proxy_relay] accept error: {e}");
                                tokio::time::sleep(Duration::from_millis(50)).await;
                                continue;
                            }
                        };
                        let _ = client.set_nodelay(true);
                        let cfg = cfg.clone();
                        let mut conn_shutdown = shutdown_rx.clone();
                        tokio::spawn(async move {
                            tokio::select! {
                                _ = conn_shutdown.changed() => {}
                                res = handle_client(client, cfg) => {
                                    if let Err(e) = res {
                                        eprintln!("[proxy_relay] connection error: {e:#}");
                                    }
                                }
                            }
                        });
                    }
                }
            }
        });

        Ok(ProxyRelayHandle {
            local_addr,
            shutdown_tx,
        })
    }
}

struct RelayConfig {
    upstream_host: String,
    upstream_port: u16,
    upstream_tls: bool,
    auth_header: Zeroizing<String>,
    tls_cfg: Arc<rustls::ClientConfig>,
}

fn outer_tls() -> Arc<rustls::ClientConfig> {
    static OUTER: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    OUTER
        .get_or_init(|| {
            let roots = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            let mut cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .expect("ring speaks TLS")
            .with_root_certificates(roots)
            .with_no_client_auth();
            cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
            Arc::new(cfg)
        })
        .clone()
}

async fn connect_upstream(cfg: &RelayConfig) -> Result<UpstreamStream> {
    let host_clean = cfg
        .upstream_host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let tcp = tokio::time::timeout(
        CONNECT_TIMEOUT,
        TcpStream::connect((host_clean, cfg.upstream_port)),
    )
    .await
    .map_err(|_| anyhow!("upstream proxy connect timed out"))?
    .context("connect to upstream proxy")?;
    let _ = tcp.set_nodelay(true);
    if cfg.upstream_tls {
        let name = rustls::pki_types::ServerName::try_from(host_clean.to_string())
            .context("invalid upstream TLS proxy server name")?;
        let tls = tokio::time::timeout(
            CONNECT_TIMEOUT,
            tokio_rustls::TlsConnector::from(cfg.tls_cfg.clone()).connect(name, tcp),
        )
        .await
        .map_err(|_| anyhow!("TLS handshake with HTTPS upstream proxy timed out"))?
        .context("TLS handshake with HTTPS upstream proxy failed")?;
        Ok(UpstreamStream::Tls(Box::new(tls)))
    } else {
        Ok(UpstreamStream::Plain(tcp))
    }
}

fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
}

async fn read_http_head<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut Vec<u8>,
) -> Result<Option<Vec<u8>>> {
    let mut chunk = [0u8; 2048];
    let mut scan_from = 0usize;
    loop {
        if let Some(rel) = find_head_end(&buf[scan_from..]) {
            let pos = scan_from + rel;
            let head = buf[..pos].to_vec();
            buf.drain(..pos);
            return Ok(Some(head));
        }
        scan_from = buf.len().saturating_sub(3);
        if buf.len() >= MAX_HEAD_BYTES {
            anyhow::bail!("HTTP head exceeded {MAX_HEAD_BYTES} bytes");
        }
        let n = tokio::time::timeout(HEAD_READ_TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| anyhow!("timed out reading HTTP head"))??;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            anyhow::bail!("unexpected EOF while reading HTTP head");
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyFraming {
    None,
    ContentLength(u64),
    Chunked,
    CloseDelimited,
}

fn split_crlf_lines(head: &[u8]) -> Vec<&[u8]> {
    let trimmed = head.strip_suffix(b"\r\n\r\n").unwrap_or(head);
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i + 1 < trimmed.len() {
        if &trimmed[i..i + 2] == b"\r\n" {
            out.push(&trimmed[start..i]);
            start = i + 2;
            i += 2;
        } else {
            i += 1;
        }
    }
    if start <= trimmed.len() {
        out.push(&trimmed[start..]);
    }
    out
}

fn trim_ascii_ows(mut b: &[u8]) -> &[u8] {
    while let Some(&first) = b.first() {
        if first == b' ' || first == b'\t' {
            b = &b[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = b.last() {
        if last == b' ' || last == b'\t' {
            b = &b[..b.len() - 1];
        } else {
            break;
        }
    }
    b
}

fn contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

fn parse_header_name_value(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let colon = line.iter().position(|&b| b == b':')?;
    Some((trim_ascii_ows(&line[..colon]), trim_ascii_ows(&line[colon + 1..])))
}

fn rewrite_request_head(
    head: &[u8],
    auth_header: &str,
    force_close: bool,
) -> Result<(String, BodyFraming, Vec<u8>)> {
    let lines = split_crlf_lines(head);
    let req_line = lines
        .first()
        .copied()
        .filter(|l| !l.is_empty())
        .ok_or_else(|| anyhow!("empty HTTP request line"))?;
    let method_bytes = req_line
        .split(|&b| b == b' ' || b == b'\t')
        .find(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("malformed HTTP request line"))?;
    let method = String::from_utf8_lossy(method_bytes).to_ascii_uppercase();

    let mut content_length: Option<u64> = None;
    let mut is_chunked = false;
    let mut out = Vec::with_capacity(head.len() + auth_header.len() + 64);
    out.extend_from_slice(req_line);
    out.extend_from_slice(b"\r\n");

    let has_upgrade = lines.iter().skip(1).any(|line| {
        parse_header_name_value(line)
            .is_some_and(|(name, _)| name.eq_ignore_ascii_case(b"upgrade"))
    });
    let has_conn_upgrade = lines.iter().skip(1).any(|line| {
        parse_header_name_value(line).is_some_and(|(name, val)| {
            name.eq_ignore_ascii_case(b"connection") && contains_ascii_ci(val, b"upgrade")
        })
    });
    let effective_force_close = force_close && !(has_upgrade && has_conn_upgrade);

    for &line in lines.iter().skip(1) {
        if line.is_empty() {
            continue;
        }
        if let Some((name, val)) = parse_header_name_value(line) {
            if name.eq_ignore_ascii_case(b"proxy-authorization")
                || name.eq_ignore_ascii_case(b"proxy-connection")
                || (effective_force_close && name.eq_ignore_ascii_case(b"connection"))
            {
                continue;
            }
            if name.eq_ignore_ascii_case(b"transfer-encoding")
                && contains_ascii_ci(val, b"chunked")
            {
                is_chunked = true;
            } else if name.eq_ignore_ascii_case(b"content-length") {
                let n = std::str::from_utf8(val)
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .ok_or_else(|| anyhow!("invalid Content-Length header"))?;
                if content_length.is_some_and(|prev| prev != n) {
                    anyhow::bail!("conflicting Content-Length headers");
                }
                content_length = Some(n);
            }
        }
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }

    out.extend_from_slice(b"Proxy-Authorization: ");
    out.extend_from_slice(auth_header.as_bytes());
    out.extend_from_slice(b"\r\n");
    if effective_force_close {
        out.extend_from_slice(b"Connection: close\r\n");
        out.extend_from_slice(b"Proxy-Connection: close\r\n");
    }
    out.extend_from_slice(b"\r\n");

    let framing = if is_chunked {
        BodyFraming::Chunked
    } else if let Some(n) = content_length {
        if n == 0 {
            BodyFraming::None
        } else {
            BodyFraming::ContentLength(n)
        }
    } else {
        BodyFraming::None
    };

    Ok((method, framing, out))
}

fn response_status_code(head: &[u8]) -> Option<u16> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut res = httparse::Response::new(&mut headers);
    let _ = res.parse(head);
    res.code
}

fn rewrite_response_head(
    head: &[u8],
    request_method: &str,
) -> (Option<u16>, BodyFraming, Vec<u8>) {
    let code = response_status_code(head);
    let lines = split_crlf_lines(head);
    let status_line = lines.first().copied().unwrap_or(&[]);

    let mut content_length: Option<u64> = None;
    let mut is_chunked = false;
    let mut out = Vec::with_capacity(head.len() + 64);
    out.extend_from_slice(status_line);
    out.extend_from_slice(b"\r\n");

    let is_interim = code.is_some_and(|c| (100..200).contains(&c));
    for &line in lines.iter().skip(1) {
        if line.is_empty() {
            continue;
        }
        if let Some((name, val)) = parse_header_name_value(line) {
            if !is_interim
                && (name.eq_ignore_ascii_case(b"connection")
                    || name.eq_ignore_ascii_case(b"proxy-connection")
                    || name.eq_ignore_ascii_case(b"keep-alive"))
            {
                continue;
            }
            if name.eq_ignore_ascii_case(b"transfer-encoding")
                && contains_ascii_ci(val, b"chunked")
            {
                is_chunked = true;
            } else if name.eq_ignore_ascii_case(b"content-length") {
                if let Ok(n) = std::str::from_utf8(val).unwrap_or("").trim().parse::<u64>() {
                    content_length = Some(n);
                }
            }
        }
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }

    if !is_interim {
        out.extend_from_slice(b"Connection: close\r\n");
        out.extend_from_slice(b"Proxy-Connection: close\r\n");
    }
    out.extend_from_slice(b"\r\n");

    let no_body = request_method == "HEAD"
        || is_interim
        || matches!(code, Some(204 | 304));
    let framing = if no_body {
        BodyFraming::None
    } else if is_chunked {
        BodyFraming::Chunked
    } else if let Some(n) = content_length {
        if n == 0 {
            BodyFraming::None
        } else {
            BodyFraming::ContentLength(n)
        }
    } else {
        BodyFraming::CloseDelimited
    };

    (code, framing, out)
}

async fn forward_exact<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    writer: &mut W,
    mut remaining: u64,
) -> Result<()> {
    while remaining > 0 {
        if !buf.is_empty() {
            let take = (buf.len() as u64).min(remaining) as usize;
            writer.write_all(&buf[..take]).await?;
            buf.drain(..take);
            remaining -= take as u64;
            continue;
        }
        let mut tmp = [0u8; 8192];
        let max_read = (tmp.len() as u64).min(remaining) as usize;
        let n = reader.read(&mut tmp[..max_read]).await?;
        if n == 0 {
            anyhow::bail!("unexpected EOF while forwarding fixed-length HTTP body");
        }
        writer.write_all(&tmp[..n]).await?;
        remaining -= n as u64;
    }
    Ok(())
}

async fn read_crlf_line<R: AsyncRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> Result<Vec<u8>> {
    let mut tmp = [0u8; 1024];
    let mut scan_from = 0usize;
    loop {
        if let Some(rel) = buf[scan_from..].windows(2).position(|w| w == b"\r\n") {
            let end = scan_from + rel + 2;
            let line = buf[..end].to_vec();
            buf.drain(..end);
            return Ok(line);
        }
        scan_from = buf.len().saturating_sub(1);
        if buf.len() >= MAX_HEAD_BYTES {
            anyhow::bail!("chunked line exceeded {MAX_HEAD_BYTES} bytes");
        }
        let n = tokio::time::timeout(HEAD_READ_TIMEOUT, reader.read(&mut tmp))
            .await
            .map_err(|_| anyhow!("timed out reading chunked HTTP body"))??;
        if n == 0 {
            anyhow::bail!("unexpected EOF reading chunked HTTP body");
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

async fn forward_chunked<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    writer: &mut W,
) -> Result<()> {
    loop {
        let size_line = read_crlf_line(reader, buf).await?;
        writer.write_all(&size_line).await?;
        let trimmed = size_line.strip_suffix(b"\r\n").unwrap_or(&size_line);
        let hex_part = trimmed.split(|&b| b == b';').next().unwrap_or(&[]);
        let hex_str = std::str::from_utf8(hex_part)
            .context("non-UTF8 chunk size")?
            .trim();
        let size = u64::from_str_radix(hex_str, 16).context("invalid HTTP chunk size")?;
        if size == 0 {
            loop {
                let trailer = read_crlf_line(reader, buf).await?;
                writer.write_all(&trailer).await?;
                if trailer == b"\r\n" {
                    return Ok(());
                }
            }
        }
        let to_forward = size
            .checked_add(2)
            .ok_or_else(|| anyhow!("HTTP chunk size overflow"))?;
        forward_exact(reader, buf, writer, to_forward).await?;
    }
}

async fn forward_body<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    writer: &mut W,
    framing: BodyFraming,
) -> Result<()> {
    match framing {
        BodyFraming::None => Ok(()),
        BodyFraming::ContentLength(n) => forward_exact(reader, buf, writer, n).await,
        BodyFraming::Chunked => forward_chunked(reader, buf, writer).await,
        BodyFraming::CloseDelimited => {
            if !buf.is_empty() {
                writer.write_all(buf).await?;
                buf.clear();
            }
            tokio::io::copy(reader, writer).await?;
            Ok(())
        }
    }
}

async fn handle_client(mut client: TcpStream, cfg: Arc<RelayConfig>) -> Result<()> {
    let mut client_buf = Vec::with_capacity(2048);
    let Some(req_head) = read_http_head(&mut client, &mut client_buf).await? else {
        return Ok(());
    };
    let is_connect_hint = req_head
        .split(|&b| b == b' ' || b == b'\t')
        .find(|s| !s.is_empty())
        .is_some_and(|m| m.eq_ignore_ascii_case(b"CONNECT"));
    let (method, req_framing, rewritten) =
        rewrite_request_head(&req_head, &cfg.auth_header, !is_connect_hint)?;

    let mut upstream = match connect_upstream(&cfg).await {
        Ok(u) => u,
        Err(e) => {
            let _ = client
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
                .await;
            let _ = client.shutdown().await;
            return Err(e);
        }
    };

    upstream.write_all(&rewritten).await?;

    if method == "CONNECT" {
        if !client_buf.is_empty() {
            upstream.write_all(&client_buf).await?;
            client_buf.clear();
        }
        upstream.flush().await?;

        let mut up_buf = Vec::with_capacity(2048);
        let Some(resp_head) = read_http_head(&mut upstream, &mut up_buf).await? else {
            let _ = client
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
                .await;
            let _ = client.shutdown().await;
            return Ok(());
        };
        let code = response_status_code(&resp_head).unwrap_or(0);
        if (200..300).contains(&code) {
            client.write_all(&resp_head).await?;
            if !up_buf.is_empty() {
                client.write_all(&up_buf).await?;
                up_buf.clear();
            }
            client.flush().await?;
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        } else {
            let (_, resp_framing, rewritten_resp) = rewrite_response_head(&resp_head, &method);
            client.write_all(&rewritten_resp).await?;
            forward_body(&mut upstream, &mut up_buf, &mut client, resp_framing).await?;
            client.flush().await?;
        }
        return Ok(());
    }

    // Forward ONLY the first request's body so pipelined requests can never
    // reach upstream without `Proxy-Authorization`.
    forward_body(&mut client, &mut client_buf, &mut upstream, req_framing).await?;
    upstream.flush().await?;

    let mut up_buf = Vec::with_capacity(2048);
    loop {
        let Some(resp_head) = read_http_head(&mut upstream, &mut up_buf).await? else {
            break;
        };
        let (code, resp_framing, rewritten_resp) = rewrite_response_head(&resp_head, &method);
        if code == Some(101) {
            client.write_all(&resp_head).await?;
            if !up_buf.is_empty() {
                client.write_all(&up_buf).await?;
                up_buf.clear();
            }
            client.flush().await?;
            if !client_buf.is_empty() {
                upstream.write_all(&client_buf).await?;
                client_buf.clear();
                upstream.flush().await?;
            }
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            return Ok(());
        }
        client.write_all(&rewritten_resp).await?;
        if code.is_some_and(|c| (100..200).contains(&c)) {
            client.flush().await?;
            continue;
        }
        forward_body(&mut upstream, &mut up_buf, &mut client, resp_framing).await?;
        client.flush().await?;
        break;
    }

    let _ = upstream.shutdown().await;
    drop(upstream);
    let _ = client.shutdown().await;
    // Drain unread pipelined bytes briefly after sending FIN so Windows Winsock
    // does not emit RST (`WSAECONNRESET`) before the client finishes reading Response 1.
    let _ = tokio::time::timeout(Duration::from_millis(50), async {
        let mut sink = [0u8; 2048];
        let mut drained = 0usize;
        while drained < 16 * 1024 {
            match client.read(&mut sink).await {
                Ok(0) | Err(_) => break,
                Ok(n) => drained += n,
            }
        }
    })
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_proxy(kind: ProxyKind, port: u16) -> ProxyEntry {
        ProxyEntry {
            id: "px1".into(),
            name: "test".into(),
            kind,
            host: "127.0.0.1".into(),
            port,
            username: "alice".into(),
            password: "s3cr3t:pass".into(),
            country: String::new(),
            notes: String::new(),
        }
    }

    #[tokio::test]
    async fn connect_tunnel_injects_proxy_auth_and_relays_bytes() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut sock, _) = upstream.accept().await.unwrap();
            let mut buf = Vec::new();
            let head = read_http_head(&mut sock, &mut buf).await.unwrap().unwrap();
            let head_str = String::from_utf8(head).unwrap();
            let expected_b64 =
                base64::engine::general_purpose::STANDARD.encode(b"alice:s3cr3t:pass");
            assert!(
                head_str.starts_with("CONNECT example.com:443 HTTP/1.1\r\n"),
                "{head_str}"
            );
            assert!(
                head_str.contains(&format!("Proxy-Authorization: Basic {expected_b64}\r\n")),
                "{head_str}"
            );
            sock.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
            let mut echo = [0u8; 5];
            sock.read_exact(&mut echo).await.unwrap();
            assert_eq!(&echo, b"hello");
            sock.write_all(b"world").await.unwrap();
        });

        let relay = ProxyRelay::start(&test_proxy(ProxyKind::Http, up_port))
            .await
            .unwrap();
        let mut client = TcpStream::connect(relay.local_addr()).await.unwrap();
        client
            .write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n")
            .await
            .unwrap();
        let mut resp_buf = Vec::new();
        let resp_head = read_http_head(&mut client, &mut resp_buf)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response_status_code(&resp_head), Some(200));
        client.write_all(b"hello").await.unwrap();
        let mut reply = [0u8; 5];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"world");

        server.await.unwrap();
        relay.stop();
    }

    #[tokio::test]
    async fn plain_http_request_replaces_existing_auth_and_forces_close() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut sock, _) = upstream.accept().await.unwrap();
            let mut buf = Vec::new();
            let head = read_http_head(&mut sock, &mut buf).await.unwrap().unwrap();
            let head_str = String::from_utf8(head).unwrap();
            let expected_b64 =
                base64::engine::general_purpose::STANDARD.encode(b"alice:s3cr3t:pass");
            assert!(head_str.starts_with("POST http://example.com/api HTTP/1.1\r\n"));
            assert!(!head_str.contains("stale-cred"), "{head_str}");
            assert!(
                head_str.contains(&format!("Proxy-Authorization: Basic {expected_b64}\r\n")),
                "{head_str}"
            );
            assert!(head_str.contains("Connection: close\r\n"), "{head_str}");
            assert!(head_str.contains("Proxy-Connection: close\r\n"), "{head_str}");
            while buf.len() < 4 {
                let mut b = [0u8; 16];
                let n = sock.read(&mut b).await.unwrap();
                assert!(n > 0);
                buf.extend_from_slice(&b[..n]);
            }
            assert_eq!(&buf, b"ping");
            sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\npong")
                .await
                .unwrap();
        });

        let relay = ProxyRelay::start(&test_proxy(ProxyKind::Http, up_port))
            .await
            .unwrap();
        let mut client = TcpStream::connect(relay.local_addr()).await.unwrap();
        client
            .write_all(
                b"POST http://example.com/api HTTP/1.1\r\n\
                  Host: example.com\r\n\
                  Proxy-Authorization: Basic stale-cred\r\n\
                  Proxy-Connection: keep-alive\r\n\
                  Content-Length: 4\r\n\r\nping",
            )
            .await
            .unwrap();
        let mut resp = Vec::new();
        client.read_to_end(&mut resp).await.unwrap();
        let resp_str = String::from_utf8(resp).unwrap();
        assert!(resp_str.contains("Connection: close\r\n"), "{resp_str}");
        assert!(resp_str.contains("Proxy-Connection: close\r\n"), "{resp_str}");
        assert!(resp_str.ends_with("pong"), "{resp_str}");

        server.await.unwrap();
        relay.stop();
    }

    #[tokio::test]
    async fn keep_alive_upstream_and_pipelined_second_request_never_bypass_auth() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();

        let server = tokio::spawn(async move {
            let (mut sock, _) = upstream.accept().await.unwrap();
            let mut buf = Vec::new();
            let head = read_http_head(&mut sock, &mut buf).await.unwrap().unwrap();
            let head_str = String::from_utf8(head).unwrap();
            let expected_b64 =
                base64::engine::general_purpose::STANDARD.encode(b"alice:s3cr3t:pass");
            assert!(head_str.starts_with("GET http://example.com/one HTTP/1.1\r\n"));
            assert!(head_str.contains(&format!("Proxy-Authorization: Basic {expected_b64}\r\n")));
            assert!(buf.is_empty(), "pipelined 2nd request must never reach upstream: {buf:?}");

            // Upstream deliberately keeps socket open with keep-alive header.
            sock.write_all(
                b"HTTP/1.1 200 OK\r\nConnection: keep-alive\r\nProxy-Connection: keep-alive\r\nContent-Length: 4\r\n\r\nbody",
            )
            .await
            .unwrap();
            sock.flush().await.unwrap();

            // Keep upstream open until client has already finished reading response + EOF.
            let _ = done_rx.await;
            let mut extra = [0u8; 32];
            let n = tokio::time::timeout(Duration::from_millis(100), sock.read(&mut extra))
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or(0);
            assert_eq!(n, 0, "no 2nd request bytes may reach upstream");
        });

        let relay = ProxyRelay::start(&test_proxy(ProxyKind::Http, up_port))
            .await
            .unwrap();
        let mut client = TcpStream::connect(relay.local_addr()).await.unwrap();
        // Send Request 1 AND a pipelined Request 2 together.
        client
            .write_all(
                b"GET http://example.com/one HTTP/1.1\r\nHost: example.com\r\n\r\n\
                  GET http://example.com/two HTTP/1.1\r\nHost: example.com\r\n\r\n",
            )
            .await
            .unwrap();

        let mut resp = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), client.read_to_end(&mut resp))
            .await
            .expect("relay must close client after Content-Length even when upstream stays open")
            .unwrap();
        let resp_str = String::from_utf8(resp).unwrap();
        assert!(resp_str.contains("Connection: close\r\n"), "{resp_str}");
        assert!(resp_str.contains("Proxy-Connection: close\r\n"), "{resp_str}");
        assert!(!resp_str.to_ascii_lowercase().contains("keep-alive"), "{resp_str}");
        assert!(resp_str.ends_with("body"), "{resp_str}");

        let _ = done_tx.send(());
        server.await.unwrap();
        relay.stop();
    }

    #[tokio::test]
    async fn obs_text_bytes_in_http_headers_are_preserved_losslessly() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut sock, _) = upstream.accept().await.unwrap();
            let mut buf = Vec::new();
            let head = read_http_head(&mut sock, &mut buf).await.unwrap().unwrap();
            assert!(head.windows(6).any(|w| w == b"X-Obs:"));
            assert!(head.windows(4).any(|w| w == b"\x80\xFE\xFF\r"));
            sock.write_all(b"HTTP/1.1 200 OK\r\nX-Reply: \xA1\xFF\r\nContent-Length: 2\r\n\r\nok")
                .await
                .unwrap();
        });

        let relay = ProxyRelay::start(&test_proxy(ProxyKind::Http, up_port))
            .await
            .unwrap();
        let mut client = TcpStream::connect(relay.local_addr()).await.unwrap();
        client
            .write_all(b"GET http://example.com/ HTTP/1.1\r\nHost: example.com\r\nX-Obs: \x80\xFE\xFF\r\n\r\n")
            .await
            .unwrap();
        let mut resp = Vec::new();
        client.read_to_end(&mut resp).await.unwrap();
        assert!(resp.windows(2).any(|w| w == b"\xA1\xFF"));
        assert!(resp.ends_with(b"ok"));

        server.await.unwrap();
        relay.stop();
    }

    #[tokio::test]
    async fn https_upstream_uses_tls_before_connect() {
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
            .unwrap();
        let (server_tls, key) = team_wire::server_config(pkcs8.as_ref()).unwrap();
        let client_tls = team_wire::client_config(team_wire::Pin::to(key));
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (tcp, _) = upstream.accept().await.unwrap();
            let mut tls = tokio_rustls::TlsAcceptor::from(server_tls)
                .accept(tcp)
                .await
                .unwrap();
            let mut buf = Vec::new();
            let head = read_http_head(&mut tls, &mut buf).await.unwrap().unwrap();
            let head_str = String::from_utf8(head).unwrap();
            let expected_b64 =
                base64::engine::general_purpose::STANDARD.encode(b"alice:s3cr3t:pass");
            assert!(head_str.contains(&format!("Proxy-Authorization: Basic {expected_b64}\r\n")));
            tls.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
            let mut echo = [0u8; 3];
            tls.read_exact(&mut echo).await.unwrap();
            assert_eq!(&echo, b"tls");
            tls.write_all(b"ok!").await.unwrap();
        });

        let mut proxy = test_proxy(ProxyKind::Https, up_port);
        proxy.host = "localhost".into();
        let relay = ProxyRelay::start_with_tls(&proxy, client_tls)
            .await
            .unwrap();
        let mut client = TcpStream::connect(relay.local_addr()).await.unwrap();
        client
            .write_all(b"CONNECT target.test:443 HTTP/1.1\r\nHost: target.test:443\r\n\r\n")
            .await
            .unwrap();
        let mut resp_buf = Vec::new();
        let resp_head = read_http_head(&mut client, &mut resp_buf)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response_status_code(&resp_head), Some(200));
        client.write_all(b"tls").await.unwrap();
        let mut reply = [0u8; 3];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"ok!");

        server.await.unwrap();
        relay.stop();
    }

    #[tokio::test]
    async fn chunk_size_overflow_errors_without_panic() {
        let raw = b"ffffffffffffffff\r\nhello\r\n0\r\n\r\n";
        let mut reader = std::io::Cursor::new(raw.as_slice());
        let mut buf = Vec::new();
        let mut out = Vec::new();
        let err = forward_chunked(&mut reader, &mut buf, &mut out)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("overflow"), "{err}");
    }

    #[tokio::test]
    async fn connect_non_2xx_forwards_error_body() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = upstream.accept().await.unwrap();
            let mut buf = Vec::new();
            let _ = read_http_head(&mut sock, &mut buf).await.unwrap().unwrap();
            sock.write_all(
                b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 7\r\n\r\nbadauth",
            )
            .await
            .unwrap();
        });
        let relay = ProxyRelay::start(&test_proxy(ProxyKind::Http, up_port))
            .await
            .unwrap();
        let mut client = TcpStream::connect(relay.local_addr()).await.unwrap();
        client
            .write_all(b"CONNECT target.test:443 HTTP/1.1\r\nHost: target.test:443\r\n\r\n")
            .await
            .unwrap();
        let mut resp = Vec::new();
        client.read_to_end(&mut resp).await.unwrap();
        let text = String::from_utf8_lossy(&resp);
        assert!(text.contains("407 Proxy Authentication Required"), "{text}");
        assert!(text.ends_with("badauth"), "{text}");
        server.await.unwrap();
        relay.stop();
    }

    #[tokio::test]
    async fn switching_protocols_101_upgrades_to_bidirectional_tunnel() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = upstream.accept().await.unwrap();
            let mut buf = Vec::new();
            let head = read_http_head(&mut sock, &mut buf).await.unwrap().unwrap();
            let head_str = String::from_utf8_lossy(&head);
            assert!(
                head_str.to_ascii_lowercase().contains("connection: upgrade"),
                "{head_str}"
            );
            assert!(head_str.contains("Proxy-Authorization: Basic "), "{head_str}");
            sock.write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
            )
            .await
            .unwrap();
            let mut ping = [0u8; 4];
            sock.read_exact(&mut ping).await.unwrap();
            assert_eq!(&ping, b"ping");
            sock.write_all(b"pong").await.unwrap();
        });
        let relay = ProxyRelay::start(&test_proxy(ProxyKind::Http, up_port))
            .await
            .unwrap();
        let mut client = TcpStream::connect(relay.local_addr()).await.unwrap();
        client
            .write_all(b"GET http://ws.test/ HTTP/1.1\r\nHost: ws.test\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
            .await
            .unwrap();
        let mut buf = Vec::new();
        let head = read_http_head(&mut client, &mut buf).await.unwrap().unwrap();
        assert_eq!(response_status_code(&head), Some(101));
        client.write_all(b"ping").await.unwrap();
        let mut pong = [0u8; 4];
        client.read_exact(&mut pong).await.unwrap();
        assert_eq!(&pong, b"pong");
        server.await.unwrap();
        relay.stop();
    }
}
