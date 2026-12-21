//! Raw OMP RPC v2 framing primitives owned by the adapter boundary.

pub mod connection;
pub mod error;
pub mod frame;
pub mod limits;
pub mod process_tree;
pub mod protocol;
pub mod queue;
pub mod schema;

pub use connection::{DisposeOptions, DisposeOutcome, DisposeTiming};
pub use process_tree::ProcessTreeChild;
pub use schema::{canonical_json, canonical_schema_hash};
