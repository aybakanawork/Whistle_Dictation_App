//! Length-prefixed binary framing protocol between the Tauri host and `--worker` subprocess.
//!
//! Request frame:
//!   [u32 LE header_len][u32 LE pcm_bytes_len][UTF-8 JSON WorkerRequest][raw f32 LE PCM bytes]
//! Response frame:
//!   [u32 LE payload_len][UTF-8 JSON WorkerResponse]

use std::io::{self, ErrorKind, Read, Write};

use serde::{Deserialize, Serialize};

use crate::cactus_ffi::WordTimestamp;

pub const MAX_HEADER_BYTES: usize = 64 * 1024; // 64 KiB
pub const MAX_PCM_BYTES: usize = 64 * 1024 * 1024; // 64 MiB (~17.5 min @ 16 kHz f32)
pub const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024; // 16 MiB

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WorkerRequest {
    Init {
        dll_path: String,
        model_path: String,
        threads: u32,
    },
    Transcribe {
        language: Option<String>,
        keywords: Option<String>,
        threads: Option<u32>,
        word_timestamps: bool,
    },
    Ping,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WorkerResponse {
    Ready {
        dll_load_ms: u64,
        model_load_ms: u64,
    },
    Transcript {
        raw_json: String,
        text: String,
        language: String,
        ttft_ms: f64,
        decode_tps: f64,
        #[serde(default)]
        words: Vec<WordTimestamp>,
    },
    Pong,
    ShutdownAck,
    Error {
        message: String,
    },
}

fn read_prefix_or_eof<R: Read, const N: usize>(reader: &mut R) -> io::Result<Option<[u8; N]>> {
    let mut buf = [0u8; N];
    let mut filled = 0usize;
    while filled < N {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => {
                if filled == 0 {
                    return Ok(None);
                }
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "truncated frame length prefix",
                ));
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(Some(buf))
}

pub fn write_request<W: Write>(
    writer: &mut W,
    req: &WorkerRequest,
    pcm: &[f32],
) -> io::Result<()> {
    let header_bytes = serde_json::to_vec(req)
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("encode request: {e}")))?;
    if header_bytes.len() > MAX_HEADER_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("request header too large ({} bytes)", header_bytes.len()),
        ));
    }
    let pcm_bytes_len = pcm
        .len()
        .checked_mul(4)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "PCM length overflow"))?;
    if pcm_bytes_len > MAX_PCM_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("PCM payload too large ({pcm_bytes_len} bytes)"),
        ));
    }

    let mut prefix = [0u8; 8];
    prefix[0..4].copy_from_slice(&(header_bytes.len() as u32).to_le_bytes());
    prefix[4..8].copy_from_slice(&(pcm_bytes_len as u32).to_le_bytes());
    writer.write_all(&prefix)?;
    writer.write_all(&header_bytes)?;

    // Write PCM in fixed stack chunks to avoid allocating a duplicate byte Vec.
    const CHUNK_SAMPLES: usize = 4_096;
    let mut chunk_buf = [0u8; CHUNK_SAMPLES * 4];
    for samples in pcm.chunks(CHUNK_SAMPLES) {
        for (i, &s) in samples.iter().enumerate() {
            chunk_buf[i * 4..(i + 1) * 4].copy_from_slice(&s.to_le_bytes());
        }
        writer.write_all(&chunk_buf[..samples.len() * 4])?;
    }

    writer.flush()
}

pub fn read_request<R: Read>(reader: &mut R) -> io::Result<Option<(WorkerRequest, Vec<f32>)>> {
    let Some(prefix) = read_prefix_or_eof::<R, 8>(reader)? else {
        return Ok(None);
    };
    let header_len = u32::from_le_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]) as usize;
    let pcm_len = u32::from_le_bytes([prefix[4], prefix[5], prefix[6], prefix[7]]) as usize;

    if header_len == 0 || header_len > MAX_HEADER_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("invalid request header length: {header_len}"),
        ));
    }
    if pcm_len > MAX_PCM_BYTES || !pcm_len.is_multiple_of(4) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("invalid PCM byte length: {pcm_len}"),
        ));
    }

    let mut header_bytes = vec![0u8; header_len];
    reader.read_exact(&mut header_bytes)?;
    let req: WorkerRequest = serde_json::from_slice(&header_bytes)
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("decode request: {e}")))?;

    let sample_count = pcm_len / 4;
    let mut pcm = Vec::with_capacity(sample_count);
    const CHUNK_BYTES: usize = 16_384; // 4096 f32 samples
    let mut buf = [0u8; CHUNK_BYTES];
    let mut remaining = pcm_len;
    while remaining > 0 {
        let to_read = remaining.min(CHUNK_BYTES);
        reader.read_exact(&mut buf[..to_read])?;
        for b in buf[..to_read].chunks_exact(4) {
            pcm.push(f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        }
        remaining -= to_read;
    }

    Ok(Some((req, pcm)))
}

