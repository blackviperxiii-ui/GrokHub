//! A USB serial port at 115200 baud, 8N1, with short read timeouts.
//!
//! Opening one can pull the board's reset line, which ends a running print on
//! older 8-bit boards. Callers open it only on a person's say.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

/// A serial line to a printer. Tests use one that answers from a script.
pub(super) trait Port: Read + Write {}
impl<T: Read + Write> Port for T {}

#[cfg(unix)]
pub(super) fn open(path: &Path) -> io::Result<File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};

    if !std::fs::metadata(path)?.file_type().is_char_device() {
        return Err(io::Error::other("that is not a serial port"));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
        .open(path)?;
    let fd = file.as_raw_fd();
    let ok = |code: libc::c_int| {
        if code == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    };
    // SAFETY: `fd` is open for as long as `file` is, and `tio` is a plain C
    // struct that `tcgetattr` fills before anything reads it.
    unsafe {
        let mut tio: libc::termios = std::mem::zeroed();
        ok(libc::tcgetattr(fd, &mut tio))?;
        libc::cfmakeraw(&mut tio);
        ok(libc::cfsetspeed(&mut tio, libc::B115200))?;
        tio.c_cflag |= libc::CLOCAL | libc::CREAD;
        // Keep the reset line where it is when the port closes.
        tio.c_cflag &= !libc::HUPCL;
        // A read gives up after a tenth of a second with nothing.
        tio.c_cc[libc::VMIN] = 0;
        tio.c_cc[libc::VTIME] = 1;
        ok(libc::tcsetattr(fd, libc::TCSANOW, &tio))?;
        // Reads follow VTIME only once the port is no longer non-blocking.
        let flags = libc::fcntl(fd, libc::F_GETFL);
        ok(libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK))?;
    }
    Ok(file)
}

#[cfg(windows)]
pub(super) fn open(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Devices::Communication::{
        GetCommState, SetCommState, SetCommTimeouts, COMMTIMEOUTS, DCB, NOPARITY, ONESTOPBIT,
    };

    let name = path.to_string_lossy().to_ascii_uppercase();
    let number = name.trim_start_matches(r"\\.\").strip_prefix("COM");
    if !number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
        return Err(io::Error::other("that is not a serial port"));
    }
    let full = format!(r"\\.\COM{}", number.unwrap_or_default());
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        // Windows opens a port only for one program at a time.
        .share_mode(0)
        .open(full)?;
    let handle = file.as_raw_handle() as _;
    let ok = |code: i32| {
        if code != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    };
    // SAFETY: `handle` is open for as long as `file` is, and both structs are
    // plain C data.
    unsafe {
        let mut dcb: DCB = std::mem::zeroed();
        dcb.DCBlength = std::mem::size_of::<DCB>() as u32;
        ok(GetCommState(handle, &mut dcb))?;
        dcb.BaudRate = 115_200;
        dcb.ByteSize = 8;
        dcb.Parity = NOPARITY;
        dcb.StopBits = ONESTOPBIT;
        // Only fBinary: no flow control, and DTR and RTS stay low so the
        // board is not reset.
        dcb._bitfield = 1;
        ok(SetCommState(handle, &dcb))?;
        let timeouts = COMMTIMEOUTS {
            ReadIntervalTimeout: u32::MAX,
            ReadTotalTimeoutMultiplier: u32::MAX,
            ReadTotalTimeoutConstant: 100,
            WriteTotalTimeoutMultiplier: 0,
            WriteTotalTimeoutConstant: 2_000,
        };
        ok(SetCommTimeouts(handle, &timeouts))?;
    }
    Ok(file)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn open(_path: &Path) -> io::Result<File> {
    Err(io::Error::other("USB printers are not supported here"))
}
