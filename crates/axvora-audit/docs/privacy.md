# Classified collection policies

`axvora_audit::privacy` provides an opt-in collection boundary for flat JSON
records. A trusted application schema assigns every field a sensitivity class
and the purposes for which that field is necessary. A policy binds that schema
to one authenticated tenant and one configured purpose.

`collect_and_audit` rejects a different tenant or purpose, unclassified fields,
nested objects or arrays, and inputs exceeding configured field or serialized
byte limits. Limits apply before minimization, including JSON escaping and
fields that will be removed. It removes classified fields unnecessary for the
policy's purpose and returns the retained values with their classifications.
Null, boolean, number and string values are permitted.

```rust
use axvora_audit::{MemoryTenantAuditStore, privacy::{
    Classification, CollectionLimits, CollectionPolicy, FieldName, FieldRule, PurposeId,
}};
use axvora_tenancy::TenantId;
use serde_json::{Map, Value};

# async fn example() -> Result<(), Box<dyn std::error::Error>> {
// Derive the tenant from the application's authenticated authorization context.
let tenant = TenantId::new("tenant-a")?;
let purpose = PurposeId::new("order-delivery")?;
let policy = CollectionPolicy::new(
    tenant.clone(), purpose.clone(), CollectionLimits::new(2, 4096)?,
    [
        (FieldName::new("address")?,
         FieldRule::new(Classification::Personal, [purpose.clone()])?),
        (FieldName::new("advertising_id")?,
         FieldRule::new(Classification::Personal, [PurposeId::new("marketing")?])?),
    ],
)?;
let incoming = Map::from_iter([
    ("address".into(), Value::String("delivery address".into())),
    ("advertising_id".into(), Value::String("unnecessary identifier".into())),
]);
let store = MemoryTenantAuditStore::new();
let collected = policy.collect_and_audit(&tenant, &purpose, incoming, &store).await?;
assert!(collected.fields().contains_key("address"));
assert!(!collected.fields().contains_key("advertising_id"));
# Ok(())
# }
```

Receipts use the tenant-scoped `TenantAuditStore` and include the configured
purpose, retained/removed field counts and retained classification counts.
They contain no submitted values or field names. Identifiers must be stable
schema/configuration labels; never put personal data in a purpose or tenant
identifier. Debug output for collection policies, identifiers and collected
records omits payloads and identifiers. Error sources remain available for
explicit diagnostics; callers must not log raw provider errors.

If appending the receipt fails, the operation returns an error without a
collected result. Cancellation or an ambiguous storage failure may still leave
a receipt in the backend; a receipt proves policy evaluation, not that a later
business transaction committed. This operation does not persist collected
values or atomically combine a receipt with application persistence.

Use a durable audit adapter when receipts must survive restarts; the memory
store above is ephemeral. `collect` is a projection primitive without a receipt.
Applications requiring recorded collection must use `collect_and_audit` and
enforce authorization, tenant scope and purpose again when persisting or using
the result. This API does not authenticate callers, infer content sensitivity,
validate consent or retention, or automatically govern existing AI/database
paths. It makes no legal compliance claim.
