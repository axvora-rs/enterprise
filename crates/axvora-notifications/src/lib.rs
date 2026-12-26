//! Notification rendering, routing, and delivery contracts.
//!
//! A notification names a template and a recipient. The router resolves the
//! template for each requested channel, renders it against supplied variables,
//! and hands the rendered message to a [`Transport`]. Rendering is strict:
//! a missing variable is an error rather than an empty string, and HTML bodies
//! are escaped by the caller's template author because bodies are plain text.
//!
//! Configuration of credentials, sender identities, and provider endpoints
//! belongs to a transport implementation, not to these contracts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::RwLock;

use async_trait::async_trait;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

#[cfg(feature = "mailgun")]
pub mod mailgun;
#[cfg(feature = "smtp")]
pub mod smtp;

pub mod retry;

pub use retry::DeliveryRetryPolicy;

/// Delivery channel.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    /// Email delivered through an SMTP or API provider.
    Email,
    /// SMS delivered through a carrier gateway.
    Sms,
    /// Mobile or desktop push notification.
    Push,
    /// Message shown inside the application itself.
    InApp,
    /// HTTP callback to a recipient-supplied endpoint.
    Webhook,
}

/// A reusable message template bound to one channel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Template {
    /// Stable template identifier, unique per channel in a [`TemplateCatalog`].
    pub id: String,
    /// Channel this template renders for.
    pub channel: Channel,
    /// Optional subject line; email only in practice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Message body with `{{variable}}` placeholders.
    pub body: String,
}

impl Template {
    /// Creates a body-only template with no subject.
    pub fn new(id: impl Into<String>, channel: Channel, body: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            channel,
            subject: None,
            body: body.into(),
        }
    }

    /// Sets the subject line, replacing any previous value.
    pub fn with_subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = Some(subject.into());
        self
    }

    /// Renders the template, failing when a `{{variable}}` has no value or a
    /// placeholder is left unterminated.
    pub fn render(&self, values: &BTreeMap<String, String>) -> Result<Rendered, NotificationError> {
        let body = resolve(&self.body, values)?;
        let subject = match &self.subject {
            Some(subject) => Some(resolve(subject, values)?),
            None => None,
        };
        Ok(Rendered { subject, body })
    }
}

/// A fully rendered message ready for transport.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rendered {
    /// Rendered subject line, when the template declared one.
    pub subject: Option<String>,
    /// Rendered body.
    pub body: String,
}

/// Provider-independent attachment metadata and bytes for email delivery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmailAttachment {
    /// Filename presented to the recipient.
    pub filename: String,
    /// MIME content type (e.g. `application/pdf`).
    pub content_type: String,
    /// Raw attachment bytes.
    pub bytes: Vec<u8>,
}

impl EmailAttachment {
    /// Creates an attachment.
    pub fn new(
        filename: impl Into<String>,
        content_type: impl Into<String>,
        bytes: Vec<u8>,
    ) -> Self {
        Self {
            filename: filename.into(),
            content_type: content_type.into(),
            bytes,
        }
    }
}

/// Templates indexed by channel and id.
#[derive(Clone, Debug, Default)]
pub struct TemplateCatalog {
    templates: BTreeMap<(Channel, String), Template>,
}

impl TemplateCatalog {
    /// Creates an empty catalog.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a template, replacing any template with the same channel and id.
    pub fn insert(&mut self, template: Template) {
        self.templates
            .insert((template.channel, template.id.clone()), template);
    }

    /// Looks up the template for exactly `channel` and `id`.
    pub fn get(&self, channel: Channel, id: &str) -> Option<&Template> {
        self.templates.get(&(channel, id.to_owned()))
    }

    /// Channels that provide a template for `id`, in catalog order.
    pub fn channels_for(&self, id: &str) -> Vec<Channel> {
        self.templates
            .values()
            .filter(|template| template.id == id)
            .map(|template| template.channel)
            .collect()
    }

    /// Number of stored templates.
    pub fn len(&self) -> usize {
        self.templates.len()
    }

    /// Whether the catalog is empty.
    pub fn is_empty(&self) -> bool {
        self.templates.is_empty()
    }
}

