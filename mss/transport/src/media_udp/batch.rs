use super::{MAX_PACKET, TOKEN_LEN, UDP_TOKEN_LEN, UdpMediaClient};

#[cfg(any(target_os = "linux", target_os = "android"))]
const BATCH_SIZE: usize = 32;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const BATCH_SIZE: usize = 1;

/// Scratch space owned by one receive loop. Payloads borrow it until the next read.
pub struct UdpMediaBatch {
    packets: Box<[[u8; MAX_PACKET + 1]]>,
    lengths: [usize; BATCH_SIZE],
    received: usize,
    #[cfg(any(target_os = "linux", target_os = "android"))]
    single_receive: bool,
}

impl Default for UdpMediaBatch {
    fn default() -> Self {
        Self {
            packets: vec![[0; MAX_PACKET + 1]; BATCH_SIZE].into_boxed_slice(),
            lengths: [0; BATCH_SIZE],
            received: 0,
            #[cfg(any(target_os = "linux", target_os = "android"))]
            single_receive: false,
        }
    }
}

impl UdpMediaBatch {
    fn accepted(&self) -> impl Iterator<Item = (&[u8], usize)> {
        self.lengths[..self.received]
            .iter()
            .copied()
            .zip(self.packets.iter())
            .filter(|&(len, _)| len != 0)
            .map(|(len, packet)| (packet.as_slice(), len))
    }

    pub fn payloads(&self) -> impl Iterator<Item = &[u8]> {
        self.accepted()
            .map(|(packet, len)| &packet[UDP_TOKEN_LEN..len])
    }

    pub(super) fn sequences(&self) -> impl Iterator<Item = u32> {
        self.accepted().map(|(packet, _)| {
            u32::from_be_bytes(packet[TOKEN_LEN..UDP_TOKEN_LEN].try_into().unwrap())
        })
    }

    #[cfg(all(test, any(target_os = "linux", target_os = "android")))]
    pub(super) fn received(&self) -> usize {
        self.received
    }

    pub(super) async fn receive(&mut self, client: &UdpMediaClient) -> std::io::Result<()> {
        self.received = 0;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        if !self.single_receive {
            let result = client
                .socket
                .async_io(tokio::io::Interest::READABLE, || self.receive_ready(client))
                .await;
            if !matches!(&result, Err(err) if err.raw_os_error() == Some(libc::ENOSYS)) {
                return result;
            }
            self.single_receive = true;
        }

        let (len, source) = client.socket.recv_from(&mut self.packets[0]).await?;
        self.received = 1;
        self.lengths[0] = client
            .accepts(&mut self.packets[0], len, Some(source))
            .unwrap_or(0);
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn receive_ready(&mut self, client: &UdpMediaClient) -> std::io::Result<()> {
        use socket2::{SockAddr, SockAddrStorage};
        use std::{io, os::fd::AsRawFd, ptr};

        let mut sources: [_; BATCH_SIZE] = std::array::from_fn(|_| SockAddrStorage::zeroed());
        let mut iovecs: [_; BATCH_SIZE] = std::array::from_fn(|i| libc::iovec {
            iov_base: self.packets[i].as_mut_ptr().cast(),
            iov_len: MAX_PACKET + 1,
        });
        // Aligned room for one SO_RXQ_OVFL control message per datagram.
        let mut controls = [[0_u64; 4]; BATCH_SIZE];
        let mut messages: [libc::mmsghdr; BATCH_SIZE] = std::array::from_fn(|i| {
            // SAFETY: The kernel writes at most the supplied sockaddr capacity.
            let source = unsafe { sources[i].view_as::<libc::sockaddr_storage>() };
            // SAFETY: Zero is valid for the integer and pointer fields of mmsghdr,
            // including platform-specific padding in msghdr.
            let mut message: libc::mmsghdr = unsafe { std::mem::zeroed() };
            message.msg_hdr.msg_name = ptr::from_mut(source).cast();
            message.msg_hdr.msg_namelen = std::mem::size_of::<libc::sockaddr_storage>() as _;
            message.msg_hdr.msg_iov = &mut iovecs[i];
            message.msg_hdr.msg_iovlen = 1;
            message.msg_hdr.msg_control = controls[i].as_mut_ptr().cast();
            message.msg_hdr.msg_controllen = std::mem::size_of_val(&controls[i]) as _;
            message
        });
        let count = loop {
            // SAFETY: Each header points to separate writable memory that stays alive until
            // the nonblocking syscall returns. A null timeout works on both 32- and 64-bit
            // kernels and avoids depending on libc's time ABI or a libc recvmmsg binding.
            let count = unsafe {
                libc::syscall(
                    libc::SYS_recvmmsg,
                    libc::c_long::from(client.socket.as_raw_fd()),
                    messages.as_mut_ptr(),
                    BATCH_SIZE as libc::c_long,
                    libc::c_long::from(libc::MSG_DONTWAIT),
                    ptr::null::<libc::timespec>(),
                )
            };
            if count >= 0 {
                break count as usize;
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(err);
            }
        };

        self.received = count;
        for (i, (source, msg)) in sources.into_iter().zip(messages).take(count).enumerate() {
            if let Some(drops) = kernel_drop_count(&msg.msg_hdr) {
                client
                    .kernel_drops
                    .fetch_max(drops, std::sync::atomic::Ordering::Relaxed);
            }
            // SAFETY: The kernel filled these address buffers and set their lengths.
            let source = unsafe { SockAddr::new(source, msg.msg_hdr.msg_namelen) }.as_socket();
            let len = msg.msg_len as usize;
            self.lengths[i] = client
                .accepts(&mut self.packets[i], len, source)
                .unwrap_or(0);
        }
        Ok(())
    }
}

/// The cumulative SO_RXQ_OVFL count the kernel attached to one received datagram.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn kernel_drop_count(header: &libc::msghdr) -> Option<u32> {
    // SAFETY: The kernel wrote msg_controllen bytes of control messages into the buffer
    // msg_control points at, which outlives this call; the CMSG macros stay inside it.
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(header);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SO_RXQ_OVFL {
                return Some(std::ptr::read_unaligned(
                    libc::CMSG_DATA(cmsg).cast::<u32>(),
                ));
            }
            cmsg = libc::CMSG_NXTHDR(header, cmsg);
        }
    }
    None
}
