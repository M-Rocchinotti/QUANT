//! Speech to text for the assistant. It records until the user stops talking
//! and lets the Whisper filter of FFmpeg write it down. No sound leaves this PC.
use super::*;
use quant::narration_core::{RATE, Wav};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write as _},
    process::{Command, Stdio},
};

/// Whisper "small" knows about 100 languages and is quick enough without a
/// graphics card. MIT license: https://huggingface.co/ggerganov/whisper.cpp
const MODEL: &str = "ggml-small-q5_1.bin";
const ADDRESS: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small-q5_1.bin";
const SIZE: u64 = 190_085_487;
const DIGEST: &str = "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb";
/// Longest question, and how long to wait for the first word.
const LONGEST: f32 = 30.;
const PATIENCE: f32 = 6.;
/// This much silence ends the question.
const PAUSE: f32 = 1.4;

#[derive(Clone, PartialEq, Debug)]
pub enum Phase {
    /// Loaded percent of the model.
    Download(u64),
    /// Loudness from 0 to 1.
    Listen(f32),
    Write,
    Done(Result<String>),
}
pub struct Job {
    phase: Arc<Mutex<Phase>>,
    alive: Arc<AtomicBool>,
    /// The user has finished before the pause.
    enough: Arc<AtomicBool>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.alive.store(false, SeqCst);
    }
}
impl Job {
    fn start(first: Phase, ctx: &Context, work: impl FnOnce(&dyn Fn(Phase), &AtomicBool, &AtomicBool) -> Result<String> + Send + 'static) -> Self {
        let job = Self { phase: Arc::new(Mutex::new(first)), alive: Arc::new(AtomicBool::new(true)), enough: Default::default() };
        let (phase, alive, enough, ctx) = (job.phase.clone(), job.alive.clone(), job.enough.clone(), ctx.clone());
        std::thread::spawn(move || {
            let show = |p| {
                *phase.lock().unwrap() = p;
                ctx.request_repaint();
            };
            show(Phase::Done(work(&show, &alive, &enough)));
        });
        job
    }
    /// An empty result means that the question can start. It must not start
    /// on its own later, when the user opens the hidden window again.
    pub fn download(ctx: &Context, hwnd: isize) -> Self {
        Self::start(Phase::Download(0), ctx, move |show, alive, _| {
            download(&folder(), show, alive)?;
            if visible(hwnd) { Ok(String::new()) } else { Err("cancelled".into()) }
        })
    }
    pub fn listen(ctx: &Context, hwnd: isize) -> Self {
        Self::start(Phase::Listen(0.), ctx, move |show, alive, enough| {
            let folder = folder();
            tidy(&folder);
            let work = tempfile::tempdir_in(&folder).map_err(err)?;
            let file = work.path().join("speech.wav");
            if !record(&file, show, &|| alive.load(SeqCst) && visible(hwnd), enough)? {
                return Err("silence".into());
            }
            show(Phase::Write);
            transcribe(&folder, work.path(), alive)
        })
    }
    pub fn phase(&self) -> Phase {
        self.phase.lock().unwrap().clone()
    }
    pub fn finish(&self) {
        self.enough.store(true, SeqCst);
    }
}
/// Windows does not redraw a hidden window, so the page cannot notice it itself.
fn visible(hwnd: isize) -> bool {
    hwnd == 0 || unsafe { IsWindowVisible(hwnd as _) != 0 && IsIconic(hwnd as _) == 0 }
}
/// Removes recordings and partial downloads that a closed QUANT left behind.
fn tidy(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let old = || entry.metadata().and_then(|m| m.modified()).ok()?.elapsed().ok();
        if entry.file_name().to_string_lossy().starts_with(".tmp") && old().is_some_and(|age| age > Duration::from_secs(3600)) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}
