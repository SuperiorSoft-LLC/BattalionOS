// SPDX-License-Identifier: MPL-2.0
//! HTTP/1.1 spoken over a channel stream (hyper's client connection over any `AsyncRead + AsyncWrite`).

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::SshError;

/// One request. `path` includes the query (`/v1/status?x=1`).
#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    pub fn get(path: &str) -> Self {
        HttpRequest { method: "GET".into(), path: path.into(), headers: Vec::new(), body: Vec::new() }
    }

    pub fn post(path: &str, content_type: &str, body: Vec<u8>) -> Self {
        HttpRequest {
            method: "POST".into(),
            path: path.into(),
            headers: vec![("content-type".into(), content_type.into())],
            body,
        }
    }
}

/// The whole response, body read to the end.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Send `request` over `stream`; `authority` is the `Host` header (`127.0.0.1:18995`).
pub(crate) async fn send<S>(stream: S, authority: &str, request: HttpRequest) -> Result<HttpResponse, SshError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let http = |e: hyper::Error| SshError::Http(e.to_string());
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.map_err(http)?;
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = hyper::Request::builder()
        .method(request.method.as_str())
        .uri(request.path.as_str())
        .header(hyper::header::HOST, authority);
    for (k, v) in &request.headers {
        builder = builder.header(k.as_str(), v.as_str());
    }
    let req = builder.body(Full::new(Bytes::from(request.body))).map_err(|e| SshError::Http(e.to_string()))?;

    let res = sender.send_request(req).await.map_err(http)?;
    let status = res.status().as_u16();
    let headers = res
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    let body = res.into_body().collect().await.map_err(http)?.to_bytes().to_vec();
    drop(sender);
    driver.abort();
    Ok(HttpResponse { status, headers, body })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn speaks_http11_over_any_stream() {
        let (client, mut server) = tokio::io::duplex(4096);
        let srv = tokio::spawn(async move {
            let mut buf = vec![0u8; 1024];
            let n = server.read(&mut buf).await.unwrap();
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            server.write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\nX-T: y\r\n\r\nok").await.unwrap();
            head
        });
        let res = send(client, "127.0.0.1:18995", HttpRequest::post("/v1/x?a=1", "application/json", b"{}".to_vec()))
            .await
            .unwrap();
        let head = srv.await.unwrap();
        assert!(head.starts_with("POST /v1/x?a=1 HTTP/1.1\r\n"), "{head}");
        assert!(head.to_ascii_lowercase().contains("host: 127.0.0.1:18995"), "{head}");
        assert_eq!(res.status, 201);
        assert_eq!(res.header("x-t"), Some("y"));
        assert_eq!(res.text(), "ok");
    }
}
