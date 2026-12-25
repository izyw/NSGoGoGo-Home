// Copyright 2015-2021 Benjamin Fry <benjaminfry@me.com>
//
// Licensed under the Apache License, Version 2.0, <LICENSE-APACHE or
// https://apache.org/licenses/LICENSE-2.0> or the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT>, at your option. This file may not be
// copied, modified, or distributed except according to those terms.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use ::h2::server;
use bytes::Bytes;
use futures_util::lock::Mutex;
use rustls::server::ResolvesServerCert;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    task::JoinSet,
};
use tokio_rustls::TlsAcceptor;
use tracing::{debug, warn};

use super::{
    ResponseInfo, ServerContext, default_tls_server_config, is_unrecoverable_socket_error,
    reap_tasks, request_handler::RequestHandler, response_handler::ResponseHandler,
    sanitize_src_address,
};
use crate::{
    net::{
        NetError, h2,
        http::{self, Version},
        xfer::Protocol,
    },
    proto::rr::Record,
    server::optional_timeout,
    zone_handler::MessageResponse,
};

/// handle h2 using the default TLS server config.
pub(super) async fn handle_h2(
    listener: TcpListener,
    handshake_timeout: Duration,
    server_cert_resolver: Arc<dyn ResolvesServerCert>,
    dns_hostname: Option<String>,
    http_endpoint: String,
    cx: Arc<ServerContext<impl RequestHandler>>,
) -> Result<(), NetError> {
    handle_h2_with_acceptor(
        listener,
        handshake_timeout,
        TlsAcceptor::from(Arc::new(default_tls_server_config(
            b"h2",
            server_cert_resolver,
        )?)),
        dns_hostname,
        http_endpoint,
        cx,
    )
    .await
}

/// handle h2 using a specific TlsAcceptor.
pub(super) async fn handle_h2_with_acceptor(
    listener: TcpListener,
    handshake_timeout: Duration,
    tls_acceptor: TlsAcceptor,
    dns_hostname: Option<String>,
    http_endpoint: String,
    cx: Arc<ServerContext<impl RequestHandler>>,
) -> Result<(), NetError> {
    let dns_hostname: Option<Arc<str>> = dns_hostname.map(|n| n.into());
    let http_endpoint: Arc<str> = Arc::from(http_endpoint);
    debug!("registered https: {listener:?}");

    let mut inner_join_set = JoinSet::new();
    loop {
        let shutdown = cx.shutdown.clone();
        let (tcp_stream, src_addr) = tokio::select! {
            tcp_stream = listener.accept() => match tcp_stream {
                Ok((t, s)) => (t, s),
                Err(error) => {
                    debug!(%error, "error receiving HTTPS tcp_stream error");
                    if is_unrecoverable_socket_error(&error) {
                        break;
                    }
                    continue;
                },
            },
            _ = shutdown.cancelled() => {
                // A graceful shutdown was initiated. Break out of the loop.
                break;
            },
        };

        // verify that the src address is safe for responses
        if let Err(error) = sanitize_src_address(src_addr) {
            warn!(%error, %src_addr, "address can not be responded to");
            continue;
        }

        let cx = cx.clone();
        let tls_acceptor = tls_acceptor.clone();
        let dns_hostname = dns_hostname.clone();
        let http_endpoint = http_endpoint.clone();
        inner_join_set.spawn(async move {
            debug!("starting HTTPS request from: {src_addr}");

            // TODO: need to consider timeout of total connect...
            // take the created stream...
            let Ok(tls_stream) =
                optional_timeout(handshake_timeout, tls_acceptor.accept(tcp_stream)).await
            else {
                warn!("https timeout expired during handshake");
                return;
            };

            let tls_stream = match tls_stream {
                Ok(tls_stream) => tls_stream,
                Err(e) => {
                    debug!("https handshake src: {src_addr} error: {e}");
                    return;
                }
            };
            debug!("accepted HTTPS request from: {src_addr}");

            h2_handler(
                tls_stream,
                src_addr,
                handshake_timeout,
                dns_hostname,
                http_endpoint,
                cx,
            )
            .await;
        });

        reap_tasks(&mut inner_join_set);
    }

    if cx.shutdown.is_cancelled() {
        Ok(())
    } else {
        Err(NetError::from("unexpected close of socket"))
    }
}

