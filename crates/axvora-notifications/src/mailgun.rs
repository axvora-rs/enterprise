//! Mailgun HTTP API transport for the [`Channel::Email`] channel.
//!
//! Mailgun is reached over HTTPS at `https://api.mailgun.net` by default;
//! plain HTTP is refused unless the caller explicitly opts in for a loopback
//! endpoint (used by the local mock server in tests). The API key is sent with
//! HTTP Basic authentication as `api:<key>` and is never included in `Debug`
//! output or error messages.
//!
//! The SMTP transport remains a separate implementation of the same
//! [`Transport`] contract, so callers can swap providers without changing
//! notification rendering or routing.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;

use crate::{Channel, NotificationError, Rendered, Transport};

/// Default Mailgun API origin.
pub const DEFAULT_MAILGUN_BASE_URL: &str = "https://api.mailgun.net";

/// Mailgun connection settings.
#[derive(Clone)]
pub struct MailgunConfig {
    base_url: String,
    domain: String,
    api_key: String,
    from: String,
    timeout: Duration,
    allow_insecure_loopback: bool,
}

impl fmt::Debug for MailgunConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MailgunConfig")
            .field("base_url", &self.base_url)
            .field("domain", &self.domain)
            .field("api_key", &"[REDACTED]")
            .field("from", &self.from)
            .field("timeout", &self.timeout)
            .field("allow_insecure_loopback", &self.allow_insecure_loopback)
            .finish()
    }
}

impl MailgunConfig {
    /// Creates a configuration for `domain` sending from `from`, with a
    /// 10 second timeout and the public Mailgun API origin.
    pub fn new(
        domain: impl Into<String>,
        api_key: impl Into<String>,
        from: impl Into<String>,
    ) -> Self {
        Self {
            base_url: DEFAULT_MAILGUN_BASE_URL.to_owned(),
            domain: domain.into(),
            api_key: api_key.into(),
            from: from.into(),
            timeout: Duration::from_secs(10),
            allow_insecure_loopback: false,
        }
    }

    /// Replaces the API origin, for example a regional Mailgun endpoint.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// Overrides the per-request timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Permits plain HTTP for a loopback origin only. Intended for local mock
    /// servers; the opt-in is rejected for any non-loopback host.
    pub fn with_insecure_loopback(mut self) -> Self {
        self.allow_insecure_loopback = true;
        self
    }
}

/// Mailgun HTTP API transport.
#[derive(Debug)]
pub struct MailgunTransport {
    config: MailgunConfig,
    client: Client,
}

impl MailgunTransport {
    /// Validates the configuration and builds the HTTP client.
    pub fn new(config: MailgunConfig) -> Result<Self, NotificationError> {
        validate_domain(&config.domain)?;
        validate_header_value(&config.from)?;
        validate_base_url(&config.base_url, config.allow_insecure_loopback)?;
        if config.api_key.is_empty() || config.api_key.contains(['\r', '\n', '\0']) {
            return Err(NotificationError::delivery_message(
                "configure Mailgun transport",
                "Mailgun API key is invalid".to_owned(),
            ));
        }
        let client = Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(|source| NotificationError::delivery(source, "build Mailgun HTTP client"))?;
        Ok(Self { config, client })
    }
}

#[async_trait]
impl Transport for MailgunTransport {
    async fn deliver(
        &self,
        channel: Channel,
        recipient: &str,
        rendered: &Rendered,
        tenant: Option<&str>,
    ) -> Result<(), NotificationError> {
        self.deliver_email(channel, recipient, rendered, tenant, &[])
            .await
    }

