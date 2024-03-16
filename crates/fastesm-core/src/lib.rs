use anyhow::Result;

use std::path::Path;

struct Worker {}

struct ModuleRecord {}

impl Worker {
  fn patch_file(&self, path: &Path) -> Result<ModuleRecord> {}
}
