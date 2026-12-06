//! Plaintext SMTP transport for local relays and tests.
//!
//! # Security
//!
//! TLS (SMTPS or STARTTLS) is not implemented yet. Because credentials and
//! message bodies would otherwise travel in clear text, [`SmtpTransport`]
//! refuses any non-loopback host unless the caller explicitly opts in to
//! insecure plaintext. That opt-in is only honored for loopback addresses, so
//! a remote relay cannot be used without TLS by accident.
//!
//! Header values are validated before they are written: CR, LF, and NUL are
//! rejected, which prevents header injection through template variables.
//! Message bodies are normalized to CRLF and dot-stuffed per RFC 5321.

use std::time::Duration;

use async_trait::async_trait;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};

use crate::{Channel, NotificationError, Rendered, Transport};

/// SMTP connection settings.
#[derive(Clone, Debug)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    /// Envelope sender and `From` header address.
    pub from: String,
    /// Domain announced in `EHLO`.
    pub helo_domain: String,
    pub timeout: Duration,
    /// Required for plaintext use against loopback relays only.
    pub allow_insecure_plaintext: bool,
}

impl SmtpConfig {
    pub fn new(host: impl Into<String>, port: u16, from: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            port,
            from: from.into(),
            helo_domain: "localhost".to_owned(),
            timeout: Duration::from_secs(10),
            allow_insecure_plaintext: false,
        }
    }

    /// Permits plaintext delivery; only loopback hosts are accepted.
    pub fn with_insecure_plaintext(mut self) -> Self {
        self.allow_insecure_plaintext = true;
        self
    }
}

/// SMTP transport for the [`Channel::Email`] channel.
#[derive(Clone, Debug)]
pub struct SmtpTransport {
    config: SmtpConfig,
}

impl SmtpTransport {
    pub fn new(config: SmtpConfig) -> Self {
        Self { config }
    }
}

#[async_trait]
impl Transport for SmtpTransport {
    async fn deliver(
        &self,
        channel: Channel,
        recipient: &str,
        rendered: &Rendered,
        tenant: Option<&str>,
    ) -> Result<(), NotificationError> {
        if channel != Channel::Email {
            return Err(NotificationError::UnsupportedChannel(channel));
        }
        let message = build_message(
            &self.config.from,
            recipient,
            rendered.subject.as_deref(),
            &rendered.body,
            tenant,
        )?;
        let exchange = exchange(&self.config, recipient, &message);
        tokio::time::timeout(self.config.timeout, exchange)
            .await
            .map_err(|_| NotificationError::Delivery("SMTP exchange timed out".to_owned()))?
    }
}

/// One SMTP envelope and DATA exchange.
async fn exchange(
    config: &SmtpConfig,
    recipient: &str,
    message: &str,
) -> Result<(), NotificationError> {
    if !config.allow_insecure_plaintext {
        return Err(NotificationError::InsecureSmtp(config.host.clone()));
    }
    let loopback = matches!(config.host.as_str(), "127.0.0.1" | "::1" | "localhost");
    if !loopback {
        return Err(NotificationError::InsecureSmtp(config.host.clone()));
    }
    let stream = TcpStream::connect((config.host.as_str(), config.port))
        .await
        .map_err(|_| NotificationError::Delivery("SMTP connection failed".to_owned()))?;
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);

    expect(&mut reader, &[220]).await?;
    command(
        &mut writer,
        &mut reader,
        &format!("EHLO {}\r\n", config.helo_domain),
        &[250],
    )
    .await?;
    command(
        &mut writer,
        &mut reader,
        &format!("MAIL FROM:<{}>\r\n", config.from),
        &[250],
    )
    .await?;
    command(
        &mut writer,
        &mut reader,
        &format!("RCPT TO:<{recipient}>\r\n"),
        &[250, 251],
    )
    .await?;
    command(&mut writer, &mut reader, "DATA\r\n", &[354]).await?;
    writer
        .write_all(message.as_bytes())
        .await
        .map_err(|_| NotificationError::Delivery("SMTP write failed".to_owned()))?;
    writer
        .write_all(b".\r\n")
        .await
        .map_err(|_| NotificationError::Delivery("SMTP write failed".to_owned()))?;
    writer
        .flush()
        .await
        .map_err(|_| NotificationError::Delivery("SMTP flush failed".to_owned()))?;
    expect(&mut reader, &[250]).await?;
    let _ = writer.write_all(b"QUIT\r\n").await;
    let _ = writer.flush().await;
    Ok(())
}

