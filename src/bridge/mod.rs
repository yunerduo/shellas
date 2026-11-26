//! The bastion-host bridges: programs named after Xshell, PuTTY, SecureCRT
//! and SecureNetTerm that a bastion host (堡垒机) launches the way it launches
//! the real client. They read the arguments that client would have received,
//! turn them into one `ssh://` link and start ShellAs with it.
//!
//! ## What each client is called with
//!
//! | Client | Launch | Certainty |
//! | --- | --- | --- |
//! | Xshell | `Xshell.exe -url ssh://[user[:password]@]host[:port] [-newtab 名称]` | documented, and what ShellAs already reads |
//! | PuTTY | `putty.exe [-ssh] [-l user] [-P port] [-pw password] [user@]host` | PuTTY manual §3.8 |
//! | SecureCRT | `SecureCRT.exe [/T] [/N 名称] /SSH2 [/L user] [/PASSWORD pass] [/P port] host[:port]` | SecureCRT command-line table |
//! | SecureNetTerm | unknown | guessed from the arguments actually received |
//!
//! Bastion hosts found in the field (Sangfor OSM, Huawei CBH, Tencent
//! BHLoader) all take the path of the client to launch from their own
//! settings, so the bridge is installed beside ShellAs and that path is
//! pointed at one of these names; nothing in a client's install folder is
//! replaced.
//!
//! ## Log
//!
//! Every launch appends one line to `bridge.log` in ShellAs's data directory:
//! the program name, the arguments with passwords replaced by `***`, and the
//! link that came of them or why there was none. This is how a rule for a
//! client that documents nothing (SecureNetTerm) gets written: ask the user
//! to trigger it once, then read the line.
//!
//! ## Secrets and the security boundary
//!
//! The password or one-time code a bastion passes is handed to ShellAs in the
//! link, which keeps it in memory for that connection and never writes it to
//! the database or the keychain unless the user saves the host. The bridge
//! itself never writes it anywhere: it is not in the log, and the line it
//! writes shows `***` in its place. It is still visible to anything on the
//! machine that can read the process command lines of the bastion and the
//! bridge, which is exactly as much as the real client exposes; the bridge
//! adds no further copy.
//!
//! Only `ssh://` links are opened. `telnet://` (PuTTY `-telnet`, some
//! SecureNetTerm sessions) has no link form in ShellAs yet, so the bridge
//! refuses it and says why instead of opening the wrong thing.

mod install;
mod integration;

pub use install::{
    BridgeClient, BridgePaths, BridgeStatus, FOLDER, POINTER_FILE, bridge_status, install_bridge,
    remove_bridge,
};
pub use integration::BridgeIntegration;

use std::path::{Path, PathBuf};
use std::process::Command;

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use url::Url;

use crate::host::standard_url;
use crate::i18n::t;

/// The port a link names when neither the bastion nor the client gives one.
const SSH_PORT: u16 = 22;
/// Where the bridge records what it received, in ShellAs's data directory.
const LOG_FILE: &str = "bridge.log";
/// `bridge.log` is renamed to `bridge.log.1` past this size, so a machine
/// that launches it every day does not grow the file without end.
const LOG_LIMIT: u64 = 1024 * 1024;
/// Names ShellAs's own executable when it is not beside the bridge or on
/// `PATH`.
const SHELLAS_ENV: &str = "SHELLAS_EXE";

/// The client whose arguments these are, told apart by the name the bridge
/// was started under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Xshell,
    Putty,
    SecureCrt,
    SecureNetTerm,
}

impl Dialect {
    /// The dialect a program name means, if it says; `SecureCRT.exe` and
    /// `securecrt` alike.
    pub fn from_program(program: &str) -> Option<Self> {
        let name = program.to_ascii_lowercase();
        let name = name.strip_suffix(".exe").unwrap_or(&name);
        if name.contains("xshell") {
            Some(Dialect::Xshell)
        } else if name.contains("putty") {
            Some(Dialect::Putty)
        } else if name.contains("securecrt") {
            Some(Dialect::SecureCrt)
        } else if name.contains("securenetterm") || name == "netterm" {
            Some(Dialect::SecureNetTerm)
        } else {
            None
        }
    }

