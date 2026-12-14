// SPDX-License-Identifier: GPL-3.0-or-later
//! The Social channel's connection to the launcher, one of three: the
//! Windows launcher's named pipe, a TCP port on the loopback address (the
//! Linux launcher's, for a game under Wine or Proton), or a unix socket
//! (native tools and tests on Linux). Each is read without waiting
//! ([`Link::read_now`]), so one thread can write requests and read answers
//! and pushes without blocking on either.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use super::Target;

/// How long a connection may take, and a write may wait for the launcher.
const CONNECT_WAIT: Duration = Duration::from_secs(2);
const WRITE_WAIT: Duration = Duration::from_secs(5);

/// A connection to the launcher.
pub(crate) trait Link: Send {
    /// What came, without waiting: `Ok(0)` when nothing came yet; an error
    /// once the connection ended.
    fn read_now(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    /// All of `bytes`, waiting for room at most [`WRITE_WAIT`].
    fn send(&mut self, bytes: &[u8]) -> io::Result<()>;
}

/// Connects to `target`.
pub(crate) fn connect(target: &Target) -> io::Result<Box<dyn Link>> {
    match target {
        Target::Tcp(addr) => Ok(Box::new(Socket::tcp(*addr)?)),
        #[cfg(unix)]
        Target::Unix(path) => Ok(Box::new(Socket::unix(path)?)),
        #[cfg(windows)]
        Target::Pipe(name) => Ok(Box::new(pipe::Pipe::open(name)?)),
    }
}

/// A nonblocking stream socket.
struct Socket<S: Read + Write + Send> {
    s: S,
}

impl Socket<TcpStream> {
    fn tcp(addr: SocketAddr) -> io::Result<Socket<TcpStream>> {
        let s = TcpStream::connect_timeout(&addr, CONNECT_WAIT)?;
        s.set_nodelay(true)?;
        s.set_nonblocking(true)?;
        Ok(Socket { s })
    }
}

#[cfg(unix)]
impl Socket<std::os::unix::net::UnixStream> {
    fn unix(path: &std::path::Path) -> io::Result<Socket<std::os::unix::net::UnixStream>> {
        let s = std::os::unix::net::UnixStream::connect(path)?;
        s.set_nonblocking(true)?;
        Ok(Socket { s })
    }
}

impl<S: Read + Write + Send> Link for Socket<S> {
    fn read_now(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.s.read(buf) {
            Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => Ok(n),
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => Ok(0),
            Err(e) => Err(e),
        }
    }

    fn send(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        let until = Instant::now() + WRITE_WAIT;
        while !bytes.is_empty() {
            match self.s.write(bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => bytes = &bytes[n..],
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {
                    if Instant::now() >= until {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(e),
            }
        }
        self.s.flush()
    }
}

#[cfg(windows)]
mod pipe {
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::System::Pipes::PeekNamedPipe;

    /// The launcher's named pipe, opened as a file. A pipe opened this way
    /// serialises its reads and writes, so it is only read when
    /// `PeekNamedPipe` says bytes wait: a read never blocks a write.
    pub(super) struct Pipe {
        f: File,
    }

    impl Pipe {
        pub(super) fn open(name: &str) -> io::Result<Pipe> {
            let f = std::fs::OpenOptions::new().read(true).write(true).open(name)?;
            Ok(Pipe { f })
        }

        /// How many bytes wait; an error once the launcher closed its end.
        fn waiting(&self) -> io::Result<u32> {
            let mut avail = 0u32;
            // SAFETY: a valid handle of an open pipe; no buffer is given, only the count.
            let ok = unsafe {
                PeekNamedPipe(self.f.as_raw_handle(), std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut avail, std::ptr::null_mut())
            };
            if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(avail) }
        }
    }

    impl super::Link for Pipe {
        fn read_now(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let avail = self.waiting()? as usize;
            if avail == 0 || buf.is_empty() {
                return Ok(0);
            }
            let want = avail.min(buf.len());
            let n = self.f.read(&mut buf[..want])?;
            if n == 0 { Err(io::ErrorKind::UnexpectedEof.into()) } else { Ok(n) }
        }

        fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.f.write_all(bytes)?;
            self.f.flush()
        }
    }
}
