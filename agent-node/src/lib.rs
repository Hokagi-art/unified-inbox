#![deny(unsafe_code)]
//! The home PC as a paired device.
//!
//! This crate is the part of the agent that decides *whether* to propose a reply, and what a
//! proposed reply must be able to prove before a person is asked to approve it. The model itself
//! sits behind [`Model`], so every rule here is testable without one.
//!
//! # What it will not do
//!
//! - It never edits the customer's message. Injection-shaped input is escalated, not cleaned: the
//!   customer's words are evidence, and a program that rewrites them has destroyed the evidence.
//! - It never sends. A draft goes to the relay, a person approves it, and the send path refuses an
//!   agent answer that arrives after a human has already replied.
//! - It never invents a number that is not in the knowledge base. Every figure in a draft is
//!   checked against the KB after normalising the digits, because a wrong price in front of a
//!   customer is the failure this whole crate exists to prevent.

pub mod draft;
pub mod escalate;
pub mod kb;
pub mod model;
pub mod prompt;
pub mod run;
pub mod validate;

pub use draft::{draft_id, DraftRequest};
pub use escalate::{escalation_for, Escalation, Reason};
pub use kb::{Kb, KbError, KbWatcher, Retrieval, Row};
pub use model::{Model, ModelError, StubModel};
pub use prompt::{conversation_prompt, KnowledgeBase, Product};
pub use run::{DraftSink, EscalationSink, Inbound, LeasePort, Outcome, Runner};
pub use validate::{check_numbers, normalise_digits, NumberProblem};
