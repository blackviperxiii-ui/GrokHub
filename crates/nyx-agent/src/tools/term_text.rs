//! A command's output as text: terminal escape codes taken out, and chunks
//! for the chat while the command still runs.

use std::collections::VecDeque;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Widest gap one "cursor right" code may turn into.
const MAX_GAP: usize = 200;

#[derive(Default)]
enum State {
    #[default]
    Text,
    /// After ESC. Intermediates (`ESC ( B`) stay here until the final byte.
    Escape,
    /// `ESC [`, with the parameters so far.
    Csi(Vec<u8>),
    /// A window title or another string, up to BEL or `ESC \`.
    Str { esc: bool },
}

/// Turns terminal output into plain text, chunk by chunk: colors, titles and
/// cursor codes go, CRLF becomes LF, and a jump to another place becomes a
/// line break or spaces. A lone `\r` stays, since it means the line is being
/// written over ([`settle_overwrites`]).
#[derive(Default)]
pub(crate) struct TermClean {
    state: State,
    /// A `\r` at the end of a chunk, held until the next byte says if it is
    /// half of a CRLF.
    cr: bool,
    /// Something was written since the last line break.
    mid_line: bool,
}

impl TermClean {
    pub(crate) fn push(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        for &byte in data {
            self.byte(byte, &mut out);
        }
        out
    }

    fn byte(&mut self, byte: u8, out: &mut Vec<u8>) {
        match std::mem::take(&mut self.state) {
            State::Text => self.text(byte, out),
            State::Escape => {
                self.state = match byte {
                    b'[' => State::Csi(Vec::new()),
                    b']' | b'P' | b'X' | b'^' | b'_' => State::Str { esc: false },
                    0x20..=0x2f | 0x1b => State::Escape,
                    _ => State::Text,
                }
            }
            State::Csi(mut params) => match byte {
                0x40..=0x7e => self.csi(byte, &params, out),
                0x1b => self.state = State::Escape,
                _ => {
                    if params.len() < 32 {
                        params.push(byte);
                    }
                    self.state = State::Csi(params);
                }
            },
            // A title never spans lines, so a string left open ends here and
            // doesn't swallow the rest of the output.
            State::Str { .. } if byte == b'\n' => self.text(byte, out),
            State::Str { esc } => {
                let ended = byte == 0x07 || (esc && byte == b'\\');
                if !ended {
                    self.state = State::Str { esc: byte == 0x1b };
                }
            }
        }
    }

    fn text(&mut self, byte: u8, out: &mut Vec<u8>) {
        match byte {
            b'\r' => self.cr = true,
            b'\n' => {
                self.cr = false;
                self.mid_line = false;
                out.push(b'\n');
            }
            0x1b => self.state = State::Escape,
            // Backspace takes back the last plain character of this chunk.
            0x08 => {
                if out.last().is_some_and(|b| (0x20..0x7f).contains(b)) {
                    out.pop();
                }
            }
            b'\t' | 0x20..=0x7e | 0x80.. => self.write(byte, out),
            _ => {}
        }
    }

    fn write(&mut self, byte: u8, out: &mut Vec<u8>) {
        if std::mem::take(&mut self.cr) && self.mid_line {
            out.push(b'\r');
        }
        self.mid_line = true;
        out.push(byte);
    }

    fn csi(&mut self, action: u8, params: &[u8], out: &mut Vec<u8>) {
        let first = || {
            std::str::from_utf8(params)
                .ok()
                .and_then(|p| p.split(';').next())
                .and_then(|p| p.parse::<usize>().ok())
                .unwrap_or(1)
                .max(1)
        };
        match action {
            // To a row and column: the next text is on another line.
            b'H' | b'f' if self.mid_line => {
                self.cr = false;
                self.mid_line = false;
                out.push(b'\n');
            }
            b'C' => {
                for _ in 0..first().min(MAX_GAP) {
                    self.write(b' ', out);
                }
            }
            b'G' if first() == 1 => self.cr = true,
            _ => {}
        }
    }
}

/// Keeps what a terminal line showed last: `10%\r50%\r100%` reads `100%`.
pub(crate) fn settle_overwrites(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    for (i, line) in raw.split(|b| *b == b'\n').enumerate() {
        if i > 0 {
            out.push(b'\n');
        }
        let shown = line.rsplit(|b| *b == b'\r').find(|part| !part.is_empty());
        out.extend_from_slice(shown.unwrap_or_default());
    }
    out
}

/// A terminal's output read as plain text ([`TermClean`]).
pub(crate) struct TermReader<R> {
    inner: R,
    clean: TermClean,
    ready: VecDeque<u8>,
}

impl<R: Read> TermReader<R> {
    pub(crate) fn new(inner: R) -> Self {
        Self {
            inner,
            clean: TermClean::default(),
            ready: VecDeque::new(),
        }
    }
}

