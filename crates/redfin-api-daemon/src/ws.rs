//! Minimal RFC 6455 WebSocket handshake and framing (zero extra dependencies).

use std::io::{self, Read, Write};

use sha1::{Digest, Sha1};

/// RFC 6455 WebSocket accept GUID.
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Maximum WebSocket payload accepted per message (4 MiB).
pub const MAX_WS_PAYLOAD: usize = 4 * 1024 * 1024;

/// Decoded WebSocket message frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsFrame {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Vec<u8>),
}

/// RFC 4648 standard Base64 encoder.
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Compute `Sec-WebSocket-Accept` from a client's `Sec-WebSocket-Key`.
pub fn compute_accept_key(client_key: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(client_key.trim().as_bytes());
    hasher.update(WS_GUID.as_bytes());
    let digest = hasher.finalize();
    base64_encode(&digest)
}

/// Read one complete WebSocket frame (reassembling fragmented text/binary frames).
pub fn read_ws_frame<R: Read>(reader: &mut R) -> io::Result<Option<WsFrame>> {
    let mut frag_opcode: Option<u8> = None;
    let mut frag_buf: Vec<u8> = Vec::new();

    loop {
        let mut hdr = [0u8; 2];
        match reader.read_exact(&mut hdr) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(err) => return Err(err),
        }

        let fin = (hdr[0] & 0x80) != 0;
        let opcode = hdr[0] & 0x0f;
        let masked = (hdr[1] & 0x80) != 0;
        let len_code = (hdr[1] & 0x7f) as u64;

        let payload_len: usize = match len_code {
            0..=125 => len_code as usize,
            126 => {
                let mut ext = [0u8; 2];
                reader.read_exact(&mut ext)?;
                u16::from_be_bytes(ext) as usize
            }
            127 => {
                let mut ext = [0u8; 8];
                reader.read_exact(&mut ext)?;
                let len = u64::from_be_bytes(ext);
                if len > MAX_WS_PAYLOAD as u64 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "websocket frame too large",
                    ));
                }
                len as usize
            }
            _ => unreachable!(),
        };

        if payload_len > MAX_WS_PAYLOAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "websocket frame exceeds maximum payload size",
            ));
        }

        let mask = if masked {
            let mut m = [0u8; 4];
            reader.read_exact(&mut m)?;
            Some(m)
        } else {
            None
        };

        let mut payload = vec![0u8; payload_len];
        if payload_len > 0 {
            reader.read_exact(&mut payload)?;
        }
        if let Some(m) = mask {
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= m[i & 3];
            }
        }

        match opcode {
            // Control frames may be interleaved between fragmented data frames.
            0x8 => return Ok(Some(WsFrame::Close(payload))),
            0x9 => return Ok(Some(WsFrame::Ping(payload))),
            0xA => return Ok(Some(WsFrame::Pong(payload))),
            0x0 => {
                if frag_opcode.is_none() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected continuation frame",
                    ));
                }
                if frag_buf.len() + payload.len() > MAX_WS_PAYLOAD {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "fragmented websocket message too large",
                    ));
                }
                frag_buf.extend_from_slice(&payload);
                if fin {
                    let op = frag_opcode.take().unwrap_or(0x2);
                    let data = std::mem::take(&mut frag_buf);
                    return finish_data_frame(op, data);
                }
            }
            0x1 | 0x2 => {
                if fin && frag_opcode.is_none() {
                    return finish_data_frame(opcode, payload);
                }
                frag_opcode = Some(opcode);
                frag_buf = payload;
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unsupported websocket opcode: {other}"),
                ));
            }
        }
    }
}

fn finish_data_frame(opcode: u8, data: Vec<u8>) -> io::Result<Option<WsFrame>> {
    match opcode {
        0x1 => {
            let text = String::from_utf8(data).map_err(|err| {
                io::Error::new(io::ErrorKind::InvalidData, format!("invalid utf-8: {err}"))
            })?;
            Ok(Some(WsFrame::Text(text)))
        }
        _ => Ok(Some(WsFrame::Binary(data))),
    }
}

/// Write an unmasked server-to-client WebSocket frame.
pub fn write_ws_frame<W: Write>(writer: &mut W, opcode: u8, payload: &[u8]) -> io::Result<()> {
    let mut header = Vec::with_capacity(10);
    header.push(0x80 | (opcode & 0x0f));
    let len = payload.len();
    if len <= 125 {
        header.push(len as u8);
    } else if len <= u16::MAX as usize {
        header.push(126);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }
    writer.write_all(&header)?;
    if !payload.is_empty() {
        writer.write_all(payload)?;
    }
    writer.flush()?;
    Ok(())
}

/// Convenience helper for sending a UTF-8 text frame.
pub fn write_ws_text<W: Write>(writer: &mut W, text: &str) -> io::Result<()> {
    write_ws_frame(writer, 0x1, text.as_bytes())
}

/// Convenience helper for sending a pong frame echoing the ping payload.
pub fn write_ws_pong<W: Write>(writer: &mut W, payload: &[u8]) -> io::Result<()> {
    write_ws_frame(writer, 0xA, payload)
}

/// Convenience helper for sending a close frame.
pub fn write_ws_close<W: Write>(writer: &mut W, payload: &[u8]) -> io::Result<()> {
    write_ws_frame(writer, 0x8, payload)
}
