use std::io::Write;

use crate::{TransferError, TransferLimits};

pub fn export_json_lines<W: Write>(
    writer: W,
    rows: impl IntoIterator<Item = serde_json::Value>,
) -> Result<u64, TransferError> {
    let mut writer = std::io::BufWriter::new(writer);
    let mut written = 0u64;
    let limits = TransferLimits::default();
    for row in rows {
        written = written.saturating_add(1);
        if written as usize > limits.max_rows {
            return Err(TransferError::TooManyRows);
        }
        serde_json::to_writer(&mut writer, &row)
            .map_err(|error| TransferError::Write(error.to_string()))?;
        writer
            .write_all(b"\n")
            .map_err(|error| TransferError::Write(error.to_string()))?;
    }
    writer
        .flush()
        .map_err(|error| TransferError::Write(error.to_string()))?;
    Ok(written)
}
