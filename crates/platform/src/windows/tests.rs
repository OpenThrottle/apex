//! Other users are kept out. Two stand in for "another user": this process with its own user taken
//! out of its token, always; and a real second account, when `OT_TEST_OTHER_USER` and
//! `OT_TEST_OTHER_PASSWORD` name one (the Windows job in `ci.yml` makes it), as making an account
//! needs an administrator.

#![allow(unsafe_code)]

use std::io;
use std::os::windows::io::{AsHandle as _, AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use windows_sys::Win32::Foundation::{HANDLE, LPARAM, WPARAM};
use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows_sys::Win32::Security::{
    CreateRestrictedToken, GetTokenInformation, ImpersonateLoggedOnUser, LOGON32_LOGON_INTERACTIVE,
    LOGON32_PROVIDER_DEFAULT, LogonUserW, PSID, SID_AND_ATTRIBUTES, TOKEN_ALL_ACCESS, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
};

use super::acl::{self, Descriptor};
use super::{pipe, session, wide};

type Outcome = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// A token without this user and without the administrators (who may read the data folder, and
/// whom the tests may run as): any grant to them is void for it.
fn without_this_user() -> io::Result<OwnedHandle> {
    let (mut own, mut restricted): (HANDLE, HANDLE) = (null_mut(), null_mut());
    let mut buffer = [0_u64; 32];
    let mut used = 0;
    let mut administrators: PSID = null_mut();
    // SAFETY: every pointer is to a live local; each handle is owned once it was received. The
    // memory of the administrators' SID is left to the end of the test.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &raw mut own) == 0 {
            return Err(io::Error::last_os_error());
        }
        let own = OwnedHandle::from_raw_handle(own);
        let size = u32::try_from(size_of_val(&buffer)).unwrap_or(0);
        let into = buffer.as_mut_ptr().cast();
        if GetTokenInformation(own.as_raw_handle(), TokenUser, into, size, &raw mut used) == 0 {
            return Err(io::Error::last_os_error());
        }
        let text = wide("S-1-5-32-544");
        if ConvertStringSidToSidW(text.as_ptr(), &raw mut administrators) == 0 {
            return Err(io::Error::last_os_error());
        }
        let user = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let void = [user, administrators].map(|sid| SID_AND_ATTRIBUTES {
            Sid: sid,
            Attributes: 0,
        });
        let made = CreateRestrictedToken(
            own.as_raw_handle(),
            0,
            2,
            void.as_ptr(),
            0,
            null(),
            0,
            null(),
            &raw mut restricted,
        );
        if made == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(restricted))
    }
}

/// The second account, signed in.
fn other_user() -> io::Result<OwnedHandle> {
    let var = |name| std::env::var(name).map_err(io::Error::other);
    let mut token: HANDLE = null_mut();
    // SAFETY: the strings are zero-terminated and `token` receives a handle that is then owned.
    unsafe {
        let signed_in = LogonUserW(
            wide(var("OT_TEST_OTHER_USER")?).as_ptr(),
            wide(".").as_ptr(),
            wide(var("OT_TEST_OTHER_PASSWORD")?).as_ptr(),
            LOGON32_LOGON_INTERACTIVE,
            LOGON32_PROVIDER_DEFAULT,
            &raw mut token,
        );
        if signed_in == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(token))
    }
}

/// Run `act` on a thread that acts as `who`.
async fn acting_as<T: Send + 'static>(
    who: OwnedHandle,
    act: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    let (send, receive) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        // SAFETY: the token is open. The thread ends after this, and what it acts as with it.
        let acts = if unsafe { ImpersonateLoggedOnUser(who.as_raw_handle()) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(act())
        };
        let _ = send.send(acts);
    });
    receive.await.map_err(io::Error::other)?
}

fn open_pipe(socket: &Path) -> io::Result<()> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(pipe::name(socket))
        .map(drop)
}