    /// The dialect the arguments themselves point at, for a bridge started
    /// under a name that says nothing.
    pub fn sniff(args: &[String]) -> Option<Self> {
        for arg in args {
            let lower = arg.to_ascii_lowercase();
            if lower == "-url" || lower.starts_with("ssh://") {
                return Some(Dialect::Xshell);
            }
            if lower.starts_with("/ssh") {
                return Some(Dialect::SecureCrt);
            }
            if lower == "-ssh"
                || lower == "-telnet"
                || lower == "-pw"
                || lower.starts_with("telnet://")
            {
                return Some(Dialect::Putty);
            }
        }
        None
    }
}

/// What one launch comes to: the link ShellAs is opened with, and the tab's
/// name when the bastion gave one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub url: String,
    pub tab: Option<String>,
}

/// Why the arguments do not make a link. Worded for the log and the message
/// box, in the language the interface is set to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    NoArguments,
    NoHost,
    OnlySession(String),
    Telnet,
    Scheme(String),
}

impl Trouble {
    pub fn describe(&self) -> String {
        match self {
            Trouble::NoArguments => t!("bridge.trouble.no_arguments").to_string(),
            Trouble::NoHost => t!("bridge.trouble.no_host").to_string(),
            Trouble::OnlySession(name) => {
                t!("bridge.trouble.only_session", name = name).to_string()
            }
            Trouble::Telnet => t!("bridge.trouble.telnet").to_string(),
            Trouble::Scheme(scheme) => t!("bridge.trouble.scheme", scheme = scheme).to_string(),
        }
    }
}

/// Read the arguments the client would have received.
pub fn parse(dialect: Dialect, args: &[String]) -> Result<Launch, Trouble> {
    if args.is_empty() {
        return Err(Trouble::NoArguments);
    }
    match dialect {
        Dialect::Xshell => xshell(args),
        Dialect::Putty => putty(args),
        Dialect::SecureCrt => secure_crt(args),
        Dialect::SecureNetTerm => secure_net_term(args),
    }
}

/// Xshell: `-url ssh://…`, `-newtab 名称`, and options ShellAs already
/// ignores.
fn xshell(args: &[String]) -> Result<Launch, Trouble> {
    let mut url = None;
    let mut tab = None;
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        let lower = arg.to_ascii_lowercase();
        if lower == "-url" {
            url = url.or_else(|| args.next().cloned());
        } else if lower == "-newtab" {
            if let Some(next) = args.peek()
                && !next.starts_with('-')
                && !next.contains("://")
            {
                tab = tab.or_else(|| args.next().and_then(|name| tab_name(name)));
            }
        } else if url.is_none() && arg.contains("://") && !lower.starts_with('-') {
            url = Some(arg.clone());
        }
    }
    let url = check_ssh(url.ok_or(Trouble::NoHost)?)?;
    Ok(Launch { url, tab })
}

/// PuTTY: `[user@]host` with `-l`, `-P` and `-pw`, and `telnet://host:port/`
/// in place of a host. Only options known to take a value consume the next
/// argument; anything else starting with `-` is passed over, its text kept
/// for the log.
fn putty(args: &[String]) -> Result<Launch, Trouble> {
    const WITH_VALUE: &[&str] = &[
        "-l",
        "-p",
        "-pw",
        "-i",
        "-load",
        "-m",
        "-hostkey",
        "-loghost",
        "-sercfg",
        "-nc",
        "-proxycmd",
        "-l",
        "-r",
        "-d",
        "-sessionlog",
        "-sshlog",
        "-sshrawlog",
    ];
    let mut user = None;
    let mut port = None;
    let mut password = None;
    let mut telnet = false;
    let mut host = None;
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        let lower = arg.to_ascii_lowercase();
        match lower.as_str() {
            "-ssh" => telnet = false,
            "-telnet" => telnet = true,
            "-rlogin" | "-raw" | "-serial" => telnet = false,
            "-l" => user = args.next().cloned(),
            "-p" => port = args.next().and_then(|port| port.parse().ok()),
            "-pw" => password = args.next().cloned(),
            _ if WITH_VALUE.contains(&lower.as_str()) => {
                let _ = args.next();
            }
            _ if lower.starts_with('-') => {}
            _ => {
                if arg.contains("://") {
                    let parsed = Url::parse(&standard_url(arg)).map_err(|_| Trouble::NoHost)?;
                    match parsed.scheme() {
                        "ssh" => {}
                        "telnet" => return Err(Trouble::Telnet),
                        scheme => return Err(Trouble::Scheme(scheme.to_owned())),
                    }
                    host = host.or_else(|| parsed.host_str().map(str::to_owned));
                    port = port.or_else(|| parsed.port());
                    user = user
                        .or_else(|| Some(parsed.username().to_owned()).filter(|u| !u.is_empty()));
                    password = password.or_else(|| parsed.password().map(str::to_owned));
                } else {
                    let (at_user, at_host) = split_user(arg);
                    user = user.or(at_user);
                    host = host.or(Some(at_host));
                }
            }
        }
    }
    let host = host.ok_or(Trouble::NoHost)?;
    if telnet {
        return Err(Trouble::Telnet);
    }
    Ok(Launch {
        url: ssh_url(
            user.as_deref().unwrap_or_default(),
            password.as_deref(),
            &host,
            port.unwrap_or(SSH_PORT),
        ),
        tab: None,
    })
}

