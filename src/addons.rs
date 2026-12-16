//! Local and HTTP add-ons. Local add-ons read FLAC and WAV files from folders you
//! pick, which play through the same player as everything else (equalizer, crossfade,
//! lyrics by artist and title) and show as "Lossless" because those files are.
//!
//! User-installed HTTP music sources are handled by the remote module.
//!
//! The files are listed in Library > Downloaded, as songs with the id `local:<hash of
//! the path>`; `downloads::open` plays them from the file. Rustle never moves, edits or
//! deletes them.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};

use crate::model::{Link, Track};

pub mod remote;

/// The files' extensions the player decodes. Only FLAC, WAV and Apple Lossless are called lossless.
const EXTENSIONS: [&str; 5] = ["flac", "wav", "mp3", "m4a", "ogg"];
/// How deep into a folder to look, and the most files taken from all of them.
const DEPTH: usize = 8;
const MOST: usize = 20_000;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Config {
    pub enabled: bool,
    pub folders: Vec<PathBuf>,
    /// The add-on files switched on, by their file name without `.json`.
    #[serde(default)]
    pub on: Vec<String>,
    #[serde(default)]
    remote: Vec<remote::Addon>,
}

/// An add-on file: `<name>.json` in the add-ons folder. It names folders of the listener's
/// own lossless files; it can't run code or reach the network.
#[derive(Deserialize)]
struct Manifest {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    folders: Vec<PathBuf>,
}

/// An add-on file as Settings shows it.
#[derive(Clone)]
pub struct Addon {
    pub id: String,
    pub name: String,
    pub description: String,
    pub folders: Vec<PathBuf>,
    pub enabled: bool,
    /// Why it can't be used, if it can't.
    pub error: Option<String>,
}

const KIND: &str = "lossless-folder";

const README: &str = "Rustle folder add-ons\r\n\r\nEach folder add-on is one .json file in this folder. Switch it on in Settings > Playback > Add-ons, then press Reload after changing files.\r\n\r\nCopy example.json.sample to something.json and edit its folder path.\r\nTo install an HTTP music addon, use Add by URL in the same settings section.\r\n";
const EXAMPLE: &str = "{\r\n  \"name\": \"My FLAC library\",\r\n  \"description\": \"Albums I ripped from my own CDs\",\r\n  \"type\": \"lossless-folder\",\r\n  \"folders\": [\"C:\\\\Users\\\\you\\\\Music\\\\FLAC\"]\r\n}\r\n";

struct State {
    file: PathBuf,
    config: Config,
    /// Files found by the last look, while it's running or after.
    found: usize,
    scanning: bool,
    /// A folder the picker returned, for the settings page to take.
    picked: Option<PathBuf>,
    /// The add-on files, as last read.
    addons: Vec<Addon>,
    dir: PathBuf,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State { file: PathBuf::new(), config: Config::default(), found: 0, scanning: false, picked: None, addons: Vec::new(), dir: PathBuf::new() }));

fn lock() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn init(data_dir: &Path) {
    let file = data_dir.join("addons.json");
    let config: Config = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    {
        let mut st = lock();
        st.file = file;
        st.config = config;
        st.dir = data_dir.join("addons");
        if std::fs::create_dir_all(&st.dir).is_ok() {
            for (name, text) in [("README.txt", README), ("example.json.sample", EXAMPLE)] {
                let path = st.dir.join(name);
                if !path.exists() {
                    let _ = std::fs::write(path, text);
                }
            }
        }
    }
    rescan();
}

pub fn config() -> Config {
    lock().config.clone()
}

pub fn found() -> usize {
    lock().found
}

pub fn scanning() -> bool {
    lock().scanning
}

pub fn set_enabled(on: bool) {
    lock().config.enabled = on;
    save();
    rescan();
}

pub fn add_folder(dir: PathBuf) {
    {
        let mut st = lock();
        if !st.config.folders.contains(&dir) {
            st.config.folders.push(dir);
        }
    }
    save();
    rescan();
}

pub fn remove_folder(dir: &Path) {
    lock().config.folders.retain(|d| d != dir);
    save();
    rescan();
}

pub fn list() -> Vec<Addon> {
    lock().addons.clone()
}

pub fn set_addon(id: &str, on: bool) {
    {
        let mut st = lock();
        st.config.on.retain(|x| x != id);
        if on {
            st.config.on.push(id.to_owned());
        }
        if let Some(a) = st.addons.iter_mut().find(|a| a.id == id) {
            a.enabled = on;
        }
    }
    save();
    rescan();
}

