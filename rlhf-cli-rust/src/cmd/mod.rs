use anyhow::Result;
use rusqlite::Connection;
use std::path::PathBuf;

pub mod data;
pub mod eval;
pub mod experiment;
pub mod init;
pub mod model;
pub mod report;
pub mod run;
pub mod serve;
pub mod train;
pub mod worker;

pub struct Ctx {
    pub root: PathBuf,
}

impl Ctx {
    pub fn new(root: PathBuf) -> Result<Self> {
        Ok(Self { root })
    }

    pub fn db_path(&self) -> PathBuf {
        self.root.join("state").join("glacier.db")
    }

    pub fn db(&self) -> Result<Connection> {
        crate::db::open(&self.db_path())
    }
}
