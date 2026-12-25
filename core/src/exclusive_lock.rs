//! An flock this process holds alone, released explicitly.
use std::{fs::File, io};

/// Holds a file's exclusive flock and unlocks it on drop. Closing alone is not enough: a child
/// another thread forks shares the open file description until it execs (`O_CLOEXEC` or not)
/// and keeps the lock taken until then. Never use this for a lock a child is meant to inherit.
pub struct ExclusiveLock(File);

impl ExclusiveLock {
    /// Takes the lock without waiting; `ErrorKind::WouldBlock` when another holder has it.
    pub fn try_new(file: File) -> io::Result<Self> {
        file.try_lock()?;
        Ok(Self(file))
    }
    /// Waits for the lock.
    pub fn new(file: File) -> io::Result<Self> {
        file.lock()?;
        Ok(Self(file))
    }
    /// Takes over a file whose exclusive flock this process already holds.
    pub fn held(file: File) -> Self {
        Self(file)
    }
}

impl Drop for ExclusiveLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_lock_is_free_while_a_forked_child_still_has_the_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let open = || {
            File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path)
                .unwrap()
        };
        let lock = ExclusiveLock::try_new(open()).unwrap();
        assert!(ExclusiveLock::try_new(open()).is_err());
        // The child keeps a copy of every descriptor and never execs.
        let child = unsafe { libc::fork() };
        if child == 0 {
            unsafe {
                libc::sleep(10);
                libc::_exit(0);
            }
        }
        assert!(child > 0);
        drop(lock);
        let free = ExclusiveLock::try_new(open()).is_ok();
        unsafe {
            libc::kill(child, libc::SIGKILL);
            libc::waitpid(child, std::ptr::null_mut(), 0);
        }
        assert!(free, "the forked child kept the released lock");
    }
}
