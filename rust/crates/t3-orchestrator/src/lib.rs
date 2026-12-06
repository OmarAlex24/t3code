//! The OrchestrationV2 write side: the pure command reducer, the transactional event sink and
//! the projection writers it applies (Wave 2A).

pub mod event_sink;
pub mod projections;
pub mod reducer;
