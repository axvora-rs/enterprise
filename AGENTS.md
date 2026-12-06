# Enterprise repository instructions

- Preserve tenant isolation in audit records and any persistence boundaries.
- Keep workflow transitions deterministic and validate inputs before state changes.
- Keep document/template handling bounded and avoid leaking internal content in errors.
- Treat notifications and transfer inputs as untrusted; keep optional providers feature-gated.