/// SecureCRT: `/SSH2 /L user /PASSWORD pass /P port host`, with `/T` and
/// `/N 名称` for the tab. Options are `/name value`; the host is the last
/// argument not starting with `/`.
fn secure_crt(args: &[String]) -> Result<Launch, Trouble> {
    let mut user = None;
    let mut password = None;
    let mut port = None;
    let mut tab = None;
    let mut telnet = false;
    let mut host = None;
    let mut session = None;
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        let lower = arg.to_ascii_lowercase();
        match lower.as_str() {
            "/ssh1" | "/ssh2" => telnet = false,
            "/telnet" => telnet = true,
            "/rlogin" => return Err(Trouble::Scheme("rlogin".to_owned())),
            "/l" => user = args.next().cloned(),
            "/password" | "/pass" => password = args.next().cloned(),
            // Names the authentication this session prefers; the password,
            // if any, comes in `/PASSWORD`.
            "/auth" => {
                let _ = args.next();
            }
            "/p" => port = args.next().and_then(|port| port.parse().ok()),
            "/n" | "/titlebar" => tab = args.next().and_then(|name| tab_name(name)),
            "/s" => session = args.next().cloned(),
            "/i" | "/c" | "/m" | "/local" | "/remote" | "/f" | "/z" | "/t" => {
                if matches!(
                    lower.as_str(),
                    "/i" | "/c" | "/m" | "/local" | "/remote" | "/f" | "/z"
                ) {
                    let _ = args.next();
                }
            }
            _ if lower.starts_with('/') => {}
            _ if arg.contains("://") => {
                let parsed = Url::parse(&standard_url(arg)).map_err(|_| Trouble::NoHost)?;
                match parsed.scheme() {
                    "ssh" => {}
                    "telnet" => return Err(Trouble::Telnet),
                    scheme => return Err(Trouble::Scheme(scheme.to_owned())),
                }
                host = host.or_else(|| parsed.host_str().map(str::to_owned));
                port = port.or_else(|| parsed.port());
                user =
                    user.or_else(|| Some(parsed.username().to_owned()).filter(|u| !u.is_empty()));
                password = password.or_else(|| parsed.password().map(str::to_owned));
            }
            _ => {
                let (at_user, at_host) = split_user(arg);
                user = user.or(at_user);
                // SecureCRT also takes `host:port`.
                if let Some((name, at_port)) = host_port(&at_host) {
                    host = host.or(Some(name));
                    port = port.or(at_port);
                } else {
                    host = host.or(Some(at_host));
                }
            }
        }
    }
    if telnet {
        return Err(Trouble::Telnet);
    }
    let Some(host) = host else {
        return match session {
            Some(name) => Err(Trouble::OnlySession(name)),
            None => Err(Trouble::NoHost),
        };
    };
    Ok(Launch {
        url: ssh_url(
            user.as_deref().unwrap_or_default(),
            password.as_deref(),
            &host,
            port.unwrap_or(SSH_PORT),
        ),
        tab,
    })
}

