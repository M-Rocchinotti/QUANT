//! The proxy setting of Windows for the current user. Browsers and most programs
//! follow it. The previous setting comes back when the proxy is turned off.
use super::Result;
use serde::{Deserialize, Serialize};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{Foundation::GlobalFree, Networking::WinInet::*};

/// Addresses at home are never sent to the proxy.
const HOME: &str = "localhost;127.*;10.*;172.16.*;172.17.*;172.18.*;172.19.*;172.20.*;172.21.*;172.22.*;172.23.*;172.24.*;172.25.*;172.26.*;172.27.*;172.28.*;172.29.*;172.30.*;172.31.*;192.168.*;<local>";

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
pub struct Proxy {
    /// SOCKS4 instead of HTTP. Windows knows no other SOCKS version.
    pub socks: bool,
    /// Host and port.
    pub address: String,
}
/// What Windows has saved.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
pub struct Setting {
    flags: u32,
    server: String,
    bypass: String,
    script: String,
}
impl Proxy {
    /// Reads what the user typed, also a whole address such as `http://host:8080/`.
    pub fn parse(text: &str, socks: bool) -> Option<Self> {
        let text = text.trim().trim_end_matches('/');
        let (socks, rest) = match text.split_once("://") {
            Some((kind, rest)) => match kind.to_ascii_lowercase().as_str() {
                "http" => (false, rest),
                "socks4" | "socks4a" => (true, rest),
                _ => return None,
            },
            None => (socks, text),
        };
        let (host, port) = rest.rsplit_once(':')?;
        let safe = !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b));
        let port: u16 = port.parse().ok().filter(|p| *p > 0)?;
        safe.then(|| Self { socks, address: format!("{host}:{port}") })
    }
    /// The address for curl.
    pub fn url(&self) -> String {
        format!("{}://{}", if self.socks { "socks4a" } else { "http" }, self.address)
    }
    pub fn setting(&self) -> Setting {
        Setting {
            flags: PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY,
            server: format!("{}{}", if self.socks { "socks=" } else { "" }, self.address),
            bypass: HOME.into(),
            script: String::new(),
        }
    }
}
const KEYS: [u32; 4] = [INTERNET_PER_CONN_FLAGS, INTERNET_PER_CONN_PROXY_SERVER, INTERNET_PER_CONN_PROXY_BYPASS, INTERNET_PER_CONN_AUTOCONFIG_URL];
fn list(options: &mut [INTERNET_PER_CONN_OPTIONW]) -> INTERNET_PER_CONN_OPTION_LISTW {
    INTERNET_PER_CONN_OPTION_LISTW {
        dwSize: size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
        pszConnection: null_mut(),
        dwOptionCount: options.len() as u32,
        dwOptionError: 0,
        pOptions: options.as_mut_ptr(),
    }
}
fn done(result: i32) -> Result<()> {
    if result != 0 { Ok(()) } else { Err(std::io::Error::last_os_error().to_string()) }
}
impl Setting {
    pub fn read() -> Result<Self> {
        let mut options = KEYS.map(|key| INTERNET_PER_CONN_OPTIONW { dwOption: key, ..Default::default() });
        let mut list = list(&mut options);
        let mut size = list.dwSize;
        unsafe {
            done(InternetQueryOptionW(null(), INTERNET_OPTION_PER_CONNECTION_OPTION, (&raw mut list).cast(), &mut size))?;
            let take = |i: usize| {
                let text = options[i].Value.pszValue;
                if text.is_null() {
                    return String::new();
                }
                let length = (0..).take_while(|n| *text.add(*n) != 0).count();
                let value = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
                GlobalFree(text.cast());
                value
            };
            let (server, bypass, script) = (take(1), take(2), take(3));
            Ok(Self { flags: options[0].Value.dwValue, server, bypass, script })
        }
    }
    pub fn write(&self) -> Result<()> {
        let mut texts = [&self.server, &self.bypass, &self.script].map(|t| t.encode_utf16().chain([0]).collect::<Vec<u16>>());
        let mut options = KEYS.map(|key| INTERNET_PER_CONN_OPTIONW { dwOption: key, ..Default::default() });
        options[0].Value.dwValue = self.flags;
        for (option, text) in options[1..].iter_mut().zip(&mut texts) {
            option.Value.pszValue = text.as_mut_ptr();
        }
        let list = list(&mut options);
        unsafe {
            done(InternetSetOptionW(null(), INTERNET_OPTION_PER_CONNECTION_OPTION, (&raw const list).cast(), list.dwSize))?;
            // Open programs read the setting again.
            InternetSetOptionW(null(), INTERNET_OPTION_SETTINGS_CHANGED, null(), 0);
            InternetSetOptionW(null(), INTERNET_OPTION_REFRESH, null(), 0);
        }
        Ok(())
    }
}

#[test]
fn only_real_proxy_addresses_are_taken() {
    let read = |text| Proxy::parse(text, false).map(|p| p.url());
    assert_eq!(read(" http://proxy.example:8080/ ").as_deref(), Some("http://proxy.example:8080"));
    assert_eq!(read("192.0.2.4:3128").as_deref(), Some("http://192.0.2.4:3128"));
    assert_eq!(read("socks4://192.0.2.4:1080").as_deref(), Some("socks4a://192.0.2.4:1080"));
    assert_eq!(Proxy::parse("192.0.2.4:1080", true).unwrap().setting().server, "socks=192.0.2.4:1080");
    for wrong in ["", "proxy", "proxy:0", "proxy:99999", ":80", "a b:80", "a;b:80", "user:pass@host:80", "socks5://host:80", "https=x:80"] {
        assert_eq!(read(wrong), None, "{wrong}");
    }
}
#[test]
fn the_windows_setting_is_readable() {
    let setting = Setting::read().unwrap();
    assert_ne!(setting.flags, 0);
    // The same setting again changes nothing.
    assert_eq!(Setting::read().unwrap(), setting);
}
