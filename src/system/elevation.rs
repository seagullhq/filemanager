//! Detects whether the process is elevated and starts a program elevated
//! through the "runas" verb, which shows the Windows consent prompt.
//!
//! Nothing here starts an elevated process by itself. Callers decide when to
//! ask, and the prompt is always shown by Windows.

use std::iter::repeat_n;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use anyhow::{Result, bail};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, WAIT_FAILED};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};

/// Windows error code for a cancelled prompt (ERROR_CANCELLED).
const ERROR_CANCELLED: u32 = 1223;

/// Windows error code for access denied (ERROR_ACCESS_DENIED).
const ERROR_ACCESS_DENIED: i32 = 5;

/// Command-line flag that tells this program to run the job in a JSON file.
pub const ELEVATED_JOB_FLAG: &str = "--elevated-job";

/// True when the process token is elevated (run as administrator).
pub fn is_elevated() -> bool {
    let mut token: HANDLE = null_mut();
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if opened == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut size = std::mem::size_of::<TOKEN_ELEVATION>() as u32;
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            size,
            &mut size,
        )
    };
    unsafe { CloseHandle(token) };
    read != 0 && elevation.TokenIsElevated != 0
}

/// True when `error` or any error it wraps is an access-denied failure: an
/// `io::Error` of kind `PermissionDenied`, or one with Win32 error 5.
pub fn is_access_denied(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io_error| {
                io_error.kind() == std::io::ErrorKind::PermissionDenied
                    || io_error.raw_os_error() == Some(ERROR_ACCESS_DENIED)
            })
    })
}

/// Starts `program` with `arguments` elevated, in `directory` if given.
///
/// Windows shows the consent prompt. Declining it gives an error. The program
/// must be an existing file. The arguments are quoted for the command line, so
/// each one is passed as one argument. The process runs on its own; this
/// function does not wait for it.
pub fn run_elevated(program: &Path, arguments: &[&str], directory: Option<&Path>) -> Result<()> {
    let process = start_elevated(program, &join_arguments(arguments), directory)?;
    if !process.is_null() {
        unsafe { CloseHandle(process) };
    }
    Ok(())
}

/// Starts `program` with `arguments` elevated and waits until it exits.
/// Returns the exit code of the elevated process.
pub fn run_elevated_and_wait(
    program: &Path,
    arguments: &[String],
    directory: Option<&Path>,
) -> Result<u32> {
    let borrowed: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let process = start_elevated(program, &join_arguments(&borrowed), directory)?;
    if process.is_null() {
        bail!("Windows did not return a handle for the elevated process");
    }
    let waited = unsafe { WaitForSingleObject(process, INFINITE) };
    let wait_error = if waited == WAIT_FAILED {
        Some(unsafe { GetLastError() })
    } else {
        None
    };
    let mut code: u32 = 0;
    let read = if wait_error.is_none() {
        unsafe { GetExitCodeProcess(process, &mut code) }
    } else {
        0
    };
    let read_error = if read == 0 {
        Some(unsafe { GetLastError() })
    } else {
        None
    };
    unsafe { CloseHandle(process) };
    if let Some(code) = wait_error {
        bail!(
            "cannot wait for the elevated {}: Windows error {code}",
            program.display()
        );
    }
    if let Some(code) = read_error {
        bail!(
            "cannot read the exit code of the elevated {}: Windows error {code}",
            program.display()
        );
    }
    Ok(code)
}

/// Runs the JSON job file `job_file` in this same executable, elevated, and
/// returns its exit code. The app must handle `ELEVATED_JOB_FLAG` at startup.
pub fn run_current_exe_elevated_job(job_file: &Path) -> Result<u32> {
    let program = std::env::current_exe()?;
    let arguments = elevated_job_arguments(job_file);
    run_elevated_and_wait(&program, &arguments, None)
}

/// Command-line arguments that make this program run the job in `job_file`.
pub fn elevated_job_arguments(job_file: &Path) -> Vec<String> {
    vec![
        ELEVATED_JOB_FLAG.to_string(),
        job_file.to_string_lossy().into_owned(),
    ]
}

/// Reads the job file path from the arguments after `ELEVATED_JOB_FLAG`, if the
/// flag is present.
pub fn elevated_job_path<I>(arguments: I) -> Option<PathBuf>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = arguments.into_iter();
    while let Some(argument) = iter.next() {
        if argument == ELEVATED_JOB_FLAG {
            return iter.next().map(PathBuf::from);
        }
    }
    None
}

