mod extract;
mod windows_uefi;

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(crate) use self::windows_uefi::flash_windows_uefi_linux;
use crate::drives::is_same_or_partition_of;
use crate::types::{DriveInfo, FlashEvent, FlashJob, FlashMode, FlashPhase};

const BLKFLSBUF: libc::c_ulong = 0x1261;

/// Return true if executing the flash job requires elevating via `pkexec`.
pub(crate) fn needs_pkexec(target: &Path, effective_mode: FlashMode) -> bool {
    if !target.to_string_lossy().starts_with("/dev/") {
        return false;
    }
    let euid = unsafe { libc::geteuid() };
    if euid == 0 {
        return false;
    }
    if effective_mode == FlashMode::WindowsUefi {
        return true;
    }
    match OpenOptions::new().read(true).write(true).open(target) {
        Ok(_) => false,
        Err(err) => err.kind() == ErrorKind::PermissionDenied,
    }
}

/// Spawn `pkexec <current_exe> --flash-worker <job_json>` and forward JSON `FlashEvent` lines.
pub(crate) fn execute_via_pkexec(
    job: &FlashJob,
    cancel: &AtomicBool,
    mut on_event: impl FnMut(FlashEvent),
) -> Result<FlashEvent, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("Failed to locate current executable for elevation: {e}"))?;
    let job_json = serde_json::to_string(job)
        .map_err(|e| format!("Failed to serialize flash job: {e}"))?;

    on_event(FlashEvent::status(
        FlashPhase::Preparing,
        None,
        0,
        0,
        0,
        "Requesting administrator privileges (pkexec)...",
        "Запит прав адміністратора (pkexec)...",
    ));

    let mut child = Command::new("pkexec")
        .arg(&exe)
        .arg("--flash-worker")
        .arg(&job_json)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to launch pkexec: {e}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture worker stdout".to_string())?;
    let mut last_event: Option<FlashEvent> = None;
    follow_worker(&mut child, stdout, cancel, |event| {
        on_event(event.clone());
        last_event = Some(event);
    });

    let output = child
        .wait_with_output()
        .map_err(|e| format!("Failed waiting for elevated worker: {e}"))?;

    if output.status.success() {
        if let Some(ev) = last_event
            && ev.phase == FlashPhase::Completed
        {
            return Ok(ev);
        }
        let ev = FlashEvent::status(
            FlashPhase::Completed,
            Some(1.0),
            0,
            0,
            0,
            "Flash completed successfully",
            "Запис успішно завершено",
        );
        on_event(ev.clone());
        return Ok(ev);
    }

    if let Some(ev) = last_event
        && ev.phase == FlashPhase::Failed
    {
        return Err(ev.message_en);
    }

    if cancel.load(Ordering::Relaxed) {
        let ev = FlashEvent::failed(
            "Flash operation cancelled by user",
            "Операцію запису скасовано користувачем",
        );
        on_event(ev.clone());
        return Err(ev.message_en);
    }

    let code = output.status.code().unwrap_or(-1);
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let msg = if code == 126 || code == 127 {
        "Administrator authentication was cancelled or failed".to_string()
    } else if stderr.is_empty() {
        format!("Elevated flash worker exited with status {code}")
    } else {
        format!("Elevated flash worker failed: {stderr}")
    };
    on_event(FlashEvent::failed(
        msg.clone(),
        format!("Помилка привілейованого запису: {msg}"),
    ));
    Err(msg)
}

/// Forward the worker's events until it closes its output, asking it to stop once `cancel` is set.
///
/// Its output is read to the end even then: the worker may still be busy, and a full pipe would block it.
fn follow_worker(
    child: &mut Child,
    stdout: impl Read,
    cancel: &AtomicBool,
    mut on_event: impl FnMut(FlashEvent),
) {
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) {
                    drop(child.stdin.take());
                    // Works only while pkexec still asks for the password; a running worker is root's.
                    let _ = child.kill();
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(event) = serde_json::from_str::<FlashEvent>(line.trim()) {
                on_event(event);
            }
        }
        done.store(true, Ordering::Relaxed);
    });
}

pub(crate) fn unmount_drive_linux(drive: &DriveInfo) -> Result<(), String> {
    let mut mounted_parts: Vec<PathBuf> = drive
        .partitions
        .iter()
        .filter(|p| p.mountpoint.as_deref().is_some_and(|m| !m.is_empty()) && p.path.exists())
        .map(|p| p.path.clone())
        .collect();

    // Also inspect /proc/mounts for any partitions not yet reflected in DriveInfo.
    let dev_prefix = drive.path.to_string_lossy().into_owned();
    if let Ok(mounts) = fs::read_to_string("/proc/mounts") {
        for line in mounts.lines() {
            let Some(src) = line.split_whitespace().next() else {
                continue;
            };
            if is_same_or_partition_of(src, &dev_prefix) {
                let p = PathBuf::from(src);
                if !mounted_parts.contains(&p) {
                    mounted_parts.push(p);
                }
            }
        }
    }

    for part in mounted_parts {
        let udisks_ok = Command::new("udisksctl")
            .args(["unmount", "--no-user-interaction", "-b"])
            .arg(&part)
            .output()
            .is_ok_and(|o| o.status.success());

        if udisks_ok {
            continue;
        }

        let umount_out = Command::new("umount")
            .env("LC_ALL", "C")
            .arg(&part)
            .output()
            .map_err(|e| format!("Failed to invoke umount for '{}': {e}", part.display()))?;
        if !umount_out.status.success() {
            let stderr = String::from_utf8_lossy(&umount_out.stderr);
            if !stderr.contains("not mounted") {
                return Err(format!(
                    "Failed to unmount '{}': {}",
                    part.display(),
                    stderr.trim()
                ));
            }
        }
    }

    Ok(())
}

pub(crate) fn reread_partitions_linux(dev: &Path) {
    let _ = Command::new("blockdev").arg("--rereadpt").arg(dev).output();
    let _ = Command::new("udevadm").arg("settle").output();
}

/// Advise the Linux kernel to evict cached pages and flush block buffers so
/// readback verification reads from physical storage rather than RAM page cache.
pub(crate) fn drop_page_cache_linux(file: &File, is_block_device: bool) {
    let fd = file.as_raw_fd();
    unsafe {
        let _ = libc::posix_fadvise(fd, 0, 0, libc::POSIX_FADV_DONTNEED);
        if is_block_device {
            let _ = libc::ioctl(fd, BLKFLSBUF);
        }
    }
}

fn command_available(cmd: &str) -> bool {
    Command::new("which")
        .arg(cmd)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mounted_partition_that_repartitioning_removed_does_not_fail_the_next_unmount() {
        let removed = "/dev/glide-flash-removed-partition2";
        let drive: DriveInfo = serde_json::from_value(serde_json::json!({
            "id": "", "path": "/dev/glide-flash-removed-partition", "model": "", "vendor": "", "serial": null,
            "size_bytes": 0, "transport": "", "removable": true, "read_only": false, "is_system": false, "partitions": [{
                "name": "", "path": removed, "size_bytes": 0, "fstype": null, "label": null, "mountpoint": "/mnt",
            }],
        }))
        .expect("a drive");
        assert_eq!(unmount_drive_linux(&drive), Ok(()));
    }

    #[test]
    fn cancelling_ends_a_worker_that_waits_on_its_stdin() {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("cat runs");
        let stdout = child.stdout.take().expect("stdout is piped");
        follow_worker(&mut child, stdout, &AtomicBool::new(true), |_| {});
        assert!(child.stdin.is_none());
        child.wait().expect("the worker ended");
    }
}
