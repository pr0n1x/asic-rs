use std::{
    net::Ipv4Addr,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use asic_rs_core::util::{
    read_stream_response_observed, send_rpc_command_observed, send_web_command_observed,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// Bound local test sockets even if discovery stops making progress.
const TEST_TIMEOUT: Duration = Duration::from_secs(2);
/// Advance the stream deadline deterministically without wall-clock delay.
const READ_TIMEOUT: Duration = Duration::from_secs(1);

async fn reply(bytes: &'static [u8], http: bool) -> (bool, bool) {
    tokio::time::timeout(TEST_TIMEOUT, async {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = AtomicBool::new(false);
        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            socket.read(&mut request).await.unwrap();
            socket.write_all(bytes).await.unwrap();
            socket.shutdown().await.unwrap();
        };
        let client = async {
            if http {
                send_web_command_observed(&Ipv4Addr::LOCALHOST.into(), "/", port, &received)
                    .await
                    .is_some()
            } else {
                send_rpc_command_observed(&Ipv4Addr::LOCALHOST.into(), "version", port, &received)
                    .await
                    .is_some()
            }
        };
        let ((), parsed) = tokio::join!(server, client);
        (parsed, received.load(Ordering::Relaxed))
    })
    .await
    .expect("local discovery must finish")
}

#[tokio::test]
async fn rpc_receipt_survives_invalid_json_but_not_empty_eof() {
    assert_eq!(reply(b"garbled\n", false).await, (false, true));
    assert_eq!(reply(b"", false).await, (false, false));
    assert_eq!(
        reply(b"{\"STATUS\":[{\"STATUS\":\"S\"}]}\n", false).await,
        (true, true)
    );
}

#[tokio::test]
async fn http_receipt_survives_invalid_and_partial_headers() {
    assert_eq!(reply(b"garbled\r\n\r\n", true).await, (false, true));
    assert_eq!(reply(b"HTTP/1.1 200", true).await, (false, true));
    assert_eq!(reply(b"", true).await, (false, false));
    assert_eq!(
        reply(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}", true).await,
        (true, true)
    );
}

#[tokio::test(start_paused = true)]
async fn rpc_receipt_survives_a_deadline_after_partial_bytes() {
    let (mut client, mut peer) = tokio::io::duplex(64);
    peer.write_all(b"{").await.unwrap();
    let received = AtomicBool::new(false);
    assert!(
        read_stream_response_observed(&mut client, READ_TIMEOUT, &received)
            .await
            .is_err()
    );
    assert!(received.load(Ordering::Relaxed));
}
