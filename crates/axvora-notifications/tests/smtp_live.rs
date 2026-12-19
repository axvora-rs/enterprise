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
