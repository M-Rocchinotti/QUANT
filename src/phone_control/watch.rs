//! Our own adb server and a thread that looks for phones while the page shows.
use super::{
    adb::{self, Adb, Device},
    usb,
};
use crate::process_group::{Proc, Stop};
use eframe::egui::Context;
use quant::engine::{Result, err};
use std::{
    net::{Ipv4Addr, SocketAddr, TcpStream},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

#[derive(Default, Clone, PartialEq)]
pub struct Found {
    pub devices: Vec<Device>,
    /// A phone is plugged in, but Windows has no driver for it.
    pub no_driver: bool,
    pub error: Option<String>,
    /// False until the first look has ended.
    pub looked: bool,
}
/// The server and every adb command run in one job object. Closing it, also by
/// the end of QUANT however it comes, ends all of them.
pub struct Hub {
    pub adb: Adb,
    pub stop: Stop,
    server: Mutex<Option<Proc>>,
    pub found: Mutex<Found>,
    /// The last time the page was drawn.
    seen: Mutex<Instant>,
    quit: AtomicBool,
}
impl Hub {
    pub fn new(adb: Adb) -> Result<Arc<Self>> {
        Ok(Arc::new(Self { adb, stop: Stop::new()?, server: Default::default(), found: Default::default(), seen: Mutex::new(Instant::now()), quit: Default::default() }))
    }
    /// Starts the server, unless it runs.
    pub fn serve(&self) -> Result<()> {
        let mut server = self.server.lock().unwrap();
        if server.as_mut().is_some_and(|child| matches!(child.0.try_wait(), Ok(None))) {
            return Ok(());
        }
        let mut cmd = self.adb.program("adb.exe");
        // In the foreground, so it is our child and no daemon of its own.
        cmd.args(["-P", &self.adb.port.to_string(), "nodaemon", "server"]);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        *server = Some(self.stop.spawn(cmd)?);
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.adb.port));
        let until = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err() {
            if Instant::now() > until {
                return Err("adb server did not start".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
    /// Whether the server runs. Never waits for it.
    pub fn serving(&self) -> bool {
        let Ok(mut server) = self.server.try_lock() else { return false };
        server.as_mut().is_some_and(|child| matches!(child.0.try_wait(), Ok(None)))
    }
    /// One adb command on our server.
    pub fn adb(&self, args: &[&str], input: Option<&str>) -> Result<String> {
        self.serve()?;
        self.adb.run(&self.stop, args, input)
    }
    pub fn look(&self) -> Found {
        match self.adb(&["devices", "-l"], None).map_err(err) {
            Ok(output) => Found { devices: adb::devices(&output), no_driver: usb::phone_without_driver(), error: None, looked: true },
            Err(e) => Found { error: Some(e), looked: true, ..Default::default() },
        }
    }
    pub fn seen(&self) {
        *self.seen.lock().unwrap() = Instant::now();
    }
    /// Looks for phones again and again, as long as the page is on the screen.
    pub fn watch(self: &Arc<Self>, ctx: &Context) {
        let (hub, ctx) = (self.clone(), ctx.clone());
        std::thread::spawn(move || {
            while !hub.quit.load(SeqCst) {
                if hub.seen.lock().unwrap().elapsed() < Duration::from_secs(4) {
                    let found = hub.look();
                    let changed = {
                        let mut known = hub.found.lock().unwrap();
                        let changed = *known != found;
                        *known = found;
                        changed
                    };
                    if changed {
                        ctx.request_repaint();
                    }
                }
                std::thread::sleep(Duration::from_millis(1500));
            }
        });
    }
    /// Ends the server and every adb command, for good.
    pub fn end(&self) {
        self.quit.store(true, SeqCst);
        self.stop.cancel();
        self.server.lock().unwrap().take();
    }
}
