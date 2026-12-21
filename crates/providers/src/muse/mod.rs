//! Ported from oheasy `rust/src/muse/mod.rs` at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.
//! Private protocol; see docs/providers/muse.md for terms-of-service risks.

mod gateway;
mod noise;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
mod wire;

use wire::ServiceType;

#[derive(Debug, thiserror::Error)]
#[error("{kind}: {message}")]
pub(super) struct MuseError {
    pub kind: &'static str,
    message: String,
}

impl MuseError {
    fn new(kind: &'static str, message: &str) -> Self {
        Self {
            kind,
            message: crate::pickle::scrub(message),
        }
    }
}

#[derive(Clone, Copy)]
struct Route {
    service: ServiceType,
    verb: &'static str,
    path: &'static str,
}

mod routes {
    use super::{Route, ServiceType};

    pub const CHAT_STREAM: Route = Route {
        service: ServiceType::Daemon,
        verb: "POST",
        path: "/chat/stream",
    };
    pub const CHAT_HISTORY: Route = Route {
        service: ServiceType::Daemon,
        verb: "GET",
        path: "/chat/history",
    };
    pub const APPROVALS: Route = Route {
        service: ServiceType::Sentinel,
        verb: "GET",
        path: "/approvals",
    };
    pub const HEALTHZ: Route = Route {
        service: ServiceType::Daemon,
        verb: "GET",
        path: "/healthz",
    };
}

fn encode_segment(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}
