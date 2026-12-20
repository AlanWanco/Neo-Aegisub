use anyhow::{Context as _, Result};

const APP_USER_MODEL_ID: &[u16] = &[
    'A' as u16, 'e' as u16, 'g' as u16, 'i' as u16, 's' as u16, 'u' as u16, 'b' as u16, '.' as u16,
    'N' as u16, 'e' as u16, 'o' as u16, 'A' as u16, 'e' as u16, 'g' as u16, 'i' as u16, 's' as u16,
    'u' as u16, 'b' as u16, 0,
];

#[link(name = "shell32")]
unsafe extern "system" {
    fn SetCurrentProcessExplicitAppUserModelID(app_id: *const u16) -> i32;
}

pub fn set_process_identity() -> Result<()> {
    // SAFETY: The string is static, null-terminated, and the API only reads it.
    let result = unsafe { SetCurrentProcessExplicitAppUserModelID(APP_USER_MODEL_ID.as_ptr()) };
    anyhow::ensure!(
        result >= 0,
        "SetCurrentProcessExplicitAppUserModelID failed: 0x{result:08x}"
    );
    Ok(())
}

pub fn launch_host_if_needed() -> Result<bool> {
    if std::env::args_os().skip(1).any(|arg| arg == "--bridge") {
        return Ok(false);
    }

    let host = std::env::current_exe()?
        .parent()
        .context("GPUI executable has no parent directory")?
        .join("aegisub.exe");
    if !host.is_file() {
        return Ok(false);
    }

    std::process::Command::new(host)
        .args(std::env::args_os().skip(1))
        .spawn()
        .context("could not relaunch Neo Aegisub host")?;
    Ok(true)
}
