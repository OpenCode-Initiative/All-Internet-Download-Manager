use std::{env, io, path::PathBuf};

use tokio::io::{AsyncRead, AsyncWrite};

use crate::Error;
pub(crate) use platform::Listener;

/// Overrides the default endpoint. Meant for tests and development.
pub const ENDPOINT_ENV: &str = "AIDM_IPC_ENDPOINT";

pub(crate) trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// Local address of the app: pipe name on Windows, socket path elsewhere.
#[derive(Clone, Debug)]
pub struct Endpoint(PathBuf);

impl Endpoint {
    /// Endpoint of the current user, or the one set in [`ENDPOINT_ENV`].
    pub fn current_user() -> Result<Self, Error> {
        match env::var_os(ENDPOINT_ENV).filter(|value| !value.is_empty()) {
            Some(value) => Ok(Self(value.into())),
            None => platform::default_path().map(Self),
        }
    }

    /// Alternative endpoint. On Windows it is a `\\.\pipe\name` path. Elsewhere
    /// it is the socket path, whose folder becomes accessible only to the user.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    /// Returns the connection only after checking who owns the server.
    pub(crate) async fn connect(&self) -> Result<impl Stream + use<>, Error> {
        platform::connect(&self.0).await
    }

    pub(crate) fn listen(&self) -> Result<Listener, Error> {
        platform::listen(&self.0)
    }
}

#[cfg(windows)]
mod platform {
    use std::{os::windows::io::AsRawHandle, path::Path, time::Duration};

    use interprocess::{
        local_socket::{
            GenericFilePath, ListenerOptions, ToFsName, tokio::Listener as PipeListener,
            traits::tokio::Listener as _,
        },
        os::windows::{local_socket::ListenerOptionsExt, security_descriptor::SecurityDescriptor},
    };
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
    use widestring::U16CString;
    use windows_permissions::{
        LocalBox, Sid,
        constants::{SeObjectType, SecurityInformation},
        utilities::current_process_sid,
        wrappers::GetSecurityInfo,
    };

    use super::*;

    const ERROR_PIPE_BUSY: i32 = 231;
    /// The server can neither impersonate the client nor query its identity.
    const SECURITY_ANONYMOUS: u32 = 0;
    /// Administrators group.
    const ADMINISTRATORS: &str = "S-1-5-32-544";
    /// Full access only for the pipe owner, without inheriting other permissions.
    ///
    /// The owner is the user or, in an elevated process, the Administrators group.
    /// In that case a regular process of the same user is refused on purpose:
    /// allowing access would let it control an elevated app.
    const OWNER_ONLY: &str = "D:P(A;;GA;;;OW)";

    /// The pipe namespace is global, so the user is part of the name.
    pub fn default_path() -> Result<PathBuf, Error> {
        let name = env::var("USERNAME").map_err(|_| Error::NoUserDirectory)?;
        let domain = env::var("USERDOMAIN").unwrap_or_default();
        let user: String = format!("{domain}-{name}")
            .chars()
            .map(|c| match c {
                'a'..='z' | 'A'..='Z' | '0'..='9' | '-' => c.to_string(),
                _ => format!("_{:x}", c as u32),
            })
            .collect();
        Ok(format!(r"\\.\pipe\aidm-{user}").into())
    }

    pub async fn connect(path: &Path) -> Result<NamedPipeClient, Error> {
        loop {
            match ClientOptions::new()
                .security_qos_flags(SECURITY_ANONYMOUS)
                .open(path)
            {
                Ok(pipe) if has_trusted_owner(&pipe)? => return Ok(pipe),
                Ok(_) => return Err(Error::ForeignServer),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Error::NotRunning),
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    return Err(Error::AccessDenied);
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Any user can create a pipe with the expected name first, but cannot give
    /// it someone else as the owner. The Administrators group is accepted because
    /// it is the default owner in elevated processes, and an administrator would
    /// already have access to this process's data.
    fn has_trusted_owner(object: &impl AsRawHandle) -> io::Result<bool> {
        let descriptor = GetSecurityInfo(
            object,
            SeObjectType::SE_KERNEL_OBJECT,
            SecurityInformation::Owner,
        )?;
        let administrators: LocalBox<Sid> = ADMINISTRATORS.parse()?;
        let user = current_process_sid()?;
        Ok(descriptor
            .owner()
            .is_some_and(|owner| *owner == *user || *owner == *administrators))
    }

    pub struct Listener(PipeListener);

    pub fn listen(path: &Path) -> Result<Listener, Error> {
        let descriptor = U16CString::from_str(OWNER_ONLY).expect("constant text without nul");
        ListenerOptions::new()
            .name(path.to_fs_name::<GenericFilePath>()?)
            .security_descriptor(SecurityDescriptor::deserialize(&descriptor)?)
            .create_tokio()
            .map(Listener)
            // Windows refuses the "first instance" of a pipe that already exists.
            .map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied | io::ErrorKind::AddrInUse => Error::AlreadyRunning,
                _ => e.into(),
            })
    }

