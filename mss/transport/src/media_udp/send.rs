//! One pacing slot of media datagrams in as few syscalls as the kernel allows: one UDP GSO
//! (`UDP_SEGMENT`) send per run of equal-sized datagrams, else `sendmmsg`, else one
//! `send_to` each. `hosting.udp_batching` Off keeps today's per-datagram loop.
use super::SharedSocket;
use std::{io, net::SocketAddr, sync::atomic::Ordering::Relaxed};

pub(super) const UNPROBED: u8 = 0;
pub(super) const GSO: u8 = 1;
pub(super) const MMSG: u8 = 2;
pub(super) const LOOP: u8 = 3;

// The kernel's UDP_MAX_SEGMENTS on older kernels, and room under the 64 KiB UDP limit.
const GSO_MAX_SEGMENTS: usize = 64;
const GSO_MAX_BYTES: usize = 60_000;
const MMSG_MAX: usize = 64;

pub(super) fn name(mode: u8) -> &'static str {
    match mode {
        GSO => "gso",
        MMSG => "sendmmsg",
        _ => "loop",
    }
}

/// Datagrams one GSO send carries from the front of `lens`: equal sizes, and the last may
/// be shorter, as the kernel splits the buffer at the first length.
pub(super) fn gso_run(lens: &[usize]) -> usize {
    let Some(&segment) = lens.first() else {
        return 0;
    };
    let mut count = 0;
    let mut bytes = 0;
    for &len in lens {
        if count == GSO_MAX_SEGMENTS || bytes + len > GSO_MAX_BYTES || len > segment {
            break;
        }
        count += 1;
        bytes += len;
        if len < segment {
            break;
        }
    }
    count
}

/// Errors that mean the kernel or the device refuses this way of sending, not this datagram.
fn refused(error: &io::Error) -> bool {
    #[cfg(target_os = "linux")]
    return matches!(
        error.raw_os_error(),
        Some(libc::EINVAL | libc::EIO | libc::ENOSYS | libc::EOPNOTSUPP | libc::ENOPROTOOPT)
    );
    #[cfg(not(target_os = "linux"))]
    return error.kind() == io::ErrorKind::Unsupported;
}

impl SharedSocket {
    /// The send mode, probed and logged on first use.
    pub(super) fn send_mode(&self) -> u8 {
        let mode = self.send_mode.load(Relaxed);
        if mode != UNPROBED {
            return mode;
        }
        let probed = self.probe();
        if self
            .send_mode
            .compare_exchange(UNPROBED, probed, Relaxed, Relaxed)
            .is_ok()
        {
            eprintln!("MyGS UDP media send mode={}", name(probed));
        }
        self.send_mode.load(Relaxed)
    }

    #[cfg(target_os = "linux")]
    fn probe(&self) -> u8 {
        use std::os::fd::AsRawFd;
        let mut value: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: A valid socket fd and a c_int out value of the stated size.
        let gso = unsafe {
            libc::getsockopt(
                self.socket.as_raw_fd(),
                libc::SOL_UDP,
                libc::UDP_SEGMENT,
                (&raw mut value).cast(),
                &mut len,
            )
        } == 0;
        if gso { GSO } else { MMSG }
    }

    #[cfg(not(target_os = "linux"))]
    fn probe(&self) -> u8 {
        LOOP
    }

    fn downgrade(&self, from: u8, error: &io::Error) {
        let to = if from == GSO { MMSG } else { LOOP };
        if self
            .send_mode
            .compare_exchange(from, to, Relaxed, Relaxed)
            .is_ok()
        {
            eprintln!(
                "MyGS UDP media send mode={} after {} failed: {error}",
                name(to),
                name(from)
            );
        }
    }

    /// Sends the datagrams packed in `data` (lengths `lens`) to `client`, in order. Returns
    /// the bytes sent, the datagrams dropped and the first error that dropped any.
    pub(super) async fn send_packed(
        &self,
        data: &[u8],
        lens: &[usize],
        client: SocketAddr,
    ) -> (u64, u64, Option<io::Error>) {
        let (mut sent_bytes, mut dropped, mut first_error) = (0, 0, None);
        let (mut next, mut offset) = (0, 0);
        while next < lens.len() {
            let mode = self.send_mode();
            let rest = &lens[next..];
            let (attempt, result) = match mode {
                #[cfg(target_os = "linux")]
                GSO => {
                    let count = gso_run(rest);
                    let bytes: usize = rest[..count].iter().sum();
                    let buffer = &data[offset..offset + bytes];
                    let result = self.raw_send(GSO, || send_gso(self, buffer, rest[0], client));
                    (count, result.await.map(|()| count))
                }
                #[cfg(target_os = "linux")]
                MMSG => {
                    let count = rest.len().min(MMSG_MAX);
                    let buffer = &data[offset..];
                    let result =
                        self.raw_send(MMSG, || send_mmsg(self, buffer, &rest[..count], client));
                    (1, result.await)
                }
                _ => {
                    let datagram = &data[offset..offset + rest[0]];
                    (1, self.socket.send_to(datagram, client).await.map(|_| 1))
                }
            };
            let done = match result {
                Ok(count) => {
                    let bytes: usize = rest[..count].iter().sum();
                    sent_bytes += bytes as u64;
                    count
                }
                Err(error) if mode != LOOP && refused(&error) => {
                    self.downgrade(mode, &error);
                    continue;
                }
                Err(error) => {
                    dropped += attempt as u64;
                    first_error.get_or_insert(error);
                    attempt
                }
            };
            offset += rest[..done].iter().sum::<usize>();
            next += done;
        }
        (sent_bytes, dropped, first_error)
    }