    async fn deliver_email(
        &self,
        channel: Channel,
        recipient: &str,
        rendered: &Rendered,
        tenant: Option<&str>,
        attachments: &[crate::EmailAttachment],
    ) -> Result<(), NotificationError> {
        if channel != Channel::Email {
            return Err(NotificationError::UnsupportedChannel(channel));
        }
        validate_header_value(recipient)?;
        if let Some(subject) = rendered.subject.as_deref() {
            validate_header_value(subject)?;
        }
        if let Some(tenant) = tenant {
            validate_header_value(tenant)?;
        }

        let endpoint = format!(
            "{}/v3/{}/messages",
            self.config.base_url.trim_end_matches('/'),
            self.config.domain
        );

        let response = if attachments.is_empty() {
            let mut form: Vec<(&str, &str)> = vec![
                ("from", self.config.from.as_str()),
                ("to", recipient),
                ("text", rendered.body.as_str()),
            ];
            if let Some(subject) = rendered.subject.as_deref() {
                form.push(("subject", subject));
            }
            if let Some(tenant) = tenant {
                form.push(("v:tenant", tenant));
            }
            self.client
                .post(endpoint)
                .basic_auth("api", Some(self.config.api_key.as_str()))
                .form(&form)
                .send()
                .await
        } else {
            let mut form = reqwest::multipart::Form::new()
                .text("from", self.config.from.clone())
                .text("to", recipient.to_owned())
                .text("text", rendered.body.clone());
            if let Some(subject) = rendered.subject.as_deref() {
                form = form.text("subject", subject.to_owned());
            }
            if let Some(tenant) = tenant {
                form = form.text("v:tenant", tenant.to_owned());
            }
            for a in attachments {
                let part = reqwest::multipart::Part::bytes(a.bytes.clone())
                    .file_name(a.filename.clone())
                    .mime_str(&a.content_type)
                    .map_err(|e| {
                        NotificationError::delivery(
                            std::io::Error::other(e.to_string()),
                            "build Mailgun attachment",
                        )
                    })?;
                form = form.part("attachment", part);
            }
            self.client
                .post(endpoint)
                .basic_auth("api", Some(self.config.api_key.as_str()))
                .multipart(form)
                .send()
                .await
        }
        .map_err(|source| NotificationError::delivery(source, "send Mailgun message"))?;

        let status = response.status();
        if !status.is_success() {
            // Only the bounded status code is reported: a Mailgun error body
            // can echo the recipient, subject, or other message content.
            return Err(NotificationError::delivery(
                std::io::Error::other(format!("Mailgun returned HTTP {}", status.as_u16())),
                "send Mailgun message",
            ));
        }
        Ok(())
    }
}

fn validate_base_url(
    base_url: &str,
    allow_insecure_loopback: bool,
) -> Result<(), NotificationError> {
    let invalid = || {
        NotificationError::delivery_message(
            "configure Mailgun transport",
            "Mailgun base URL is invalid".to_owned(),
        )
    };
    if base_url.is_empty()
        || base_url.contains(['?', '#', '@'])
        || base_url
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(invalid());
    }
    if base_url.starts_with("https://") {
        return Ok(());
    }
    let loopback = base_url
        .strip_prefix("http://")
        .and_then(|rest| rest.split(['/', ':']).next())
        .is_some_and(|host| matches!(host, "127.0.0.1" | "[::1]" | "localhost"));
    if allow_insecure_loopback && loopback {
        Ok(())
    } else {
        Err(invalid())
    }
}

fn validate_domain(domain: &str) -> Result<(), NotificationError> {
    let valid = !domain.is_empty()
        && domain.len() <= 253
        && domain
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
        && !domain.starts_with(['-', '.'])
        && !domain.ends_with(['-', '.']);
    if valid {
        Ok(())
    } else {
        Err(NotificationError::delivery_message(
            "configure Mailgun transport",
            "Mailgun domain is invalid".to_owned(),
        ))
    }
}

