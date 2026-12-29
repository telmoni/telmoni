//! Local registry entries and temporary installations for library and CLI tests.

use std::{fs, path::PathBuf};

use aws_lc_rs::digest;
use serde_json::{Value, json};

use super::{Roots, platform, registry::Entry};

pub(super) struct World(pub(super) PathBuf);

impl World {
    pub(super) fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("telmoni-install-{}", uuid::Uuid::now_v7()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    pub(super) fn roots(&self) -> Roots {
        Roots {
            installed: self.0.join("agents"),
            path: vec![self.0.clone()],
            data: None,
        }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn agent(distribution: Value) -> Entry {
    serde_json::from_value(json!({
        "id": "example-acp", "name": "Example", "version": "1.2.3",
        "license": "MIT", "license_url": "https://example.org/license",
        "distribution": distribution
    }))
    .unwrap()
}

pub(super) fn release() -> Entry {
    agent(json!({"binary": {platform(): {
        "archive": "https://example.org/download",
        "sha256": "306c6ca7407560340797866e077e053627ad409277d1b9da58106fce4cf717cb",
        "cmd": "./bin/example", "args": ["serve", "two words"], "env": {"EXAMPLE_MODE": "stdio"}
    }}}))
}

pub(super) fn sha256(bytes: &[u8]) -> String {
    let hash = digest::digest(&digest::SHA256, bytes);
    hash.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}
