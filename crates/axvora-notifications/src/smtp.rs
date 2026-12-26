//! SMTP transport for the [`Channel::Email`] channel.
//!
//! Uses `lettre` for SMTP transport. Secure defaults are preserved:
//! plaintext delivery is refused unless explicitly opted in for loopback
//! relays. STARTTLS + authentication are supported for remote relays.

use std::time::Duration;

use async_trait::async_trait;
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart, header::ContentType};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::extension::ClientId;
use lettre::{
    AsyncSmtpTransport as LettreSmtpTransport, AsyncTransport as LettreAsyncTransport, Message,
    Tokio1Executor,
};

use crate::{Channel, EmailAttachment, NotificationError, Rendered, Transport};

/// SMTP connection settings.
#[derive(Clone)]
pub struct SmtpConfig {
    /// Relay host.
    pub host: String,
    /// Relay TCP port, usually 25, 587 or 1025.
    pub port: u16,
    /// Envelope sender and `From` header address.
    pub from: String,
    /// Domain announced in `EHLO` (used by lettre as hello name when possible).
    pub helo_domain: String,
    /// Upper bound for one whole delivery exchange.
    pub timeout: Duration,
    /// Required for plaintext use against loopback relays only.
    pub allow_insecure_plaintext: bool,
    /// Optional SMTP username (AUTH).
    pub username: Option<String>,
    /// Optional SMTP password (AUTH). Redacted from Debug.
    pub password: Option<String>,
    /// Use STARTTLS.
    pub starttls: bool,
}

impl std::fmt::Debug for SmtpConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("from", &self.from)
            .field("helo_domain", &self.helo_domain)
            .field("timeout", &self.timeout)
            .field("allow_insecure_plaintext", &self.allow_insecure_plaintext)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field("starttls", &self.starttls)
            .finish()
    }
}

impl SmtpConfig {
    /// Creates a configuration with a 10 second timeout, `localhost` HELO
    /// domain, plaintext disabled, and no auth/TLS.
    pub fn new(host: impl Into<String>, port: u16, from: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            port,
            from: from.into(),
            helo_domain: "localhost".to_owned(),
            timeout: Duration::from_secs(10),
            allow_insecure_plaintext: false,
            username: None,
            password: None,
            starttls: false,
        }
    }

    /// Permits plaintext delivery; only loopback hosts are accepted.
    pub fn with_insecure_plaintext(mut self) -> Self {
        self.allow_insecure_plaintext = true;
        self
    }

    /// Sets SMTP credentials.
    pub fn with_credentials(
        mut self,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        self.username = Some(username.into());
        self.password = Some(password.into());
        self
    }

    /// Enables STARTTLS (recommended for non-loopback relays).
    pub fn with_starttls(mut self) -> Self {
        self.starttls = true;
        self
    }

    /// Sets HELO/EHLO domain.
    pub fn with_helo_domain(mut self, domain: impl Into<String>) -> Self {
        self.helo_domain = domain.into();
        self
    }

    /// Sets operation timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

/// SMTP transport for the [`Channel::Email`] channel.
#[derive(Clone, Debug)]
pub struct SmtpTransport {
    config: SmtpConfig,
    /// The shared lettre transport, built once from the configuration.
    /// `None` only when the configuration cannot produce a transport,
    /// for example when STARTTLS is required and the relay host is invalid.
    transport: Option<LettreSmtpTransport<Tokio1Executor>>,
}

impl SmtpTransport {
    /// Creates a transport from connection settings.
    ///
    /// The lettre async SMTP transport is built once here and shared by
    /// every delivery made through this transport, so SMTP connections are
    /// reused instead of re-established per delivery.
    pub fn new(config: SmtpConfig) -> Self {
        let transport = Self::build_transport(&config);
        Self { config, transport }
    }

