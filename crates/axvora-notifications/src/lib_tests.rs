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