fn folder() -> PathBuf {
    dir().join("speech")
}
pub fn ready() -> bool {
    fs::metadata(folder().join(MODEL)).is_ok_and(|m| m.len() == SIZE)
}
fn download(folder: &Path, show: &dyn Fn(Phase), alive: &AtomicBool) -> Result<()> {
    fs::create_dir_all(folder).map_err(err)?;
    tidy(folder);
    let work = tempfile::tempdir_in(folder).map_err(err)?;
    let part = work.path().join(MODEL);
    let curl = PathBuf::from(std::env::var_os("SystemRoot").ok_or("Windows")?).join(r"System32\curl.exe");
    let mut child = engine::hidden(Command::new(curl))
        .args(["-q", "--fail", "--silent", "--location", "--proto", "=https", "--max-time", "1800", "--speed-limit", "1", "--speed-time", "20"])
        .arg(ADDRESS)
        // The data goes through QUANT, so curl ends together with it.
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(err)?;
    let saved = save(child.stdout.take().unwrap(), &part, show, alive);
    if saved.is_err() {
        let _ = child.kill();
    }
    let done = child.wait().map_err(err)?.success();
    let digest = saved?;
    if !done {
        return Err("network".into());
    }
    if digest != DIGEST {
        return Err("damaged".into());
    }
    fs::rename(part, folder.join(MODEL)).map_err(err)
}
/// Writes the incoming model to a file and returns its SHA-256.
fn save(mut data: impl Read, file: &Path, show: &dyn Fn(Phase), alive: &AtomicBool) -> Result<String> {
    let mut out = fs::File::create(file).map_err(err)?;
    let mut hash = Sha256::new();
    let (mut size, mut percent) = (0, 0);
    let mut buffer = vec![0; 1 << 16];
    loop {
        let n = data.read(&mut buffer).map_err(err)?;
        if !alive.load(SeqCst) {
            return Err("cancelled".into());
        }
        if n == 0 {
            return Ok(format!("{:x}", hash.finalize()));
        }
        size += n as u64;
        if size > SIZE {
            return Err("damaged".into());
        }
        hash.update(&buffer[..n]);
        out.write_all(&buffer[..n]).map_err(err)?;
        if size * 100 / SIZE != percent {
            percent = size * 100 / SIZE;
            show(Phase::Download(percent));
        }
    }
}