    /// Builds the lettre async SMTP transport from the configuration.
    ///
    /// Returns `None` when the configuration cannot produce a transport,
    /// for example when STARTTLS is required and the relay host is invalid.
    fn build_transport(config: &SmtpConfig) -> Option<LettreSmtpTransport<Tokio1Executor>> {
        let mut transport_builder = if config.starttls {
            LettreSmtpTransport::<Tokio1Executor>::starttls_relay(&config.host)
                .ok()?
                .port(config.port)
        } else {
            LettreSmtpTransport::<Tokio1Executor>::builder_dangerous(&config.host).port(config.port)
        };
        if let (Some(u), Some(p)) = (&config.username, &config.password) {
            transport_builder =
                transport_builder.credentials(Credentials::new(u.clone(), p.clone()));
        }
        transport_builder = transport_builder
            .hello_name(ClientId::Domain(config.helo_domain.clone()))
            .timeout(Some(config.timeout));
        Some(transport_builder.build())
    }

    fn ensure_allowed(&self) -> Result<(), NotificationError> {
        let host = self.config.host.as_str();
        let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]")
            || host
                .parse::<std::net::IpAddr>()
                .map(|ip| ip.is_loopback())
                .unwrap_or(false);
        if self.config.starttls {
            // Secure transport: STARTTLS is used, so credentials are only
            // sent after the TLS handshake.
            return Ok(());
        }
        // A plaintext loopback relay is an explicit opt-in, but SMTP
        // authentication credentials must not travel in plaintext: without
        // STARTTLS the configuration is refused just like without the
        // opt-in.
        if !(self.config.allow_insecure_plaintext && is_loopback)
            || self.config.username.is_some()
            || self.config.password.is_some()
        {
            return Err(NotificationError::InsecureSmtp(host.to_owned()));
        }
        Ok(())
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
        self.deliver_email(channel, recipient, rendered, tenant, &[])
            .await
    }

    async fn deliver_email(
        &self,
        channel: Channel,
        recipient: &str,
        rendered: &Rendered,
        _tenant: Option<&str>,
        attachments: &[EmailAttachment],
    ) -> Result<(), NotificationError> {
        if channel != Channel::Email {
            return Err(NotificationError::UnsupportedChannel(channel));
        }
        self.ensure_allowed()?;

        let from: Mailbox = self.config.from.parse().map_err(|e| {
            NotificationError::delivery(
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("invalid from address: {e}"),
                ),
                "configure SMTP message",
            )
        })?;
        let to: Mailbox = recipient.parse().map_err(|e| {
            NotificationError::delivery(
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("invalid recipient address: {e}"),
                ),
                "configure SMTP message",
            )
        })?;
        let mut builder = Message::builder().from(from).to(to);
        if let Some(subject) = rendered.subject.as_deref() {
            builder = builder.subject(subject);
        }
        let body = SinglePart::builder()
            .header(ContentType::TEXT_PLAIN)
            .body(rendered.body.clone());
        let email = if attachments.is_empty() {
            builder
                .singlepart(body)
                .map_err(|e| NotificationError::delivery(e, "build SMTP message"))?
        } else {
            let mut mp = MultiPart::mixed().singlepart(body);
            for a in attachments {
                let ct = ContentType::parse(&a.content_type).unwrap_or(ContentType::TEXT_PLAIN);
                mp = mp.singlepart(Attachment::new(a.filename.clone()).body(a.bytes.clone(), ct));
            }
            builder
                .multipart(mp)
                .map_err(|e| NotificationError::delivery(e, "build SMTP message"))?
        };

        // The transport was built once in `SmtpTransport::new`; deliveries
        // reuse its connection pool instead of opening a connection per
        // delivery.
        let Some(transport) = self.transport.as_ref() else {
            return Err(NotificationError::delivery_message(
                "configure SMTP transport",
                "SMTP transport could not be built from the configuration".to_owned(),
            ));
        };

        transport
            .send(email)
            .await
            .map_err(|e| NotificationError::delivery(e, "send SMTP message"))?;
        Ok(())
    }
}
