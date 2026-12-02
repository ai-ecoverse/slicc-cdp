use std::net::{IpAddr, SocketAddr};

pub const ENV: &str = "SLICC_DIAL_GUARD";

pub fn check(addr: &SocketAddr) -> std::io::Result<()> {
    let Some(log) = armed() else {
        return Ok(());
    };
    if addr.port() == 0 || this_machine(addr.ip()) && own_listener(addr.port()) {
        return Ok(());
    }
    note(&addr.to_string(), &log);
    Err(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("dial guard refused {addr}: no listener of this process\n"),
    ))
}

pub fn refused(target: &str) {
    if let Some(log) = armed() {
        note(target, &log);
    }
}

fn armed() -> Option<String> {
    if here() {
        return Some(String::new());
    }
    if cfg!(target_os = "wasi") {
        return None;
    }
    std::env::var(ENV).ok().filter(|value| !value.is_empty())
}

fn this_machine(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_unspecified(),
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback() || v4.is_unspecified())
        }
    }
}

fn note(target: &str, log: &str) {
    let thread = std::thread::current();
    let line = format!("{target}\t{}\t{}\n", thread.name().unwrap_or("unnamed"), frames());
    remember(target);
    eprint!("dial guard: {line}");
    if log.is_empty() {
        return;
    }
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
        let _ = file.write_all(line.as_bytes());
    }
}

fn frames() -> String {
    std::backtrace::Backtrace::force_capture()
        .to_string()
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("at ") && (line.contains("::tests::") || line.contains("_test::")))
        .filter_map(|line| line.split_once(": ").map(|(_, name)| name.to_string()))
        .take(4)
        .collect::<Vec<_>>()
        .join(" < ")
}

#[cfg(all(unix, not(target_os = "wasi")))]
pub fn own_listener(port: u16) -> bool {
    let Ok(entries) = std::fs::read_dir("/dev/fd") else {
        return false;
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str()?.parse::<libc::c_int>().ok())
        .any(|fd| listening_on(fd, port))
}

#[cfg(not(all(unix, not(target_os = "wasi"))))]
pub fn own_listener(_port: u16) -> bool {
    true
}

#[cfg(all(unix, not(target_os = "wasi")))]
fn listening_on(fd: libc::c_int, port: u16) -> bool {
    int_option(fd, libc::SO_TYPE) == Some(libc::SOCK_STREAM) && unconnected(fd) && bound_port(fd) == Some(port)
}

#[cfg(all(unix, not(target_os = "wasi")))]
fn int_option(fd: libc::c_int, name: libc::c_int) -> Option<libc::c_int> {
    let mut value: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    let status = unsafe {
        libc::getsockopt(fd, libc::SOL_SOCKET, name, &mut value as *mut libc::c_int as *mut libc::c_void, &mut len)
    };
    (status == 0).then_some(value)
}

#[cfg(all(unix, not(target_os = "wasi")))]
fn unconnected(fd: libc::c_int) -> bool {
    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    let status = unsafe { libc::getpeername(fd, &mut storage as *mut libc::sockaddr_storage as *mut libc::sockaddr, &mut len) };
    status != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOTCONN)
}

#[cfg(all(unix, not(target_os = "wasi")))]
fn bound_port(fd: libc::c_int) -> Option<u16> {
    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    let named = unsafe { libc::getsockname(fd, &mut storage as *mut libc::sockaddr_storage as *mut libc::sockaddr, &mut len) };
    if named != 0 {
        return None;
    }
    let bound = match storage.ss_family as libc::c_int {
        libc::AF_INET => unsafe { (*(&storage as *const libc::sockaddr_storage as *const libc::sockaddr_in)).sin_port },
        libc::AF_INET6 => unsafe { (*(&storage as *const libc::sockaddr_storage as *const libc::sockaddr_in6)).sin6_port },
        _ => return None,
    };
    Some(u16::from_be(bound))
}