/// Ordered channel preference for one recipient.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RecipientPreferences {
    /// Preferred channels, highest priority first. Channels absent from the
    /// list rank after every listed channel while keeping catalog order.
    #[serde(default)]
    pub order: Vec<Channel>,
}

impl RecipientPreferences {
    /// Creates preferences from an ordered channel list.
    pub fn new(order: Vec<Channel>) -> Self {
        Self { order }
    }

    fn rank(&self, channel: Channel) -> usize {
        self.order
            .iter()
            .position(|candidate| *candidate == channel)
            .unwrap_or(self.order.len())
    }
}

/// A request to notify one recipient.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    /// Unique notification identifier, generated on creation.
    pub id: Uuid,
    /// Recipient address or handle interpreted by the transport.
    pub recipient: String,
    /// Template identifier looked up per channel.
    pub template: String,
    /// Optional tenant scope forwarded to the transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    /// Values substituted into `{{variable}}` placeholders.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variables: BTreeMap<String, String>,
    /// When empty, every channel that has a matching template is used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<Channel>,
}

impl Notification {
    /// Creates a notification for `recipient` using `template`, with a fresh
    /// identifier and no variables, tenant, or channel restriction.
    pub fn new(recipient: impl Into<String>, template: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            recipient: recipient.into(),
            template: template.into(),
            tenant: None,
            variables: BTreeMap::new(),
            channels: Vec::new(),
        }
    }

    /// Adds or replaces one template variable.
    pub fn with_variable(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.variables.insert(name.into(), value.into());
        self
    }

    /// Sets the tenant scope forwarded to the transport.
    pub fn with_tenant(mut self, tenant: impl Into<String>) -> Self {
        self.tenant = Some(tenant.into());
        self
    }

    /// Restricts delivery to `channels`; channels without a template are
    /// dropped during dispatch.
    pub fn on(mut self, channels: Vec<Channel>) -> Self {
        self.channels = channels;
        self
    }
}

/// One successful delivery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeliveryReceipt {
    /// Identifier of the originating notification.
    pub notification_id: Uuid,
    /// Channel that accepted the message.
    pub channel: Channel,
    /// Recipient the transport delivered to.
    pub recipient: String,
    /// When the transport acknowledged the delivery.
    pub delivered_at: Timestamp,
}

/// Sends rendered messages to a provider.
#[async_trait]
pub trait Transport: Send + Sync {
    /// Delivers one rendered message.
    ///
    /// Implementations must be safe to call concurrently and should report
    /// provider failures as [`NotificationError::Delivery`].
    async fn deliver(
        &self,
        channel: Channel,
        recipient: &str,
        rendered: &Rendered,
        tenant: Option<&str>,
    ) -> Result<(), NotificationError>;

    /// Delivers one rendered email with optional attachments.
    ///
    /// Default implementation delegates to [`Transport::deliver`] when there are
    /// no attachments and returns a structured delivery error when attachments are
    /// requested but not supported by the transport.
    async fn deliver_email(
        &self,
        channel: Channel,
        recipient: &str,
        rendered: &Rendered,
        tenant: Option<&str>,
        attachments: &[EmailAttachment],
    ) -> Result<(), NotificationError> {
        if attachments.is_empty() {
            return self.deliver(channel, recipient, rendered, tenant).await;
        }
        Err(NotificationError::delivery_message(
            "deliver email attachments",
            "attachments are not supported by this transport".to_owned(),
        ))
    }
}

/// Resolves templates and delivers them across channels.
pub struct NotificationRouter<T: Transport> {
    catalog: TemplateCatalog,
    transport: T,
}

impl<T: Transport> NotificationRouter<T> {
    /// Creates a router over `catalog` that delivers through `transport`.
    pub fn new(catalog: TemplateCatalog, transport: T) -> Self {
        Self { catalog, transport }
    }

    /// Renders and delivers a notification to every selected channel.
    ///
    /// Selection is the requested channels (or all catalog channels for the
    /// template) ordered by recipient preference. A delivery failure is
    /// returned immediately; already delivered channels stay recorded by the
    /// transport.
    pub async fn dispatch(
        &self,
        notification: &Notification,
        preferences: &RecipientPreferences,
    ) -> Result<Vec<DeliveryReceipt>, NotificationError> {
        self.dispatch_inner(notification, preferences, None).await
    }

