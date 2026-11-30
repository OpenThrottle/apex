//! The leased jobs table that replaces BullMQ.
//!
//! A job is a row in `jobs`. A [`Worker`] claims one by writing its lease (owner plus expiry) in a
//! single `UPDATE … RETURNING`, keeps the lease alive while the handler runs, and settles the row
//! when it returns. If the process dies mid-run, nothing settles the row: its lease expires and the
//! next claim picks it up again with `attempts` one higher. So a handler must be safe to re-run
//! from the start, picking up where its own durable state says it got to.

mod queue;
mod worker;

pub use queue::{Job, JobStatus, Jobs, JobsError, KindFilter, Lease};
pub use worker::{Handler, HandlerError, Worker, WorkerConfig};
