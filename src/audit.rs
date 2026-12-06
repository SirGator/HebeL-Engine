use anyhow::Result;
use serde::Serialize;
use std::{
    fs::{self, File, OpenOptions},
    io::{BufWriter, Write},
    path::Path,
};
pub struct Audit {
    file: Option<BufWriter<File>>,
}
impl Audit {
    pub fn new(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(dir.join("events.jsonl"))?;
        Ok(Self {
            file: Some(BufWriter::new(file)),
        })
    }
    pub fn disabled() -> Self {
        Self { file: None }
    }

    pub fn write<T: Serialize>(&mut self, kind: &str, value: &T) -> Result<()> {
        let Some(file) = &mut self.file else {
            return Ok(());
        };
        let row = serde_json::json!({"ts_ms":crate::market::now_ms(),"kind":kind,"data":value});
        serde_json::to_writer(&mut *file, &row)?;
        file.write_all(b"\n")?;
        file.flush()?;
        Ok(())
    }
}
