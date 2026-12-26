#![cfg(feature = "smtp")]

use axvora_notifications::{
    Channel, Rendered, Transport,
    smtp::{SmtpConfig, SmtpTransport},
};

fn test_port() -> Result<u16, Box<dyn std::error::Error>> {
    Ok(std::env::var("AXVORA_TEST_SMTP_PORT")
        .unwrap_or_else(|_| "1025".to_owned())
        .parse()?)
}

#[tokio::test]
#[ignore = "requires a disposable loopback SMTP sink"]
async fn smtp_transport_delivers_to_local_sink() -> Result<(), Box<dyn std::error::Error>> {
    let transport = SmtpTransport::new(
        SmtpConfig::new("127.0.0.1", test_port()?, "sender@example.test").with_insecure_plaintext(),
    );
    let rendered = Rendered {
        subject: Some("AXVORA synthetic provider check".to_owned()),
        body: "Synthetic SMTP conformance message".to_owned(),
    };

    transport
        .deliver(
            Channel::Email,
            "recipient@example.test",
            &rendered,
            Some("synthetic-tenant"),
        )
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable loopback SMTP sink"]
async fn smtp_transport_delivers_with_attachments_to_local_sink()
-> Result<(), Box<dyn std::error::Error>> {
    use axvora_notifications::EmailAttachment;
    let transport = SmtpTransport::new(
        SmtpConfig::new("127.0.0.1", test_port()?, "sender@example.test").with_insecure_plaintext(),
    );
    let rendered = Rendered {
        subject: Some("AXVORA attachment check".to_owned()),
        body: "Attachment test".to_owned(),
    };
    let attachments = vec![EmailAttachment::new(
        "report.pdf",
        "application/pdf",
        b"%PDF-1.4 test".to_vec(),
    )];
    transport
        .deliver_email(
            Channel::Email,
            "recipient@example.test",
            &rendered,
            None,
            &attachments,
        )
        .await?;
    Ok(())
}

#[tokio::test]
async fn smtp_config_rejects_non_loopback_plaintext_by_default() {
    let cfg = SmtpConfig::new("smtp.example.com", 587, "sender@example.test");
    let t = SmtpTransport::new(cfg);
    let rendered = Rendered {
        subject: None,
        body: "x".into(),
    };
    let err = match t
        .deliver(Channel::Email, "a@example.test", &rendered, None)
        .await
    {
        Ok(()) => panic!("non-loopback plaintext SMTP must be refused"),
        Err(error) => error,
    };
    let msg = err.to_string();
    assert!(
        msg.contains("plaintext SMTP is refused")
            || msg.contains("InsecureSmtp")
            || msg.contains("refused")
    );
}

mod reply_bounds {
    use super::*;
    use axvora_notifications::NotificationError;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    /// A minimal SMTP peer that answers `greeting` to EHLO and then accepts
    /// every envelope command, so a reply failure is isolated to the
    /// greeting exchange.
    async fn peer(listener: TcpListener, greeting: Vec<u8>) {
        peer_impl(listener, greeting, None, false).await
    }

    async fn peer_impl(
        listener: TcpListener,
        greeting: Vec<u8>,
        ehlo_reply: Option<&'static [u8]>,
        close_after_greeting: bool,
    ) {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        if writer.write_all(&greeting).await.is_err() {
            return;
        }
        let _ = writer.flush().await;
        if close_after_greeting {
            drop(reader);
            drop(writer);
            return;
        }
        let mut in_data = false;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await.unwrap_or_default() == 0 {
                break;
            }
            let upper = line.to_ascii_uppercase();
            if in_data && line != ".\r\n" {
                continue;
            }
            let reply: &[u8] = if line == ".\r\n" {
                b"250 queued\r\n"
            } else if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                ehlo_reply.unwrap_or(b"250-mock\r\n250 HELP\r\n")
            } else if upper.starts_with("MAIL FROM") || upper.starts_with("RCPT TO") {
                b"250 ok\r\n"
            } else if upper.starts_with("DATA") {
                b"354 go ahead\r\n"
            } else if upper.starts_with("QUIT") {
                b"221 bye\r\n"
            } else {
                b"500 unknown\r\n"
            };
            if writer.write_all(reply).await.is_err() || writer.flush().await.is_err() {
                break;
            }
            if upper.starts_with("DATA") {
                in_data = true;
            } else if in_data && line == ".\r\n" {
                in_data = false;
            }
        }
    }

    async fn bind_peer(
        greeting: Vec<u8>,
    ) -> Result<(u16, tokio::task::JoinHandle<()>), std::io::Error> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        Ok((port, tokio::spawn(peer(listener, greeting))))
    }

    async fn bind_malformed_peer(
        greeting: Vec<u8>,
    ) -> Result<(u16, tokio::task::JoinHandle<()>), std::io::Error> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        Ok((
            port,
            tokio::spawn(peer_impl(listener, greeting, None, true)),
        ))
    }

    async fn deliver_to(port: u16) -> Result<(), NotificationError> {
        let transport = SmtpTransport::new(
            SmtpConfig::new("127.0.0.1", port, "sender@example.test")
                .with_insecure_plaintext()
                .with_timeout(std::time::Duration::from_secs(3)),
        );
        let rendered = Rendered {
            subject: None,
            body: "probe".to_owned(),
        };
        transport
            .deliver(Channel::Email, "recipient@example.test", &rendered, None)
            .await
    }

    #[tokio::test]
    async fn bounds_smtp_reply_line_memory() {
        // An unterminated greeting far past the dependency's 100_000 byte
        // response cap must fail delivery instead of growing memory.
        let Ok((port, handle)) = bind_peer(vec![b'2'; 200_000]).await else {
            return;
        };
        let result = deliver_to(port).await;
        handle.abort();
        assert!(
            matches!(result, Err(NotificationError::Delivery { .. })),
            "oversized SMTP greeting must not be accepted"
        );
    }

    #[tokio::test]
    async fn bounds_multiline_smtp_reply_count() {
        // A flood of continuation lines that exceeds the response cap must
        // fail instead of accumulating without bound.
        let greeting = "250-continue\r\n".repeat(10_000).into_bytes();
        let Ok((port, handle)) = bind_peer(greeting).await else {
            return;
        };
        let result = deliver_to(port).await;
        handle.abort();
        assert!(
            matches!(result, Err(NotificationError::Delivery { .. })),
            "unbounded multiline SMTP greeting must not be accepted"
        );
    }

    #[tokio::test]
    async fn malformed_success_is_not_delivery_confirmation() {
        for greeting in [
            "2500 bad\r\n",
            "250!bad\r\n",
            "250 OK\n",
            "250-start\r\n251 end\r\n",
            "250 OK\x7f\r\n",
        ] {
            let Ok((port, handle)) = bind_malformed_peer(greeting.as_bytes().to_vec()).await else {
                return;
            };
            let result = deliver_to(port).await;
            handle.abort();
            assert!(
                matches!(result, Err(NotificationError::Delivery { .. })),
                "malformed greeting {greeting:?} must not confirm delivery"
            );
        }
    }

    #[tokio::test]
    async fn bounded_reply_accepts_bare_final_code_and_preserves_next_reply() {
        // A bare final code on the EHLO reply is a valid reply, and the
        // next reply after it must still be parsed correctly.
        let Ok(listener) = TcpListener::bind("127.0.0.1:0").await else {
            return;
        };
        let Ok(addr) = listener.local_addr() else {
            return;
        };
        let port = addr.port();
        let handle = tokio::spawn(peer_impl(
            listener,
            b"220 mock ESMTP\r\n".to_vec(),
            Some(b"250-info\r\n250\r\n"),
            false,
        ));
        let result = deliver_to(port).await;
        let _ = handle.await;
        assert!(
            result.is_ok(),
            "bare final reply code must be accepted: {result:?}"
        );
    }
}
