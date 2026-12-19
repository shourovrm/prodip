//! Server-sent events, the line format `OpenRouter` streams answers in:
//! `data: {...}` lines, comment lines starting with `:`, and a final
//! `data: [DONE]`. Network chunks can end in the middle of a line, or even
//! in the middle of a UTF-8 character, so bytes are buffered until a newline.

#[derive(Debug, Default)]
pub struct SseLines {
    buffer: Vec<u8>,
}

impl SseLines {
    /// Adds a network chunk and returns the payloads of the complete `data:`
    /// lines in it, in order.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(chunk);
        let mut payloads = Vec::new();
        while let Some(newline) = self.buffer.iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=newline).collect();
            let line = String::from_utf8_lossy(&line);
            if let Some(payload) = line.trim_end().strip_prefix("data:") {
                payloads.push(payload.trim_start().to_string());
            }
        }
        payloads
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_data_lines_and_skips_comments_and_blank_lines() {
        let mut lines = SseLines::default();
        let payloads = lines.push(b": OPENROUTER PROCESSING\n\ndata: {\"a\":1}\n\ndata: [DONE]\n");
        assert_eq!(payloads, ["{\"a\":1}", "[DONE]"]);
    }

    #[test]
    fn joins_a_line_split_across_chunks() {
        let mut lines = SseLines::default();
        assert!(lines.push(b"data: {\"te").is_empty());
        assert_eq!(lines.push(b"xt\":\"hi\"}\r\n"), ["{\"text\":\"hi\"}"]);
    }

    #[test]
    fn joins_a_character_split_across_chunks() {
        let mut lines = SseLines::default();
        let bytes = "data: প্রদীপ\n".as_bytes();
        assert!(lines.push(&bytes[..8]).is_empty());
        assert_eq!(lines.push(&bytes[8..]), ["প্রদীপ"]);
    }
}
