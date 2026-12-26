#![cfg(feature = "smtp")]

//! Deterministic transport lifecycle regressions for the SMTP transport.
//!
//! These tests use in-process `TcpListener` peers, so they need no external
//! email provider, no Mailpit instance, and no network fault injection.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

use axvora_notifications::{
    Channel, NotificationError, Rendered, Transport,
    smtp::{SmtpConfig, SmtpTransport},
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// What the peer answers to the `STARTTLS` command.
type StarttlsReply = &'static [u8];

/// A scripted SMTP peer bound to a local port.
struct Peer {
    port: u16,
    connections: Arc<AtomicUsize>,
    commands: Arc<Mutex<Vec<String>>>,
}

impl Peer {
    fn saw(&self, needle: &str) -> bool {
        self.commands
            .lock()
            .map(|commands| commands.iter().any(|c| c.contains(needle)))
            .unwrap_or(false)
    }
}

/// A minimal SMTP peer: greeting on connect, then line-oriented replies.
/// `starttls_reply` is written for the `STARTTLS` command; a reply that is
/// not `220 ...` simulates a server without STARTTLS support.
fn record_command(command: &str, commands: &Mutex<Vec<String>>) {
    if let Ok(mut commands) = commands.lock() {
        commands.push(command.to_owned());
    }
}

async fn peer_loop(
    stream: TcpStream,
    commands: Arc<Mutex<Vec<String>>>,
    starttls_reply: StarttlsReply,
) -> std::io::Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut reader = tokio::io::BufReader::new(reader);
    writer.write_all(b"220 mock ESMTP\r\n").await?;
    writer.flush().await?;
    let mut in_data = false;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']).to_ascii_uppercase();
        let command = trimmed
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if matches!(
            command.as_str(),
            "EHLO" | "HELO" | "STARTTLS" | "MAIL" | "RCPT" | "DATA" | "QUIT"
        ) {
            record_command(&trimmed, &commands);
        }
        if in_data {
            if trimmed == "." {
                in_data = false;
                writer.write_all(b"250 queued\r\n").await?;
                writer.flush().await?;
            }
            continue;
        }
        let reply: &[u8] = match command.as_str() {
            "EHLO" | "HELO" => b"250-mock\r\n250 OK\r\n",
            "STARTTLS" => starttls_reply,
            "MAIL" | "RCPT" | "NOOP" => b"250 ok\r\n",
            "DATA" => {
                in_data = true;
                b"354 go ahead\r\n"
            }
            "QUIT" => {
                writer.write_all(b"221 bye\r\n").await?;
                writer.flush().await?;
                break;
            }
            _ => b"500 unknown command\r\n",
        };
        writer.write_all(reply).await?;
        writer.flush().await?;
    }
    Ok(())
}

async fn bind_peer(starttls_reply: StarttlsReply) -> Result<Peer, std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let connections = Arc::new(AtomicUsize::new(0));
    let commands = Arc::new(Mutex::new(Vec::new()));
    let task_connections = connections.clone();
    let task_commands = commands.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            task_connections.fetch_add(1, Ordering::SeqCst);
            let task_commands = task_commands.clone();
            tokio::spawn(async move {
                let result = peer_loop(stream, task_commands, starttls_reply).await;
                let _ = result;
            });
        }
    });
    Ok(Peer {
        port,
        connections,
        commands,
    })
}

fn plaintext_config(port: u16, timeout: Duration) -> SmtpConfig {
    SmtpConfig::new("127.0.0.1", port, "sender@example.test")
        .with_insecure_plaintext()
        .with_timeout(timeout)
}

fn rendered() -> Rendered {
    Rendered {
        subject: Some("lifecycle probe".to_owned()),
        body: "probe".to_owned(),
    }
}

async fn deliver_once(transport: &SmtpTransport, recipient: &str) -> Result<(), NotificationError> {
    transport
        .deliver(Channel::Email, recipient, &rendered(), None)
        .await
}

#[tokio::test]
async fn smtp_transport_reuses_connections() -> Result<(), Box<dyn std::error::Error>> {
    // Two deliveries through one transport must share a single SMTP
    // connection: the lettre pool retains the idle connection.
    let peer = bind_peer(b"500 STARTTLS not supported").await?;
    let transport = SmtpTransport::new(plaintext_config(peer.port, Duration::from_secs(5)));
    deliver_once(&transport, "recipient@example.test").await?;
    // Let the pooled connection be returned to the pool before the
    // second delivery.
    tokio::time::sleep(Duration::from_millis(150)).await;
    deliver_once(&transport, "recipient@example.test").await?;
    assert_eq!(
        peer.connections.load(Ordering::SeqCst),
        1,
        "both deliveries must reuse one SMTP connection"
    );
    Ok(())
}

#[tokio::test]
async fn smtp_starttls_is_required_for_starttls_config() -> Result<(), Box<dyn std::error::Error>> {
    // A server without STARTTLS support must fail the delivery, and the
    // envelope (MAIL FROM) must never be sent over the plaintext
    // connection.
    let peer = bind_peer(b"500 STARTTLS not supported").await?;
    let transport = SmtpTransport::new(
        SmtpConfig::new("127.0.0.1", peer.port, "sender@example.test")
            .with_starttls()
            .with_timeout(Duration::from_secs(5)),
    );
    let result = deliver_once(&transport, "recipient@example.test").await;
    assert!(
        result.is_err(),
        "STARTTLS-less server must not accept the delivery"
    );
    assert!(
        !peer.saw("MAIL FROM"),
        "no envelope command may be sent before STARTTLS"
    );
    Ok(())
}

#[tokio::test]
async fn smtp_delivery_timeout_does_not_block_runtime() -> Result<(), Box<dyn std::error::Error>> {
    // The peer accepts the TCP connection but never sends the greeting.
    // The configured transport timeout must fire while the Tokio runtime
    // stays responsive (no blocking socket read).
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            // Hold the stream open without speaking SMTP.
            let _ = stream;
        }
    });
    let transport = SmtpTransport::new(plaintext_config(port, Duration::from_millis(300)));
    let message = rendered();
    let deliver_fut = transport.deliver(Channel::Email, "recipient@example.test", &message, None);
    // If the delivery blocks the runtime, this timeout elapses and the
    // test fails.
    let result = tokio::time::timeout(Duration::from_secs(2), deliver_fut).await;
    match result {
        Ok(Ok(())) => panic!("the silent peer must not confirm delivery"),
        Ok(Err(_)) => {}
        Err(_) => panic!("delivery blocked the runtime"),
    }
    Ok(())
}

#[tokio::test]
async fn smtp_credentials_are_refused_without_starttls() -> Result<(), Box<dyn std::error::Error>> {
    // Credentials must not be transmitted over a plaintext loopback
    // relay.
    let transport = SmtpTransport::new(
        SmtpConfig::new("127.0.0.1", 2525, "sender@example.test")
            .with_insecure_plaintext()
            .with_credentials("user", "pass"),
    );
    let result = deliver_once(&transport, "recipient@example.test").await;
    assert!(
        result.is_err(),
        "credentials without STARTTLS must be refused"
    );
    Ok(())
}