    async fn raw_send<T>(&self, mode: u8, op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        #[cfg(test)]
        if let Some(errno) = self.inject(mode) {
            return Err(io::Error::from_raw_os_error(errno));
        }
        let _ = mode;
        self.socket
            .async_io(tokio::io::Interest::WRITABLE, op)
            .await
    }
}

#[cfg(target_os = "linux")]
fn send_gso(
    socket: &SharedSocket,
    buffer: &[u8],
    segment: usize,
    client: SocketAddr,
) -> io::Result<()> {
    let address = socket2::SockAddr::from(client);
    // Room for one cmsghdr and its u16, aligned like cmsghdr.
    #[repr(C, align(8))]
    struct Control([u8; 32]);
    let mut control = Control([0; 32]);
    // SAFETY: CMSG_SPACE(2) is 24 bytes on 64-bit and 16 on 32-bit, both within `control`.
    let space = unsafe { libc::CMSG_SPACE(2) } as usize;
    // SAFETY: Zero is valid for every msghdr field; each pointer set below stays alive until
    // the nonblocking sendmsg returns, and the kernel only reads through them.
    unsafe {
        let mut iov = libc::iovec {
            iov_base: buffer.as_ptr().cast_mut().cast(),
            iov_len: buffer.len(),
        };
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_name = address.as_ptr().cast_mut().cast();
        message.msg_namelen = address.len();
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1;
        message.msg_control = control.0.as_mut_ptr().cast();
        message.msg_controllen = space as _;
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_UDP;
        (*header).cmsg_type = libc::UDP_SEGMENT;
        (*header).cmsg_len = libc::CMSG_LEN(2) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(header).cast::<u16>(), segment as u16);
        if libc::sendmsg(raw_fd(socket), &message, 0) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn send_mmsg(
    socket: &SharedSocket,
    buffer: &[u8],
    lens: &[usize],
    client: SocketAddr,
) -> io::Result<usize> {
    let address = socket2::SockAddr::from(client);
    let mut offset = 0;
    let mut iovecs: Vec<libc::iovec> = lens
        .iter()
        .map(|&len| {
            let iov = libc::iovec {
                iov_base: buffer[offset..offset + len].as_ptr().cast_mut().cast(),
                iov_len: len,
            };
            offset += len;
            iov
        })
        .collect();
    let mut messages: Vec<libc::mmsghdr> = iovecs
        .iter_mut()
        .map(|iov| {
            // SAFETY: Zero is valid for the integer and pointer fields of mmsghdr.
            let mut message: libc::mmsghdr = unsafe { std::mem::zeroed() };
            message.msg_hdr.msg_name = address.as_ptr().cast_mut().cast();
            message.msg_hdr.msg_namelen = address.len();
            message.msg_hdr.msg_iov = iov;
            message.msg_hdr.msg_iovlen = 1;
            message
        })
        .collect();
    // SAFETY: Each header points to readable memory that outlives the nonblocking call.
    let sent = unsafe {
        libc::sendmmsg(
            raw_fd(socket),
            messages.as_mut_ptr(),
            messages.len() as _,
            0,
        )
    };
    if sent < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(sent as usize)
}

#[cfg(target_os = "linux")]
fn raw_fd(socket: &SharedSocket) -> std::os::fd::RawFd {
    use std::os::fd::AsRawFd;
    socket.socket.as_raw_fd()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gso_runs_split_at_a_size_change_and_end_on_a_short_datagram() {
        assert_eq!(gso_run(&[]), 0);
        assert_eq!(gso_run(&[1200, 1200, 1200, 500, 1200]), 4);
        assert_eq!(gso_run(&[500, 1200]), 1);
        assert_eq!(gso_run(&[1200, 1200, 1300]), 2);
        assert_eq!(gso_run(&[1000; 100]), GSO_MAX_BYTES / 1000);
        assert_eq!(gso_run(&[100; 100]), GSO_MAX_SEGMENTS);
    }
}
