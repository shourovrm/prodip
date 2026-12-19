//! Showing pictures inside the terminal. Kitty, Ghostty and `WezTerm` speak the
//! kitty graphics protocol; iTerm2 has its own. Other terminals get nothing
//! from here and the caller prints the file path instead.

use std::env;
use std::fmt::Write as _;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Kitty,
    Iterm,
}

/// The protocol this terminal understands, judged from its environment.
pub fn detect() -> Option<Protocol> {
    let term = env::var("TERM").unwrap_or_default();
    let program = env::var("TERM_PROGRAM").unwrap_or_default();
    if term == "xterm-kitty"
        || env::var_os("KITTY_WINDOW_ID").is_some()
        || program == "ghostty"
        || program == "WezTerm"
    {
        return Some(Protocol::Kitty);
    }
    if program == "iTerm.app" {
        return Some(Protocol::Iterm);
    }
    None
}

/// The escape sequence that shows a PNG, at most `columns` wide.
pub fn png_sequence(protocol: Protocol, png: &[u8], columns: u16) -> String {
    let data = STANDARD.encode(png);
    match protocol {
        Protocol::Kitty => kitty_sequence(&data, columns),
        Protocol::Iterm => {
            format!("\x1b]1337;File=inline=1;width={columns};preserveAspectRatio=1:{data}\x07")
        }
    }
}

/// Kitty takes the base64 data in chunks of at most 4096 bytes; `m=1` says
/// more chunks follow. `f=100` is PNG, `a=T` transmits and shows at once.
fn kitty_sequence(data: &str, columns: u16) -> String {
    let chunks: Vec<&[u8]> = data.as_bytes().chunks(4096).collect();
    let mut sequence = String::new();
    for (index, chunk) in chunks.iter().enumerate() {
        let more = u8::from(index + 1 < chunks.len());
        let chunk = String::from_utf8_lossy(chunk);
        if index == 0 {
            let _ = write!(
                sequence,
                "\x1b_Ga=T,f=100,c={columns},m={more};{chunk}\x1b\\"
            );
        } else {
            let _ = write!(sequence, "\x1b_Gm={more};{chunk}\x1b\\");
        }
    }
    sequence
}

/// Reads a picture file and converts it to PNG, which both protocols accept.
///
/// # Errors
/// Fails when the file cannot be read or is not a picture.
pub fn file_as_png(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if bytes.starts_with(b"\x89PNG") {
        return Ok(bytes);
    }
    let picture =
        image::load_from_memory(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut png = std::io::Cursor::new(Vec::new());
    picture
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|error| format!("converting {}: {error}", path.display()))?;
    Ok(png.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kitty_data_is_sent_in_chunks() {
        let data = "A".repeat(5000);
        let sequence = kitty_sequence(&data, 40);
        assert!(sequence.starts_with("\x1b_Ga=T,f=100,c=40,m=1;"));
        assert!(sequence.contains("\x1b_Gm=0;"));
        assert_eq!(sequence.matches("\x1b_G").count(), 2);
    }
}