impl<R: Read> Read for TermReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.ready.is_empty() {
            let mut raw = [0u8; 8192];
            let n = self.inner.read(&mut raw)?;
            if n == 0 {
                return Ok(0);
            }
            self.ready.extend(self.clean.push(&raw[..n]));
        }
        self.ready.read(buf)
    }
}

/// How often the chat gets a new chunk, at most.
const EVERY: Duration = Duration::from_millis(100);
/// Bytes one chunk may hold. A faster stream shows its newest part; the
/// tool's result still has the rest.
const CHUNK_MAX: usize = 16 * 1024;

/// New output of a running command for the chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveChunk {
    pub text: String,
    /// 0 for stdout or a terminal, 1 for stderr. Each is a text of its own.
    pub pipe: usize,
    /// Output before this text was left out, because it came too fast.
    pub cut: bool,
}

/// One stream's output waiting to be shown, filled by its reader thread.
#[derive(Default)]
pub(crate) struct Waiting(Mutex<Queue>);

#[derive(Default)]
struct Queue {
    bytes: VecDeque<u8>,
    /// Older bytes were dropped since the last [`Waiting::take`].
    cut: bool,
    /// The cut fell inside a line whose end has not come yet.
    mid_line: bool,
}

impl Waiting {
    pub(crate) fn push(&self, data: &[u8]) {
        let mut queue = self.0.lock().unwrap_or_else(|err| err.into_inner());
        queue.bytes.extend(data);
        let over = queue.bytes.len().saturating_sub(CHUNK_MAX);
        if over > 0 {
            queue.bytes.drain(..over);
            queue.cut = true;
            queue.mid_line = true;
        }
        // Text starts again at a line's end: the end of a held secret alone is
        // nothing the redaction knows, and a passphrase has spaces.
        if queue.mid_line {
            let mut bytes = queue.bytes.iter();
            let end = bytes.position(|b| matches!(b, b'\n' | b'\r'));
            let rest = end.unwrap_or(queue.bytes.len());
            queue.bytes.drain(..rest);
            queue.mid_line = end.is_none();
        }
    }

    /// The waiting bytes, and whether some before them were dropped.
    fn take(&self) -> (Vec<u8>, bool) {
        let mut queue = self.0.lock().unwrap_or_else(|err| err.into_inner());
        let bytes = std::mem::take(&mut queue.bytes);
        (bytes.into(), std::mem::take(&mut queue.cut))
    }
}

#[derive(Default)]
struct Shown {
    waiting: Arc<Waiting>,
    clean: TermClean,
    /// Bytes not shown yet: half a character, or an open CLIXML block.
    held: Vec<u8>,
}

impl Shown {
    fn next(&mut self, last: bool) -> (String, bool) {
        let (bytes, cut) = self.waiting.take();
        if cut {
            self.held.clear();
        }
        self.held.extend(bytes);
        let ready = if last {
            self.held.len()
        } else {
            open_clixml(&self.held).unwrap_or_else(|| whole_chars(&self.held))
        };
        let raw = super::shell::plain_stderr(self.held.drain(..ready).collect());
        let text = String::from_utf8_lossy(&self.clean.push(&raw)).into_owned();
        (text, cut)
    }
}

/// Where a CLIXML block that has not ended yet starts. PowerShell writes its
/// errors as one, which reads as text only once it is whole.
fn open_clixml(bytes: &[u8]) -> Option<usize> {
    let text = String::from_utf8_lossy(bytes);
    let at = text.rfind(super::shell::CLIXML_HEAD)?;
    if text[at..].contains("</Objs>") {
        return None;
    }
    let head = super::shell::CLIXML_HEAD.as_bytes();
    bytes.windows(head.len()).rposition(|part| part == head)
}

/// Length of `bytes` without a character cut off at its end.
fn whole_chars(bytes: &[u8]) -> usize {
    let start = bytes.len().saturating_sub(3);
    for at in (start..bytes.len()).rev() {
        let need = match bytes[at] {
            0x80..=0xbf => continue,
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0.. => 4,
            _ => 1,
        };
        return if at + need > bytes.len() {
            at
        } else {
            bytes.len()
        };
    }
    bytes.len()
}

/// Sends a running command's output to the chat in small chunks. Readers
/// fill [`Live::stream`]s from their own threads; the thread that waits on
/// the command calls [`Live::tick`], so the chat's callback never leaves it.
pub(crate) struct Live<'a> {
    sink: Option<&'a dyn Fn(LiveChunk)>,
    streams: Vec<Shown>,
    next: Instant,
}

impl<'a> Live<'a> {
    pub(crate) fn new(sink: Option<&'a dyn Fn(LiveChunk)>) -> Self {
        Self {
            sink,
            streams: Vec::new(),
            next: Instant::now(),
        }
    }

    /// Where one more output stream puts what it reads, when anyone watches.
    pub(crate) fn stream(&mut self) -> Option<Arc<Waiting>> {
        self.sink?;
        let shown = Shown::default();
        let waiting = Arc::clone(&shown.waiting);
        self.streams.push(shown);
        Some(waiting)
    }

