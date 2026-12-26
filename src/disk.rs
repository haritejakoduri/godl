//! Waiting for a disk. A slow one, one that has gone to sleep or one on the
//! far side of a broken network mustn't hold up everything else godl does.

use std::{fs::File, io};

use tokio::runtime::{Handle, RuntimeFlavor};

/// Runs `f`, which uses a disk, after passing whatever else this thread was
/// looking after to another one.
pub fn wait<T>(f: impl FnOnce() -> T) -> T {
    match Handle::try_current() {
        Ok(h) if h.runtime_flavor() == RuntimeFlavor::MultiThread => tokio::task::block_in_place(f),
        _ => f(),
    }
}

/// Writes all of `data` at `pos`, leaving the file's own position alone.
pub fn write_at(f: &File, data: &[u8], pos: u64) -> io::Result<()> {
    wait(|| write_all_at(f, data, pos))
}

/// The same for a thread that has nothing else to look after.
#[cfg(unix)]
pub fn write_all_at(f: &File, data: &[u8], pos: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(f, data, pos)
}

#[cfg(windows)]
pub fn write_all_at(f: &File, mut data: &[u8], mut pos: u64) -> io::Result<()> {
    while !data.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_write(f, data, pos)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        data = &data[n..];
        pos += n as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    use super::*;

    /// With every thread stuck on a disk, the rest carries on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_stuck_disk_holds_up_nothing_else() {
        let (go, stuck) = mpsc::channel::<()>();
        let job = tokio::spawn(async move { wait(|| stuck.recv().is_ok()) });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let other = tokio::spawn(async { tokio::time::sleep(Duration::from_millis(10)).await });
        tokio::time::timeout(Duration::from_secs(5), other).await.expect("nothing else ran").unwrap();
        go.send(()).unwrap();
        assert!(job.await.unwrap());
    }

    #[test]
    fn works_without_a_runtime() {
        assert_eq!(wait(|| 7), 7);
    }
}
