use lufus_core::{DriveInfo, FormatRequest, ProgressEvent};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};
use thiserror::Error;

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unexpected end of stream")]
    Eof,
}

pub type IpcResult<T> = std::result::Result<T, IpcError>;

/// Requests sent from unprivileged frontend (`lufus-gui` / `lufus-cli`) to `lufus-helper`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HelperRequest {
    Ping,
    GetCapabilities,
    ListDevices {
        include_usb_hdds: bool,
        include_non_usb_removable: bool,
        #[serde(default)]
        include_loopback: bool,
    },
    Format {
        request: Box<FormatRequest>,
    },
    Cancel,
}

/// Capabilities reported by `lufus-helper` (available tools & privilege status).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperCapabilities {
    pub protocol_version: u32,
    pub helper_version: String,
    pub is_root: bool,
    pub available_tools: Vec<String>,
}

/// Streaming responses/events returned by `lufus-helper` to the frontend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HelperMessage {
    Pong { protocol_version: u32 },
    Capabilities(HelperCapabilities),
    Devices { devices: Vec<DriveInfo> },
    Progress(ProgressEvent),
    Log { level: String, message: String },
    Completed { message: String },
    Error { code: String, message: String },
}

/// Write a single newline-delimited JSON message.
pub fn write_message<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> IpcResult<()> {
    serde_json::to_writer(&mut *writer, msg)?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

/// Read a single newline-delimited JSON message.
pub fn read_message<R: BufRead, T: for<'de> Deserialize<'de>>(reader: &mut R) -> IpcResult<T> {
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        return Err(IpcError::Eof);
    }
    Ok(serde_json::from_str(line.trim_end())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn roundtrip_ipc_messages() {
        let req = HelperRequest::ListDevices {
            include_usb_hdds: true,
            include_non_usb_removable: false,
            include_loopback: false,
        };
        let mut buf = Vec::new();
        write_message(&mut buf, &req).unwrap();

        let mut cursor = Cursor::new(buf);
        let decoded: HelperRequest = read_message(&mut cursor).unwrap();
        assert_eq!(decoded, req);
    }
}
