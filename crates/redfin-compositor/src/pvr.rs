//! Optional Cactus final-stage compositor. Isolate the Android EGL driver in
//! a Bionic process sharing a private anonymous frame on fd 3.
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

const ROW: usize = 720 * 4;
const SIZE: usize = ROW * 1440;

pub struct Worker {
    child: Child,
    frame: SharedFrame,
    first: bool,
    slow: u8,
    hybrid: bool,
}

struct SharedFrame(std::ptr::NonNull<u8>);
// SAFETY: Only the presentation thread owns this mapping. The child has
// exclusive access between sending a command and reading its acknowledgement.
unsafe impl Send for SharedFrame {}

impl SharedFrame {
    fn map(file: &File) -> io::Result<Self> {
        // SAFETY: the memfd was sized to SIZE and is never truncated.
        let p = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                SIZE,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(
            std::ptr::NonNull::new(p.cast())
                .ok_or_else(|| io::Error::other("null frame mapping"))?,
        ))
    }
    fn pixels(&mut self) -> &mut [u8] {
        // SAFETY: bounded by the mapping, borrowed only while the child is idle.
        unsafe { std::slice::from_raw_parts_mut(self.0.as_ptr(), SIZE) }
    }
}
impl Drop for SharedFrame {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.0.as_ptr().cast(), SIZE);
        }
    }
}

impl Worker {
    pub fn configured() -> Option<Self> {
        let root = std::env::var_os("REDFIN_PVR_ROOT")?;
        Self::spawn(std::path::Path::new(&root))
            .map_err(|e| {
                eprintln!("[redfin] PowerVR worker unavailable: {e}");
            })
            .ok()
    }

    fn spawn(root: &std::path::Path) -> io::Result<Self> {
        // SAFETY: static C name, owned descriptor transferred exactly once.
        let fd = unsafe { libc::memfd_create(c"redfin-frame".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let frame = unsafe { File::from_raw_fd(fd) };
        frame.set_len(SIZE as u64)?;
        let mut cmd = Command::new("busybox");
        cmd.args(["unshare", "-m", "sh"])
            .arg(root.join("run.sh"))
            .arg(root)
            .arg(root.join("present"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        // SAFETY: only async-signal-safe fd operations after fork. The parent
        // keeps CLOEXEC, and no socket or globally readable file is created.
        unsafe {
            cmd.pre_exec(move || {
                if libc::dup2(fd, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mapping = SharedFrame::map(&frame)?;
        Ok(Self {
            child: cmd.spawn()?,
            frame: mapping,
            first: true,
            slow: 0,
            hybrid: std::env::var_os("REDFIN_PVR_HYBRID").as_deref()
                == Some(std::ffi::OsStr::new("1")),
        })
    }

    pub fn present(&mut self, src: &[u8], dst: &mut [u8], stride: usize) -> io::Result<()> {
        let start = std::time::Instant::now();
        let rows = if self.hybrid { 180 } else { 1440 };
        self.frame.pixels()[..rows * ROW].copy_from_slice(&src[..rows * ROW]);
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(if self.hybrid { b"H" } else { b"F" })?;
        if self.hybrid {
            crate::blit_argb_to_fb(
                &mut dst[rows * stride..],
                720,
                1260,
                stride as u32,
                crate::PixelFormat::Rgba8888,
                &src[rows * ROW..],
                720,
                1260,
                ROW as u32,
            );
        }
        let stdout = self.child.stdout.as_mut().unwrap();
        let mut wait = libc::pollfd {
            fd: stdout.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll receives one live descriptor and one matching slot.
        if unsafe { libc::poll(&mut wait, 1, if self.first { 1500 } else { 300 }) } <= 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let mut ack = [0];
        stdout.read_exact(&mut ack)?;
        if ack != *b"P" {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let output = &self.frame.pixels()[..rows * ROW];
        for (line, pixels) in dst.chunks_exact_mut(stride).zip(output.chunks_exact(ROW)) {
            line[..ROW].copy_from_slice(pixels);
        }
        if self.first {
            for i in [0, 719, 720 * rows - 1, 720 * 721 + 233, 720 * 1440 - 1] {
                let p = i * 4;
                let q = i / 720 * stride + i % 720 * 4;
                if dst[q..q + 3] != [src[p + 2], src[p + 1], src[p]] {
                    return Err(io::Error::other("GPU frame pixel verification failed"));
                }
            }
            eprintln!(
                "[redfin] PowerVR verified WebKit frame (720x1440, {rows} GPU rows) in {:?}",
                start.elapsed()
            );
            self.first = false;
        } else if start.elapsed().as_millis() > 33 {
            self.slow = self.slow.saturating_add(1);
            if self.slow == 3
                && std::env::var_os("REDFIN_PVR_FORCE").as_deref()
                    != Some(std::ffi::OsStr::new("1"))
            {
                eprintln!(
                    "[redfin] PowerVR readback exceeded 33 ms three times; last frame {:?}",
                    start.elapsed()
                );
                return Err(io::ErrorKind::TimedOut.into());
            }
        } else {
            self.slow = 0;
        }
        Ok(())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