/// SecureNetTerm: no public documentation of its command line was found, so
/// this reads what the usual shapes would be — `-host`/`/host=`, a bare
/// host, `-p`/`/port=` or a bare port — and the log is what a real launch is
/// checked against before a rule is trusted.
fn secure_net_term(args: &[String]) -> Result<Launch, Trouble> {
    let mut user = None;
    let mut password = None;
    let mut port = None;
    let mut host = None;
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        let lower = arg.to_ascii_lowercase();
        if lower == "-host" || lower == "/host" {
            host = args.next().cloned();
        } else if lower.starts_with("/host=") || lower.starts_with("-host=") {
            host = Some(arg["-host=".len()..].to_owned());
        } else if lower == "-p" || lower == "/p" || lower == "/port" {
            port = args.next().and_then(|port| port.parse().ok());
        } else if lower.starts_with("/port=") || lower.starts_with("-port=") {
            port = lower
                .split_once('=')
                .and_then(|(_, port)| port.parse().ok());
        } else if lower == "-u" || lower == "/u" || lower == "/user" {
            user = args.next().cloned();
        } else if lower.starts_with("/user=") || lower.starts_with("-user=") {
            user = Some(arg["-user=".len()..].to_owned());
        } else if lower == "-pw" || lower == "/pw" || lower == "/password" {
            password = args.next().cloned();
        } else if lower.starts_with("/password=") || lower.starts_with("-password=") {
            password = Some(arg["-password=".len()..].to_owned());
        } else if !lower.starts_with(['-', '/']) {
            match &host {
                None => host = Some(arg.clone()),
                Some(_) if port.is_none() => port = arg.parse().ok(),
                Some(_) => {}
            }
        }
    }
    let host = host.ok_or(Trouble::NoHost)?;
    Ok(Launch {
        url: ssh_url(
            user.as_deref().unwrap_or_default(),
            password.as_deref(),
            &host,
            port.unwrap_or(SSH_PORT),
        ),
        tab: None,
    })
}

/// Only an `ssh://` link is opened; anything else is refused with its scheme
/// so the log says what the bastion actually sent.
fn check_ssh(url: String) -> Result<String, Trouble> {
    let parsed = Url::parse(&standard_url(&url)).map_err(|_| Trouble::NoHost)?;
    match parsed.scheme() {
        "ssh" => Ok(url),
        "telnet" => Err(Trouble::Telnet),
        scheme => Err(Trouble::Scheme(scheme.to_owned())),
    }
}

/// `user@host` as the clients take it, split at the last `@` so a bastion's
/// token may itself hold one.
fn split_user(arg: &str) -> (Option<String>, String) {
    match arg.rsplit_once('@') {
        Some((user, host)) if !user.is_empty() => (Some(user.to_owned()), host.to_owned()),
        _ => (None, arg.to_owned()),
    }
}

/// `host:port`, unless the colons are IPv6's.
fn host_port(arg: &str) -> Option<(String, Option<u16>)> {
    if arg.starts_with('[') || arg.matches(':').count() != 1 {
        return None;
    }
    let (host, port) = arg.rsplit_once(':')?;
    let port = port.parse().ok()?;
    Some((host.to_owned(), Some(port)))
}

fn tab_name(name: &str) -> Option<String> {
    let name = name.trim().trim_matches('"').trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// What ends the user name and password inside the URL's authority.
const USER_INFO: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b':')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

/// `ssh://user[:password]@host:port`, with the fields the clients pass
/// encoded so the `@`, `:` and `/` a bastion puts in a token survive.
fn ssh_url(user: &str, password: Option<&str>, host: &str, port: u16) -> String {
    let mut url = String::from("ssh://");
    // No user name: ShellAs says so itself, better than an empty `@`.
    if !user.is_empty() {
        url.push_str(&utf8_percent_encode(user, USER_INFO).to_string());
        if let Some(password) = password {
            url.push(':');
            url.push_str(&utf8_percent_encode(password, USER_INFO).to_string());
        }
        url.push('@');
    }
    if host.contains(':') && !host.starts_with('[') {
        url.push('[');
        url.push_str(host);
        url.push(']');
    } else {
        url.push_str(host);
    }
    url.push(':');
    url.push_str(&port.to_string());
    url
}

