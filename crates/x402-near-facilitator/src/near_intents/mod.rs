//! The `near-intents` asset delivery method for the `exact` scheme.
//!
//! Upstream: `specs/schemes/exact/scheme_exact_nearintents.md`, built on the
//! client-submitted `transaction-proof` asset transfer method in `instrument`
//! mode (`scheme_exact_transaction_proof.md` and section 4 of
//! `scheme_exact_evm.md`).
//!
//! A client pays the origin asset to a single-use deposit address that the
//! NEAR Intents 1Click Swap API allocates, and 1Click delivers an exact amount
//! of the destination asset to the merchant on another network. The
//! facilitator signs and sponsors nothing on this path. It:
//!
//! 1. mints a quote (`/settle` with a `quote` payload) and issues the
//!    [`token`] that authorizes redeeming it;
//! 2. on the transfer payload, checks the request structure, the token, the
//!    client's origin-chain transfer at confirmation depth, and 1Click's
//!    delivery to the merchant; and only then
//! 3. atomically claims the instrument, so one deposit buys one request.
//!
//! Nothing is recorded before the claim. A pending or failed attempt leaves no
//! state, and a later presentation runs every check again.
//!
//! This module is free of HTTP-framework and SQL types. The two things it
//! cannot decide alone are behind small seams: the durable policy and
//! consumption store, and the origin chain reader.

pub mod engine;
pub mod jcs;
pub mod oneclick;
pub mod request;
#[cfg(test)]
pub(crate) mod testkit;
pub mod token;
