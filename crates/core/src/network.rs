//! Whether uploads may use the current connection.

use windows::Networking::Connectivity::{NetworkCostType, NetworkInformation};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    /// No connection to the internet.
    Offline,
    /// A connection the user may pay for by use (mobile data, a hotspot,
    /// roaming, or one marked "metered" in Windows settings).
    Metered,
    Unmetered,
}

/// Reports the current connection. A trait so tests can choose the answer.
pub trait Network: Send + Sync + 'static {
    fn current(&self) -> Connection;
}

/// Windows' own view, as shown in Settings → Network & internet.
#[derive(Debug, Clone, Copy)]
pub struct WindowsNetwork;

impl Network for WindowsNetwork {
    fn current(&self) -> Connection {
        // No internet profile at all: offline. Anything finer (captive
        // portals, VPNs) is left to the requests themselves to discover.
        let Ok(profile) = NetworkInformation::GetInternetConnectionProfile() else {
            return Connection::Offline;
        };
        let Ok(cost) = profile.GetConnectionCost() else {
            return Connection::Unmetered;
        };
        let metered = matches!(cost.NetworkCostType(), Ok(NetworkCostType::Fixed | NetworkCostType::Variable))
            || cost.Roaming().unwrap_or(false)
            || cost.OverDataLimit().unwrap_or(false);
        if metered { Connection::Metered } else { Connection::Unmetered }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_windows_without_failing() {
        // The answer depends on this machine; asking must simply work.
        println!("current connection: {:?}", WindowsNetwork.current());
    }
}
