use std::io::ErrorKind;
use std::time::Duration;

/// Windows keeps the worker cwd open until the connector exits after the daemon closes its pipes.
pub async fn remove_profile(profile: tempfile::TempDir) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut delay = Duration::from_millis(20);
    loop {
        match std::fs::remove_dir_all(profile.path()) {
            Ok(()) => return,
            Err(error) if error.kind() == ErrorKind::NotFound && !profile.path().exists() => return,
            Err(error) if tokio::time::Instant::now() >= deadline => {
                panic!("could not remove {}: {error}", profile.path().display());
            }
            Err(_) => tokio::time::sleep(delay).await,
        }
        delay = (delay * 2).min(Duration::from_millis(500));
    }
}