    impl Listener {
        pub async fn accept(&self) -> io::Result<impl Stream + use<>> {
            self.0.accept().await
        }
    }

    #[cfg(test)]
    mod tests {
        use std::fs::File;

        use super::*;

        #[test]
        fn recognizes_the_owner() {
            let own = tempfile::tempfile().unwrap();
            assert!(has_trusted_owner(&own).unwrap());
            // System files belong to TrustedInstaller.
            let system = Path::new(&env::var_os("SystemRoot").unwrap()).join("System32/ntdll.dll");
            assert!(!has_trusted_owner(&File::open(system).unwrap()).unwrap());
        }

        /// An ACL without any permission mimics the refusal a regular process
        /// sees when facing an elevated app.
        #[tokio::test]
        async fn reports_denied_access() {
            let path = format!(r"\\.\pipe\aidm-test-denied-{}", std::process::id());
            let descriptor = U16CString::from_str("D:P").unwrap();
            let _listener = ListenerOptions::new()
                .name(path.as_str().to_fs_name::<GenericFilePath>().unwrap())
                .security_descriptor(SecurityDescriptor::deserialize(&descriptor).unwrap())
                .create_tokio()
                .unwrap();
            assert!(matches!(
                connect(Path::new(&path)).await,
                Err(Error::AccessDenied)
            ));
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::{
        fs::{self, DirBuilder, File, OpenOptions, Permissions, TryLockError},
        os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
        path::Path,
    };

    use tokio::net::{UnixListener, UnixStream};

    use super::*;

    pub fn default_path() -> Result<PathBuf, Error> {
        let directory = |name| {
            env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let base = if cfg!(target_os = "macos") {
            directory("HOME").map(|home| home.join("Library/Application Support"))
        } else {
            directory("XDG_RUNTIME_DIR")
                .or_else(|| directory("HOME").map(|home| home.join(".local/state")))
        };
        base.map(|base| base.join("aidm-ipc/app.sock"))
            .ok_or(Error::NoUserDirectory)
    }

    pub async fn connect(path: &Path) -> Result<UnixStream, Error> {
        let stream = UnixStream::connect(path)
            .await
            .map_err(|e| match e.kind() {
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => Error::NotRunning,
                io::ErrorKind::PermissionDenied => Error::AccessDenied,
                _ => e.into(),
            })?;
        check_server(&stream, rustix::process::geteuid().as_raw())?;
        Ok(stream)
    }

    fn check_server(stream: &UnixStream, user: u32) -> Result<(), Error> {
        if stream.peer_cred()?.uid() == user {
            Ok(())
        } else {
            Err(Error::ForeignServer)
        }
    }

    pub struct Listener {
        socket: UnixListener,
        path: PathBuf,
        /// The lock goes away with the process, even on a crash. So whoever
        /// takes it can safely remove an orphan socket.
        _lock: File,
    }

    pub fn listen(path: &Path) -> Result<Listener, Error> {
        if let Some(directory) = path.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(directory)?;
            // Fails if the folder belongs to another user.
            fs::set_permissions(directory, Permissions::from_mode(0o700))?;
        }
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path.with_extension("lock"))?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => Error::AlreadyRunning,
            TryLockError::Error(e) => e.into(),
        })?;
        match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let socket = UnixListener::bind(path)?;
        fs::set_permissions(path, Permissions::from_mode(0o600))?;
        Ok(Listener {
            socket,
            path: path.to_owned(),
            _lock: lock,
        })
    }

    impl Listener {
        pub async fn accept(&self) -> io::Result<impl Stream + use<>> {
            self.socket.accept().await.map(|(stream, _)| stream)
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn rejects_server_of_another_user() {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("s");
            let _listener = listen(&path).unwrap();
            let stream = connect(&path).await.unwrap();
            let other = rustix::process::geteuid().as_raw() + 1;
            assert!(matches!(
                check_server(&stream, other),
                Err(Error::ForeignServer)
            ));
        }
    }
}
