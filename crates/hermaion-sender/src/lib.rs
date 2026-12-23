//! Raw HTTP sender and intruder engine for Hermaion.
//!
//! The one rule of this crate is fidelity: [`send`] writes the request bytes it is given.
//! It has no knowledge of the application, of scope or of rate limits; the caller enforces those.

mod decode;
mod http1;
mod http2;
pub mod intruder;
mod message;
mod pool;
mod runner;
mod send;
mod tls;
mod types;

pub use decode::{decode_content, DecodeError, Decoded};
pub use intruder::{AttackError, AttackMode, PlannedRequest, Requests, Template};
pub use message::{parse_head, split_message, update_content_length, Head, Header};
pub use runner::{
    run_attack, run_requests, AttackControl, AttackResult, AttackState, AttackStream,
};
pub use send::send;
pub use tls::TrustStore;
pub use types::{ErrorKind, Exchange, Scheme, SendError, SendOptions, Target, Timings, TlsInfo};
