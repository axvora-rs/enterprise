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

use std::collections::BTreeMap;
use std::sync::RwLock;

use async_trait::async_trait;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

#[cfg(feature = "smtp")]
pub mod smtp;

/// Delivery channel.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Email,
    Sms,
    Push,
    InApp,
    Webhook,
}

/// A reusable message template bound to one channel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Template {
    pub id: String,
    pub channel: Channel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    pub body: String,
}

impl Template {
    pub fn new(id: impl Into<String>, channel: Channel, body: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            channel,
            subject: None,
            body: body.into(),
        }
    }

    pub fn with_subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = Some(subject.into());
        self
    }

    /// Renders the template, failing when a `{{variable}}` has no value.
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
    pub subject: Option<String>,
    pub body: String,
}

/// Templates indexed by channel and id.
#[derive(Clone, Debug, Default)]
pub struct TemplateCatalog {
    templates: BTreeMap<(Channel, String), Template>,
}

impl TemplateCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, template: Template) {
        self.templates
            .insert((template.channel, template.id.clone()), template);
    }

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

    pub fn len(&self) -> usize {
        self.templates.len()
    }

    pub fn is_empty(&self) -> bool {
        self.templates.is_empty()
    }
}

/// Ordered channel preference for one recipient.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RecipientPreferences {
    #[serde(default)]
    pub order: Vec<Channel>,
}

impl RecipientPreferences {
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
    pub id: Uuid,
    pub recipient: String,
    pub template: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variables: BTreeMap<String, String>,
    /// When empty, every channel that has a matching template is used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<Channel>,
}

impl Notification {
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

    pub fn with_variable(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.variables.insert(name.into(), value.into());
        self
    }

    pub fn with_tenant(mut self, tenant: impl Into<String>) -> Self {
        self.tenant = Some(tenant.into());
        self
    }

    pub fn on(mut self, channels: Vec<Channel>) -> Self {
        self.channels = channels;
        self
    }
}

/// One successful delivery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeliveryReceipt {
    pub notification_id: Uuid,
    pub channel: Channel,
    pub recipient: String,
    pub delivered_at: Timestamp,
}

/// Sends rendered messages to a provider.
#[async_trait]
pub trait Transport: Send + Sync {
    async fn deliver(
        &self,
        channel: Channel,
        recipient: &str,
        rendered: &Rendered,
        tenant: Option<&str>,
    ) -> Result<(), NotificationError>;
}

/// Resolves templates and delivers them across channels.
pub struct NotificationRouter<T: Transport> {
    catalog: TemplateCatalog,
    transport: T,
}

impl<T: Transport> NotificationRouter<T> {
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
        let mut ordered = requested;
        ordered.sort_by_key(|channel| preferences.rank(*channel));

        let mut receipts = Vec::with_capacity(ordered.len());
        for channel in ordered {
            let Some(template) = self.catalog.get(channel, &notification.template) else {
                continue;
            };
            let rendered = template.render(&notification.variables)?;
            self.transport
                .deliver(
                    channel,
                    &notification.recipient,
                    &rendered,
                    notification.tenant.as_deref(),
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
    pub channel: Channel,
    pub recipient: String,
    pub subject: Option<String>,
    pub body: String,
    pub tenant: Option<String>,
}

impl MemoryTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn delivered(&self) -> Vec<MemoryDelivery> {
        self.delivered
            .read()
            .map(|delivered| delivered.clone())
            .unwrap_or_default()
    }

    pub fn len(&self) -> usize {
        self.delivered
            .read()
            .map(|delivered| delivered.len())
            .unwrap_or_default()
    }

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
        let mut delivered = self
            .delivered
            .write()
            .map_err(|_| NotificationError::Storage("transport poisoned".to_owned()))?;
        delivered.push(MemoryDelivery {
            channel,
            recipient: recipient.to_owned(),
            subject: rendered.subject.clone(),
            body: rendered.body.clone(),
            tenant: tenant.map(str::to_owned),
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
            out.push_str(&rest[start..]);
            return Ok(out);
        };
        let name = after[..end].trim();
        match values.get(name) {
            Some(value) => out.push_str(value),
            None => return Err(NotificationError::MissingVariable(name.to_owned())),
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Notification failures.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum NotificationError {
    #[error("no template exists for `{0}`")]
    MissingTemplate(String),
    #[error("no delivery channel matches template `{0}`")]
    NoChannels(String),
    #[error("template variable `{{{0}}}` has no value")]
    MissingVariable(String),
    #[error("delivery failed: {0}")]
    Delivery(String),
    #[error("storage failed: {0}")]
    Storage(String),
    #[error("channel `{0:?}` is not supported by this transport")]
    UnsupportedChannel(Channel),
    #[error("plaintext SMTP is refused for `{0}` without an explicit loopback opt-in")]
    InsecureSmtp(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> TemplateCatalog {
        let mut catalog = TemplateCatalog::new();
        catalog.insert(
            Template::new("welcome", Channel::Email, "Hello {{name}}")
                .with_subject("Welcome {{name}}"),
        );
        catalog.insert(Template::new("welcome", Channel::Sms, "Hi {{name}}"));
        catalog
    }

    #[tokio::test]
    async fn renders_to_every_channel_in_preference_order() {
        let transport = MemoryTransport::new();
        let router = NotificationRouter::new(catalog(), transport);
        let notification = Notification::new("alice@example.test", "welcome")
            .with_variable("name", "Alice")
            .with_tenant("acme");
        let receipts = router
            .dispatch(
                &notification,
                &RecipientPreferences::new(vec![Channel::Sms, Channel::Email]),
            )
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(receipts.len(), 2);
        assert_eq!(receipts[0].channel, Channel::Sms);
        assert_eq!(receipts[1].channel, Channel::Email);
    }

    #[tokio::test]
    async fn requested_channels_are_filtered_to_available_templates() {
        let transport = MemoryTransport::new();
        let router = NotificationRouter::new(catalog(), transport);
        let notification = Notification::new("bob", "welcome")
            .with_variable("name", "Bob")
            .on(vec![Channel::Push, Channel::Email]);
        let receipts = router
            .dispatch(&notification, &RecipientPreferences::default())
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].channel, Channel::Email);
    }

    #[tokio::test]
    async fn missing_variables_fail_rendering() {
        let router = NotificationRouter::new(catalog(), MemoryTransport::new());
        let notification = Notification::new("carol", "welcome");
        assert!(matches!(
            router
                .dispatch(&notification, &RecipientPreferences::default())
                .await,
            Err(NotificationError::MissingVariable(_))
        ));
    }

    #[test]
    fn template_renders_subject_and_body() {
        let template =
            Template::new("reset", Channel::Email, "Code: {{code}}").with_subject("Reset {{code}}");
        let mut values = BTreeMap::new();
        values.insert("code".to_owned(), "123".to_owned());
        let rendered = template
            .render(&values)
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(rendered.subject.as_deref(), Some("Reset 123"));
        assert_eq!(rendered.body, "Code: 123");
    }
}