pub(crate) async fn h2_handler(
    io: impl AsyncRead + AsyncWrite + Unpin,
    src_addr: SocketAddr,
    h2_timeout: Duration,
    dns_hostname: Option<Arc<str>>,
    http_endpoint: Arc<str>,
    cx: Arc<ServerContext<impl RequestHandler>>,
) {
    let dns_hostname = dns_hostname.clone();
    let http_endpoint = http_endpoint.clone();

    // Start the HTTP/2.0 connection handshake
    let mut h2 = match server::handshake(io).await {
        Ok(h2) => h2,
        Err(err) => {
            warn!("handshake error from {}: {}", src_addr, err);
            return;
        }
    };

    // 等待下一个请求的超时不能用握手超时：hickory 原实现会在 5 秒空闲后主动
    // GOAWAY 关闭 HTTP/2 长连接，破坏 reqwest/browser 的连接池复用（隧道回退路径也会反复重握手）。
    // 死连接由 TCP keepalive/客户端关闭与 `h2.accept()` 返回 None 回收。
    const H2_ACCEPT_WAIT_TIMEOUT: Duration = Duration::from_secs(1800);
    // Accept all inbound HTTP/2.0 streams sent over the
    // connection.
    loop {
        let future = cx
            .shutdown
            .run_until_cancelled(optional_timeout(H2_ACCEPT_WAIT_TIMEOUT, h2.accept()));
        let Some(timeout_result) = future.await else {
            break; // A graceful shutdown was initiated.
        };
        let Ok(accept_option) = timeout_result else {
            break; // Timeout elapsed while waiting for a request.
        };
        let Some(result) = accept_option else {
            break; // The connection is closed.
        };
        let (request, respond) = match result {
            Ok(pair) => pair,
            Err(error) => {
                warn!("error accepting request {}: {}", src_addr, error);
                break;
            }
        };

        debug!("Received request: {:#?}", request);
        let cx = cx.clone();
        let dns_hostname = dns_hostname.clone();
        let http_endpoint = http_endpoint.clone();
        let responder = HttpsResponseHandle(Arc::new(Mutex::new(respond)));
        tokio::spawn(async move {
            let message_future = h2::message_from(dns_hostname, http_endpoint, request);
            let result = match optional_timeout(h2_timeout, message_future).await {
                Err(_elapsed) => {
                    responder
                        .send_http_error(::http::StatusCode::REQUEST_TIMEOUT, "request timeout\n")
                        .await;
                    return;
                }
                Ok(result) => result,
            };
            let body = match result {
                Ok(bytes) => bytes,
                Err(err) => {
                    debug!("bad DoH request from {}: {}", src_addr, err);
                    let (status, body) = classify_doh_error(&err);
                    responder.send_http_error(status, body).await;
                    return;
                }
            };
            // hickory 的服务器上下文遇到 <12 字节或 QR=1 的报文会静默丢弃，
            // 在 HTTP/2 上表现为流重置；DoH 层提前返回明确的 HTTP 400。
            if body.len() < 12 || body[2] & 0x80 != 0 {
                responder
                    .send_http_error(
                        ::http::StatusCode::BAD_REQUEST,
                        "bad DoH request\n",
                    )
                    .await;
                return;
            }

            cx.handle_request(body.freeze(), src_addr, Protocol::Https, responder)
                .await
        });

        // we'll continue handling requests from here.
    }
}

#[derive(Clone)]
struct HttpsResponseHandle(Arc<Mutex<server::SendResponse<Bytes>>>);

fn classify_doh_error(err: &NetError) -> (::http::StatusCode, &'static str) {
    let text = err.to_string();
    if text.contains("Accept is unspecified") || text.contains("does not accept content type") {
        (
            ::http::StatusCode::NOT_ACCEPTABLE,
            "Accept must include application/dns-message\n",
        )
    } else if text.contains("unsupported content type") {
        (
            ::http::StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/dns-message\n",
        )
    } else if text.contains("bad path") {
        (::http::StatusCode::NOT_FOUND, "DoH endpoint not found\n")
    } else if text.contains("unsupported method") || text.contains("bad method") {
        (::http::StatusCode::METHOD_NOT_ALLOWED, "method not allowed\n")
    } else {
        (::http::StatusCode::BAD_REQUEST, "bad DoH request\n")
    }
}

impl HttpsResponseHandle {
    async fn send_http_error(&self, status: ::http::StatusCode, body: &'static str) {
        let payload = Bytes::from_static(body.as_bytes());
        let response = ::http::Response::builder()
            .status(status)
            .version(::http::Version::HTTP_2)
            .header(::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .header(::http::header::CONTENT_LENGTH, payload.len())
            .body(());
        let Ok(response) = response else {
            return;
        };
        let Ok(mut stream) = self.0.lock().await.send_response(response, false) else {
            return;
        };
        let _ = stream.send_data(payload, true);
    }
}

#[async_trait::async_trait]
impl ResponseHandler for HttpsResponseHandle {
    async fn send_response<'a>(
        &mut self,
        response: MessageResponse<
            '_,
            'a,
            impl Iterator<Item = &'a Record> + Send + 'a,
            impl Iterator<Item = &'a Record> + Send + 'a,
            impl Iterator<Item = &'a Record> + Send + 'a,
            impl Iterator<Item = &'a Record> + Send + 'a,
        >,
    ) -> Result<ResponseInfo, NetError> {
        let (info, bytes) = response.encode(Protocol::Https)?;
        let bytes = Bytes::from(bytes);
        let response = http::response(Version::Http2, bytes.len())?;

        debug!("sending response: {:#?}", response);
        let mut stream = self.0.lock().await.send_response(response, false)?;
        stream.send_data(bytes, true)?;

        Ok(info)
    }
}