pub fn write_response<W: Write>(writer: &mut W, resp: &WorkerResponse) -> io::Result<()> {
    let payload = serde_json::to_vec(resp)
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("encode response: {e}")))?;
    if payload.len() > MAX_RESPONSE_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("response payload too large ({} bytes)", payload.len()),
        ));
    }
    writer.write_all(&(payload.len() as u32).to_le_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()
}

pub fn read_response<R: Read>(reader: &mut R) -> io::Result<Option<WorkerResponse>> {
    let Some(prefix) = read_prefix_or_eof::<R, 4>(reader)? else {
        return Ok(None);
    };
    let payload_len = u32::from_le_bytes(prefix) as usize;
    if payload_len == 0 || payload_len > MAX_RESPONSE_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("invalid response length: {payload_len}"),
        ));
    }
    let mut payload = vec![0u8; payload_len];
    reader.read_exact(&mut payload)?;
    let resp: WorkerResponse = serde_json::from_slice(&payload)
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("decode response: {e}")))?;
    Ok(Some(resp))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn round_trips_all_request_and_response_variants() {
        let mut wire = Vec::new();
        let pcm_in = vec![-1.0f32, -0.25, 0.0, 0.5, 1.0];

        let reqs = vec![
            (
                WorkerRequest::Init {
                    dll_path: "C:\\vendor\\libcactus.dll".to_string(),
                    model_path: "C:\\vendor\\whistle.cact".to_string(),
                    threads: 2,
                },
                vec![],
            ),
            (
                WorkerRequest::Transcribe {
                    language: Some("en".to_string()),
                    keywords: Some("Whistle\nCactus".to_string()),
                    threads: Some(2),
                    word_timestamps: true,
                },
                pcm_in.clone(),
            ),
            (WorkerRequest::Ping, vec![]),
            (WorkerRequest::Shutdown, vec![]),
        ];

        for (req, pcm) in &reqs {
            write_request(&mut wire, req, pcm).unwrap();
        }

        let mut cursor = Cursor::new(wire);
        for (expected_req, expected_pcm) in &reqs {
            let (got_req, got_pcm) = read_request(&mut cursor).unwrap().unwrap();
            assert_eq!(&got_req, expected_req);
            assert_eq!(&got_pcm, expected_pcm);
        }
        assert_eq!(read_request(&mut cursor).unwrap(), None);

        let mut resp_wire = Vec::new();
        let resps = vec![
            WorkerResponse::Ready {
                dll_load_ms: 120,
                model_load_ms: 25,
            },
            WorkerResponse::Transcript {
                raw_json: r#"{"text":"hello"}"#.to_string(),
                text: "hello".to_string(),
                language: "en".to_string(),
                ttft_ms: 33.5,
                decode_tps: 180.0,
                words: vec![WordTimestamp {
                    word: "hello".to_string(),
                    start: 0.1,
                    end: 0.4,
                    probability: 0.99,
                }],
            },
            WorkerResponse::Pong,
            WorkerResponse::ShutdownAck,
            WorkerResponse::Error {
                message: "boom".to_string(),
            },
        ];
        for resp in &resps {
            write_response(&mut resp_wire, resp).unwrap();
        }
        let mut resp_cursor = Cursor::new(resp_wire);
        for expected in &resps {
            let got = read_response(&mut resp_cursor).unwrap().unwrap();
            assert_eq!(&got, expected);
        }
        assert_eq!(read_response(&mut resp_cursor).unwrap(), None);
    }

    #[test]
    fn rejects_invalid_or_truncated_frames() {
        // Oversized header_len
        let mut bad = Vec::new();
        bad.extend_from_slice(&((MAX_HEADER_BYTES + 1) as u32).to_le_bytes());
        bad.extend_from_slice(&0u32.to_le_bytes());
        assert!(read_request(&mut Cursor::new(bad)).is_err());

        // Misaligned pcm_len (not multiple of 4)
        let mut misaligned = Vec::new();
        misaligned.extend_from_slice(&10u32.to_le_bytes());
        misaligned.extend_from_slice(&3u32.to_le_bytes());
        assert!(read_request(&mut Cursor::new(misaligned)).is_err());

        // Oversized pcm_len
        let mut huge_pcm = Vec::new();
        huge_pcm.extend_from_slice(&10u32.to_le_bytes());
        huge_pcm.extend_from_slice(&((MAX_PCM_BYTES + 4) as u32).to_le_bytes());
        assert!(read_request(&mut Cursor::new(huge_pcm)).is_err());

        // Truncated 3-byte prefix
        assert!(read_request(&mut Cursor::new(vec![1u8, 2, 3])).is_err());
        assert!(read_response(&mut Cursor::new(vec![1u8, 2])).is_err());

        // Zero-length response
        assert!(read_response(&mut Cursor::new(vec![0u8; 4])).is_err());
    }
}
