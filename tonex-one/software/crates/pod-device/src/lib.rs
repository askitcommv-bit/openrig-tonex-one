#[cfg(windows)]
pub mod wasapi;

pub mod hub {
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub enum ChainKind {
        Nam,
        Ir,
    }
}
