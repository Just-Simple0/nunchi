//! Ported from oheasy `rust/src/muse/wire.rs` at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.

use std::collections::{BTreeMap, VecDeque};

use prost::Message;

use super::MuseError;

const CHUNK_SIZE: usize = 48 * 1024;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_GROUPS: usize = 128;
const MAX_CHUNKS: u32 = 4096;

#[derive(Clone, PartialEq, Message)]
pub struct NoiseTransportFrame {
    #[prost(int64, optional, tag = "1")]
    pub chunk_id: Option<i64>,
    #[prost(uint32, optional, tag = "2")]
    pub chunk_index: Option<u32>,
    #[prost(uint32, optional, tag = "3")]
    pub total_chunks: Option<u32>,
    #[prost(bytes, optional, tag = "4")]
    pub payload: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, prost::Enumeration)]
#[repr(i32)]
pub enum ServiceType {
    Daemon = 0,
    Sentinel = 1,
    Vault = 2,
    Authd = 3,
    SshAccess = 4,
    Yolk = 5,
}

#[derive(Clone, PartialEq, Message)]
pub struct ServiceRequest {
    #[prost(enumeration = "ServiceType", tag = "1")]
    pub service: i32,
    #[prost(bytes, tag = "2")]
    pub payload: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ServiceResponse {
    #[prost(bytes, tag = "1")]
    pub payload: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ServiceFrame {
    #[prost(int64, tag = "1")]
    pub stream_id: i64,
    #[prost(oneof = "FrameKind", tags = "2, 3, 4, 5")]
    pub kind: Option<FrameKind>,
}

#[derive(Clone, PartialEq, prost::Oneof)]
pub enum FrameKind {
    #[prost(message, tag = "2")]
    Request(ApplicationRequest),
    #[prost(message, tag = "3")]
    Response(ApplicationResponse),
    #[prost(message, tag = "4")]
    BodyChunk(BodyChunk),
    #[prost(message, tag = "5")]
    Reset(Reset),
}

#[derive(Clone, PartialEq, Message)]
pub struct Header {
    #[prost(string, tag = "1")]
    pub key: String,
    #[prost(string, tag = "2")]
    pub value: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ApplicationRequest {
    #[prost(string, tag = "1")]
    pub verb: String,
    #[prost(string, tag = "2")]
    pub path: String,
    #[prost(message, repeated, tag = "3")]
    pub headers: Vec<Header>,
    #[prost(bytes, tag = "4")]
    pub body: Vec<u8>,
    #[prost(bool, tag = "5")]
    pub end_body: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct ApplicationResponse {
    #[prost(int32, tag = "1")]
    pub status: i32,
    #[prost(message, repeated, tag = "2")]
    pub headers: Vec<Header>,
    #[prost(bytes, tag = "3")]
    pub body: Vec<u8>,
    #[prost(bool, tag = "4")]
    pub end_body: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct BodyChunk {
    #[prost(bytes, tag = "1")]
    pub data: Vec<u8>,
    #[prost(bool, tag = "2")]
    pub end_body: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct Reset {
    #[prost(int32, tag = "1")]
    pub code: i32,
    #[prost(string, tag = "2")]
    pub reason: String,
}

pub fn encode_request(service: ServiceType, stream_id: i64, req: ApplicationRequest) -> Vec<u8> {
    let frame = ServiceFrame {
        stream_id,
        kind: Some(FrameKind::Request(req)),
    };
    ServiceRequest {
        service: service.into(),
        payload: frame.encode_to_vec(),
    }
    .encode_to_vec()
}

pub fn decode_response(payload: &[u8]) -> Result<ServiceFrame, prost::DecodeError> {
    let outer = ServiceResponse::decode(payload)?;
    ServiceFrame::decode(outer.payload.as_slice())
}

pub fn split(
    payload: &[u8],
) -> Result<impl DoubleEndedIterator<Item = NoiseTransportFrame> + '_, MuseError> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|_| MuseError::new("protocol", "chunk id unavailable"))?;
    let id = i64::from_ne_bytes(bytes);
    let count = payload.len().div_ceil(CHUNK_SIZE).max(1);
    let total = u32::try_from(count)
        .ok()
        .filter(|&n| n <= MAX_CHUNKS)
        .ok_or_else(|| MuseError::new("bad_input", "too many chunks"))?;
    let parts = (0..count).map(move |i| {
        let start = i * CHUNK_SIZE;
        &payload[start..(start + CHUNK_SIZE).min(payload.len())]
    });
    Ok((0..total)
        .zip(parts)
        .map(move |(index, part)| NoiseTransportFrame {
            chunk_id: Some(id),
            chunk_index: Some(index),
            total_chunks: Some(total),
            payload: Some(part.to_vec()),
        }))
}

struct Group {
    id: i64,
    total: u32,
    parts: BTreeMap<u32, Vec<u8>>,
    bytes: usize,
}

#[derive(Default)]
pub struct Reassembler {
    groups: VecDeque<Group>,
    bytes: usize,
}

impl Reassembler {
    pub fn push(&mut self, frame: NoiseTransportFrame) -> Option<Vec<u8>> {
        let total = frame.total_chunks.unwrap_or(1);
        let index = frame.chunk_index.unwrap_or(0);
        let data = frame.payload.unwrap_or_default();
        if index >= total || total > MAX_CHUNKS || data.len() > MAX_BYTES {
            return None;
        }
        if total == 1 {
            return Some(data);
        }
        let id = frame.chunk_id.unwrap_or(0);
        let position = self.groups.iter().position(|g| g.id == id);
        let mut group = match position {
            Some(pos) => {
                let old = self.groups.remove(pos)?;
                self.bytes -= old.bytes;
                if old.total != total {
                    return None;
                }
                old
            }
            None => Group {
                id,
                total,
                parts: BTreeMap::new(),
                bytes: 0,
            },
        };
        group.bytes += data.len();
        if let Some(replaced) = group.parts.insert(index, data) {
            group.bytes -= replaced.len();
        }
        if group.bytes > MAX_BYTES {
            return None;
        }
        // Keep the active group and evict others in first-arrival order.
        let mut pos = position.unwrap_or(self.groups.len());
        while self.bytes + group.bytes > MAX_BYTES || self.groups.len() >= MAX_GROUPS {
            self.bytes -= self.groups.pop_front()?.bytes;
            pos = pos.saturating_sub(1);
        }
        if group.parts.len() == usize::try_from(total).ok()? {
            let mut out = Vec::with_capacity(group.bytes);
            for part in group.parts.into_values() {
                out.extend_from_slice(&part);
            }
            return Some(out);
        }
        self.bytes += group.bytes;
        self.groups.insert(pos, group);
        None
    }
}