    async fn dispatch_inner(
        &self,
        notification: &Notification,
        preferences: &RecipientPreferences,
        policy: Option<&DeliveryRetryPolicy>,
    ) -> Result<Vec<DeliveryReceipt>, NotificationError> {
        let available = self.catalog.channels_for(&notification.template);
        if available.is_empty() {
            return Err(NotificationError::MissingTemplate(
                notification.template.clone(),
            ));
        }
        let requested: Vec<Channel> = if notification.channels.is_empty() {
            available
        } else {
            notification
                .channels
                .iter()
                .copied()
                .filter(|channel| available.contains(channel))
                .collect()
        };
        if requested.is_empty() {
            return Err(NotificationError::NoChannels(notification.template.clone()));
        }
        let mut selected = BTreeSet::new();
        let mut ordered: Vec<Channel> = requested
            .into_iter()
            .filter(|channel| selected.insert(*channel))
            .collect();
        ordered.sort_by_key(|channel| preferences.rank(*channel));

        let mut receipts = Vec::with_capacity(ordered.len());
        for channel in ordered {
            let Some(template) = self.catalog.get(channel, &notification.template) else {
                continue;
            };
            let rendered = template.render(&notification.variables)?;
            self.deliver_with_retry(
                channel,
                &notification.recipient,
                &rendered,
                notification.tenant.as_deref(),
                policy,
            )
            .await?;
            receipts.push(DeliveryReceipt {
                notification_id: notification.id,
                channel,
                recipient: notification.recipient.clone(),
                delivered_at: Timestamp::now(),
            });
        }
        Ok(receipts)
    }
}

/// In-memory transport used by tests and local development.
#[derive(Debug, Default)]
pub struct MemoryTransport {
    delivered: RwLock<Vec<MemoryDelivery>>,
}

/// A message captured by [`MemoryTransport`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemoryDelivery {
    /// Channel the message was delivered on.
    pub channel: Channel,
    /// Recipient the message was addressed to.
    pub recipient: String,
    /// Subject line, when the template provided one.
    pub subject: Option<String>,
    /// Delivered body.
    pub body: String,
    /// Tenant scope, when set on the notification.
    pub tenant: Option<String>,
    /// Attachments captured for email delivery.
    pub attachments: Vec<EmailAttachment>,
}