#[cfg(test)]
thread_local! {
    static HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SEEN: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn here() -> bool {
    HERE.with(std::cell::Cell::get)
}

#[cfg(not(test))]
fn here() -> bool {
    false
}

#[cfg(test)]
fn remember(target: &str) {
    if here() {
        SEEN.with(|seen| seen.borrow_mut().push(target.to_string()));
    }
}

#[cfg(not(test))]
fn remember(_target: &str) {}

#[cfg(test)]
pub fn armed_here<T>(body: impl FnOnce() -> T) -> (T, Vec<String>) {
    HERE.with(|here| here.set(true));
    SEEN.with(|seen| seen.borrow_mut().clear());
    let out = body();
    HERE.with(|here| here.set(false));
    (out, SEEN.with(|seen| seen.borrow_mut().drain(..).collect()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn free_port() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    #[test]
    fn a_socket_this_process_holds_is_seen_and_a_closed_or_connected_one_is_not() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(!(9222..=9229).contains(&port));
        assert!(own_listener(port));
        if let Ok(v6) = std::net::TcpListener::bind("[::1]:0") {
            let six = v6.local_addr().unwrap().port();
            assert!(own_listener(six));
        }
        drop(listener);
        assert!(!own_listener(port));
        let held = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) };
        assert!(held >= 0);
        let mut addr: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        addr.sin_family = libc::AF_INET as libc::sa_family_t;
        addr.sin_addr.s_addr = u32::from(std::net::Ipv4Addr::LOCALHOST).to_be();
        let bound = unsafe { libc::bind(held, &addr as *const libc::sockaddr_in as *const libc::sockaddr, std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t) };
        assert_eq!(bound, 0);
        let bound = bound_port(held).unwrap();
        assert!(own_listener(bound));
        unsafe { libc::close(held) };
        assert!(!own_listener(bound));
        let client_side = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let served = client_side.local_addr().unwrap().port();
        let stream = std::net::TcpStream::connect(("127.0.0.1", served)).unwrap();
        let local = stream.local_addr().unwrap().port();
        assert!(!own_listener(local));
    }

    #[test]
    fn the_environment_arms_the_guard_with_its_log_path() {
        assert_eq!(armed(), std::env::var(ENV).ok().filter(|value| !value.is_empty()));
        let (inside, _) = armed_here(armed);
        assert_eq!(inside.as_deref(), Some(""));
    }

    #[test]
    fn an_armed_guard_refuses_without_dialing_and_records_each_attempt() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let own: SocketAddr = listener.local_addr().unwrap();
        let closed: SocketAddr = format!("127.0.0.1:{}", free_port()).parse().unwrap();
        let remote: SocketAddr = format!("192.0.2.1:{}", own.port()).parse().unwrap();
        let debug: Vec<SocketAddr> = ["127.0.0.1:9222", "[::1]:9229", "0.0.0.0:9225"].iter().map(|text| text.parse().unwrap()).collect();
        let (mut verdicts, seen) = armed_here(|| {
            let mut verdicts = vec![check(&own).map_err(|err| err.kind())];
            for addr in [closed, remote].iter().chain(debug.iter()) {
                verdicts.push(check(addr).map_err(|err| err.kind()));
            }
            refused("127.0.0.1:9223");
            verdicts.push(check(&"127.0.0.1:0".parse().unwrap()).map_err(|err| err.kind()));
            verdicts
        });
        assert_eq!(verdicts.pop(), Some(Ok(())));
        assert_eq!(verdicts[0], Ok(()));
        assert!(verdicts[1..].iter().all(|verdict| *verdict == Err(std::io::ErrorKind::PermissionDenied)), "{verdicts:?}");
        let mut expected: Vec<String> = [closed, remote].iter().chain(debug.iter()).map(SocketAddr::to_string).collect();
        expected.push("127.0.0.1:9223".to_string());
        assert_eq!(seen, expected);
        listener.set_nonblocking(true).unwrap();
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }
}
