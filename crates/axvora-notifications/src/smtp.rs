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

use std::{net::IpAddr, time::Duration};

use async_trait::async_trait;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};

use crate::{Channel, NotificationError, Rendered, Transport};

const MAX_REPLY_LINE_BYTES: usize = 4096;
const MAX_REPLY_LINES: usize = 100;

/// SMTP connection settings.
#[derive(Clone, Debug)]
pub struct SmtpConfig {
    /// Relay host as an IP address literal; hostnames are refused because
    /// plaintext is only permitted for loopback relays.
    pub host: String,
    /// Relay TCP port, usually 25 or 587.
    pub port: u16,
    /// Envelope sender and `From` header address.
    pub from: String,
    /// Domain announced in `EHLO`.
    pub helo_domain: String,
    /// Upper bound for one whole delivery exchange.
    pub timeout: Duration,
    /// Required for plaintext use against loopback relays only.
    pub allow_insecure_plaintext: bool,
}

impl SmtpConfig {
    /// Creates a configuration with a 10 second timeout, `localhost` HELO
    /// domain, and plaintext disabled.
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
    /// Creates a transport from connection settings.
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
        validate_helo_domain(&self.config.helo_domain)?;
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
            .map_err(|source| NotificationError::delivery(source, "SMTP exchange"))?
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
    let address = config
        .host
        .parse::<IpAddr>()
        .map(|ip| (ip, config.port))
        .map_err(|_| NotificationError::InsecureSmtp(config.host.clone()))?;
    if !address.0.is_loopback() {
        return Err(NotificationError::InsecureSmtp(config.host.clone()));
    }
    let stream = TcpStream::connect(address)
        .await
        .map_err(|source| NotificationError::delivery(source, "connect to SMTP server"))?;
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
        .map_err(|source| NotificationError::delivery(source, "write SMTP command"))?;
    writer
        .write_all(b".\r\n")
        .await
        .map_err(|source| NotificationError::delivery(source, "write SMTP command"))?;
    writer
        .flush()
        .await
        .map_err(|source| NotificationError::delivery(source, "flush SMTP stream"))?;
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
        .map_err(|source| NotificationError::delivery(source, "write SMTP command"))?;
    writer
        .flush()
        .await
        .map_err(|source| NotificationError::delivery(source, "flush SMTP stream"))?;
    expect(reader, expected).await
}

async fn expect<R>(reader: &mut R, expected: &[u16]) -> Result<(), NotificationError>
where
    R: AsyncBufRead + Unpin,
{
    let mut reply_code = None;
    for _ in 0..MAX_REPLY_LINES {
        let Some(line) = read_bounded_line(reader, MAX_REPLY_LINE_BYTES).await? else {
            return Err(NotificationError::delivery_message(
                "read SMTP reply",
                "SMTP server closed the connection".to_owned(),
            ));
        };
        let malformed = || {
            NotificationError::delivery_message(
                "read SMTP reply",
                "malformed SMTP reply".to_owned(),
            )
        };
        // RFC 5321 §4.2 allows the last line to end immediately after the code.
        let line = line.strip_suffix(b"\r\n").ok_or_else(malformed)?;
        let code: u16 = line
            .get(..3)
            .and_then(|code| std::str::from_utf8(code).ok())
            .and_then(|code| code.parse().ok())
            .ok_or_else(malformed)?;
        if *reply_code.get_or_insert(code) != code
            || line
                .iter()
                .any(|byte| byte.is_ascii_control() && *byte != b'\t')
        {
            return Err(malformed());
        }
        if !expected.contains(&code) {
            return Err(NotificationError::delivery_message(
                "read SMTP reply",
                format!("SMTP server replied {code}"),
            ));
        }
        match line.get(3) {
            Some(b'-') => continue,
            None | Some(b' ') => return Ok(()),
            _ => return Err(malformed()),
        }
    }
    Err(NotificationError::delivery_message(
        "read SMTP reply",
        "SMTP reply contains too many lines".to_owned(),
    ))
}

async fn read_bounded_line<R>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, NotificationError>
where
    R: AsyncBufRead + Unpin,
{
    let mut line = Vec::with_capacity(256.min(max_bytes));
    // One sentinel byte distinguishes a limit violation from a partial line at EOF.
    let bytes = reader
        .take((max_bytes as u64).saturating_add(1))
        .read_until(b'\n', &mut line)
        .await
        .map_err(|source| NotificationError::delivery(source, "read SMTP reply"))?;
    if bytes == 0 {
        return Ok(None);
    }
    if bytes > max_bytes {
        return Err(NotificationError::delivery_message(
            "read bounded SMTP reply line",
            "SMTP reply line exceeds its size limit".to_owned(),
        ));
    }
    if !line.ends_with(b"\n") {
        return Err(NotificationError::delivery_message(
            "read bounded SMTP reply line",
            "SMTP server closed during a reply line".to_owned(),
        ));
    }
    Ok(Some(line))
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
        return Err(NotificationError::delivery_message(
            "validate SMTP address",
            "SMTP address is invalid".to_owned(),
        ));
    }
    Ok(())
}

