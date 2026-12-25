// Copyright 2015-2021 Benjamin Fry <benjaminfry@me.com>
//
// Licensed under the Apache License, Version 2.0, <LICENSE-APACHE or
// https://apache.org/licenses/LICENSE-2.0> or the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT>, at your option. This file may not be
// copied, modified, or distributed except according to those terms.

use std::{net::SocketAddr, sync::Arc, task::Context, time::Duration};

use bytes::{Buf, Bytes};
use futures_util::lock::Mutex;
use h3::server::RequestStream;
use h3_quinn::BidiStream;
use rustls::server::ResolvesServerCert;
use tokio::{net, task::JoinSet};
use tracing::{debug, warn};

use super::{
    ResponseInfo, ServerContext, reap_tasks, request_handler::RequestHandler,
    response_handler::ResponseHandler, sanitize_src_address,
};
use crate::{
    net::{
        NetError,
        h3::{
            BodyStream,
            h3_server::{H3Connection, H3Server},
        },
        http::{self, Version, fetch_body},
        xfer::Protocol,
    },
    proto::rr::Record,
    server::optional_timeout,
    zone_handler::MessageResponse,
};

pub(super) async fn handle_h3(
    socket: net::UdpSocket,
    timeout: Duration,
    server_cert_resolver: Arc<dyn ResolvesServerCert>,
    dns_hostname: Option<String>,
    cx: Arc<ServerContext<impl RequestHandler>>,
) -> Result<(), NetError> {
    debug!("registered h3: {:?}", socket);
    handle_h3_with_server(
        H3Server::with_socket(socket, server_cert_resolver)?,
        timeout,
        dns_hostname,
        cx,
    )
    .await
}

pub(super) async fn handle_h3_with_server(
    mut server: H3Server,
    handshake_timeout: Duration,
    dns_hostname: Option<String>,
    cx: Arc<ServerContext<impl RequestHandler>>,
) -> Result<(), NetError> {
    let dns_hostname = dns_hostname.map(|n| n.into());

    let mut inner_join_set = JoinSet::new();
    loop {
        let future = cx.shutdown.run_until_cancelled(server.accept());
        let Some(result) = future.await else {
            break; // A graceful shutdown was initiated. Break out of the loop.
        };
        let (connection, src_addr) = match result {
            Ok(Some((connection, src_addr))) => (connection, src_addr),
            Ok(None) => break, // Connection is closed.
            Err(error) => {
                debug!(%error, "error receiving h3 connection");
                continue;
            }
        };

        // verify that the src address is safe for responses
        // TODO: we're relying the quinn library to actually validate responses before we get here, but this check is still worth doing
        if let Err(error) = sanitize_src_address(src_addr) {
            warn!(
                %error, %src_addr,
                "address can not be responded to",
            );
            continue;
        }

        let cx = cx.clone();
        let dns_hostname = dns_hostname.clone();
        inner_join_set.spawn(async move {
            debug!("starting h3 stream request from: {src_addr}");

            // TODO: need to consider timeout of total connect...
            let result =
                h3_handler(connection, src_addr, handshake_timeout, dns_hostname, cx).await;

            if let Err(error) = result {
                warn!(%error, %src_addr, "h3 stream processing failed")
            }
        });

        reap_tasks(&mut inner_join_set);
    }

    Ok(())
}

pub(crate) async fn h3_handler(
    mut connection: H3Connection,
    src_addr: SocketAddr,
    h3_timeout: Duration,
    _dns_hostname: Option<Arc<str>>,
    cx: Arc<ServerContext<impl RequestHandler>>,
) -> Result<(), NetError> {
    // 原值 100 会让长寿命 DoH3 客户端每 100 次查询就被关闭连接；
    // 连接本身已有 idle/handshake 超时保护，这里提高上限保留连接复用收益。
    let mut max_requests = 1_000_000u32;

    // 等待新请求的超时不能用握手超时：hickory 原实现会让长寿命 DoH3/隧道连接
    // 每 5 秒空闲就被断开。服务端 QUIC max_idle_timeout(30s)+客户端 keepalive 已负责回收
    // 死连接；这里保留足够长的优雅退出/兜底等待，真正关闭由 connection.accept() 返回 None 触发。
    const H3_ACCEPT_WAIT_TIMEOUT: Duration = Duration::from_secs(1800);
    // Accept all inbound requests sent over the connection.
    loop {
        let future = cx
            .shutdown
            .run_until_cancelled(optional_timeout(
                H3_ACCEPT_WAIT_TIMEOUT,
                connection.accept(),
            ));
        let Some(timeout_result) = future.await else {
            break; // A graceful shutdown was initiated.
        };
        let Ok(accept_option) = timeout_result else {
            break; // Timeout elapsed while waiting for a request.
        };
        let Some(result) = accept_option else {
            break; // The connection is closed.
        };
        let (request, mut stream) = match result {
            Ok(pair) => pair,
            Err(error) => {
                warn!("error accepting request {}: {}", src_addr, error);
                return Err(error);
            }
        };
        // 本地安全补丁：通过 register_h3_listener_with_tls_config 传入的最后一个参数
        // 若以 '/' 开头，则作为期望的 DoH 路径强制执行（与 H2 一致）；
        // 不匹配时返回 HTTP 404 并关闭该 stream，而不是把任意路径交给查询处理器。
        if let Some(expected_path) = _dns_hostname.as_deref() {
            if expected_path.starts_with('/') && request.uri().path() != expected_path {
                let response = ::http::Response::builder()
                    .status(::http::StatusCode::NOT_FOUND)
                    .version(::http::Version::HTTP_3)
                    .header(::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")
                    .header(::http::header::CONTENT_LENGTH, "10")
                    .body(())
                    .map_err(|e| NetError::from(format!("invalid h3 404 response: {e}")))?;
                stream.send_response(response).await?;
                stream.send_data(Bytes::from_static(b"not found\n")).await?;
                stream.finish().await?;
                continue;
            }
        }

        let fetch_future = fetch_body(
            BodyStream::from(|cx: &mut Context<'_>| stream.poll_recv_data(cx)),
            None,
        );
        let Ok(request_res) = optional_timeout(h3_timeout, fetch_future).await else {
            break; //Timeout while reading request.
        };
        let request = request_res?;

        debug!(
            "Received bytes {} from {src_addr} {request:?}",
            request.remaining()
        );

        let cx = cx.clone();
        let stream = Arc::new(Mutex::new(stream));
        let responder = H3ResponseHandle(stream.clone());
        tokio::spawn(async move {
            cx.handle_request(request.freeze(), src_addr, Protocol::H3, responder)
                .await
        });

        max_requests -= 1;
        if max_requests == 0 {
            warn!("exceeded request count, shutting down h3 conn: {src_addr}");
            connection.shutdown().await?;
            break;
        }
        // we'll continue handling requests from here.
    }

    Ok(())
}

#[derive(Clone)]
struct H3ResponseHandle(Arc<Mutex<RequestStream<BidiStream<Bytes>, Bytes>>>);

#[async_trait::async_trait]
impl ResponseHandler for H3ResponseHandle {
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
        let (info, bytes) = response.encode(Protocol::H3)?;
        let bytes = Bytes::from(bytes);
        let response = http::response(Version::Http3, bytes.len())?;

        debug!("sending response: {:#?}", response);
        let mut stream = self.0.lock().await;
        stream.send_response(response).await?;
        stream.send_data(bytes).await?;
        stream.finish().await?;

        Ok(info)
    }
}