/// Show the add-ons folder in the file manager.
pub fn open_dir() {
    let dir = lock().dir.clone();
    let opener = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    if let Err(e) = std::process::Command::new(opener).arg(dir).spawn() {
        log::warn!("add-ons: couldn't open the folder: {e}");
    }
}

/// The add-on files in `dir`, by name; `on` says which are switched on.
fn read_addons(dir: &Path, on: &[String]) -> Vec<Addon> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json"))).collect();
    files.sort();
    files
        .into_iter()
        .filter_map(|file| {
            let id = file.file_stem()?.to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            // Notepad may have put a byte order mark first.
            let parsed: Result<Manifest, _> = serde_json::from_str(text.trim_start_matches('\u{feff}'));
            Some(match parsed {
                Ok(m) => {
                    let error = (m.kind != KIND).then(|| format!("unknown type \"{}\"", m.kind));
                    let folders = m.folders.iter().map(|f| dir.join(f)).collect();
                    Addon { enabled: error.is_none() && on.contains(&id), id, name: m.name, description: m.description, folders, error }
                }
                Err(e) => Addon { id: id.clone(), name: id, description: String::new(), folders: Vec::new(), enabled: false, error: Some(e.to_string()) },
            })
        })
        .collect()
}

/// Ask for a folder; the settings page takes it with [`take_picked`].
pub fn pick_folder(ctx: &egui::Context) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if let Some(dir) = rfd::FileDialog::new().set_title("Folder of FLAC / WAV files").pick_folder() {
            lock().picked = Some(dir);
            ctx.request_repaint();
        }
    });
}

pub fn take_picked() -> Option<PathBuf> {
    lock().picked.take()
}

fn save() {
    let st = lock();
    if st.file.as_os_str().is_empty() {
        return;
    }
    if let Err(e) = write_config(&st.file, &st.config) {
        log::warn!("add-ons: couldn't save the settings: {e}");
    }
}

fn write_config(file: &Path, config: &Config) -> anyhow::Result<()> {
    let temporary = file.with_extension("json.tmp");
    std::fs::write(&temporary, serde_json::to_vec_pretty(config)?)?;
    std::fs::rename(temporary, file)?;
    Ok(())
}