/// Starts the program through ShellExecuteExW with the "runas" verb and returns
/// its process handle (null if Windows gives none). The caller closes it.
fn start_elevated(program: &Path, parameters: &str, directory: Option<&Path>) -> Result<HANDLE> {
    if !program.is_file() {
        bail!("{} is not a file", program.display());
    }
    let verb = wide("runas");
    let file = wide(&program.to_string_lossy());
    let parameters = wide(parameters);
    let folder = directory.map(|path| wide(&path.to_string_lossy()));

    // The structure is all integers and pointers, so zero is a valid start.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = if parameters.len() <= 1 {
        null_mut()
    } else {
        parameters.as_ptr()
    };
    info.lpDirectory = folder.as_ref().map_or(null_mut(), |f| f.as_ptr());
    // SW_SHOWNORMAL
    info.nShow = 1;

    let started = unsafe { ShellExecuteExW(&mut info) };
    if started == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_CANCELLED {
            bail!("the elevation prompt was declined");
        }
        bail!(
            "cannot start {} elevated: Windows error {code}",
            program.display()
        );
    }
    Ok(info.hProcess)
}

/// Joins arguments into one quoted command line.
fn join_arguments(arguments: &[&str]) -> String {
    arguments
        .iter()
        .map(|argument| quote_argument(argument))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Quotes one argument for a Windows command line, using the rules of the C
/// runtime: spaces, tabs and quotes are escaped, and backslashes before a quote
/// are doubled.
pub fn quote_argument(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '"']) {
        return argument.to_string();
    }
    let mut quoted = String::from("\"");
    let mut backslashes = 0usize;
    for character in argument.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                quoted.extend(repeat_n('\\', backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            _ => {
                quoted.extend(repeat_n('\\', backslashes));
                quoted.push(character);
                backslashes = 0;
            }
        }
    }
    quoted.extend(repeat_n('\\', backslashes * 2));
    quoted.push('"');
    quoted
}

/// A zero-terminated UTF-16 string for the Windows API.
fn wide(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};

    #[test]
    fn plain_arguments_are_not_quoted() {
        assert_eq!(quote_argument("abc"), "abc");
        assert_eq!(quote_argument(r"C:\plain\path"), r"C:\plain\path");
    }

    #[test]
    fn arguments_with_spaces_are_quoted() {
        assert_eq!(quote_argument("a b"), "\"a b\"");
        assert_eq!(quote_argument(""), "\"\"");
    }

    #[test]
    fn quotes_and_trailing_backslashes_are_escaped() {
        assert_eq!(quote_argument(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote_argument(r"dir with space\"), r#""dir with space\\""#);
    }

    #[test]
    fn the_current_process_has_a_definite_answer() {
        // Reading the token must not fail or prompt; the value depends on the run.
        let _ = is_elevated();
    }

    #[test]
    fn permission_denied_is_access_denied() {
        let error = anyhow::Error::from(Error::from(ErrorKind::PermissionDenied));
        assert!(is_access_denied(&error));
    }

    #[test]
    fn win32_error_5_is_access_denied() {
        let error = anyhow::Error::from(Error::from_raw_os_error(ERROR_ACCESS_DENIED));
        assert!(is_access_denied(&error));
    }

    #[test]
    fn wrapped_access_denied_is_detected() {
        let error = anyhow::Error::from(Error::from(ErrorKind::PermissionDenied))
            .context("cannot copy report.txt");
        assert!(is_access_denied(&error));
    }

    #[test]
    fn other_errors_are_not_access_denied() {
        let not_found = anyhow::Error::from(Error::from(ErrorKind::NotFound));
        assert!(!is_access_denied(&not_found));
        let other_code = anyhow::Error::from(Error::from_raw_os_error(2));
        assert!(!is_access_denied(&other_code));
        let plain = anyhow::anyhow!("disk full");
        assert!(!is_access_denied(&plain));
    }

    #[test]
    fn elevated_job_arguments_round_trip() {
        let job = Path::new(r"C:\Temp\job one.json");
        let arguments = elevated_job_arguments(job);
        assert_eq!(arguments[0], ELEVATED_JOB_FLAG);
        assert_eq!(elevated_job_path(arguments), Some(PathBuf::from(job)));
        assert_eq!(elevated_job_path(vec!["--other".to_string()]), None);
    }
}
