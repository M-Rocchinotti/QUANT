//! The free servers of VPN Gate, a research project of the University of Tsukuba
//! in Japan. Volunteers all over the world run them, so the list always changes.
use super::Result;
use std::{
    net::{TcpStream, ToSocketAddrs},
    process::Stdio,
    thread,
    time::Duration,
};

const LIST: &str = "https://www.vpngate.net/api/iphone/";
const TRACE: &str = "https://www.cloudflare.com/cdn-cgi/trace";
/// Servers of a country that are asked at the same time.
const ASKED: usize = 12;

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    /// Two letters, such as JP.
    pub code: String,
    pub country: String,
    /// Name and port of the server.
    pub address: String,
    score: u64,
}
/// Runs the curl of Windows and returns the page.
pub fn curl(args: &[&str]) -> Result<String> {
    let out = quant::netcheck::curl(args)?.arg("--fail").stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("curl").trim().to_owned())
    }
}
pub fn load() -> Result<Vec<Server>> {
    let list = parse(&curl(&["-m", "40", "--connect-timeout", "15", LIST])?);
    if list.is_empty() { Err("VPN Gate: 0".into()) } else { Ok(list) }
}
/// Reads the list, the best server first. SSTP answers on the TCP port of OpenVPN,
/// so servers that offer only UDP are left out.
fn parse(list: &str) -> Vec<Server> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let read = |line: &str| {
        let part: Vec<&str> = line.trim().split(',').collect();
        let (name, code) = (*part.first()?, *part.get(6)?);
        let safe = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !safe || code.len() != 2 || part.len() < 15 {
            return None;
        }
        let config = String::from_utf8(STANDARD.decode(part.last()?).ok()?).ok()?;
        let value = |key: &str| config.lines().find_map(|l| l.trim().strip_prefix(key)?.strip_prefix(' '));
        if value("proto")? != "tcp" {
            return None;
        }
        let port: u16 = value("remote")?.split_whitespace().nth(1)?.parse().ok()?;
        // "Korea Republic of" and "Viet Nam" as people write them.
        let country = match code {
            "KR" => "South Korea",
            "VN" => "Vietnam",
            "RU" => "Russia",
            _ => part[5],
        };
        Some(Server { code: code.into(), country: country.into(), address: format!("{name}.opengw.net:{port}"), score: part[2].parse().ok()? })
    };
    let mut servers: Vec<_> = list.lines().filter(|l| !l.starts_with(['#', '*'])).filter_map(read).collect();
    servers.sort_by_key(|s| std::cmp::Reverse(s.score));
    servers
}
/// Every country once with its number of servers, in alphabetical order.
pub fn countries(servers: &[Server]) -> Vec<(String, String, usize)> {
    let mut list: Vec<(String, String, usize)> = Vec::new();
    for server in servers {
        match list.iter_mut().find(|c| c.0 == server.code) {
            Some(known) => known.2 += 1,
            None => list.push((server.code.clone(), server.country.clone(), 1)),
        }
    }
    list.sort_by(|a, b| a.1.cmp(&b.1));
    list
}
/// Whether something answers at `host:port`.
pub fn answers(address: &str) -> bool {
    let Ok(all) = address.to_socket_addrs() else { return false };
    all.take(3).any(|a| TcpStream::connect_timeout(&a, Duration::from_secs(3)).is_ok())
}
/// The best servers of a country that answer right now.
pub fn reachable(servers: &[Server], code: &str) -> Vec<String> {
    let checks: Vec<_> = servers
        .iter()
        .filter(|s| s.code == code)
        .take(ASKED)
        .map(|s| s.address.clone())
        .map(|address| thread::spawn(move || answers(&address).then_some(address)))
        .collect();
    checks.into_iter().filter_map(|c| c.join().ok()?).collect()
}
/// Address and country that websites see.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub ip: String,
    pub code: String,
}
/// Asks Cloudflare, through the given proxy or like any other program.
pub fn place(proxy: Option<&str>) -> Result<Place> {
    let mut args = vec!["-4", "-m", "15", "--connect-timeout", "10"];
    match proxy {
        Some(proxy) => args.extend(["--proxy", proxy]),
        None => args.extend(["--noproxy", "*"]),
    }
    args.push(TRACE);
    let answer = curl(&args)?;
    let value = |key: &str| answer.lines().find_map(|l| l.strip_prefix(key)).map(str::to_owned);
    Ok(Place { ip: value("ip=").ok_or("Cloudflare")?, code: value("loc=").unwrap_or_default() })
}

#[test]
fn the_list_gives_servers_by_country() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let line = |name: &str, score: u32, country: &str, code: &str, proto: &str| {
        let config = STANDARD.encode(format!("# info\r\nproto {proto}\r\nremote 192.0.2.1 995\r\n"));
        format!("{name},192.0.2.1,{score},9,1000,{country},{code},1,1,1,1,2weeks,Someone,,{config}\r\n")
    };
    let text = format!(
        "*vpn_servers\r\n#HostName,IP,Score\r\n{}{}{}{}{}broken,line\r\n*\r\n",
        line("vpn1", 5, "Japan", "JP", "tcp"),
        line("vpn2", 9, "Korea Republic of", "KR", "tcp"),
        line("vpn3", 7, "Japan", "JP", "tcp"),
        line("vpn4", 7, "Japan", "JP", "udp"),
        line("bad host&", 7, "Japan", "JP", "tcp"),
    );
    let servers = parse(&text);
    assert_eq!(servers.iter().map(|s| s.address.as_str()).collect::<Vec<_>>(), ["vpn2.opengw.net:995", "vpn3.opengw.net:995", "vpn1.opengw.net:995"]);
    assert_eq!(countries(&servers), [("JP".into(), "Japan".into(), 2), ("KR".into(), "South Korea".into(), 1)]);
    assert!(parse("<html>blocked</html>").is_empty());
}
#[cfg(test)]
pub fn parse_demo(code: &str, country: &str) -> Server {
    Server { code: code.into(), country: country.into(), address: "vpn.example.com:443".into(), score: 1 }
}