/// The arguments with passwords replaced, for the log. A password passed
/// after `-pw`, `/PASSWORD` or `/AUTH` is hidden; one inside a link is
/// replaced by `***`.
pub fn redacted_arguments(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut hide_next = false;
    for arg in args {
        if hide_next {
            out.push("***".to_owned());
            hide_next = false;
            continue;
        }
        let lower = arg.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "-pw" | "-password" | "--password" | "/password" | "/pass" | "/auth" | "-auth"
        ) {
            out.push(arg.clone());
            hide_next = true;
        } else if let Some((name, _)) = lower.split_once("password=") {
            let name = &arg[..name.len() + "password=".len()];
            out.push(format!("{name}***"));
        } else {
            out.push(redact_link(arg));
        }
    }
    out
}

/// `arg` with any password in a link replaced by `***`; exactly the argument
/// when it holds no link.
fn redact_link(arg: &str) -> String {
    if !arg.contains("://") {
        return arg.to_owned();
    }
    match Url::parse(&standard_url(arg)) {
        Ok(mut url) => {
            if url.password().is_some() {
                let _ = url.set_password(Some("***"));
            }
            url.to_string()
        }
        // Where the password ends is unknown: never the text itself.
        Err(_) => "<unreadable link>".to_owned(),
    }
}

/// The line one launch writes: the time, the program, the dialect, the
/// arguments with secrets hidden, and what came of them.
pub fn log_line(
    program: &str,
    dialect: Dialect,
    args: &[String],
    outcome: &Result<Launch, Trouble>,
) -> String {
    let mut line = format!(
        "{} {program} {dialect:?} argv={:?}",
        chrono::Local::now().to_rfc3339(),
        redacted_arguments(args)
    );
    match outcome {
        Ok(launch) => {
            line.push_str(&format!(" -> {}", redact_link(&launch.url)));
            if let Some(tab) = &launch.tab {
                line.push_str(&format!(" tab={tab:?}"));
            }
        }
        Err(trouble) => line.push_str(&format!(" -> error: {}", trouble.describe())),
    }
    line
}

/// Append `line` to `bridge.log`, rotating a file that has grown past the
/// limit. A failure to log never stops the launch.
fn append_log(line: &str) {
    let dir = crate::app::data_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join(LOG_FILE);
    if std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() > LOG_LIMIT) {
        let _ = std::fs::rename(&path, dir.join(format!("{LOG_FILE}.1")));
    }
    use std::io::Write as _;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(file, "{line}");
    }
}

/// The name the bridge was started under: `xshell`, `putty`, `SecureCRT`…
fn program_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.file_stem()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "shellas-bridge".to_owned())
}