/// List the folders again, off the UI thread: the files that are there become songs, and
/// any from a folder that's gone (or the add-on being off) stop being.
pub fn rescan() {
    {
        let mut st = lock();
        if st.scanning {
            // One at a time; this one will look again once more when it's done.
            RERUN.store(true, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        st.scanning = true;
    }
    std::thread::spawn(|| {
        loop {
            RERUN.store(false, std::sync::atomic::Ordering::Relaxed);
            let config = config();
            let mut tracks = Vec::new();
            let dir_of_addons = lock().dir.clone();
            let addons = if dir_of_addons.as_os_str().is_empty() { Vec::new() } else { read_addons(&dir_of_addons, &config.on) };
            lock().addons = addons.clone();
            let mut folders: Vec<PathBuf> = if config.enabled { config.folders.clone() } else { Vec::new() };
            folders.extend(addons.iter().filter(|a| a.enabled).flat_map(|a| a.folders.iter().cloned()));
            folders.sort();
            folders.dedup();
            {
                for dir in &folders {
                    walk(dir, 0, &mut tracks);
                    if tracks.len() >= MOST {
                        break;
                    }
                }
            }
            let ids: std::collections::HashSet<String> = tracks.iter().map(|(t, _, _)| t.id.clone()).collect();
            crate::downloads::forget_external(&ids);
            let n = tracks.len();
            for (track, path, ms) in tracks {
                crate::downloads::add_external(&track, path, ms);
            }
            crate::downloads::flush_index();
            lock().found = n;
            log::info!("add-ons: {n} lossless file(s) from {} folder(s), {} add-on file(s)", folders.len(), lock().addons.len());
            if !RERUN.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
        }
        lock().scanning = false;
    });
}

static RERUN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The songs in a folder and those under it, for a source of the listener's own.
pub(crate) fn scan(dir: &Path) -> Vec<(Track, PathBuf, u64)> {
    let mut out = Vec::new();
    walk(dir, 0, &mut out);
    out
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<(Track, PathBuf, u64)>) {
    if depth > DEPTH || out.len() >= MOST {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            walk(&p, depth + 1, out);
        } else if p.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
            && let Some(found) = read(&p)
        {
            out.push(found);
        }
    }
}

/// One file as a song: its tags (title, artist, album, track number) or its file name,
/// and what it's encoded as, which the player's label says.
fn read(path: &Path) -> Option<(Track, PathBuf, u64)> {
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::{MetadataOptions, StandardTagKey};
    use symphonia::core::probe::Hint;
    let file = std::fs::File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    hint.with_extension(&ext);
    let mut probed = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default()).ok()?;
    let (codec, rate, bits, frames) = {
        use symphonia::core::codecs::{CODEC_TYPE_AAC, CODEC_TYPE_ALAC, CODEC_TYPE_MP3, CODEC_TYPE_VORBIS};
        let t = probed.format.default_track()?;
        // What's really in the file, which the extension of an .m4a or .ogg doesn't say.
        let codec = match t.codec_params.codec {
            CODEC_TYPE_ALAC => "alac",
            CODEC_TYPE_AAC => "aac",
            CODEC_TYPE_MP3 => "mp3",
            CODEC_TYPE_VORBIS => "vorbis",
            _ if ext == "flac" => "flac",
            _ if ext == "wav" => "wav",
            // Something the player can't decode (Opus in an .ogg, say): left out.
            _ => return None,
        };
        (codec, t.codec_params.sample_rate?, t.codec_params.bits_per_sample, t.codec_params.n_frames)
    };
    let (mut title, mut artist, mut album, mut nr) = (None, None, None, None);
    let mut take = |rev: &symphonia::core::meta::MetadataRevision| {
        for tag in rev.tags() {
            let text = tag.value.to_string();
            match tag.std_key {
                Some(StandardTagKey::TrackTitle) => title = title.take().or(Some(text)),
                Some(StandardTagKey::Artist) => artist = artist.take().or(Some(text)),
                Some(StandardTagKey::Album) => album = album.take().or(Some(text)),
                Some(StandardTagKey::TrackNumber) => nr = nr.or(text.split('/').next().and_then(|n| n.trim().parse::<u16>().ok())),
                _ => {}
            }
        }
    };
    if let Some(rev) = probed.format.metadata().current() {
        take(rev);
    }
    if let Some(rev) = probed.metadata.get().as_ref().and_then(|m| m.current()) {
        take(rev);
    }
    let ms = frames.map_or(0, |f| f * 1000 / u64::from(rate));
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    let id = id_of(path);
    let label = label_of(codec, rate, bits);
    crate::quality::note(&id, label);
    let track = Track {
        id,
        title: title.filter(|t| !t.trim().is_empty()).unwrap_or(stem),
        artists: artist.filter(|a| !a.trim().is_empty()).map(|name| vec![Link { name, id: None }]).unwrap_or_default(),
        album: album.filter(|a| !a.trim().is_empty()).map(|name| Link { name, id: None }),
        duration: (ms > 0).then_some((ms / 1000) as u32),
        track_nr: nr,
        ..Track::default()
    };
    Some((track, path.to_path_buf(), ms))
}