    pub(crate) fn tick(&mut self) {
        if Instant::now() >= self.next && self.send(false) {
            self.next = Instant::now() + EVERY;
        }
    }

    /// Everything still waiting, once the command ended.
    pub(crate) fn finish(&mut self) {
        self.send(true);
    }

    fn send(&mut self, last: bool) -> bool {
        let Some(sink) = self.sink else {
            return false;
        };
        let mut sent = false;
        for (pipe, stream) in self.streams.iter_mut().enumerate() {
            let (text, cut) = stream.next(last);
            if cut || !text.is_empty() {
                sink(LiveChunk { text, pipe, cut });
                sent = true;
            }
        }
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(chunks: &[&str]) -> String {
        let mut term = TermClean::default();
        let out: Vec<u8> = chunks
            .iter()
            .flat_map(|chunk| term.push(chunk.as_bytes()))
            .collect();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_flooded_stream_starts_again_at_the_end_of_a_line() {
        let waiting = Waiting::default();
        waiting.push(b"pass correct horse battery\nnext ");
        waiting.push(&vec![b'x'; CHUNK_MAX - 10]);
        let (kept, cut) = waiting.take();
        assert_eq!(kept.len(), CHUNK_MAX - 10 + "\nnext ".len());
        assert!(kept.starts_with(b"\nnext x"));
        assert!(cut);

        // A cut inside a line drops the rest of it, however late that comes.
        waiting.push(&vec![b'x'; CHUNK_MAX + 1]);
        assert_eq!(waiting.take(), (Vec::new(), true));
        waiting.push(b"still the line\rnew");
        assert_eq!(waiting.take(), (b"\rnew".to_vec(), false));
    }

    #[test]
    fn a_string_code_left_open_ends_with_its_line() {
        assert_eq!(clean(&["\x1b]0;open\nstill here"]), "\nstill here");
    }

    #[test]
    fn escape_codes_go_and_the_text_stays() {
        assert_eq!(
            clean(&["\x1b]0;title\x07\x1b[1;32mok\x1b[0m\r\nnext\x1b(B\r\n"]),
            "ok\nnext\n"
        );
        // One code split across two reads.
        assert_eq!(clean(&["a\x1b[3", "1mb\r", "\nc"]), "ab\nc");
        assert_eq!(clean(&["\x1b]8;;x\x1b\\link"]), "link");
    }

    #[test]
    fn cursor_moves_become_breaks_and_spaces() {
        // How ConPTY draws a screen: clear, home, text, then a jump.
        assert_eq!(
            clean(&["\x1b[2J\x1b[m\x1b[Hone\x1b[3;1Htwo\x1b[3Cthree"]),
            "one\ntwo   three"
        );
    }

    #[test]
    fn a_line_written_over_keeps_only_its_last_text() {
        let text = clean(&["10%\r50%", "\r\x1b[K100%\r\ndone"]);
        assert_eq!(text, "10%\r50%\r100%\ndone");
        assert_eq!(settle_overwrites(text.as_bytes()), b"100%\ndone");
        assert_eq!(settle_overwrites(b"a\r\nb\r"), b"a\nb");
    }

    #[test]
    fn a_reader_skips_reads_that_hold_only_codes() {
        struct Parts(Vec<&'static [u8]>);
        impl Read for Parts {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.0.is_empty() {
                    return Ok(0);
                }
                let part = self.0.remove(0);
                buf[..part.len()].copy_from_slice(part);
                Ok(part.len())
            }
        }
        let mut reader = TermReader::new(Parts(vec![b"\x1b[?25l", b"hi\r\n"]));
        let mut text = String::new();
        reader.read_to_string(&mut text).unwrap();
        assert_eq!(text, "hi\n");
    }

    #[test]
    fn a_character_cut_in_two_shows_once_it_is_whole() {
        let mut shown = Shown::default();
        let word = "né".as_bytes();
        shown.waiting.push(&word[..2]);
        assert_eq!(shown.next(false), ("n".to_string(), false));
        shown.waiting.push(&word[2..]);
        assert_eq!(shown.next(false), ("é".to_string(), false));
    }

    #[test]
    fn a_powershell_error_shows_once_it_is_whole() {
        let seen = std::cell::RefCell::new(String::new());
        let sink = |chunk: LiveChunk| seen.borrow_mut().push_str(&chunk.text);
        let mut live = Live::new(Some(&sink));
        let waiting = live.stream().unwrap();
        waiting.push(b"before\n#< CLIXML\r\n<Objs><S S=\"Error\">bad");
        live.tick();
        assert_eq!(*seen.borrow(), "before\n");
        waiting.push(b" file</S></Objs>");
        live.finish();
        assert_eq!(*seen.borrow(), "before\nbad file");
    }

    #[test]
    fn nothing_is_kept_when_nobody_watches() {
        assert!(Live::new(None).stream().is_none());
    }
}
