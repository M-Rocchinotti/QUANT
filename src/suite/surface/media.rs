// The title of what is playing, from the Windows media session manager.
use std::cell::RefCell;
use windows::{
    Media::Control::GlobalSystemMediaTransportControlsSessionManager as Manager,
    Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx},
};

// Only the media title is read, and only while Island is enabled.
/// "Title  ·  Artist" of the current session, or empty. Call it from one background thread.
pub fn title() -> String {
    thread_local! {
        static MANAGER: RefCell<Option<Manager>> = const { RefCell::new(None) };
    }
    MANAGER.with_borrow_mut(|manager| {
        if manager.is_none() {
            // A failed start is tried again on the next call.
            if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
                return String::new();
            }
            *manager = Manager::RequestAsync().and_then(|op| op.join()).ok();
        }
        manager
            .as_ref()
            .and_then(|m| read(m).ok())
            .unwrap_or_default()
    })
}

fn read(manager: &Manager) -> windows::core::Result<String> {
    let session = manager.GetCurrentSession()?;
    let media = session.TryGetMediaPropertiesAsync()?.join()?;
    Ok(join(&media.Title()?, &media.Artist()?))
}

/// Joins the two and keeps at most 511 UTF-16 units.
fn join(title: &[u16], artist: &[u16]) -> String {
    let mut s: Vec<u16> = title.iter().copied().take_while(|&c| c != 0).collect();
    if !artist.is_empty() {
        s.extend("  ·  ".encode_utf16());
        s.extend(artist.iter().copied().take_while(|&c| c != 0));
    }
    s.truncate(511);
    String::from_utf16_lossy(&s)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn titles() {
        let units = |s: &str| s.encode_utf16().collect::<Vec<_>>();
        assert_eq!(join(&units("Song"), &[]), "Song");
        assert_eq!(join(&units("Song"), &units("Band")), "Song  ·  Band");
        assert_eq!(join(&units(&"x".repeat(600)), &units("y")).len(), 511);
    }
}