async fn command(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    command: &str,
    expected: &[u16],
) -> Result<(), NotificationError> {
    writer
        .write_all(command.as_bytes())
        .await
        .map_err(|_| NotificationError::Delivery("SMTP write failed".to_owned()))?;
    writer
        .flush()
        .await
        .map_err(|_| NotificationError::Delivery("SMTP flush failed".to_owned()))?;
    expect(reader, expected).await
}

async fn expect(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    expected: &[u16],
) -> Result<(), NotificationError> {
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .await
            .map_err(|_| NotificationError::Delivery("SMTP read failed".to_owned()))?;
        if read == 0 {
            return Err(NotificationError::Delivery(
                "SMTP server closed the connection".to_owned(),
            ));
        }
        let code: u16 = line
            .get(..3)
            .and_then(|code| code.parse().ok())
            .ok_or_else(|| NotificationError::Delivery("malformed SMTP reply".to_owned()))?;
        if !expected.contains(&code) {
            return Err(NotificationError::Delivery(format!(
                "SMTP server replied {code}"
            )));
        }
        // A space after the code marks the final line of a multiline reply.
        if line.as_bytes().get(3) != Some(&b'-') {
            return Ok(());
        }
    }
}

/// Builds the RFC 5322 message written after `DATA`.
///
/// Header values are injection-checked, line endings are normalized to CRLF,
/// and lines starting with `.` are dot-stuffed.
pub fn build_message(
    from: &str,
    recipient: &str,
    subject: Option<&str>,
    body: &str,
    tenant: Option<&str>,
) -> Result<String, NotificationError> {
    validate_address(from)?;
    validate_address(recipient)?;
    let mut message = String::new();
    message.push_str(&format!("From: <{from}>\r\n"));
    message.push_str(&format!("To: <{recipient}>\r\n"));
    if let Some(subject) = subject {
        header_value(subject)?;
        message.push_str(&format!("Subject: {subject}\r\n"));
    }
    if let Some(tenant) = tenant {
        header_value(tenant)?;
        message.push_str(&format!("X-Axvora-Tenant: {tenant}\r\n"));
    }
    message.push_str("MIME-Version: 1.0\r\n");
    message.push_str("Content-Type: text/plain; charset=utf-8\r\n");
    message.push_str("\r\n");
    for line in body.lines() {
        let line = line.trim_end_matches('\r');
        if line.starts_with('.') {
            message.push('.');
        }
        message.push_str(line);
        message.push_str("\r\n");
    }
    Ok(message)
}

fn validate_address(address: &str) -> Result<(), NotificationError> {
    header_value(address)?;
    if address.is_empty() || address.contains(['<', '>', ' ', ',', ';']) || !address.contains('@') {
        return Err(NotificationError::Delivery(
            "SMTP address is invalid".to_owned(),
        ));
    }
    Ok(())
}