fn validate_header_value(value: &str) -> Result<(), NotificationError> {
    if value.is_empty() || value.contains(['\r', '\n', '\0']) {
        return Err(NotificationError::delivery_message(
            "validate Mailgun field",
            "Mailgun field contains a forbidden character".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    async fn mock_server(
        listener: TcpListener,
        captured: Arc<Mutex<String>>,
        status: u16,
    ) -> std::net::SocketAddr {
        let address = listener
            .local_addr()
            .unwrap_or_else(|error| panic!("{error}"));
        tokio::spawn(async move {
            let (mut stream, _) = listener
                .accept()
                .await
                .unwrap_or_else(|error| panic!("{error}"));
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let read = stream
                    .read(&mut buffer)
                    .await
                    .unwrap_or_else(|error| panic!("{error}"));
                request.extend_from_slice(&buffer[..read]);
                let Some(head_end) = find(&request, b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8_lossy(&request[..head_end]);
                let content_length = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if request.len() >= head_end + 4 + content_length {
                    break;
                }
            }
            *captured.lock().unwrap_or_else(|e| e.into_inner()) =
                String::from_utf8_lossy(&request).into_owned();
            let response =
                format!("HTTP/1.1 {status} X\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
            stream
                .write_all(response.as_bytes())
                .await
                .unwrap_or_else(|error| panic!("{error}"));
            stream.shutdown().await.ok();
        });
        address
    }

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    fn rendered() -> Rendered {
        Rendered {
            subject: Some("Reset code".to_owned()),
            body: "Use code 1234".to_owned(),
        }
    }

    #[tokio::test]
    async fn posts_form_encoded_message_to_the_mailgun_api() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let captured = Arc::new(Mutex::new(String::new()));
        let address = mock_server(listener, Arc::clone(&captured), 200).await;
        let transport = MailgunTransport::new(
            MailgunConfig::new("mg.example.test", "synthetic-key", "noreply@example.test")
                .with_base_url(format!("http://{address}"))
                .with_insecure_loopback(),
        )
        .unwrap_or_else(|error| panic!("{error}"));

        transport
            .deliver(
                Channel::Email,
                "alice@example.test",
                &rendered(),
                Some("acme"),
            )
            .await
            .unwrap_or_else(|error| panic!("{error}"));

        let request = captured.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(request.starts_with("POST /v3/mg.example.test/messages "));
        assert!(request.contains("authorization: Basic "));
        assert!(!request.contains("synthetic-key"));
        assert!(request.contains("from=noreply%40example.test"));
        assert!(request.contains("to=alice%40example.test"));
        assert!(request.contains("subject=Reset+code"));
        assert!(request.contains("text=Use+code+1234"));
        assert!(request.contains("v%3Atenant=acme"));
    }

    #[tokio::test]
    async fn posts_multipart_with_attachment() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let captured = Arc::new(Mutex::new(String::new()));
        let address = mock_server(listener, Arc::clone(&captured), 200).await;
        let transport = MailgunTransport::new(
            MailgunConfig::new("mg.example.test", "synthetic-key", "noreply@example.test")
                .with_base_url(format!("http://{address}"))
                .with_insecure_loopback(),
        )
        .unwrap_or_else(|error| panic!("{error}"));

        transport
            .deliver_email(
                Channel::Email,
                "alice@example.test",
                &rendered(),
                Some("acme"),
                &[crate::EmailAttachment::new(
                    "report.pdf",
                    "application/pdf",
                    b"%PDF-1.4".to_vec(),
                )],
            )
            .await
            .unwrap_or_else(|error| panic!("{error}"));

        let request = captured
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .to_lowercase();
        assert!(request.contains("content-type: multipart/form-data"));
        assert!(request.contains("name=\"attachment\""));
        assert!(request.contains("filename=\"report.pdf\""));
        assert!(request.contains("application/pdf"));
    }

    #[tokio::test]
    async fn non_success_status_is_a_delivery_error() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let captured = Arc::new(Mutex::new(String::new()));
        let address = mock_server(listener, captured, 401).await;
        let transport = MailgunTransport::new(
            MailgunConfig::new("mg.example.test", "synthetic-key", "noreply@example.test")
                .with_base_url(format!("http://{address}"))
                .with_insecure_loopback(),
        )
        .unwrap_or_else(|error| panic!("{error}"));

        let result = transport
            .deliver(Channel::Email, "alice@example.test", &rendered(), None)
            .await;
        assert!(matches!(
            result,
            Err(NotificationError::Delivery {
                operation: "send Mailgun message",
                ..
            })
        ));
    }

    #[tokio::test]
    async fn unsupported_channel_is_rejected_without_a_request() {
        let transport = MailgunTransport::new(MailgunConfig::new(
            "mg.example.test",
            "synthetic-key",
            "noreply@example.test",
        ))
        .unwrap_or_else(|error| panic!("{error}"));
        assert!(matches!(
            transport
                .deliver(Channel::Sms, "alice", &rendered(), None)
                .await,
            Err(NotificationError::UnsupportedChannel(Channel::Sms))
        ));
    }

    #[test]
    fn configuration_rejects_insecure_or_malformed_values() {
        assert!(
            MailgunTransport::new(
                MailgunConfig::new("mg.example.test", "key", "a@example.test")
                    .with_base_url("http://api.mailgun.net")
            )
            .is_err()
        );
        assert!(
            MailgunTransport::new(
                MailgunConfig::new("mg.example.test", "key", "a@example.test")
                    .with_base_url("https://api.mailgun.net?redirect=evil")
            )
            .is_err()
        );
        assert!(
            MailgunTransport::new(MailgunConfig::new(
                "mg.example.test/path",
                "key",
                "a@example.test"
            ))
            .is_err()
        );
        assert!(
            MailgunTransport::new(MailgunConfig::new(
                "mg.example.test",
                "key",
                "a@example.test\r\nBcc: victim@example.test"
            ))
            .is_err()
        );
    }

    #[test]
    fn debug_output_redacts_the_api_key() {
        let config = MailgunConfig::new("mg.example.test", "super-secret-key", "a@example.test");
        let debug = format!("{config:?}");
        assert!(!debug.contains("super-secret-key"));
        assert!(debug.contains("[REDACTED]"));
    }
}