/// `who` reaches neither the pipe nor what is in the data folder, and both work for this user.
async fn is_kept_out(who: fn() -> io::Result<OwnedHandle>) -> Outcome {
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("data");
    acl::create_private_dir(&data)?;
    let secret = data.join("otd.db");
    std::fs::write(&secret, "plans")?;
    let (socket, open) = (data.join("otd.sock"), data.join("open.sock"));
    let _private = pipe::Listener::bind(&socket)?;
    // One that lets everyone in: `who` can open it, so it is the list that refuses above.
    let _open = pipe::Listener::with_access(&open, Descriptor::from_text("D:P(A;;FA;;;WD)")?)?;

    let (path, control, file) = (socket.clone(), open.clone(), secret.clone());
    let (private, control, file) = acting_as(who()?, move || {
        (
            open_pipe(&path),
            open_pipe(&control),
            std::fs::read_to_string(file),
        )
    })
    .await?;
    control?;
    let refused = |outcome: io::Error| outcome.kind() == io::ErrorKind::PermissionDenied;
    assert!(private.is_err_and(refused), "the pipe let another user in");
    assert!(
        file.is_err_and(refused),
        "the data folder let another user in"
    );

    open_pipe(&socket)?;
    assert_eq!(std::fs::read_to_string(&secret)?, "plans");
    Ok(())
}

#[tokio::test]
async fn a_token_without_this_user_is_kept_out() -> Outcome {
    is_kept_out(without_this_user).await
}

#[tokio::test]
#[ignore = "needs a second account: OT_TEST_OTHER_USER and OT_TEST_OTHER_PASSWORD"]
async fn another_user_is_kept_out() -> Outcome {
    is_kept_out(other_user).await
}

#[tokio::test]
#[ignore = "needs a second account: OT_TEST_OTHER_USER and OT_TEST_OTHER_PASSWORD"]
async fn a_pipe_another_user_made_first_is_not_trusted() -> Outcome {
    let dir = tempfile::tempdir()?;
    let socket = dir.path().join("otd.sock");
    let path = socket.clone();
    let runtime = tokio::runtime::Handle::current();
    let _theirs = acting_as(other_user()?, move || {
        let _runtime = runtime.enter();
        pipe::Listener::with_access(&path, Descriptor::from_text("D:P(A;;FA;;;WD)")?)
    })
    .await??;
    let connected = pipe::connect(&socket).await;
    assert!(
        connected
            .as_ref()
            .is_err_and(|err| err.kind() == io::ErrorKind::PermissionDenied),
        "{connected:?}"
    );
    let bound = pipe::Listener::bind(&socket);
    assert!(
        bound
            .as_ref()
            .is_err_and(|err| err.kind() == io::ErrorKind::AddrInUse),
        "{bound:?}"
    );
    Ok(())
}

#[tokio::test]
async fn clients_are_served_one_after_another_and_at_once() -> Outcome {
    let dir = tempfile::tempdir()?;
    let socket = dir.path().join("otd.sock");
    assert!(!pipe::is_served(&socket)?);
    let missing = pipe::connect(&socket).await;
    assert!(missing.is_err_and(|err| err.kind() == io::ErrorKind::NotFound));

    let mut listener = pipe::Listener::bind(&socket)?;
    assert!(pipe::is_served(&socket)?);
    let server = tokio::spawn(async move {
        loop {
            let Ok(mut client) = listener.accept().await else {
                continue;
            };
            tokio::spawn(async move {
                let mut word = [0; 4];
                client.read_exact(&mut word).await?;
                client.write_all(&word).await
            });
        }
    });
    let clients: Vec<_> = (0..40_u32)
        .map(|n| {
            let socket = socket.clone();
            tokio::spawn(async move {
                let mut pipe = pipe::connect(&socket).await?;
                pipe.write_all(&n.to_le_bytes()).await?;
                let mut word = [0; 4];
                pipe.read_exact(&mut word).await?;
                io::Result::Ok(u32::from_le_bytes(word) == n)
            })
        })
        .collect();
    for client in clients {
        assert!(client.await??);
    }
    server.abort();
    let _ = server.await;
    assert!(!pipe::is_served(&socket)?, "the pipe goes with its server");
    Ok(())
}

