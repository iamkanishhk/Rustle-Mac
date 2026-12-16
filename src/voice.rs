//! Voice search: one spoken phrase turned into text by Windows' own speech recognition.
//! Windows sends the audio to Microsoft ("Online speech recognition" in its privacy
//! settings); the app itself keeps and sends nothing.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::Receiver;

/// Voice search uses Windows' built-in speech recognizer.
pub const SUPPORTED: bool = cfg!(windows);

/// Why nothing came of it.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// "Online speech recognition" is off in Windows' privacy settings.
    SpeechOff,
    /// Windows won't let desktop apps use the microphone, or there's none.
    Microphone,
    /// Nothing was said, or nothing that could be made out.
    Nothing,
    Other(String),
}

/// One go at listening.
pub struct Listening {
    pub heard: Receiver<Result<String, Failure>>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Listens for one phrase on a thread of its own. `wake` is called once it's done.
pub fn listen(wake: impl FnOnce() + Send + 'static) -> Listening {
    let (tx, heard) = crossbeam_channel::bounded(1);
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let spawned = std::thread::Builder::new().name("voice-search".into()).spawn(move || {
        let said = recognize(&stop);
        if let Err(e) = &said {
            log::info!("voice search: {e:?}");
        }
        let _ = tx.send(said);
        wake();
    });
    if let Err(e) = spawned {
        log::warn!("voice search: {e}");
    }
    Listening { heard, cancel }
}

/// What was said, as a search: no full stop or spaces around it.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn tidy(said: &str) -> String {
    said.trim().trim_end_matches(['.', '?', '!', '。']).trim().to_owned()
}

#[cfg(windows)]
fn recognize(cancel: &AtomicBool) -> Result<String, Failure> {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

    // SAFETY: this thread's own, undone below once everything made in it is gone.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let said = recognize_here(cancel);
    if com.is_ok() {
        // SAFETY: pairs with the call above that succeeded.
        unsafe { CoUninitialize() };
    }
    said
}

#[cfg(windows)]
fn failure(e: windows::core::Error) -> Failure {
    match e.code().0 as u32 {
        // The speech privacy policy hasn't been accepted.
        0x8004_5509 => Failure::SpeechOff,
        // Access denied, or no microphone to open.
        0x8007_0005 | 0xC00D_36B2 | 0xC00D_ABE0 => Failure::Microphone,
        code => Failure::Other(format!("0x{code:08X} {}", e.message())),
    }
}

#[cfg(windows)]
fn recognize_here(cancel: &AtomicBool) -> Result<String, Failure> {
    use windows::Media::SpeechRecognition::{SpeechRecognitionResultStatus as Status, SpeechRecognitionScenario, SpeechRecognitionTopicConstraint, SpeechRecognizer};
    use windows::core::HSTRING;

    let recognizer = SpeechRecognizer::new().map_err(failure)?;
    let topic = SpeechRecognitionTopicConstraint::Create(SpeechRecognitionScenario::WebSearch, &HSTRING::from("search")).map_err(failure)?;
    recognizer.Constraints().and_then(|c| c.Append(&topic)).map_err(failure)?;
    let compiled = recognizer.CompileConstraintsAsync().and_then(|op| op.join()).and_then(|r| r.Status()).map_err(failure)?;
    if compiled != Status::Success {
        return Err(Failure::Other(format!("constraints: {compiled:?}")));
    }
    let op = recognizer.RecognizeAsync().map_err(failure)?;
    // 0 is AsyncStatus::Started.
    while op.Status().map_err(failure)?.0 == 0 {
        if cancel.load(Ordering::Relaxed) {
            let _ = op.Cancel();
            return Err(Failure::Nothing);
        }
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    let result = op.GetResults().map_err(failure)?;
    let status = result.Status().map_err(failure)?;
    let text = tidy(&result.Text().map_err(failure)?.to_string());
    match status {
        Status::Success if !text.is_empty() => Ok(text),
        Status::Success | Status::TimeoutExceeded | Status::UserCanceled | Status::PauseLimitExceeded => Err(Failure::Nothing),
        Status::MicrophoneUnavailable | Status::AudioQualityFailure => Err(Failure::Microphone),
        other => Err(Failure::Other(format!("{other:?}"))),
    }
}

#[cfg(not(windows))]
fn recognize(_: &AtomicBool) -> Result<String, Failure> {
    Err(Failure::Other("only on Windows".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_said_is_tidied_into_a_search() {
        assert_eq!(tidy("  Daft Punk. "), "Daft Punk");
        assert_eq!(tidy("who are you?"), "who are you");
        assert_eq!(tidy("."), "");
    }

    /// Needs Windows' speech parts; it gets ready to listen without opening the microphone.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn windows_can_get_ready_to_listen() {
        use windows::Media::SpeechRecognition::{SpeechRecognitionScenario, SpeechRecognitionTopicConstraint, SpeechRecognizer};
        use windows::core::HSTRING;
        let recognizer = SpeechRecognizer::new().expect("a recognizer");
        let topic = SpeechRecognitionTopicConstraint::Create(SpeechRecognitionScenario::WebSearch, &HSTRING::from("search")).unwrap();
        recognizer.Constraints().unwrap().Append(&topic).unwrap();
        let status = recognizer.CompileConstraintsAsync().unwrap().join().unwrap().Status().unwrap();
        println!("language {:?}, constraints {status:?}", recognizer.CurrentLanguage().and_then(|l| l.DisplayName()));
    }
}
