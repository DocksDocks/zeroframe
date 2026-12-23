//! Typed in-process backend API, DTOs, live engine backend, and mock/noop backends.

pub mod backend;
pub mod dto;
pub mod live;
pub mod mock;

pub use backend::{Backend, BackendError, BackendErrorCode, EventHandler, EventHub};
pub use dto::*;
pub use live::{LiveBackend, LiveBackendDeps};
pub use mock::{MockBackend, MockConfig, NoopBackend};
