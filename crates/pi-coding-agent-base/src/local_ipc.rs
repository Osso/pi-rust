//! Local byte streams. Windows pipe names identify the same per-profile endpoints as Unix paths.

#[cfg(unix)]
pub use tokio::net::{
    UnixListener as LocalListener, UnixStream as LocalStream,
    unix::{OwnedReadHalf, OwnedWriteHalf},
};

#[cfg(windows)]
pub use windows::*;

#[cfg(windows)]
mod windows {
    use std::io;
    use std::path::Path;

    use interprocess::local_socket::{
        GenericNamespaced, ListenerOptions, Name,
        tokio::{Listener, Stream, prelude::*},
    };
    use interprocess::os::windows::{local_socket::ListenerOptionsExt, security_descriptor::SecurityDescriptor};
    use sha2::{Digest, Sha256};
    use widestring::u16cstr;

    pub type OwnedReadHalf = tokio::io::ReadHalf<Stream>;
    pub type OwnedWriteHalf = tokio::io::WriteHalf<Stream>;

    pub struct LocalListener(Listener);
    pub struct LocalStream(Stream);

    // Named pipes cannot contain path separators. Bound the name even for long profiles.
    fn pipe_name(path: &Path) -> io::Result<Name<'static>> {
        let digest = Sha256::digest(path.as_os_str().as_encoded_bytes());
        format!("pi-{digest:x}").to_ns_name::<GenericNamespaced>()
    }

    impl LocalListener {
        pub fn bind(path: impl AsRef<Path>) -> io::Result<Self> {
            // Protected DACL: only the object owner has access. No network clients.
            let owner = SecurityDescriptor::deserialize(u16cstr!("D:P(A;;GA;;;OW)"))?;
            ListenerOptions::new()
                .name(pipe_name(path.as_ref())?)
                .security_descriptor(owner)
                .create_tokio()
                .map(Self)
        }

        pub async fn accept(&self) -> io::Result<(LocalStream, ())> {
            self.0.accept().await.map(|stream| (LocalStream(stream), ()))
        }
    }

    impl LocalStream {
        pub async fn connect(path: impl AsRef<Path>) -> io::Result<Self> {
            Stream::connect(pipe_name(path.as_ref())?).await.map(Self)
        }

        pub fn into_split(self) -> (OwnedReadHalf, OwnedWriteHalf) {
            tokio::io::split(self.0)
        }
    }

    pub fn notify(path: &Path) -> io::Result<()> {
        use interprocess::local_socket::{Stream, traits::Stream as _};
        Stream::connect(pipe_name(path)?).map(drop)
    }
}
