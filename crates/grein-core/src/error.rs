use thiserror::Error;

pub type Result<T> = std::result::Result<T, CoreError>;

#[derive(Error, Debug)]
pub enum CoreError {
    #[error("Storage error: {0}")]
    Storage(String),

    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("Node not found: {0}")]
    NodeNotFound(String),

    #[error("Thread not found: {0}")]
    ThreadNotFound(String),

    #[error("Cycle detected in DAG: {0}")]
    CycleDetected(String),

    #[error("Dangling parent node: {0}")]
    DanglingParent(String),

    #[error("Blackboard entry not found: {0}")]
    BlackboardEntryNotFound(String),

    #[error("Review item not found: {0}")]
    ReviewItemNotFound(String),

    #[error("Scratchpad limit exceeded: limit={limit}, attempted={attempted}")]
    ScratchpadLimitExceeded { limit: usize, attempted: usize },

    #[error("Sync error: {0}")]
    SyncError(String),

    #[error("Validation error: {0}")]
    Validation(String),

    #[error("I/O error: {0}")]
    Io(String),

    #[error("Internal error: {0}")]
    Internal(String),
}