/// The id a file's song has: stable for the same path.
pub fn id_of(path: &Path) -> String {
    use md5::{Digest, Md5};
    let sum = Md5::digest(path.to_string_lossy().to_lowercase().as_bytes());
    format!("local:{}", sum.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// Whether a song is one of these files.
pub fn is_local(id: &str) -> bool {
    id.starts_with("local:")
}

/// "Lossless {b7} FLAC 44.1 kHz / 16-bit" for what keeps every sample of the recording
/// (FLAC, WAV, Apple Lossless); the codec alone, with its rate, for what doesn't.
pub(crate) fn label_of(codec: &str, rate: u32, bits: Option<u32>) -> String {
    let khz = f64::from(rate) / 1000.0;
    let khz = if (khz - khz.round()).abs() < 0.001 { format!("{khz:.0}") } else { format!("{khz:.1}") };
    let (name, lossless) = match codec {
        "flac" => ("FLAC", true),
        "wav" => ("WAV", true),
        "alac" => ("Apple Lossless", true),
        "mp3" => ("MP3", false),
        "aac" => ("AAC", false),
        _ => ("Ogg Vorbis", false),
    };
    match (lossless, bits) {
        (true, Some(b)) => format!("Lossless \u{b7} {name} {khz} kHz / {b}-bit"),
        (true, None) => format!("Lossless \u{b7} {name} {khz} kHz"),
        (false, _) => format!("{name} {khz} kHz"),
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_has_the_same_id_each_time_whatever_its_case() {
        let a = id_of(Path::new(r"C:\Music\A.flac"));
        assert_eq!(a, id_of(Path::new(r"c:\music\a.FLAC")));
        assert!(is_local(&a) && !is_local("dQw4w9WgXcQ"));
        assert_ne!(a, id_of(Path::new(r"C:\Music\B.flac")));
    }

    #[test]
    fn the_label_says_what_the_file_is() {
        assert_eq!(label_of("flac", 44_100, Some(16)), "Lossless · FLAC 44.1 kHz / 16-bit");
        assert_eq!(label_of("flac", 96_000, Some(24)), "Lossless · FLAC 96 kHz / 24-bit");
        assert_eq!(label_of("wav", 48_000, None), "Lossless \u{b7} WAV 48 kHz");
        assert_eq!(label_of("mp3", 44_100, None), "MP3 44.1 kHz");
        assert_eq!(label_of("aac", 48_000, Some(16)), "AAC 48 kHz");
    }
}

#[cfg(test)]
mod decode_tests {
    /// A second of a 44.1 kHz stereo 16-bit WAV, as the player's decoder opens a file of any kind.
    fn wav() -> Vec<u8> {
        let (rate, frames) = (44_100u32, 4_410u32);
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + frames * 4).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&rate.to_le_bytes());
        v.extend_from_slice(&(rate * 4).to_le_bytes());
        v.extend_from_slice(&4u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&(frames * 4).to_le_bytes());
        for i in 0..frames {
            let s = ((i as f32 * 0.06).sin() * 12_000.0) as i16;
            v.extend_from_slice(&s.to_le_bytes());
            v.extend_from_slice(&s.to_le_bytes());
        }
        v
    }

    #[test]
    fn a_wav_file_decodes_to_its_samples() {
        let bytes = wav();
        let len = bytes.len() as u64;
        let dec = rodio::Decoder::builder().with_data(std::io::Cursor::new(bytes)).with_byte_len(len).with_seekable(true).with_coarse_seek(true).with_gapless(false).with_hint("wav").build().expect("a WAV opens");
        assert_eq!(rodio::Source::channels(&dec).get(), 2);
        assert_eq!(rodio::Source::sample_rate(&dec).get(), 44_100);
        assert!(dec.count() >= 4_410 * 2 - 8);
    }
}

#[cfg(test)]
mod manifest_tests {
    use super::*;

    #[test]
    fn an_add_on_file_is_read_and_a_bad_one_says_why() {
        let dir = std::env::temp_dir().join(format!("rustle-addons-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mine.json"), "\u{feff}{\"name\":\"Mine\",\"type\":\"lossless-folder\",\"folders\":[\"music\"]}").unwrap();
        std::fs::write(dir.join("other.json"), "{\"name\":\"Other\",\"type\":\"web\"}").unwrap();
        std::fs::write(dir.join("broken.json"), "{").unwrap();
        std::fs::write(dir.join("example.json.sample"), "{}").unwrap();
        let on = ["mine".to_owned(), "other".to_owned()];
        let found = read_addons(&dir, &on);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["broken", "mine", "other"]);
        assert!(found[0].error.is_some() && !found[0].enabled);
        assert!(found[1].enabled && found[1].error.is_none() && found[1].folders == [dir.join("music")]);
        assert!(!found[2].enabled && found[2].error.is_some());
    }
}

#[cfg(test)]
mod format_tests {
    /// Run with `RUSTLE_QA_MEDIA=<folder>`: every file there is listed and decodes through
    /// the player's own decoder.
    #[test]
    #[ignore]
    fn every_local_format_is_listed_and_decodes() {
        let dir = std::env::var("RUSTLE_QA_MEDIA").expect("RUSTLE_QA_MEDIA");
        let mut found = Vec::new();
        super::walk(std::path::Path::new(&dir), 0, &mut found);
        let files = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(found.len(), files);
        for (track, path, _) in found {
            let shared = crate::stream::Shared::from_bytes_with(std::fs::read(&path).unwrap(), 2000, None, true);
            let samples = crate::stream::decoder(shared, true).unwrap_or_else(|e| panic!("{path:?}: {e}")).count();
            println!("{} -> {samples} samples, {:?}", path.display(), crate::quality::of(&track.id));
            assert!(samples > 100_000, "{path:?}: {samples}");
        }
    }
}
