//! Pictures inside the full window, with the kitty graphics protocol (kitty,
//! Ghostty, `WezTerm`). A picture is sent once with an id; each frame then
//! only places it at its row, so scrolling moves it. Other terminals get the
//! file path instead.

use std::env;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crossterm::cursor::MoveTo;
use crossterm::queue;
use crossterm::style::Print;

use prodip_core::message::Part;
use prodip_core::tool::ToolOutput;

use super::text::PicturePlace;

/// Whether this terminal speaks the kitty graphics protocol, judged from its
/// environment.
pub fn supported() -> bool {
    let term = env::var("TERM").unwrap_or_default();
    let program = env::var("TERM_PROGRAM").unwrap_or_default();
    term == "xterm-kitty"
        || env::var_os("KITTY_WINDOW_ID").is_some()
        || program == "ghostty"
        || program == "WezTerm"
}

/// Sends a PNG to the terminal under `id` without showing it. Kitty takes
/// the base64 data in chunks of at most 4096 bytes; `m=1` says more follow,
/// `q=2` asks for no replies.
pub fn transmit(id: u32, png: &[u8]) -> io::Result<()> {
    let data = STANDARD.encode(png);
    let chunks: Vec<&[u8]> = data.as_bytes().chunks(4096).collect();
    let mut sequence = String::new();
    for (index, chunk) in chunks.iter().enumerate() {
        let more = u8::from(index + 1 < chunks.len());
        let chunk = String::from_utf8_lossy(chunk);
        if index == 0 {
            let _ = write!(
                sequence,
                "\x1b_Ga=t,f=100,i={id},q=2,m={more};{chunk}\x1b\\"
            );
        } else {
            let _ = write!(sequence, "\x1b_Gm={more};{chunk}\x1b\\");
        }
    }
    let mut out = io::stdout().lock();
    out.write_all(sequence.as_bytes())?;
    out.flush()
}

/// Removes every placed picture and places these at their rows. `C=1`
/// keeps the cursor where it is.
pub fn place_all(out: &mut impl Write, pictures: &[(u16, PicturePlace)]) -> io::Result<()> {
    queue!(out, Print("\x1b_Ga=d,d=a,q=2\x1b\\"))?;
    for (row, place) in pictures {
        let sequence = format!(
            "\x1b_Ga=p,i={},c={},r={},q=2,C=1\x1b\\",
            place.id, place.columns, place.rows
        );
        queue!(out, MoveTo(0, *row), Print(sequence))?;
    }
    Ok(())
}

/// The (columns, rows) a picture of `width` by `height` pixels fills at
/// most, keeping its shape, taking a cell as twice as tall as it is wide.
/// A tall picture reaches `max_rows` first and comes out narrower.
pub fn fit(width: u32, height: u32, max_columns: u16, max_rows: u16) -> (u16, u16) {
    if width == 0 || height == 0 {
        return (max_columns, 1);
    }
    let (width, height) = (u64::from(width), u64::from(height));
    let rows = height * u64::from(max_columns) / (width * 2);
    if rows <= u64::from(max_rows) {
        return (max_columns, u16::try_from(rows.max(1)).unwrap_or(max_rows));
    }
    let columns = u64::from(max_rows) * 2 * width / height;
    (
        u16::try_from(columns.max(1)).unwrap_or(max_columns),
        max_rows,
    )
}

/// A picture as PNG with its width and height in pixels, converted when
/// it is another format.
pub fn as_png(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let picture =
        image::load_from_memory(bytes).map_err(|error| format!("reading a picture: {error}"))?;
    let (width, height) = (picture.width(), picture.height());
    if bytes.starts_with(b"\x89PNG") {
        return Ok((bytes.to_vec(), width, height));
    }
    let mut png = std::io::Cursor::new(Vec::new());
    picture
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|error| format!("converting a picture to PNG: {error}"))?;
    Ok((png.into_inner(), width, height))
}

/// The picture a tool result holds: an image for the model, or else the
/// first absolute path in its text that names an existing picture file.
pub fn bytes_in(output: &ToolOutput) -> Option<Vec<u8>> {
    if let Some(Part::Image { data, .. }) = output.images.first() {
        return STANDARD.decode(data).ok();
    }
    let path = output
        .text
        .split_whitespace()
        .map(|word| Path::new(word.trim_end_matches(['.', ','])))
        .find(|path| {
            path.is_absolute() && prodip_core::images::is_image_path(path) && path.exists()
        })?;
    std::fs::read(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_keeps_its_shape_in_cells() {
        assert_eq!(fit(800, 400, 40, 12), (40, 10));
        assert_eq!(fit(1920, 1080, 32, 9), (32, 9));
        assert_eq!(fit(900, 1950, 32, 9), (8, 9));
        assert_eq!(fit(0, 400, 32, 9), (32, 1));
    }
}