#[tokio::test]
async fn a_served_pipe_is_not_taken_over() -> Outcome {
    let dir = tempfile::tempdir()?;
    let socket = dir.path().join("otd.sock");
    let first = pipe::Listener::bind(&socket)?;
    let second = pipe::Listener::bind(&socket);
    assert!(
        second
            .as_ref()
            .is_err_and(|err| err.kind() == io::ErrorKind::AddrInUse),
        "{second:?}"
    );
    drop(first);
    pipe::Listener::bind(&socket)?;
    Ok(())
}

#[tokio::test]
async fn the_pipe_grants_this_user_alone() -> Outcome {
    let dir = tempfile::tempdir()?;
    let socket = dir.path().join("otd.sock");
    let _listener = pipe::Listener::bind(&socket)?;
    let user = acl::current_user()?;
    let client = pipe::connect(&socket).await?;
    let access = acl::object_access(client.as_handle())?;
    assert_eq!(access.owner, user);
    assert_eq!(access.granted, [user]);
    Ok(())
}

#[test]
fn a_pipe_is_named_by_its_path_whatever_the_case() {
    let name = |path: &str| pipe::name(&PathBuf::from(path));
    assert_eq!(
        name(r"C:\Users\Me\otd.sock"),
        name(r"c:\users\me\x\..\OTD.sock")
    );
    assert_eq!(
        name(r"C:\Users\Me\otd.sock"),
        name(r"\\?\C:\Users\Me\otd.sock")
    );
    assert_ne!(name(r"C:\a\otd.sock"), name(r"C:\b\otd.sock"));
}

#[test]
fn a_folder_open_to_others_is_seen_and_made_private() -> Outcome {
    let dir = tempfile::tempdir()?;
    let made = dir.path().join("a").join("b");
    acl::create_private_dir(&made)?;
    let private = acl::FolderAccess {
        others: Vec::new(),
        protected: true,
    };
    assert_eq!(acl::folder_access(&made)?, private);
    assert_eq!(acl::folder_access(&dir.path().join("a"))?, private);
    // Again, on one that is there.
    acl::create_private_dir(&made)?;

    let shared = dir.path().join("shared");
    std::fs::create_dir(&shared)?;
    let granted = std::process::Command::new("icacls")
        .arg(&shared)
        .args(["/grant", "*S-1-1-0:(OI)(CI)R"])
        .output()?;
    assert!(granted.status.success(), "{granted:?}");
    let open = acl::folder_access(&shared)?;
    assert!(open.others.contains(&"S-1-1-0".to_owned()), "{open:?}");
    acl::make_private(&shared)?;
    assert_eq!(acl::folder_access(&shared)?, private);
    Ok(())
}

#[tokio::test]
async fn a_program_asked_to_close_hears_it() -> Outcome {
    let mut ending = session::ending()?;
    let mut window = null_mut();
    loop {
        let class = wide(session::WINDOW_CLASS);
        let mut process = 0;
        // SAFETY: the class name is zero-terminated, and `process` is a live local.
        unsafe {
            window = FindWindowExW(null_mut(), window, class.as_ptr(), null());
            assert!(!window.is_null(), "there is no window of this process");
            GetWindowThreadProcessId(window, &raw mut process);
        }
        if process == std::process::id() {
            break;
        }
    }
    // SAFETY: a message with no pointers in it.
    unsafe { PostMessageW(window, WM_CLOSE, WPARAM::default(), LPARAM::default()) };
    let why = tokio::time::timeout(std::time::Duration::from_secs(30), ending.recv()).await?;
    assert_eq!(why, Some("asked to close"));
    Ok(())
}

#[test]
fn a_files_names_are_counted() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (one, two) = (dir.path().join("one"), dir.path().join("two"));
    std::fs::write(&one, "x")?;
    let alone = super::links::of(&one).expect("readable");
    assert_eq!(alone.1, 1);
    std::fs::hard_link(&one, &two)?;
    assert_eq!(super::links::of(&two), Some((alone.0, 2)));
    Ok(())
}