/// Notices when somebody starts and stops talking.
struct Ear {
    /// Loudness of the quiet room.
    floor: f32,
    /// The quietest piece of the first moment.
    first: f32,
    seconds: f32,
    quiet: f32,
    spoken: f32,
}
impl Default for Ear {
    fn default() -> Self {
        Self { floor: 0.004, first: 1., seconds: 0., quiet: 0., spoken: 0. }
    }
}
impl Ear {
    /// Takes the loudness of the next piece. Returns true when the question is over.
    fn hear(&mut self, level: f32, seconds: f32) -> bool {
        self.seconds += seconds;
        // A fan or a street is there before the first word. The limit keeps
        // somebody audible who talks at once. Many devices start with zeros.
        if self.seconds < 0.4 && level > 0.0005 {
            self.first = self.first.min(level);
            self.floor = self.first.clamp(0.004, 0.012);
        }
        if level > (self.floor * 3.).max(0.008) {
            self.spoken += seconds;
            self.quiet = 0.;
            // Steady noise such as a fan slowly becomes the new floor.
            self.floor = (self.floor * (1. + 0.3 * seconds)).min(0.05);
        } else {
            self.quiet += seconds;
            self.floor += (level - self.floor) * (seconds * 2.).min(1.);
        }
        self.seconds > LONGEST || if self.heard() { self.quiet > PAUSE } else { self.seconds > PATIENCE }
    }
    /// A click of the mouse is shorter than any word.
    fn heard(&self) -> bool {
        self.spoken > 0.2
    }
}
/// Records the default microphone. Returns false if nobody spoke.
fn record(file: &Path, show: &dyn Fn(Phase), wanted: &dyn Fn() -> bool, enough: &AtomicBool) -> Result<bool> {
    const PIECE: usize = RATE as usize / 20;
    let mut wav = Wav::create(file.into()).map_err(err)?;
    let mut ear = Ear::default();
    let mut failed = None;
    let start = Instant::now();
    let open = AtomicBool::new(true);
    let mut mono = Vec::with_capacity(PIECE);
    sound::microphone("", &open, |samples| {
        while samples.len() >= 2 {
            let (l, r) = (samples.pop_front().unwrap(), samples.pop_front().unwrap());
            mono.push((l + r) * 0.5);
            if mono.len() < PIECE {
                continue;
            }
            let level = (mono.iter().map(|x| x * x).sum::<f32>() / PIECE as f32).sqrt();
            failed = wav.write(&mono).err();
            mono.clear();
            show(Phase::Listen((level * 8.).min(1.)));
            if ear.hear(level, PIECE as f32 / RATE as f32) || failed.is_some() {
                open.store(false, SeqCst);
                return;
            }
        }
        // Some virtual microphones open but never send a sound.
        let stuck = start.elapsed().as_secs_f32() > LONGEST + 5.;
        if enough.load(SeqCst) || !wanted() || stuck {
            open.store(false, SeqCst);
        }
    })
    .map_err(|_| "microphone")?;
    if let Some(e) = failed {
        return Err(err(e));
    }
    wav.finish().map_err(err)?;
    if !wanted() {
        return Err("cancelled".into());
    }
    Ok(ear.heard() || enough.load(SeqCst))
}
/// Turns `speech.wav` in the work folder into text. Relative names keep drive
/// letters and spaces out of the filter options.
fn transcribe(folder: &Path, work: &Path, alive: &AtomicBool) -> Result<String> {
    let name = work.file_name().unwrap().to_string_lossy();
    let filter = format!("whisper=model={MODEL}:language=auto:queue={LONGEST}:format=text:destination={name}/text.txt");
    let mut child = engine::hidden(Command::new(engine::tools().join("ffmpeg.exe")))
        .current_dir(folder)
        .args(["-v", "error", "-i", &format!("{name}/speech.wav"), "-vn", "-af", &filter, "-f", "null", "-"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(err)?;
    let done = loop {
        if let Some(status) = child.try_wait().map_err(err)? {
            break status;
        }
        if !alive.load(SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("cancelled".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let text = fs::read_to_string(work.join("text.txt")).unwrap_or_default();
    if !done.success() {
        return Err("whisper".into());
    }
    let text = clean(&text);
    if text.is_empty() { Err("silence".into()) } else { Ok(text) }
}
/// Joins the lines and leaves out notes such as "[Music]".
fn clean(text: &str) -> String {
    let note = |line: &&str| !(line.starts_with(['[', '(', '*']) && line.ends_with([']', ')', '*']));
    text.lines().map(str::trim).filter(|l| !l.is_empty()).filter(note).collect::<Vec<_>>().join(" ")
}
pub fn reason(error: &str, en: bool) -> String {
    let t = |a, b| layout::tr(en, a, b);
    match error {
        "silence" => t("Nic jsem neslyšel. Je ve Windows vybraný správný mikrofon?", "I heard nothing. Is the right microphone selected in Windows?"),
        "microphone" => t("Mikrofon nejde otevřít. Zkontroluj ho a soukromí ve Windows.", "The microphone cannot be opened. Check it and the Windows privacy settings."),
        "network" => t("Stažení se nepovedlo. Zkontroluj připojení.", "The download failed. Check your connection."),
        "damaged" => t("Stažený soubor nesouhlasí, proto jsem ho smazal.", "The downloaded file did not match, so it was removed."),
        "cancelled" => "",
        _ => t("Řeč se nepodařilo přepsat.", "The speech could not be written down."),
    }
    .into()
}

#[test]
fn a_pause_ends_the_question() {
    let run = |levels: &[(f32, f32)]| {
        let mut ear = Ear::default();
        for (level, seconds) in levels {
            for _ in 0..(seconds / 0.05) as u32 {
                if ear.hear(*level, 0.05) {
                    return (ear.heard(), (ear.seconds * 10.).round() / 10.);
                }
            }
        }
        (ear.heard(), -1.)
    };
    // Short gaps between words belong to the question.
    let (heard, end) = run(&[(0.002, 1.), (0.08, 1.), (0.002, 0.8), (0.08, 1.), (0.002, 9.)]);
    assert!(heard && (5.1..5.5).contains(&end), "{end}");
    let (heard, end) = run(&[(0.002, 20.)]);
    assert!(!heard && end < 6.3, "{end}");
    assert!(!run(&[(0.002, 1.), (0.3, 0.1), (0.002, 20.)]).0);
    // Quiet voice over a humming room.
    assert!(run(&[(0.006, 2.), (0.03, 1.), (0.006, 9.)]).0);
    assert!(run(&[(0.1, 60.)]).1 <= 30.1);
    // Loud fan: it is not a word, and the pause after the question still counts.
    let (heard, end) = run(&[(0., 0.1), (0.025, 3.), (0.15, 1.), (0.025, 9.)]);
    assert!(heard && (5.3..5.8).contains(&end), "{end}");
    let (heard, end) = run(&[(0.025, 20.)]);
    assert!(!heard && end < 6.3, "{end}");
    // Somebody talks before the microphone is ready.
    assert!(run(&[(0.06, 1.), (0.002, 9.)]).0);
}
#[test]
fn a_download_stops_and_checks_its_size() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("model");
    let seen = std::cell::Cell::new(0);
    let show = |p| if let Phase::Download(n) = p { seen.set(n) };
    let run = |data: &mut dyn Read, alive| save(data, &file, &show, &AtomicBool::new(alive));
    assert_eq!(run(&mut std::io::empty(), true).unwrap(), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    run(&mut std::io::repeat(1).take(SIZE / 50), true).unwrap();
    assert!((1..=2).contains(&seen.get()));
    assert_eq!(run(&mut std::io::repeat(1), false).unwrap_err(), "cancelled");
}
#[test]
fn a_hidden_window_never_listens() {
    // No window has this handle.
    assert!(!visible(-2) && visible(0));
}
#[test]
fn notes_are_not_words() {
    assert_eq!(clean(" Öffne die \n\n Stoppuhr.\n[Musik]\n"), "Öffne die Stoppuhr.");
    assert_eq!(clean("[BLANK_AUDIO]\n(wind)"), "");
}
/// Loads the model into the folder in QUANT_SPEECH and writes down its recordings:
/// `cargo test -- --ignored writes_down`.
#[test]
#[ignore = "Downloads the speech model"]
fn writes_down_recordings() {
    let folder = PathBuf::from(std::env::var_os("QUANT_SPEECH").unwrap());
    if !folder.join(MODEL).is_file() {
        download(&folder, &|_| {}, &AtomicBool::new(true)).unwrap();
    }
    let files = fs::read_dir(&folder).unwrap().flatten().map(|f| f.path());
    for file in files.filter(|f| f.extension().is_some_and(|e| e == "wav")) {
        let work = tempfile::tempdir_in(&folder).unwrap();
        fs::copy(&file, work.path().join("speech.wav")).unwrap();
        let start = Instant::now();
        println!("{}: {:?} in {:?}", file.display(), transcribe(&folder, work.path(), &AtomicBool::new(true)), start.elapsed());
    }
}
/// Listens to the real microphone for up to 6 seconds.
#[test]
#[ignore = "Uses the real microphone"]
fn records_a_question() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.wav");
    let result = record(&file, &|_| {}, &|| true, &AtomicBool::new(false));
    println!("{result:?}, {} bytes", fs::metadata(&file).unwrap().len());
    assert!(result.is_ok());
}