fn validate_helo_domain(domain: &str) -> Result<(), NotificationError> {
    let valid = domain.len() <= 255
        && !domain.is_empty()
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && label
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .as_bytes()
                    .last()
                    .is_some_and(u8::is_ascii_alphanumeric)
        });
    if valid {
        Ok(())
    } else {
        Err(NotificationError::delivery_message(
            "validate SMTP EHLO domain",
            "SMTP EHLO domain is invalid".to_owned(),
        ))
    }
}

fn header_value(value: &str) -> Result<(), NotificationError> {
    if value.contains(['\r', '\n', '\0']) {
        return Err(NotificationError::delivery_message(
            "validate SMTP header value",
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
        assert!(matches!(
            transport
                .deliver(Channel::Sms, "+15550001", &rendered, None)
                .await,
            Err(NotificationError::UnsupportedChannel(Channel::Sms))
        ));
    }

    #[tokio::test]
    async fn refuses_plaintext_to_remote_hosts() {
        let transport =
            SmtpTransport::new(SmtpConfig::new("smtp.example.test", 25, "app@example.test"));
        let rendered = Rendered {
            subject: None,
            body: "body".to_owned(),
        };
        assert!(matches!(
            transport
                .deliver(Channel::Email, "alice@example.test", &rendered, None)
                .await,
            Err(NotificationError::InsecureSmtp(host)) if host == "smtp.example.test"
        ));
    }

    #[tokio::test]
    async fn refuses_plaintext_for_hostname_even_when_named_localhost() {
        let transport = SmtpTransport::new(
            SmtpConfig::new("localhost", 25, "app@example.test").with_insecure_plaintext(),
        );
        let rendered = Rendered {
            subject: None,
            body: "body".to_owned(),
        };

        assert!(matches!(
            transport
                .deliver(Channel::Email, "alice@example.test", &rendered, None)
                .await,
            Err(NotificationError::InsecureSmtp(host)) if host == "localhost"
        ));
    }

    #[tokio::test]
    async fn bounds_smtp_reply_line_memory() {
        let (mut writer, reader) = tokio::io::duplex(MAX_REPLY_LINE_BYTES + 1);
        writer
            .write_all(&vec![b'1'; MAX_REPLY_LINE_BYTES + 1])
            .await
            .unwrap_or_else(|error| panic!("write test response: {error}"));
        let mut reader = BufReader::new(reader);

        assert!(matches!(
            read_bounded_line(&mut reader, MAX_REPLY_LINE_BYTES).await,
            Err(NotificationError::Delivery { source, .. }) if source.to_string().contains("size limit")
        ));
    }

    #[tokio::test]
    async fn bounds_multiline_smtp_reply_count() {
        let (mut writer, reader) = tokio::io::duplex(4096);
        let reply = "250-continue\r\n".repeat(MAX_REPLY_LINES + 1);
        writer
            .write_all(reply.as_bytes())
            .await
            .unwrap_or_else(|error| panic!("write test response: {error}"));
        let mut reader = BufReader::new(reader);

        assert!(matches!(
            expect(&mut reader, &[250]).await,
            Err(NotificationError::Delivery { source, .. }) if source.to_string().contains("too many lines")
        ));
    }

    #[tokio::test]
    async fn malformed_success_is_not_delivery_confirmation() {
        for reply in [
            "2500 bad\r\n",
            "250!bad\r\n",
            "250 OK\n",
            "250-start\r\n251 end\r\n",
            "250 ok\rhidden\r\n",
            "250 OK\0\r\n",
            "250 OK\x7f\r\n",
        ] {
            let result = expect(&mut reply.as_bytes(), &[250, 251]).await;
            assert!(
                matches!(result, Err(NotificationError::Delivery { .. })),
                "{reply:?}"
            );
        }
    }

    #[tokio::test]
    async fn bounded_reply_accepts_bare_final_code_and_preserves_next_reply()
    -> Result<(), NotificationError> {
        let mut reader = BufReader::with_capacity(2, &b"250-info\r\n250\r\n251 next\tOK\r\n"[..]);
        expect(&mut reader, &[250, 251]).await?;
        expect(&mut reader, &[251]).await?;
        let line = b"250 OK\r\n";
        assert_eq!(
            read_bounded_line(&mut &line[..], line.len())
                .await?
                .as_deref(),
            Some(&line[..])
        );
        assert!(
            read_bounded_line(&mut &line[..], line.len() - 1)
                .await
                .is_err()
        );
        Ok(())
    }
}
