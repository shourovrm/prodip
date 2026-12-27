//! Background tints taken from the terminal's own background, so a band
//! stays readable in light and dark themes alike, as in Claude Code and
//! Codex. The terminal is asked once at the start. A tint is the background
//! moved a few percent toward black in a light theme or toward white in a
//! dark one; diff lines move toward red or green instead. A terminal that
//! does not tell its background gets no tints, and rows keep their pointer.
//! A terminal that does tell is asked again while no keys come, because a
//! theme switch sends no event Prodip can read.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crossterm::style::Color;

type Rgb = (u8, u8, u8);

static BACKGROUND: Mutex<Option<Rgb>> = Mutex::new(None);
/// Counts background changes, so lines drawn in the old tints are redrawn.
static GENERATION: AtomicU32 = AtomicU32::new(0);
/// Set when the terminal stopped answering; asking again would only make
/// the probe swallow keys.
static GAVE_UP: AtomicBool = AtomicBool::new(false);
/// An answer that comes later than this reaches the key reader, which takes
/// it for typed text, so the limit is far above a usual reply time.
#[cfg(unix)]
const REPLY_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Asks the terminal for its background. Call it in raw mode and while the
/// key reader is not reading, or the reader swallows the reply.
pub fn detect() {
    store(query_background());
}

/// Asks again when the terminal answered before; true when the background
/// changed, such as after a switch between light and dark themes.
pub fn recheck() -> bool {
    if background().is_none() || GAVE_UP.load(Ordering::Relaxed) {
        return false;
    }
    let Some(now) = query_background() else {
        GAVE_UP.store(true, Ordering::Relaxed);
        return false;
    };
    if background() == Some(now) {
        return false;
    }
    store(Some(now));
    true
}

pub fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

