use super::SqlDialect;

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_event_byte_count_is_decoded_as_bigint() {
    assert_eq!(SqlDialect::Sqlite.event_byte_count_cast(), "BIGINT");
    assert_eq!(
        SqlDialect::Sqlite.event_byte_length(),
        "length(CAST(event AS BLOB))"
    );
}

#[cfg(feature = "postgres")]
#[test]
fn postgres_event_byte_count_is_decoded_as_bigint() {
    assert_eq!(SqlDialect::Postgres.event_byte_count_cast(), "BIGINT");
    assert_eq!(
        SqlDialect::Postgres.event_byte_length(),
        "OCTET_LENGTH(event)"
    );
}

#[cfg(feature = "mysql")]
#[test]
fn mysql_event_byte_count_uses_signed_integer_cast() {
    assert_eq!(SqlDialect::MySql.event_byte_count_cast(), "SIGNED");
    assert_eq!(SqlDialect::MySql.event_byte_length(), "OCTET_LENGTH(event)");
}
