use super::*;

fn catalog() -> TemplateCatalog {
    let mut catalog = TemplateCatalog::new();
    catalog.insert(
        Template::new("welcome", Channel::Email, "Hello {{name}}").with_subject("Welcome {{name}}"),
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

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::retry::DeliveryRetryPolicy;

fn io_delivery(kind: std::io::ErrorKind) -> NotificationError {
    NotificationError::delivery(std::io::Error::new(kind, "transient"), "deliver test")
}

fn test_policy(max_attempts: u32) -> DeliveryRetryPolicy {
    DeliveryRetryPolicy::new(
        max_attempts,
        Duration::from_millis(1),
        Duration::from_millis(1),
        1,
    )
    .unwrap_or_else(|error| panic!("test policy must be valid: {error}"))
}

/// Fails the first `failures_before_success` deliveries with `error_kind`,
/// then succeeds. Records every attempt.
struct FlakyTransport {
    failures_before_success: usize,
    error_kind: std::io::ErrorKind,
    calls: AtomicUsize,
}

impl FlakyTransport {
    fn new(failures_before_success: usize, error_kind: std::io::ErrorKind) -> Self {
        Self {
            failures_before_success,
            error_kind,
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Transport for FlakyTransport {
    async fn deliver(
        &self,
        _channel: Channel,
        _recipient: &str,
        _rendered: &Rendered,
        _tenant: Option<&str>,
    ) -> Result<(), NotificationError> {
        let attempt = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if attempt <= self.failures_before_success {
            Err(io_delivery(self.error_kind))
        } else {
            Ok(())
        }
    }
}

#[test]
fn transient_io_kinds_are_retryable() {
    for kind in [
        std::io::ErrorKind::TimedOut,
        std::io::ErrorKind::ConnectionReset,
        std::io::ErrorKind::ConnectionAborted,
        std::io::ErrorKind::BrokenPipe,
        std::io::ErrorKind::UnexpectedEof,
        std::io::ErrorKind::Interrupted,
        std::io::ErrorKind::NotConnected,
    ] {
        assert!(
            io_delivery(kind).is_retryable(),
            "{kind:?} must be retryable"
        );
    }
}

#[test]
fn permanent_delivery_and_other_errors_are_not_retryable() {
    for kind in [
        std::io::ErrorKind::InvalidData,
        std::io::ErrorKind::PermissionDenied,
        std::io::ErrorKind::NotFound,
        std::io::ErrorKind::AlreadyExists,
        std::io::ErrorKind::AddrInUse,
        std::io::ErrorKind::Other,
    ] {
        assert!(
            !io_delivery(kind).is_retryable(),
            "{kind:?} must not be retryable"
        );
    }
    assert!(!NotificationError::MissingTemplate("welcome".to_owned()).is_retryable());
    assert!(!NotificationError::NoChannels("welcome".to_owned()).is_retryable());
    assert!(!NotificationError::MissingVariable("name".to_owned()).is_retryable());
    assert!(!NotificationError::UnterminatedPlaceholder("{{name}".to_owned()).is_retryable());
    assert!(!NotificationError::UnsupportedChannel(Channel::Email).is_retryable());
    assert!(!NotificationError::InsecureSmtp("smtp.example.test".to_owned()).is_retryable());
    assert!(!NotificationError::InvalidRetryPolicy("bad".to_owned()).is_retryable());
    let storage = NotificationError::Storage {
        operation: "store test",
        source: Box::new(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "storage timeout",
        )),
    };
    assert!(!storage.is_retryable(), "storage failures stay permanent");
}

#[async_trait]
impl<T: Transport> Transport for std::sync::Arc<T> {
    async fn deliver(
        &self,
        channel: Channel,
        recipient: &str,
        rendered: &Rendered,
        tenant: Option<&str>,
    ) -> Result<(), NotificationError> {
        (**self).deliver(channel, recipient, rendered, tenant).await
    }
}

fn expect_error(result: Result<Vec<DeliveryReceipt>, NotificationError>) -> NotificationError {
    match result {
        Ok(receipts) => panic!("expected delivery failure, got receipts: {receipts:?}"),
        Err(error) => error,
    }
}

#[tokio::test]
async fn dispatch_with_retry_delivers_after_transient_failures() {
    let transport =
        std::sync::Arc::new(FlakyTransport::new(2, std::io::ErrorKind::ConnectionReset));
    let router = NotificationRouter::new(catalog(), transport.clone());
    let notification = Notification::new("alice@example.test", "welcome")
        .with_variable("name", "Alice")
        .on(vec![Channel::Email]);
    let receipts = router
        .dispatch_with_retry(
            &notification,
            &RecipientPreferences::default(),
            &test_policy(3),
        )
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(receipts.len(), 1);
    assert_eq!(
        transport.calls(),
        3,
        "two failures plus the successful attempt"
    );
}

#[tokio::test]
async fn dispatch_with_retry_stops_at_max_attempts_and_returns_last_error() {
    let transport = std::sync::Arc::new(FlakyTransport::new(
        usize::MAX,
        std::io::ErrorKind::TimedOut,
    ));
    let router = NotificationRouter::new(catalog(), transport.clone());
    let notification = Notification::new("alice@example.test", "welcome")
        .with_variable("name", "Alice")
        .on(vec![Channel::Email]);
    let error = expect_error(
        router
            .dispatch_with_retry(
                &notification,
                &RecipientPreferences::default(),
                &test_policy(4),
            )
            .await,
    );
    assert!(matches!(error, NotificationError::Delivery { .. }));
    assert!(error.is_retryable());
    assert_eq!(transport.calls(), 4, "exactly max_attempts attempts");
}

#[tokio::test]
async fn dispatch_with_retry_does_not_retry_permanent_errors() {
    let transport = std::sync::Arc::new(FlakyTransport::new(
        usize::MAX,
        std::io::ErrorKind::InvalidData,
    ));
    let router = NotificationRouter::new(catalog(), transport.clone());
    let notification = Notification::new("alice@example.test", "welcome")
        .with_variable("name", "Alice")
        .on(vec![Channel::Email]);
    let error = expect_error(
        router
            .dispatch_with_retry(
                &notification,
                &RecipientPreferences::default(),
                &test_policy(3),
            )
            .await,
    );
    assert!(!error.is_retryable());
    assert_eq!(transport.calls(), 1, "permanent errors are not retried");
}

#[tokio::test]
async fn dispatch_without_retry_fails_on_first_transient_error() {
    let transport =
        std::sync::Arc::new(FlakyTransport::new(1, std::io::ErrorKind::ConnectionReset));
    let router = NotificationRouter::new(catalog(), transport.clone());
    let notification = Notification::new("alice@example.test", "welcome")
        .with_variable("name", "Alice")
        .on(vec![Channel::Email]);
    let error = expect_error(
        router
            .dispatch(&notification, &RecipientPreferences::default())
            .await,
    );
    assert!(error.is_retryable());
    assert_eq!(
        transport.calls(),
        1,
        "dispatch keeps single-attempt behavior"
    );
}

#[test]
fn invalid_retry_policies_are_rejected() {
    let one_ms = Duration::from_millis(1);
    let one_sec = Duration::from_secs(1);
    for policy in [
        DeliveryRetryPolicy::new(0, one_ms, one_sec, 2),
        DeliveryRetryPolicy::new(11, one_ms, one_sec, 2),
        DeliveryRetryPolicy::new(3, Duration::ZERO, one_sec, 2),
        DeliveryRetryPolicy::new(3, one_ms, Duration::ZERO, 2),
        DeliveryRetryPolicy::new(3, one_sec, one_ms, 2),
        DeliveryRetryPolicy::new(3, one_ms, one_sec, 0),
    ] {
        assert!(
            matches!(policy, Err(NotificationError::InvalidRetryPolicy(_))),
            "policy must be rejected: {policy:?}"
        );
    }
    assert!(DeliveryRetryPolicy::new(1, one_ms, one_ms, 1).is_ok());
    assert!(DeliveryRetryPolicy::new(10, one_ms, one_sec, 2).is_ok());
}

#[test]
fn default_retry_policy_matches_documented_schedule() {
    let policy = DeliveryRetryPolicy::default();
    assert_eq!(policy.max_attempts(), 3);
    assert_eq!(policy.initial_delay(), Duration::from_millis(100));
    assert_eq!(policy.max_delay(), Duration::from_secs(2));
    assert_eq!(policy.multiplier(), 2);
    assert_eq!(policy.delay_before_retry(1), Duration::from_millis(100));
    assert_eq!(policy.delay_before_retry(2), Duration::from_millis(200));
    assert_eq!(
        policy.delay_before_retry(6),
        Duration::from_secs(2),
        "delay is capped"
    );
}

/// A transport that applies the side effect on the first attempt but
/// reports a transient failure, then succeeds on retry. This models an
/// ambiguous outcome: the provider accepted the delivery but the client
/// could not confirm it.
struct AmbiguousTransport {
    calls: AtomicUsize,
}

impl AmbiguousTransport {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Transport for AmbiguousTransport {
    async fn deliver(
        &self,
        _channel: Channel,
        _recipient: &str,
        _rendered: &Rendered,
        _tenant: Option<&str>,
    ) -> Result<(), NotificationError> {
        let attempt = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if attempt == 1 {
            // Side effect already applied; the response was lost.
            Err(io_delivery(std::io::ErrorKind::UnexpectedEof))
        } else {
            Ok(())
        }
    }
}

#[tokio::test]
async fn ambiguous_delivery_retries_and_caller_must_tolerate_duplicates() {
    // The retry cannot know the first attempt landed, so it re-delivers.
    // The transport is invoked twice; consumers must be idempotent or use
    // provider-side dedup keys. This test pins that observable behavior.
    let transport = std::sync::Arc::new(AmbiguousTransport {
        calls: AtomicUsize::new(0),
    });
    let router = NotificationRouter::new(catalog(), transport.clone());
    let notification = Notification::new("alice@example.test", "welcome")
        .with_variable("name", "Alice")
        .on(vec![Channel::Email]);
    let receipts = router
        .dispatch_with_retry(
            &notification,
            &RecipientPreferences::default(),
            &test_policy(3),
        )
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(receipts.len(), 1);
    assert_eq!(transport.calls(), 2, "ambiguous outcome was re-delivered");
}