/// ShellAs to start: `SHELLAS_EXE`, else the one `shellas.txt` beside the
/// bridge names (a bridge deployed to the data directory keeps it there),
/// else beside the bridge (a portable copy or a release package keeps them
/// together), else on `PATH`.
fn shellas_executable() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(SHELLAS_ENV) {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let mut dirs = Vec::new();
    if let Some(root) = crate::app::portable_root() {
        dirs.push(root.to_path_buf());
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        if let Some(path) = install::pointer_in(dir) {
            return Some(path);
        }
        dirs.push(dir.to_path_buf());
        dirs.push(dir.join("bridge"));
        if let Some(parent) = dir.parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.into_iter().find_map(|dir| executable_in(&dir))
}

fn executable_in(dir: &Path) -> Option<PathBuf> {
    ["shellas.exe", "shellas"]
        .into_iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

/// Start ShellAs with the link. It hands the link to the running instance
/// when there is one, so the bridge does not wait for it.
fn start(exe: &Path, launch: &Launch) -> std::io::Result<()> {
    let mut command = Command::new(exe);
    command.arg("-url").arg(&launch.url);
    if let Some(tab) = &launch.tab {
        command.arg("-newtab").arg(tab);
    }
    // No console flash when a bastion starts this from its web page.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000);
    }
    command.spawn().map(|_| ())
}

/// Say why the bridge could not do its work: on stderr, and in a message box
/// on Windows, where a bastion launches it without a console to read.
fn report(message: &str) {
    eprintln!("{message}");
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let title = t!("bridge.message.title");
        let text: Vec<u16> = format!("{title}\r\n\r\n{message}\0")
            .encode_utf16()
            .collect();
        let caption: Vec<u16> = "ShellAs\0".encode_utf16().collect();
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                caption.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

/// Put the messages in the language the app's window is in, the way the
/// `shellas` command does: `t!` reads a compiled-in table and the saved
/// setting, so it needs no window and no GPUI context.
fn adopt_interface_language() {
    if let Ok(path) = crate::app::settings_path() {
        let (settings, _) = crate::settings::SettingsStore::load(path);
        crate::i18n::set_locale(settings.settings().language.resolved());
    }
}

/// Entry point of every bridge program: read the arguments as the client
/// they impersonate would, log them, and start ShellAs with the link.
pub fn main() -> i32 {
    adopt_interface_language();
    let program = program_name();
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let dialect = Dialect::from_program(&program)
        .or_else(|| Dialect::sniff(&args))
        .unwrap_or(Dialect::Xshell);
    let outcome = parse(dialect, &args);
    append_log(&log_line(&program, dialect, &args, &outcome));
    let launch = match outcome {
        Ok(launch) => launch,
        Err(trouble) => {
            report(&format!("{program}: {}", trouble.describe()));
            return 2;
        }
    };
    let Some(exe) = shellas_executable() else {
        report(&t!("bridge.shellas_missing"));
        return 3;
    };
    match start(&exe, &launch) {
        Ok(()) => 0,
        Err(error) => {
            report(&t!("bridge.start_failed", error = error));
            4
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Dialect, Launch, Trouble, log_line, parse, redacted_arguments, ssh_url};

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    fn launch(url: &str, tab: Option<&str>) -> Result<Launch, Trouble> {
        Ok(Launch {
            url: url.to_owned(),
            tab: tab.map(str::to_owned),
        })
    }

    #[test]
    fn the_program_name_picks_the_dialect() {
        assert_eq!(Dialect::from_program("xshell"), Some(Dialect::Xshell));
        assert_eq!(Dialect::from_program("Xshell.exe"), Some(Dialect::Xshell));
        assert_eq!(Dialect::from_program("putty"), Some(Dialect::Putty));
        assert_eq!(Dialect::from_program("SecureCRT"), Some(Dialect::SecureCrt));
        assert_eq!(
            Dialect::from_program("SecureNetTerm.exe"),
            Some(Dialect::SecureNetTerm)
        );
        assert_eq!(Dialect::from_program("shellas"), None);
    }

    #[test]
    fn xshell_passes_its_link_through_with_the_tab_name() {
        let url = "ssh://b478e26f@172.16.0.28:12024";
        assert_eq!(
            parse(Dialect::Xshell, &args(&["-url", url, "-newtab", "生产库"]),),
            launch(url, Some("生产库"))
        );
        assert_eq!(parse(Dialect::Xshell, &args(&[url])), launch(url, None));
        // A bastion token may hold `/` and `@`; it is ShellAs's to read.
        let token = "ssh://ops@corp/10.20.0.9/root:secret@bastion:8013";
        assert_eq!(
            parse(Dialect::Xshell, &args(&["-url", token])),
            launch(token, None)
        );
    }

    #[test]
    fn putty_switches_become_a_link() {
        assert_eq!(
            parse(
                Dialect::Putty,
                &args(&[
                    "-ssh", "-l", "deploy", "-P", "2222", "-pw", "s3cret", "10.0.0.9"
                ]),
            ),
            launch("ssh://deploy:s3cret@10.0.0.9:2222", None)
        );
        assert_eq!(
            parse(Dialect::Putty, &args(&["-ssh", "ops@db.example.com"])),
            launch("ssh://ops@db.example.com:22", None)
        );
        // The password is percent-encoded so it cannot end the user info.
        assert_eq!(
            parse(
                Dialect::Putty,
                &args(&["-l", "ops", "-pw", "p@ss:word", "host"]),
            ),
            launch("ssh://ops:p%40ss%3Aword@host:22", None)
        );
        assert_eq!(
            parse(Dialect::Putty, &args(&["telnet://switch:23/"])),
            Err(Trouble::Telnet)
        );
        assert_eq!(
            parse(Dialect::Putty, &args(&["-load", "prod"])),
            Err(Trouble::NoHost)
        );
    }

    #[test]
    fn securecrt_switches_become_a_link() {
        assert_eq!(
            parse(
                Dialect::SecureCrt,
                &args(&[
                    "/T",
                    "/N",
                    "生产库",
                    "/SSH2",
                    "/L",
                    "ops",
                    "/PASSWORD",
                    "p@ss",
                    "/P",
                    "2200",
                    "10.1.2.3",
                ]),
            ),
            launch("ssh://ops:p%40ss@10.1.2.3:2200", Some("生产库"))
        );
        assert_eq!(
            parse(Dialect::SecureCrt, &args(&["/SSH2", "10.1.2.3:2222"])),
            launch("ssh://10.1.2.3:2222", None)
        );
        assert_eq!(
            parse(Dialect::SecureCrt, &args(&["/TELNET", "switch"])),
            Err(Trouble::Telnet)
        );
        assert_eq!(
            parse(Dialect::SecureCrt, &args(&["/SSH2", "/S", "prod"])),
            Err(Trouble::OnlySession("prod".to_owned()))
        );
    }

    #[test]
    fn securenetterm_reads_the_usual_shapes() {
        assert_eq!(
            parse(Dialect::SecureNetTerm, &args(&["10.0.0.2", "2222"])),
            launch("ssh://10.0.0.2:2222", None)
        );
        assert_eq!(
            parse(
                Dialect::SecureNetTerm,
                &args(&["/host=10.0.0.2", "/port=2200", "/user=ops"]),
            ),
            launch("ssh://ops@10.0.0.2:2200", None)
        );
    }

    #[test]
    fn a_sixteen_bit_address_is_bracketed() {
        assert_eq!(
            ssh_url("ops", None, "fe80::1", 22),
            "ssh://ops@[fe80::1]:22"
        );
    }

    #[test]
    fn links_refuse_schemes_shellas_cannot_open() {
        assert_eq!(
            parse(Dialect::Xshell, &args(&["-url", "rdp://10.0.0.9"])),
            Err(Trouble::Scheme("rdp".to_owned()))
        );
        assert_eq!(
            parse(Dialect::Xshell, &args(&[])),
            Err(Trouble::NoArguments)
        );
    }

    #[test]
    fn the_log_hides_every_password() {
        let hidden = redacted_arguments(&args(&[
            "-ssh",
            "-pw",
            "s3cret",
            "ssh://ops:hunter2@host:22",
        ]));
        assert_eq!(hidden[2], "***");
        assert!(!hidden.join(" ").contains("s3cret"));
        assert!(!hidden.join(" ").contains("hunter2"));
        assert!(hidden[3].contains("ops"));

        let hidden = redacted_arguments(&args(&["/L", "ops", "/PASSWORD", "s3cret", "host"]));
        assert!(!hidden.join(" ").contains("s3cret"));
        assert_eq!(hidden[3], "***");

        let outcome = parse(
            Dialect::Putty,
            &args(&["-l", "ops", "-pw", "s3cret", "host"]),
        );
        let line = log_line(
            "putty",
            Dialect::Putty,
            &args(&["-l", "ops", "-pw", "s3cret", "host"]),
            &outcome,
        );
        assert!(!line.contains("s3cret"), "{line}");
        assert!(line.contains("ssh://ops:***@host:22"), "{line}");
    }

    #[test]
    fn a_launched_process_is_logged_with_what_it_was() {
        let outcome = parse(Dialect::Xshell, &args(&["-url", "ssh://ops:pw@host:22"]));
        let line = log_line(
            "xshell",
            Dialect::Xshell,
            &args(&["-url", "ssh://ops:pw@host:22"]),
            &outcome,
        );
        assert!(!line.contains(":pw@"), "{line}");
        assert!(line.contains("xshell"), "{line}");
        assert!(line.contains("ssh://ops:***@host:22"), "{line}");
    }
}
