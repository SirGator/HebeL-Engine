use crate::{model::ModelCheckpoint, Experiment, Portfolio};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Write},
    path::Path,
};

const VERSION: u32 = 2;
const FILE: &str = "checkpoint.json";

#[derive(Deserialize, Serialize)]
pub struct Checkpoint {
    version: u32,
    pub configuration: String,
    pub portfolios: Vec<Portfolio>,
    pub calibration: ModelCheckpoint,
}

impl Checkpoint {
    pub fn read(run: &Path) -> Result<Self> {
        let path = run.join(FILE);
        let file = File::open(&path).with_context(|| format!("open {}", path.display()))?;
        let payload: serde_json::Value = serde_json::from_reader(BufReader::new(file))
            .with_context(|| format!("read {}", path.display()))?;
        ensure!(
            payload["version"].as_u64() == Some(u64::from(VERSION)),
            "checkpoint predates or is incompatible with the three-arm model; use its original version or start a new run"
        );
        serde_json::from_value(payload).with_context(|| format!("decode {}", path.display()))
    }

    pub fn save(run: &Path, configuration: String, experiment: Experiment) -> Result<()> {
        let checkpoint = Self {
            version: VERSION,
            configuration,
            portfolios: experiment.portfolios,
            calibration: experiment.model.into_checkpoint(),
        };
        let staging = run.join("checkpoint.tmp");
        let mut writer = BufWriter::new(File::create_new(&staging)?);
        serde_json::to_writer(&mut writer, &checkpoint)?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
        drop(writer);
        fs::rename(staging, run.join(FILE)).context("publish checkpoint")
    }
}
