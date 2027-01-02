//! The server that hands files between this PC and a phone on the same network.
//! The Windows and the Linux app share it, so only the page around it differs.
use eframe::egui::{Color32, Rect, Ui, Vec2, pos2, vec2};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use quant::engine;
use serde_json::json;
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{IpAddr, Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    thread,
    time::{Duration, Instant},
};

pub const TTL: Duration = Duration::from_secs(900);
/// How long a transfer that has already started may continue after that.
const LONGEST: Duration = Duration::from_secs(7200);
const LIMIT: u64 = 2 * 1024 * 1024 * 1024;
const PAGE: &str = include_str!("../../ui/phone.html");

fn safe_name(name: &str) -> String {
    // A cut extension would leave a file that nothing opens.
    let dot = name.rfind('.').filter(|i| name[*i..].chars().count() <= 17);
    let (stem, ext) = name.split_at(dot.unwrap_or(name.len()));
    let mut new: String = stem
        .chars()
        .take(120 - ext.chars().count())
        .chain(ext.chars())
        .map(|c| {
            if c.is_control() || r#"\/:*?"<>|"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    new = new.trim_matches([' ', '.']).to_string();
    if new.is_empty() {
        return "file".into();
    }
    if engine::reserved(&new) {
        new.insert(0, '_');
    }
    let lower = new.to_ascii_lowercase();
    if lower == "desktop.ini"
        || [".lnk", ".scf", ".url", ".library-ms", ".search-ms", ".searchconnector-ms"]
            .iter()
            .any(|e| lower.ends_with(e))
    {
        new.push_str(".download");
    }
    new
}
fn commit(file: tempfile::NamedTempFile, folder: &Path, name: &str) -> io::Result<String> {
    let path = Path::new(name);
    let stem = path.file_stem().unwrap().to_string_lossy();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut temp = file;
    for i in 0..1000 {
        let next = if i == 0 {
            name.to_owned()
        } else {
            format!("{stem} ({i}){ext}")
        };
        match temp.persist_noclobber(folder.join(&next)) {
            Ok(_) => return Ok(next),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => temp = e.file,
            Err(e) => return Err(e.error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

#[derive(Default)]
pub struct Activity {
    pub received: usize,
    pub sent: usize,
    pub last: String,
    pub failed: bool,
    used: u64,
    pub pending: usize,
}
// A link already visible on a phone must never start serving a different file.
#[derive(Default)]
pub struct Catalog {
    next: usize,
    revision: usize,
    files: Vec<(usize, PathBuf)>,
}
impl Catalog {
    pub fn replace(&mut self, files: &[PathBuf]) {
        let mut old: HashMap<_, _> = self.files.drain(..).map(|(id, p)| (p, id)).collect();
        for path in files {
            let id = old.remove(path).unwrap_or_else(|| {
                self.next += 1;
                self.next - 1
            });
            self.files.push((id, path.clone()));
        }
        self.revision += 1;
    }
}
#[derive(Clone, Default)]
pub struct Progress(Arc<Mutex<(u128, u128)>>);
impl Progress {
    pub fn percent(&self) -> Option<u8> {
        let (done, total) = *self.0.lock().unwrap();
        (total != 0).then(|| (done * 100 / total) as u8)
    }
}
pub struct State {
    pub(super) host: String,
    pub(super) prefix: String,
    pub folder: PathBuf,
    pub catalog: Mutex<Catalog>,
    /// For the phone, from the phone.
    pub text: Mutex<(String, String)>,
    pub expires: Mutex<Instant>,
    stop: AtomicBool,
    clients: Mutex<Vec<IpAddr>>,
    transfers: AtomicUsize,
    pub activity: Mutex<Activity>,
    pub progress: Progress,
}
/// A file on its way. It may finish even after the session expires.
struct Transfer<'a>(&'a State);
impl<'a> Transfer<'a> {
    fn new(s: &'a State) -> Self {
        s.transfers.fetch_add(1, SeqCst);
        Self(s)
    }
}
impl Drop for Transfer<'_> {
    fn drop(&mut self) {
        self.0.transfers.fetch_sub(1, SeqCst);
    }
}
/// A connection that is being served.
struct Client {
    state: Arc<State>,
    ip: IpAddr,
}
impl Client {
    /// One device alone can never take the place of all others.
    fn admit(state: &Arc<State>, ip: IpAddr) -> Option<Self> {
        let mut clients = state.clients.lock().unwrap();
        if clients.len() >= 24 || clients.iter().filter(|c| **c == ip).count() >= 6 {
            return None;
        }
        clients.push(ip);
        Some(Self { state: state.clone(), ip })
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        let mut clients = self.state.clients.lock().unwrap();
        if let Some(at) = clients.iter().position(|c| *c == self.ip) {
            clients.swap_remove(at);
        }
    }
}
impl State {
    /// New requests are welcome.
    pub fn open(&self) -> bool {
        !self.stop.load(SeqCst) && Instant::now() < *self.expires.lock().unwrap()
    }
    /// Open, or still finishing files that started in time.
    pub fn running(&self) -> bool {
        self.open()
            || !self.stop.load(SeqCst)
                && self.transfers.load(SeqCst) > 0
                && Instant::now() < *self.expires.lock().unwrap() + LONGEST
    }
    pub fn seconds(&self) -> u64 {
        self.expires
            .lock()
            .unwrap()
            .saturating_duration_since(Instant::now())
            .as_secs()
    }
    fn check(&self) -> io::Result<()> {
        if self.running() {
            Ok(())
        } else {
            Err(io::ErrorKind::ConnectionAborted.into())
        }
    }
    fn copy(&self, mut read: impl Read, mut write: impl Write, mut len: u64) -> io::Result<()> {
        let total = len;
        self.progress.0.lock().unwrap().1 += total as u128;
        let result = (|| {
            let mut buffer = [0; 65536];
            while len > 0 {
                self.check()?;
                let n = read.read(&mut buffer[..len.min(65536) as usize])?;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                self.check()?;
                write.write_all(&buffer[..n])?;
                len -= n as u64;
                self.progress.0.lock().unwrap().0 += n as u128;
            }
            self.check()
        })();
        let mut p = self.progress.0.lock().unwrap();
        p.0 -= (total - len) as u128;
        p.1 -= total as u128;
        result
    }
}
pub struct Share {
    pub state: Arc<State>,
    pub url: String,
    pub qr: qrcode::QrCode,
}
impl Drop for Share {
    fn drop(&mut self) {
        self.state.stop.store(true, SeqCst);
    }
}
impl Share {
    pub fn prepare(host: String, folder: PathBuf, files: Vec<PathBuf>) -> Self {
        let prefix = format!("/{}/", uuid::Uuid::new_v4().simple());
        let url = format!("http://{host}{prefix}");
        let qr = qrcode::QrCode::new(url.as_bytes()).unwrap();
        let mut catalog = Catalog::default();
        catalog.replace(&files);
        let state = Arc::new(State {
            host,
            prefix,
            folder,
            catalog: Mutex::new(catalog),
            text: Default::default(),
            expires: Mutex::new(Instant::now() + TTL),
            stop: AtomicBool::new(false),
            clients: Default::default(),
            transfers: AtomicUsize::new(0),
            activity: Default::default(),
            progress: Default::default(),
        });
        Self { state, url, qr }
    }
    /// Port 0 takes any free one.
    pub fn start(ip: Ipv4Addr, port: u16, folder: PathBuf, files: Vec<PathBuf>) -> io::Result<Self> {
        if !may_listen(ip) && !ip.is_loopback() {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        fs::create_dir_all(&folder)?;
        let socket = listen(ip, port)?;
        socket.set_nonblocking(true)?;
        let share = Self::prepare(socket.local_addr()?.to_string(), folder, files);
        let s = share.state.clone();
        thread::Builder::new().name("QUANT LAN".into()).spawn(move || {
            let mut idle = 40;
            while s.running() {
                match socket.accept() {
                    Ok((stream, peer)) => {
                        idle = 2;
                        if !same_network(ip, peer.ip()) {
                            continue;
                        }
                        let Some(client) = Client::admit(&s, peer.ip()) else { continue };
                        let _ = thread::Builder::new().spawn(move || {
                            let _ = serve(stream, &client.state);
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(idle));
                        idle = (idle + 2).min(40);
                    }
                    Err(_) => break,
                }
            }
            s.stop.store(true,SeqCst);
        })?;
        Ok(share)
    }
}

/// A share that was just stopped can hold its fixed port for a moment.
fn listen(ip: Ipv4Addr, port: u16) -> io::Result<TcpListener> {
    for _ in 0..20 {
        match TcpListener::bind((ip, port)) {
            Err(e) if port != 0 && e.kind() == io::ErrorKind::AddrInUse => thread::sleep(Duration::from_millis(25)),
            result => return result,
        }
    }
    TcpListener::bind((ip, port))
}
fn headers(
    s: &mut TcpStream,
    status: &str,
    kind: &str,
    length: u64,
    extra: &str,
) -> io::Result<()> {
    write!(
        s,
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n{extra}\r\n"
    )
}
fn reply(s: &mut TcpStream, status: &str, kind: &str, body: &str) -> io::Result<()> {
    headers(s, status, kind, body.len() as u64, "")?;
    s.write_all(body.as_bytes())
}
fn error(s: &mut TcpStream, status: &str) -> io::Result<()> {
    reply(s, status, "text/plain", status)
}
/// The head of a request. It has to be there in time as a whole, so single
/// bytes now and then do not keep a connection open.
fn head(reader: &mut BufReader<&TcpStream>, within: Duration) -> io::Result<Vec<u8>> {
    let end = Instant::now() + within;
    let mut raw = Vec::new();
    while !raw.ends_with(b"\r\n\r\n") && raw.len() < 16384 {
        if reader.buffer().is_empty() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            reader.get_ref().set_read_timeout(Some(left))?;
        }
        let Some(&byte) = reader.fill_buf()?.first() else {
            return Err(io::ErrorKind::UnexpectedEof.into());
        };
        raw.push(byte);
        reader.consume(1);
    }
    Ok(raw)
}
fn serve(mut stream: TcpStream, s: &State) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    let timeout = Duration::from_secs(12);
    stream.set_write_timeout(Some(timeout))?;
    let mut reader = BufReader::new(&stream);
    let raw = head(&mut reader, timeout)?;
    if !raw.ends_with(b"\r\n\r\n") {
        return error(&mut stream, "431 Header too large");
    }
    stream.set_read_timeout(Some(timeout))?;
    let mut fields = [httparse::EMPTY_HEADER; 64];
    let mut request = httparse::Request::new(&mut fields);
    if !matches!(request.parse(&raw), Ok(httparse::Status::Complete(_))) {
        return error(&mut stream, "400 Bad Request");
    }
    let header = |key: &str| {
        request
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(key))
            .and_then(|h| std::str::from_utf8(h.value).ok())
    };
    let path = request.path.unwrap_or("");
    if header("host") != Some(&s.host) || header("transfer-encoding").is_some() || !s.open() {
        return error(&mut stream, "403 Forbidden");
    }
    let Some(route) = path.strip_prefix(&s.prefix) else {
        return error(&mut stream, "404 Not Found");
    };
    match (request.method.unwrap_or(""), route) {
        ("GET", "") => reply(&mut stream, "200 OK", "text/html; charset=utf-8", PAGE),
        ("GET", "files") => {
            let catalog = s.catalog.lock().unwrap();
            let revision = catalog.revision;
            let changed = header("x-revision").and_then(|s| s.parse().ok()) != Some(revision);
            let files = changed.then(|| catalog.files.clone());
            drop(catalog);
            let list = files.map(|files| {
                files.iter().filter_map(|(id, p)| {
                    let meta = p.metadata().ok()?;
                    meta.is_file().then(|| json!({
                        "id": id, "name": p.file_name().unwrap().to_string_lossy(), "size": meta.len()
                    }))
                }).collect::<Vec<_>>()
            });
            let text = s
                .host
                .starts_with("127.0.0.1:")
                .then(|| s.text.lock().unwrap().0.clone());
            let data =
                json!({"files": list, "revision": revision, "seconds": s.seconds(),"portal":text});
            reply(&mut stream, "200 OK", "application/json", &data.to_string())
        }
        ("GET", r) if r.starts_with("file/") => {
            let path = r[5..].parse::<usize>().ok().and_then(|id| {
                s.catalog
                    .lock()
                    .unwrap()
                    .files
                    .iter()
                    .find(|f| f.0 == id)
                    .map(|f| f.1.clone())
            });
            let Some(p) = path else {
                return error(&mut stream, "404 Not Found");
            };
            let Ok(file) = fs::File::open(&p) else {
                return error(&mut stream, "404 Not Found");
            };
            let _transfer = Transfer::new(s);
            let meta = file.metadata()?;
            if !meta.is_file() {
                return error(&mut stream, "404 Not Found");
            }
            let name = p.file_name().unwrap().to_string_lossy();
            let fallback: String = name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || ".-_ ".contains(c) {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let extra = format!(
                "Content-Disposition: attachment; filename=\"{fallback}\"; filename*=UTF-8''{}\r\n",
                utf8_percent_encode(&name, NON_ALPHANUMERIC)
            );
            headers(
                &mut stream,
                "200 OK",
                "application/octet-stream",
                meta.len(),
                &extra,
            )?;
            let result = s.copy(file, &mut stream, meta.len());
            let mut a = s.activity.lock().unwrap();
            a.last = name.to_string();
            a.failed = result.is_err();
            if result.is_ok() {
                a.sent += 1
            }
            result
        }
        ("POST", "note") if s.host.starts_with("127.0.0.1:") && header("x-quant") == Some("1") => {
            let Some(len) = header("content-length")
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|n| *n <= 65536)
            else {
                return error(&mut stream, "413 Too Large");
            };
            let mut data = vec![0; len];
            reader.read_exact(&mut data)?;
            s.text.lock().unwrap().1 = String::from_utf8_lossy(&data).into();
            reply(&mut stream, "200 OK", "text/plain", "ok")
        }
        ("POST", r) if r.starts_with("upload/") => {
            if header("x-quant") != Some("1")
                || header("origin").is_some_and(|o| o != format!("http://{}", s.host))
            {
                return error(&mut stream, "403 Forbidden");
            }
            let Some(len) = header("content-length").and_then(|n| n.parse::<u64>().ok()) else {
                return error(&mut stream, "411 Length Required");
            };
            let Ok(name) = percent_decode_str(&r[7..]).decode_utf8() else {
                return error(&mut stream, "400 Bad Request");
            };
            if name.is_empty() || name.contains(['\\', '/']) || name == ".." || name == "." {
                return error(&mut stream, "400 Bad Request");
            }
            let name = safe_name(&name);
            let _transfer = Transfer::new(s);
            {
                let mut a = s.activity.lock().unwrap();
                if len > LIMIT || a.used + len > 4 * LIMIT || a.received + a.pending >= 1000 {
                    drop(a);
                    return error(&mut stream, "413 Too Large");
                }
                a.used += len;
                a.pending += 1;
            }
            let result = (|| {
                // Named like other unfinished work, so a later start tidies it up after a crash.
                let mut temp = tempfile::Builder::new().prefix(".quant-").tempfile_in(&s.folder)?;
                s.copy(&mut reader, &mut temp, len)?;
                temp.flush()?;
                s.check()?;
                commit(temp, &s.folder, &name)
            })();
            let mut a = s.activity.lock().unwrap();
            a.failed = result.is_err();
            a.pending -= 1;
            match result {
                Ok(saved) => {
                    a.received += 1;
                    a.last = saved.clone();
                    drop(a);
                    reply(
                        &mut stream,
                        "201 Created",
                        "application/json",
                        &json!({"name":saved}).to_string(),
                    )
                }
                Err(_) => {
                    a.last = name;
                    a.used -= len;
                    drop(a);
                    error(&mut stream, "500 Transfer failed")
                }
            }
        }
        _ => error(&mut stream, "404 Not Found"),
    }
}
pub fn paint_code(ui: &Ui, r: Rect, qr: &qrcode::QrCode) {
    let pixels = ui.ctx().pixels_per_point();
    let n = qr.width();
    let size = (r.width() * pixels / (n + 8) as f32).floor().max(1.) / pixels;
    let offset = (r.left() + (r.width() - (n + 8) as f32 * size) / 2., r.top());
    let start = pos2(
        (offset.0 * pixels).round() / pixels,
        (offset.1 * pixels).round() / pixels,
    );
    ui.painter().rect_filled(
        Rect::from_min_size(start, Vec2::splat((n + 8) as f32 * size)),
        5,
        Color32::WHITE,
    );
    for y in 0..n {
        for x in 0..n {
            if qr[(x, y)] == qrcode::Color::Dark {
                let origin = start + vec2((x + 4) as f32 * size, (y + 4) as f32 * size);
                ui.painter().rect_filled(
                    Rect::from_min_size(origin, Vec2::splat(size)),
                    0,
                    Color32::BLACK,
                );
            }
        }
    }
}
/// Addresses that Tailscale gives to its devices.
pub fn is_tailscale_address(ip: Ipv4Addr) -> bool {
    ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64
}
/// The own address of this PC in the Tailscale network of the user. Some internet
/// providers use the same numbers, so the name of the adapter has to fit too.
pub fn is_tailscale(nic: &if_addrs::Interface) -> bool {
    nic.name == "Tailscale" && matches!(nic.ip(), IpAddr::V4(ip) if is_tailscale_address(ip))
}
/// Whether the phone tools may listen on this address: the local network or Tailscale.
pub fn may_listen(ip: Ipv4Addr) -> bool {
    let tailscale = || if_addrs::get_if_addrs().unwrap_or_default().iter().any(|nic| nic.ip() == ip && is_tailscale(nic));
    ip.is_private() || is_tailscale_address(ip) && tailscale()
}
/// Whether a visitor comes from the network that the user chose.
fn same_network(own: Ipv4Addr, peer: IpAddr) -> bool {
    let IpAddr::V4(peer) = peer else { return false };
    if is_tailscale_address(own) {
        return is_tailscale_address(peer);
    }
    peer.is_private() || own.is_loopback() && peer.is_loopback()
}
/// Local networks with their addresses, real ones before virtual ones.
pub fn networks() -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = Vec::new();
    for nic in if_addrs::get_if_addrs().unwrap_or_default() {
        if let IpAddr::V4(ip) = nic.ip()
            && (ip.is_private() || is_tailscale(&nic))
            && nic.is_oper_up()
        {
            let id = ip.to_string();
            if !list.iter().any(|(i, _)| i == &id) {
                list.push((id.clone(), format!("{id} · {}", nic.name)));
            }
        }
    }
    list.sort_by_key(|(ip, name)| {
        let name = name.to_ascii_lowercase();
        (
            ["virtual", "vethernet", "vpn", "vmware", "wsl", "hyper-v", "tailscale", "docker", "· br-", "· virbr", "· veth", "· zt", "· tun", "· wg"]
                .iter()
                .any(|s| name.contains(s)),
            !ip.starts_with("192.168."),
        )
    });
    list
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::Value as V;
    pub fn exchange(host: &str, msg: &str, body: &[u8]) -> Vec<u8> {
        let mut c = TcpStream::connect(host).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        c.write_all(msg.as_bytes()).unwrap();
        c.write_all(body).unwrap();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        let mut bytes = Vec::new();
        c.read_to_end(&mut bytes).unwrap();
        bytes
    }
    pub fn request(s: &State, method: &str, route: &str, body: &[u8]) -> Vec<u8> {
        exchange(
            &s.host,
            &format!(
                "{method} {}{route} HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nX-QUANT: 1\r\nContent-Length: {}\r\n\r\n",
                s.prefix,
                s.host,
                s.host,
                body.len()
            ),
            body,
        )
    }
    pub fn content(data: &[u8]) -> &[u8] {
        &data[data.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4..]
    }
    #[test]
    fn only_the_chosen_network_gets_in() {
        let nic = |name: &str, ip: [u8; 4]| if_addrs::Interface {
            name: name.into(),
            addr: if_addrs::IfAddr::V4(if_addrs::Ifv4Addr { ip: ip.into(), netmask: [255; 4].into(), prefixlen: 32, broadcast: None }),
            index: None,
            oper_status: if_addrs::IfOperStatus::Up,
            is_p2p: false,
            adapter_name: String::new(),
            mac_addr: None,
        };
        assert!(is_tailscale(&nic("Tailscale", [100, 64, 0, 10])));
        // A mobile internet provider can give out the same numbers.
        assert!(!is_tailscale(&nic("Ethernet", [100, 64, 0, 10])));
        assert!(!is_tailscale(&nic("Tailscale", [8, 8, 8, 8])));
        // No adapter of this PC has these, so nobody may listen there.
        assert!(!may_listen([100, 100, 100, 100].into()) && !may_listen([8, 8, 8, 8].into()));
        assert!(may_listen([192, 168, 1, 40].into()));
        let (home, far) = ([192, 168, 1, 40].into(), [100, 64, 0, 10].into());
        for (own, peer, fine) in [
            (home, [192, 168, 1, 50], true), (home, [100, 64, 0, 12], false), (home, [8, 8, 8, 8], false), (home, [127, 0, 0, 1], false),
            (far, [100, 64, 0, 12], true), (far, [192, 168, 1, 50], false), (far, [100, 128, 0, 1], false), (Ipv4Addr::LOCALHOST, [127, 0, 0, 1], true),
        ] {
            assert_eq!(same_network(own, IpAddr::V4(peer.into())), fine, "{own} {peer:?}");
        }
        assert!(!same_network(far, "fd7a:115c:a1e0::1".parse().unwrap()));
    }
    #[test]
    fn phone_roundtrip() {
        let root = tempfile::tempdir().unwrap();
        let out = root.path().join("Phone");
        let file = root.path().join("Čaj & žluť.png");
        let bytes = (0..179200).map(|k| k as u8).collect::<Vec<_>>();
        fs::write(&file, &bytes).unwrap();
        let share = Share::start(Ipv4Addr::LOCALHOST, 0, out.clone(), vec![file]).unwrap();
        let s = &share.state;
        assert_eq!(content(&request(s, "GET", "", &[])), PAGE.as_bytes());
        let data: V = serde_json::from_slice(content(&request(s, "GET", "files", &[]))).unwrap();
        assert_eq!(data["files"][0]["name"], "Čaj & žluť.png");
        assert_eq!(content(&request(s, "GET", "file/0", &[])), bytes);
        let route = format!(
            "upload/{}",
            utf8_percent_encode("Příjem 🧡.jpg", NON_ALPHANUMERIC)
        );
        assert!(request(s, "POST", &route, &bytes).starts_with(b"HTTP/1.1 201"));
        assert!(request(s, "POST", &route, b"two").starts_with(b"HTTP/1.1 201"));
        assert_eq!(fs::read(out.join("Příjem 🧡.jpg")).unwrap(), bytes);
        assert_eq!(fs::read(out.join("Příjem 🧡 (1).jpg")).unwrap(), b"two");
        assert_eq!(s.activity.lock().unwrap().received, 2);
        assert_eq!(s.activity.lock().unwrap().sent, 1);
        let state = s.clone();
        drop(share);
        assert!(!state.open());
    }
    #[test]
    fn a_slow_device_does_not_lock_others_out() {
        let share = Share::prepare("h".into(), PathBuf::new(), vec![]);
        let [slow, phone] = [5, 6].map(|n| IpAddr::V4(Ipv4Addr::new(192, 168, 1, n)));
        let mut held: Vec<_> = std::iter::from_fn(|| Client::admit(&share.state, slow)).collect();
        assert!(Client::admit(&share.state, phone).is_some());
        held.pop();
        assert!(Client::admit(&share.state, slow).is_some());

        // A byte now and then does not prolong the time for the head.
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut drip = TcpStream::connect(socket.local_addr().unwrap()).unwrap();
        let (stream, _) = socket.accept().unwrap();
        let drip = thread::spawn(move || {
            while drip.write_all(b"x").is_ok() {
                thread::sleep(Duration::from_millis(20));
            }
        });
        let start = Instant::now();
        assert!(head(&mut BufReader::new(&stream), Duration::from_millis(200)).is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
        drop(stream);
        drip.join().unwrap();
    }
    #[test]
    fn stopping_ends_a_running_upload() {
        let root = tempfile::tempdir().unwrap();
        let share = Share::start(Ipv4Addr::LOCALHOST, 0, root.path().into(), vec![]).unwrap();
        let s = share.state.clone();
        let _transfer = Transfer::new(&s);
        *s.expires.lock().unwrap() = Instant::now();
        assert!(s.running() && !s.open());
        *s.expires.lock().unwrap() = Instant::now() - LONGEST;
        assert!(!s.running());
        *s.expires.lock().unwrap() = Instant::now() + TTL;
        drop(share);
        assert!(!s.running() && s.check().is_err());
    }
    /// A crash must leave nothing behind that the cleanup at the start does not know.
    #[test]
    fn an_unfinished_upload_is_named_like_other_unfinished_work() {
        let root = tempfile::tempdir().unwrap();
        let share = Share::start(Ipv4Addr::LOCALHOST, 0, root.path().into(), vec![]).unwrap();
        let (host, prefix) = (&share.state.host, &share.state.prefix);
        let mut phone = TcpStream::connect(host).unwrap();
        write!(phone, "POST {prefix}upload/a.mp4 HTTP/1.1\r\nHost: {host}\r\nX-QUANT: 1\r\nContent-Length: 9\r\n\r\nhalf").unwrap();
        let start = Instant::now();
        let name = loop {
            if let Some(file) = fs::read_dir(root.path()).unwrap().next() {
                break file.unwrap().file_name().into_string().unwrap();
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(5));
        };
        assert!(name.starts_with(".quant-"), "{name}");
    }
    #[test]
    fn parallel_uploads_with_matching_names_do_not_overwrite() {
        let root = tempfile::tempdir().unwrap();
        let share = Share::start(Ipv4Addr::LOCALHOST, 0, root.path().into(), vec![]).unwrap();
        let s = &share.state;
        thread::scope(|scope| {
            for bytes in [b"one", b"two"] {
                scope.spawn(move || {
                    assert!(
                        request(s, "POST", "upload/demo.txt", bytes).starts_with(b"HTTP/1.1 201")
                    );
                });
            }
        });
        let mut results = fs::read_dir(root.path())
            .unwrap()
            .map(|entry| fs::read(entry.unwrap().path()).unwrap())
            .collect::<Vec<_>>();
        results.sort();
        assert_eq!(results, [b"one", b"two"]);
        let a = s.activity.lock().unwrap();
        assert_eq!((a.received, a.pending, a.used), (2, 0, 6));
    }
    #[test]
    fn phone_rejects_bad_requests_and_incomplete_uploads() {
        let root = tempfile::tempdir().unwrap();
        let share = Share::start(Ipv4Addr::LOCALHOST, 0, root.path().to_path_buf(), vec![]).unwrap();
        let s = &share.state;
        let host = &s.host;
        let token = &s.prefix;
        for (req, code) in [
            (format!("GET /invalid/files HTTP/1.1\r\nHost: {host}"), 404),
            (format!("GET {token}files HTTP/1.1\r\nHost: other"), 403),
            (
                format!("POST {token}upload/x HTTP/1.1\r\nHost: {host}\r\nContent-Length: 0"),
                403,
            ),
            (
                format!(
                    "POST {token}upload/x HTTP/1.1\r\nHost: {host}\r\nX-QUANT: 1\r\nContent-Length: 9\r\nOrigin: http://other"
                ),
                403,
            ),
            (
                format!(
                    "POST {token}upload/x HTTP/1.1\r\nHost: {host}\r\nX-QUANT: 1\r\nContent-Length: 99999999999"
                ),
                413,
            ),
            (
                format!(
                    "POST {token}upload/x HTTP/1.1\r\nHost: {host}\r\nX-QUANT: 1\r\nContent-Length: 9"
                ),
                500,
            ),
        ] {
            let reply = exchange(host, &format!("{req}\r\n\r\n"), b"");
            assert!(
                reply.starts_with(format!("HTTP/1.1 {code}").as_bytes()),
                "{}",
                String::from_utf8_lossy(&reply)
            );
        }
        for route in ["upload/..%2Ffile", "upload/%5Cfile", "upload/.."] {
            assert!(request(s, "POST", route, b"").starts_with(b"HTTP/1.1 400"))
        }
        assert!(request(s, "GET", "file/0", &[]).starts_with(b"HTTP/1.1 404"));
        assert_eq!(root.path().read_dir().unwrap().count(), 0);
        assert_eq!(safe_name("NUL.txt"), "_NUL.txt");
        assert_eq!(safe_name("com1.jpg"), "_com1.jpg");
        assert_eq!(safe_name("Comp.jpg"), "Comp.jpg");
        // A long name is cut before the extension.
        let long = safe_name(&format!("{}.jpg", "ž".repeat(200)));
        assert_eq!((long.chars().count(), long.ends_with("ž.jpg")), (120, true));
        assert_eq!(safe_name(&"a".repeat(200)).len(), 120);
        assert_eq!(safe_name(&format!("{}.lnk", "a".repeat(200))).len(), 129);
        assert_eq!(safe_name("A:stream"), "A_stream");
        assert_eq!(safe_name("test.lnk"), "test.lnk.download");
        assert_eq!(safe_name("a.SearchConnector-ms"), "a.SearchConnector-ms.download");
    }
}
