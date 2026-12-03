//! Sharing a Windows PC. Not built yet: the app says so when sharing is turned on.

use std::sync::Arc;

use proto::host::{HostHandler, HostSession};

pub fn start(_session: HostSession) -> Result<Arc<dyn HostHandler>, String> {
    Err("Sharing this PC isn't in this build yet; viewing works.".into())
}
