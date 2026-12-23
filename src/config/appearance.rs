//! One presentation preference shared by the bar and the two native windows.
//! Keep it separate from provider settings and the desktop permission policy.
use std::{
    fs, io,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

static DARK: AtomicBool = AtomicBool::new(false);

fn path() -> io::Result<PathBuf> {
    Ok(super::default_config_dir()
        .ok_or(io::ErrorKind::NotFound)?
        .join("appearance"))
}

pub fn dark() -> bool {
    DARK.load(Ordering::Relaxed)
}

/// Read only at startup or on a slow timer, never per pixel.
pub fn refresh() -> bool {
    let value = match path().and_then(fs::read) {
        Ok(bytes) if bytes == b"light" => false,
        Ok(bytes) if bytes == b"dark" => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        _ => return false,
    };
    DARK.swap(value, Ordering::Relaxed) != value
}

pub fn save(value: bool) -> io::Result<()> {
    let file = path()?;
    fs::create_dir_all(file.parent().unwrap())?;
    super::credentials::replace(&file, if value { b"dark" } else { b"light" })?;
    DARK.store(value, Ordering::Relaxed);
    Ok(())
}
