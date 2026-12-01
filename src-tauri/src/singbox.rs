use std::path::Path;
use std::process::Command;

use crate::error::{AppError, Result};
use crate::logs::strip_ansi;

pub fn check(binary: &Path, config: &Path) -> Result<()> {
    let mut command = Command::new(binary);
    command.arg("check").arg("-c").arg(config);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(crate::runner::CREATE_NO_WINDOW);
    }
    let output = command.output()?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = strip_ansi(&String::from_utf8_lossy(&output.stderr));
    Err(AppError::ConfigCheck(stderr.trim().to_string()))
}
