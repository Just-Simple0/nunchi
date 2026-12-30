//! The dashboard over real sockets: a real daemon on one side, a browser-like client on
//! the other. Events are seeded through the ledger, so nothing here waits on timing.

mod agent_requests;
mod bounded;
mod followups;
mod harness;
mod language;
mod limits;
mod now;
mod pages;
mod pass;
mod relay;
mod requests;
mod resend;
mod rooms;
mod security;
mod several;