fn store(rgb: Option<Rgb>) {
    *BACKGROUND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = rgb;
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

fn background() -> Option<Rgb> {
    *BACKGROUND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Your messages in the conversation.
pub fn user_message() -> Option<Color> {
    tint(None, 6)
}

/// The row under the pointer in lists and dialogs.
pub fn selected() -> Option<Color> {
    tint(None, 12)
}

pub fn code() -> Option<Color> {
    tint(None, 4)
}

/// The strip that says another session waits for an answer.
pub fn notice() -> Option<Color> {
    tint(Some((0xff, 0xb7, 0x03)), 15)
}

pub fn removed() -> Option<Color> {
    tint(Some((0xe0, 0x5a, 0x4f)), 15)
}

pub fn added() -> Option<Color> {
    tint(Some((0x4f, 0xb0, 0x5a)), 15)
}

/// The background moved `percent` toward `toward`, or toward black or
/// white, whichever is further from it.
fn tint(toward: Option<Rgb>, percent: u32) -> Option<Color> {
    let background = background()?;
    let neutral = if is_light(background) {
        (0, 0, 0)
    } else {
        (255, 255, 255)
    };
    Some(mix(background, toward.unwrap_or(neutral), percent))
}

fn mix(from: Rgb, to: Rgb, percent: u32) -> Color {
    let channel = |from: u8, to: u8| {
        let value = (u32::from(from) * (100 - percent) + u32::from(to) * percent) / 100;
        u8::try_from(value).unwrap_or(u8::MAX)
    };
    Color::Rgb {
        r: channel(from.0, to.0),
        g: channel(from.1, to.1),
        b: channel(from.2, to.2),
    }
}

/// Brighter than middle grey, weighting the channels as the eye does.
fn is_light((r, g, b): Rgb) -> bool {
    u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114 > 127_500
}

/// Sends OSC 11 (the background colour) and then DA1 (device attributes).
/// Every terminal answers DA1, so the read ends even when OSC 11 gets no
/// answer; a terminal that answers neither in time gets no tints.
#[cfg(unix)]
fn query_background() -> Option<Rgb> {
    use std::io::Write;

    let mut tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()?;
    tty.write_all(b"\x1b]11;?\x1b\\\x1b[c").ok()?;
    parse_background(&read_reply(tty, REPLY_LIMIT)?)
}

/// Reads up to the DA1 answer; None when it does not come within `limit`.
/// It reads on the caller's thread: a second thread left waiting here would
/// take bytes from the key reader, and the rest of each key or mouse
/// sequence would then show up as typed text.
#[cfg(unix)]
fn read_reply(
    mut tty: impl std::io::Read + std::os::fd::AsFd,
    limit: std::time::Duration,
) -> Option<Vec<u8>> {
    use std::time::Instant;

    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::io::retry_on_intr;

    let deadline = Instant::now() + limit;
    let mut reply = Vec::new();
    let mut byte = [0; 1];
    while !ends_with_device_attributes(&reply) {
        let left = deadline.saturating_duration_since(Instant::now());
        let left = Timespec::try_from(left).ok()?;
        let ready =
            retry_on_intr(|| poll(&mut [PollFd::new(&tty, PollFlags::IN)], Some(&left))).ok()?;
        if ready == 0 || tty.read(&mut byte).ok()? == 0 {
            return None;
        }
        reply.push(byte[0]);
    }
    Some(reply)
}

#[cfg(not(unix))]
fn query_background() -> Option<Rgb> {
    None
}

/// The DA1 answer, `ESC [ ? … c`, comes last.
fn ends_with_device_attributes(reply: &[u8]) -> bool {
    reply.ends_with(b"c") && reply.windows(3).any(|window| window == b"\x1b[?")
}

/// The colour in an OSC 11 answer such as `ESC ] 11 ; rgb:ffff/fafa/f0f0 ESC \`.
fn parse_background(reply: &[u8]) -> Option<Rgb> {
    let text = String::from_utf8_lossy(reply);
    let start = text.find("]11;rgb:")? + "]11;rgb:".len();
    let rest = &text[start..];
    let end = rest.find(['\x07', '\x1b']).unwrap_or(rest.len());
    let mut channels = rest[..end].split('/').map(scale);
    Some((channels.next()??, channels.next()??, channels.next()??))
}

/// One to four hex digits, such as `ff` or `ffff`, as 0 to 255.
fn scale(hex: &str) -> Option<u8> {
    let digits = u32::try_from(hex.len())
        .ok()
        .filter(|count| (1..=4).contains(count))?;
    let value = u32::from_str_radix(hex, 16).ok()?;
    u8::try_from(value * 255 / (16_u32.pow(digits) - 1)).ok()
}

/// Gives tests a known background. Every test passes the same one, so the
/// order tests run in does not matter.
#[cfg(test)]
pub fn use_white_background() {
    store(Some((255, 255, 255)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_gives_the_background_in_any_digit_count() {
        let reply = b"\x1b]11;rgb:ffff/8080/0000\x1b\\\x1b[?62;22c";
        assert!(ends_with_device_attributes(reply));
        assert_eq!(parse_background(reply), Some((255, 128, 0)));
        assert_eq!(
            parse_background(b"\x1b]11;rgb:ff/80/00\x07"),
            Some((255, 128, 0))
        );
        assert_eq!(parse_background(b"\x1b[?62c"), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_read_ends_at_the_answer_or_at_the_limit() {
        use std::io::Write;
        use std::os::unix::net::UnixStream;
        use std::time::Duration;

        let (mut terminal, tty) = UnixStream::pair().unwrap();
        let limit = Duration::from_millis(20);
        assert_eq!(read_reply(&tty, limit), None);
        terminal.write_all(b"\x1b[?62cx").unwrap();
        assert_eq!(read_reply(&tty, limit), Some(b"\x1b[?62c".to_vec()));
    }

    #[test]
    fn tints_move_away_from_the_background() {
        assert!(is_light((250, 250, 250)) && !is_light((30, 30, 40)));
        assert_eq!(
            mix((255, 255, 255), (0, 0, 0), 10),
            Color::Rgb {
                r: 229,
                g: 229,
                b: 229
            }
        );
    }
}