fn header_value(value: &str) -> Result<(), NotificationError> {
    if value.contains(['\r', '\n', '\0']) {
        return Err(NotificationError::Delivery(
            "SMTP header value contains a forbidden character".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    #[test]
    fn message_is_crlf_and_dot_stuffed() {
        let message = build_message(
            "app@example.test",
            "alice@example.test",
            Some("Hello"),
            "line one\n.leading dot\r\nline two",
            Some("acme"),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        assert!(message.contains("Subject: Hello\r\n"));
        assert!(message.contains("X-Axvora-Tenant: acme\r\n"));
        assert!(message.contains("\r\n..leading dot\r\n"));
        assert!(!message.contains("\n.leading"));
        assert!(message.ends_with("line two\r\n"));
    }

    #[test]
    fn header_injection_is_rejected() {
        assert!(
            build_message(
                "app@example.test",
                "alice@example.test",
                Some("Hi\r\nBcc: victim@example.test"),
                "body",
                None,
            )
            .is_err()
        );
        assert!(
            build_message(
                "app@example.test",
                "alice@example.test\r\nRCPT TO:<victim@example.test>",
                None,
                "body",
                None,
            )
            .is_err()
        );
        assert!(
            build_message(
                "app@example.test",
                "alice@example.test",
                None,
                "body",
                Some("acme\nX-Evil: 1"),
            )
            .is_err()
        );
    }

    #[test]
    fn invalid_addresses_are_rejected() {
        assert!(validate_address("not-an-address").is_err());
        assert!(validate_address("a b@example.test").is_err());
        assert!(validate_address("alice@example.test").is_ok());
    }

    async fn mock_server(listener: TcpListener, captured: Arc<Mutex<Vec<String>>>) {
        let (stream, _) = listener
            .accept()
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        writer
            .write_all(b"220 mock ESMTP\r\n")
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let mut in_data = false;
        let mut data = Vec::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await.unwrap_or_default() == 0 {
                break;
            }
            if in_data {
                if line == ".\r\n" {
                    in_data = false;
                    captured
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .append(&mut data);
                    writer
                        .write_all(b"250 queued\r\n")
                        .await
                        .unwrap_or_else(|error| panic!("{error}"));
                } else {
                    data.push(line);
                }
                continue;
            }
            let upper = line.to_ascii_uppercase();
            let reply: &[u8] = if upper.starts_with("EHLO") {
                b"250-mock\r\n250 HELP\r\n".as_slice()
            } else if upper.starts_with("MAIL FROM") || upper.starts_with("RCPT TO") {
                b"250 ok\r\n"
            } else if upper.starts_with("DATA") {
                in_data = true;
                b"354 go ahead\r\n"
            } else if upper.starts_with("QUIT") {
                writer
                    .write_all(b"221 bye\r\n")
                    .await
                    .unwrap_or_else(|error| panic!("{error}"));
                break;
            } else {
                b"500 unknown\r\n"
            };
            writer
                .write_all(reply)
                .await
                .unwrap_or_else(|error| panic!("{error}"));
            writer
                .flush()
                .await
                .unwrap_or_else(|error| panic!("{error}"));
        }
    }

    #[tokio::test]
    async fn delivers_email_to_a_local_smtp_server() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let port = listener
            .local_addr()
            .unwrap_or_else(|error| panic!("{error}"))
            .port();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let server = tokio::spawn(mock_server(listener, Arc::clone(&captured)));

        let transport = SmtpTransport::new(
            SmtpConfig::new("127.0.0.1", port, "app@example.test").with_insecure_plaintext(),
        );
        let rendered = Rendered {
            subject: Some("Welcome".to_owned()),
            body: "Hello Alice\n.second line".to_owned(),
        };
        transport
            .deliver(
                Channel::Email,
                "alice@example.test",
                &rendered,
                Some("acme"),
            )
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        server.await.unwrap_or_else(|error| panic!("{error}"));

        let captured = captured.lock().unwrap_or_else(|e| e.into_inner()).join("");
        assert!(captured.contains("To: <alice@example.test>"));
        assert!(captured.contains("Subject: Welcome"));
        assert!(captured.contains("X-Axvora-Tenant: acme"));
        assert!(captured.contains("Hello Alice\r\n..second line"));
    }

    #[tokio::test]
    async fn refuses_non_email_channels() {
        let transport = SmtpTransport::new(SmtpConfig::new("127.0.0.1", 25, "app@example.test"));
        let rendered = Rendered {
            subject: None,
            body: "code 1234".to_owned(),
        };
        assert_eq!(
            transport
                .deliver(Channel::Sms, "+15550001", &rendered, None)
                .await,
            Err(NotificationError::UnsupportedChannel(Channel::Sms))
        );
    }

    #[tokio::test]
    async fn refuses_plaintext_to_remote_hosts() {
        let transport =
            SmtpTransport::new(SmtpConfig::new("smtp.example.test", 25, "app@example.test"));
        let rendered = Rendered {
            subject: None,
            body: "body".to_owned(),
        };
        assert_eq!(
            transport
                .deliver(Channel::Email, "alice@example.test", &rendered, None)
                .await,
            Err(NotificationError::InsecureSmtp(
                "smtp.example.test".to_owned()
            ))
        );
    }
}