impl MemoryTransport {
    /// Creates an empty transport.
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot of all delivered messages, in delivery order.
    pub fn delivered(&self) -> Vec<MemoryDelivery> {
        self.delivered
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Number of delivered messages.
    pub fn len(&self) -> usize {
        self.delivered
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Whether nothing has been delivered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[async_trait]
impl Transport for MemoryTransport {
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
        attachments: &[EmailAttachment],
    ) -> Result<(), NotificationError> {
        let mut delivered = self.delivered.write().map_err(|_| {
            NotificationError::storage_message(
                "lock notification transport",
                "transport lock poisoned",
            )
        })?;
        delivered.push(MemoryDelivery {
            channel,
            recipient: recipient.to_owned(),
            subject: rendered.subject.clone(),
            body: rendered.body.clone(),
            tenant: tenant.map(str::to_owned),
            attachments: attachments.to_vec(),
        });
        Ok(())
    }
}

fn resolve(text: &str, values: &BTreeMap<String, String>) -> Result<String, NotificationError> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            // A dangling opener would otherwise leak an unresolved placeholder
            // into the delivered message; rendering is strict by design.
            return Err(NotificationError::UnterminatedPlaceholder(
                rest[start..].to_owned(),
            ));
        };
        let name = after[..end].trim();
        match values.get(name) {
            Some(value) => out.push_str(value),
            None => return Err(NotificationError::MissingVariable(name.to_owned())),
        };
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Notification failures.
#[derive(Debug, Error)]
pub enum NotificationError {
    #[error("no template exists for `{0}`")]
    MissingTemplate(String),
    #[error("no delivery channel matches template `{0}`")]
    NoChannels(String),
    #[error("template variable `{{{0}}}` has no value")]
    MissingVariable(String),
    #[error("template contains an unterminated placeholder starting at `{0}`")]
    UnterminatedPlaceholder(String),
    /// Delivery failure. `operation` is a bounded label, never a recipient,
    /// subject, body, or server banner; the original error stays reachable
    /// via `Error::source` for classification, retry decisions, and tracing.
    #[error("delivery failed during {operation}")]
    Delivery {
        /// Stable bounded operation label for diagnostics and metrics.
        operation: &'static str,
        /// Original failure, preserved without rewriting its message.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    /// Storage failure. `operation` is a bounded label, never a recipient,
    /// subject, or body; the original error stays reachable via
    /// `Error::source` for classification, retry decisions, and tracing.
    #[error("storage failed during {operation}")]
    Storage {
        /// Stable bounded operation label for diagnostics and metrics.
        operation: &'static str,
        /// Original failure, preserved without rewriting its message.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("channel `{0:?}` is not supported by this transport")]
    UnsupportedChannel(Channel),
    #[error("plaintext SMTP is refused for `{0}` without an explicit loopback opt-in")]
    InsecureSmtp(String),
    #[error("invalid delivery retry policy: {0}")]
    InvalidRetryPolicy(String),
}

impl NotificationError {
    /// Wraps a delivery failure, preserving its cause.
    pub(crate) fn delivery<E>(source: E, operation: &'static str) -> Self
    where
        E: std::error::Error + Send + Sync + 'static,
    {
        Self::Delivery {
            operation,
            source: Box::new(source),
        }
    }

    /// Delivery failure without a cause error (for example a locally
    /// detected protocol violation with bounded, locally generated text).
    pub(crate) fn delivery_message(operation: &'static str, message: String) -> Self {
        Self::delivery(
            std::io::Error::new(std::io::ErrorKind::InvalidData, message),
            operation,
        )
    }

    /// Storage failure without a cause error (for example a locally poisoned
    /// in-memory lock, whose payload is not itself a meaningful cause).
    pub(crate) fn storage_message(operation: &'static str, message: &'static str) -> Self {
        Self::Storage {
            operation,
            source: Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                message,
            )),
        }
    }

    /// Whether the failure may be retried by
    /// [`NotificationRouter::dispatch_with_retry`].
    ///
    /// Only [`NotificationError::Delivery`] failures whose cause chain
    /// contains an [`std::io::Error`] with a transient kind
    /// ([`std::io::ErrorKind::TimedOut`], [`std::io::ErrorKind::ConnectionReset`],
    /// [`std::io::ErrorKind::ConnectionAborted`],
    /// [`std::io::ErrorKind::BrokenPipe`], [`std::io::ErrorKind::UnexpectedEof`],
    /// [`std::io::ErrorKind::Interrupted`], or
    /// [`std::io::ErrorKind::NotConnected`]) are retryable. All other variants,
    /// including storage failures and every delivery failure with a different
    /// or unknown cause, are permanent. The classification is deliberately
    /// conservative: when the transient nature of a failure is uncertain it
    /// is treated as permanent so a retry cannot duplicate or mask a
    /// provider-side rejection.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Delivery { source, .. } => io_source_is_retryable(source),
            _ => false,
        }
    }
}

/// Walks `source` and its [`std::error::Error::source`] chain for an
/// [`std::io::Error`] whose kind is one of the transient kinds listed on
/// [`NotificationError::is_retryable`]. Wrappers such as provider errors
/// that embed an `io::Error` in their chain are classified by the embedded
/// error, never by their own message text.
#[allow(clippy::borrowed_box)]
fn io_source_is_retryable(source: &Box<dyn std::error::Error + Send + Sync>) -> bool {
    let mut current: &(dyn std::error::Error + 'static) = source.as_ref();
    loop {
        if let Some(io_error) = current.downcast_ref::<std::io::Error>() {
            return matches!(
                io_error.kind(),
                std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::Interrupted
                    | std::io::ErrorKind::NotConnected
            );
        }
        match current.source() {
            Some(cause) => current = cause,
            None => return false,
        }
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
