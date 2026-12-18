mod active;
mod archive;
mod batch;

pub use active::{ActiveContext, ActiveEntry};
pub(crate) use archive::digest as archive_digest;
pub use archive::{ArchiveAccess, ArchiveRecord, ArchiveStore, FileArchive, InMemoryArchive};
pub use batch::{BatchJob, BatchKind, BatchOutput};

/// The latent layer is its authoritative graph plus a caller-created derived Index.
pub type LatentMemory = crate::graph::Graph;
