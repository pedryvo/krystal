//! Konsole 3.5-inspired Wayland terminal emulator (`kde35-terminal`).
//!
//! Provides:
//! - [`PtySession`]: real Unix PTY (`libc::openpty`, non-blocking master fd, `TIOCSWINSZ` resize).
//! - [`TerminalBuffer`]: VT100/ANSI escape & SGR color parser with scrollback history.
//! - [`TerminalTab`]: multi-tab session state (`Ctrl+Shift+T` new, `Ctrl+Shift+W` close).
//! - [`KonsoleApp`]: [`theme_engine::WindowApp`] implementation using `ThemeManifest.text.mono_family`,
//!   `TextEngine`, and `VectorThemeRenderer` with zero hardcoded theme colors or fonts.

use std::collections::VecDeque;
use std::ffi::CString;
use std::io;
use std::os::fd::RawFd;
use std::ptr;

use theme_engine::vector::parse_hex_color;
use theme_engine::{
    RenderContext, RenderRect, ScaledMetrics, TextEngine, TextStyle, ThemeError, ThemeManifest,
    VectorThemeRenderer, WindowApp, WindowKeyEvent, WindowKeyState, WindowPointerButton,
    WindowPointerEvent, WindowPointerKind,
};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Transform};

use crate::ui_helpers::{
    draw_centered_text, draw_rounded_box, draw_text, parse_rgba_bytes, rect_contains,
    render_themed_button, render_window_chrome,
};

// Standard XKB keysyms delivered by `WindowKeyEvent::keysym`.
const KEYSYM_BACKSPACE: u32 = 0xff08;
const KEYSYM_TAB: u32 = 0xff09;
const KEYSYM_RETURN: u32 = 0xff0d;
const KEYSYM_ESCAPE: u32 = 0xff1b;
const KEYSYM_HOME: u32 = 0xff50;
const KEYSYM_LEFT: u32 = 0xff51;
const KEYSYM_UP: u32 = 0xff52;
const KEYSYM_RIGHT: u32 = 0xff53;
const KEYSYM_DOWN: u32 = 0xff54;
const KEYSYM_PAGE_UP: u32 = 0xff55;
const KEYSYM_PAGE_DOWN: u32 = 0xff56;
const KEYSYM_END: u32 = 0xff57;
const KEYSYM_KP_ENTER: u32 = 0xff8d;
const KEYSYM_DELETE: u32 = 0xffff;

const DEFAULT_COLS: usize = 80;
const DEFAULT_ROWS: usize = 24;
const DEFAULT_MAX_SCROLLBACK: usize = 2000;
const CURSOR_BLINK_INTERVAL_MS: f32 = 530.0;

/// Real Unix pseudo-terminal session backed by `libc::openpty`.
#[derive(Debug)]
pub struct PtySession {
    master_fd: RawFd,
    child_pid: libc::pid_t,
    exited: bool,
}

impl PtySession {
    /// Spawns `shell` (or `$SHELL` / `/bin/sh` if `None`) inside a new PTY sized to `(cols, rows)`.
    ///
    /// If `shell` contains whitespace, it is executed via `/bin/sh -c <shell>`.
    pub fn spawn(shell: Option<&str>, cols: u16, rows: u16) -> io::Result<Self> {
        let resolved = match shell {
            Some(s) if !s.trim().is_empty() => s.trim().to_string(),
            _ => std::env::var("SHELL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "/bin/sh".to_string()),
        };

        if resolved.contains(char::is_whitespace) {
            Self::spawn_command("/bin/sh", &["-c", &resolved], cols, rows)
        } else {
            Self::spawn_command(&resolved, &[], cols, rows)
        }
    }

    /// Spawns `program` with `args` inside a new Unix PTY sized to `(cols, rows)`.
    pub fn spawn_command(
        program: &str,
        args: &[&str],
        cols: u16,
        rows: u16,
    ) -> io::Result<Self> {
        let c_prog = CString::new(program).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "program contains NUL byte")
        })?;
        let mut c_args = Vec::with_capacity(args.len() + 1);
        c_args.push(c_prog.clone());
        for arg in args {
            c_args.push(CString::new(*arg).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "argument contains NUL byte")
            })?);
        }
        let mut arg_ptrs: Vec<*const libc::c_char> =
            c_args.iter().map(|s| s.as_ptr()).collect();
        arg_ptrs.push(ptr::null());

        let term_key = CString::new("TERM").expect("static key");
        let term_val = CString::new("xterm-256color").expect("static val");
        let colorterm_key = CString::new("COLORTERM").expect("static key");
        let colorterm_val = CString::new("truecolor").expect("static val");

        let mut master_fd: RawFd = -1;
        let mut slave_fd: RawFd = -1;
        let ws = libc::winsize {
            ws_row: rows.max(1),
            ws_col: cols.max(1),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };

        // SAFETY: `openpty` initializes `master_fd` and `slave_fd` with valid FDs on success.
        let rc = unsafe {
            libc::openpty(
                &mut master_fd,
                &mut slave_fd,
                ptr::null_mut(),
                ptr::null_mut(),
                &ws,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: `fork` creates a child process; child only invokes async-signal-safe functions.
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            let err = io::Error::last_os_error();
            unsafe {
                libc::close(master_fd);
                libc::close(slave_fd);
            }
            return Err(err);
        }

        if pid == 0 {
            // Child process.
            unsafe {
                libc::close(master_fd);
                libc::setsid();
                libc::ioctl(slave_fd, libc::TIOCSCTTY as _, 0);
                libc::dup2(slave_fd, libc::STDIN_FILENO);
                libc::dup2(slave_fd, libc::STDOUT_FILENO);
                libc::dup2(slave_fd, libc::STDERR_FILENO);
                if slave_fd > libc::STDERR_FILENO {
                    libc::close(slave_fd);
                }
                libc::setenv(term_key.as_ptr(), term_val.as_ptr(), 1);
                libc::setenv(colorterm_key.as_ptr(), colorterm_val.as_ptr(), 1);
                libc::execvp(c_prog.as_ptr(), arg_ptrs.as_ptr());
                libc::_exit(127);
            }
        }

        // Parent process: close slave fd and configure master fd as non-blocking.
        unsafe {
            libc::close(slave_fd);
            let flags = libc::fcntl(master_fd, libc::F_GETFL);
            if flags >= 0 {
                libc::fcntl(master_fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }

        Ok(Self {
            master_fd,
            child_pid: pid,
            exited: false,
        })
    }

    /// Reads any currently available bytes from the non-blocking PTY master fd.
    pub fn read_output(&mut self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];

        loop {
            // SAFETY: `master_fd` is an open PTY master descriptor owned by `self`.
            let n = unsafe {
                libc::read(
                    self.master_fd,
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            if n > 0 {
                out.extend_from_slice(&buf[..n as usize]);
                if (n as usize) < buf.len() {
                    break;
                }
            } else if n == 0 {
                self.exited = true;
                break;
            } else {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(code) if code == libc::EAGAIN || code == libc::EWOULDBLOCK => break,
                    Some(code) if code == libc::EIO => {
                        // Linux returns EIO on the master PTY once the slave side closes.
                        self.exited = true;
                        break;
                    }
                    Some(code) if code == libc::EINTR => continue,
                    _ => return Err(err),
                }
            }
        }

        Ok(out)
    }

    /// Writes keyboard input bytes to the PTY master fd.
    pub fn write_input(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() || self.exited {
            return Ok(0);
        }
        let mut written = 0usize;
        while written < data.len() {
            // SAFETY: `master_fd` is valid and `data[written..]` is a valid byte slice.
            let n = unsafe {
                libc::write(
                    self.master_fd,
                    data[written..].as_ptr() as *const libc::c_void,
                    data.len() - written,
                )
            };
            if n > 0 {
                written += n as usize;
            } else {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(code) if code == libc::EINTR => continue,
                    Some(code) if code == libc::EAGAIN || code == libc::EWOULDBLOCK => break,
                    _ => return Err(err),
                }
            }
        }
        Ok(written)
    }

    /// Updates the PTY window dimensions via `TIOCSWINSZ`.
    pub fn resize(&mut self, cols: u16, rows: u16) -> io::Result<()> {
        let ws = libc::winsize {
            ws_row: rows.max(1),
            ws_col: cols.max(1),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: `master_fd` is valid and `ws` is a properly initialized `libc::winsize`.
        let rc = unsafe { libc::ioctl(self.master_fd, libc::TIOCSWINSZ, &ws) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Returns `true` if the child process has not yet exited.
    pub fn is_alive(&mut self) -> bool {
        if self.exited {
            return false;
        }
        let mut status: libc::c_int = 0;
        // SAFETY: `child_pid` is a valid child PID created by `fork`.
        let rc = unsafe { libc::waitpid(self.child_pid, &mut status, libc::WNOHANG) };
        if rc == self.child_pid || rc < 0 {
            self.exited = true;
            false
        } else {
            true
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        // SAFETY: `master_fd` is owned exclusively by `self`.
        unsafe {
            libc::close(self.master_fd);
        }
        if !self.exited {
            unsafe {
                libc::kill(self.child_pid, libc::SIGHUP);
                let mut status: libc::c_int = 0;
                libc::waitpid(self.child_pid, &mut status, libc::WNOHANG);
            }
        }
    }
}

/// Terminal color attribute for a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalColor {
    DefaultFg,
    DefaultBg,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// Single character cell in [`TerminalBuffer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalCell {
    pub ch: char,
    pub fg: TerminalColor,
    pub bg: TerminalColor,
    pub bold: bool,
    pub underline: bool,
    pub reverse: bool,
}

impl Default for TerminalCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: TerminalColor::DefaultFg,
            bg: TerminalColor::DefaultBg,
            bold: false,
            underline: false,
            reverse: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParserState {
    Ground,
    Escape,
    Csi,
    Osc,
    OscEsc,
    Charset,
}

/// VT100 / ANSI terminal screen buffer with SGR color parsing and scrollback history.
#[derive(Debug, Clone)]
pub struct TerminalBuffer {
    pub cols: usize,
    pub rows: usize,
    pub cursor_col: usize,
    pub cursor_row: usize,
    pub cursor_visible: bool,
    pub scroll_offset: usize,
    pub max_scrollback: usize,
    pub title: Option<String>,
    grid: Vec<Vec<TerminalCell>>,
    scrollback: VecDeque<Vec<TerminalCell>>,
    saved_cursor: (usize, usize),
    cur_fg: TerminalColor,
    cur_bg: TerminalColor,
    cur_bold: bool,
    cur_underline: bool,
    cur_reverse: bool,
    state: ParserState,
    csi_buf: String,
    osc_buf: String,
    utf8_buf: Vec<u8>,
}

impl TerminalBuffer {
    /// Creates a new [`TerminalBuffer`] with `cols` columns and `rows` rows.
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        Self {
            cols,
            rows,
            cursor_col: 0,
            cursor_row: 0,
            cursor_visible: true,
            scroll_offset: 0,
            max_scrollback: DEFAULT_MAX_SCROLLBACK,
            title: None,
            grid: vec![vec![TerminalCell::default(); cols]; rows],
            scrollback: VecDeque::new(),
            saved_cursor: (0, 0),
            cur_fg: TerminalColor::DefaultFg,
            cur_bg: TerminalColor::DefaultBg,
            cur_bold: false,
            cur_underline: false,
            cur_reverse: false,
            state: ParserState::Ground,
            csi_buf: String::new(),
            osc_buf: String::new(),
            utf8_buf: Vec::with_capacity(4),
        }
    }

    /// Resizes the active grid to `(new_cols, new_rows)`, preserving visible content.
    pub fn resize(&mut self, new_cols: usize, new_rows: usize) {
        let new_cols = new_cols.max(1);
        let new_rows = new_rows.max(1);
        if new_cols == self.cols && new_rows == self.rows {
            return;
        }

        for row in &mut self.grid {
            row.resize(new_cols, TerminalCell::default());
        }
        while self.grid.len() < new_rows {
            self.grid.push(vec![TerminalCell::default(); new_cols]);
        }
        while self.grid.len() > new_rows {
            if self.cursor_row + 1 >= self.grid.len() {
                let top = self.grid.remove(0);
                self.push_scrollback(top);
                self.cursor_row = self.cursor_row.saturating_sub(1);
            } else {
                self.grid.pop();
            }
        }

        self.cols = new_cols;
        self.rows = new_rows;
        self.cursor_col = self.cursor_col.min(self.cols - 1);
        self.cursor_row = self.cursor_row.min(self.rows - 1);
        self.scroll_offset = self.scroll_offset.min(self.scrollback.len());
    }

    /// Returns the number of lines currently stored in scrollback history.
    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    /// Scrolls the viewport up into history by `lines`.
    pub fn scroll_up(&mut self, lines: usize) {
        self.scroll_offset = (self.scroll_offset + lines).min(self.scrollback.len());
    }

    /// Scrolls the viewport down toward live output by `lines`.
    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll_offset = self.scroll_offset.saturating_sub(lines);
    }

    /// Resets scrollback offset to live bottom.
    pub fn reset_scroll(&mut self) {
        self.scroll_offset = 0;
    }

    /// Returns a visible row slice for `visual_row` in `0..self.rows` (accounting for `scroll_offset`).
    pub fn visible_row(&self, visual_row: usize) -> Option<&[TerminalCell]> {
        if visual_row >= self.rows {
            return None;
        }
        let sb_len = self.scrollback.len();
        let offset = self.scroll_offset.min(sb_len);
        let virtual_idx = sb_len - offset + visual_row;
        if virtual_idx < sb_len {
            self.scrollback.get(virtual_idx).map(|r| r.as_slice())
        } else {
            self.grid.get(virtual_idx - sb_len).map(|r| r.as_slice())
        }
    }

    /// Returns the cell at `(col, row)` in the live grid.
    pub fn cell(&self, col: usize, row: usize) -> Option<&TerminalCell> {
        self.grid.get(row).and_then(|r| r.get(col))
    }

    /// Returns the visible text of `visual_row` with trailing spaces trimmed.
    pub fn row_text(&self, visual_row: usize) -> String {
        let Some(row) = self.visible_row(visual_row) else {
            return String::new();
        };
        let s: String = row.iter().map(|c| c.ch).collect();
        s.trim_end().to_string()
    }

    /// Feeds raw PTY output bytes through the UTF-8 decoder and VT100/ANSI parser.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.state != ParserState::Ground {
                if !self.utf8_buf.is_empty() {
                    self.utf8_buf.clear();
                }
                self.process_byte(b);
                continue;
            }

            if b < 0x80 {
                if !self.utf8_buf.is_empty() {
                    self.utf8_buf.clear();
                }
                self.process_byte(b);
            } else {
                self.utf8_buf.push(b);
                let expected_len = utf8_sequence_len(self.utf8_buf[0]);
                if self.utf8_buf.len() >= expected_len {
                    let bytes_copy = self.utf8_buf.clone();
                    self.utf8_buf.clear();
                    if let Ok(s) = std::str::from_utf8(&bytes_copy) {
                        for ch in s.chars() {
                            self.put_char(ch);
                        }
                    } else {
                        self.put_char('\u{FFFD}');
                    }
                }
            }
        }
    }

    fn process_byte(&mut self, b: u8) {
        match self.state {
            ParserState::Ground => match b {
                0x1b => {
                    self.state = ParserState::Escape;
                }
                b'\n' => {
                    self.line_feed();
                }
                b'\r' => {
                    self.cursor_col = 0;
                }
                b'\t' => {
                    let next = ((self.cursor_col / 8) + 1) * 8;
                    self.cursor_col = next.min(self.cols.saturating_sub(1));
                }
                0x08 => {
                    self.cursor_col = self.cursor_col.saturating_sub(1);
                }
                0x07 => {
                    // BEL: ignore cleanly.
                }
                0x20..=0x7e => {
                    self.put_char(b as char);
                }
                _ => {}
            },
            ParserState::Escape => match b {
                b'[' => {
                    self.csi_buf.clear();
                    self.state = ParserState::Csi;
                }
                b']' => {
                    self.osc_buf.clear();
                    self.state = ParserState::Osc;
                }
                b'(' | b')' | b'*' | b'+' => {
                    self.state = ParserState::Charset;
                }
                b'M' => {
                    // Reverse index: move up or scroll down.
                    if self.cursor_row > 0 {
                        self.cursor_row -= 1;
                    } else {
                        self.scroll_screen_down(1);
                    }
                    self.state = ParserState::Ground;
                }
                b'7' => {
                    self.saved_cursor = (self.cursor_col, self.cursor_row);
                    self.state = ParserState::Ground;
                }
                b'8' => {
                    self.cursor_col = self.saved_cursor.0.min(self.cols - 1);
                    self.cursor_row = self.saved_cursor.1.min(self.rows - 1);
                    self.state = ParserState::Ground;
                }
                _ => {
                    self.state = ParserState::Ground;
                }
            },
            ParserState::Charset => {
                self.state = ParserState::Ground;
            }
            ParserState::Csi => {
                if (0x40..=0x7e).contains(&b) {
                    let seq = std::mem::take(&mut self.csi_buf);
                    self.dispatch_csi(&seq, b as char);
                    self.state = ParserState::Ground;
                } else if self.csi_buf.len() < 128 {
                    self.csi_buf.push(b as char);
                } else {
                    self.csi_buf.clear();
                    self.state = ParserState::Ground;
                }
            }
            ParserState::Osc => match b {
                0x07 => {
                    let osc = std::mem::take(&mut self.osc_buf);
                    self.dispatch_osc(&osc);
                    self.state = ParserState::Ground;
                }
                0x1b => {
                    self.state = ParserState::OscEsc;
                }
                _ => {
                    if self.osc_buf.len() < 256 {
                        self.osc_buf.push(b as char);
                    }
                }
            },
            ParserState::OscEsc => {
                if b == b'\\' {
                    let osc = std::mem::take(&mut self.osc_buf);
                    self.dispatch_osc(&osc);
                } else {
                    self.osc_buf.clear();
                }
                self.state = ParserState::Ground;
            }
        }
    }

    fn put_char(&mut self, ch: char) {
        if self.cursor_col >= self.cols {
            self.cursor_col = 0;
            self.line_feed();
        }
        let cell = TerminalCell {
            ch,
            fg: self.cur_fg,
            bg: self.cur_bg,
            bold: self.cur_bold,
            underline: self.cur_underline,
            reverse: self.cur_reverse,
        };
        if let Some(row) = self.grid.get_mut(self.cursor_row)
            && let Some(slot) = row.get_mut(self.cursor_col)
        {
            *slot = cell;
        }
        self.cursor_col += 1;
        if self.cursor_col >= self.cols {
            self.cursor_col = self.cols - 1;
        }
    }

    fn line_feed(&mut self) {
        if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        } else {
            self.scroll_screen_up(1);
        }
    }

    fn scroll_screen_up(&mut self, count: usize) {
        for _ in 0..count {
            if !self.grid.is_empty() {
                let top = self.grid.remove(0);
                self.push_scrollback(top);
                self.grid.push(vec![TerminalCell::default(); self.cols]);
            }
        }
    }

    fn scroll_screen_down(&mut self, count: usize) {
        for _ in 0..count {
            if !self.grid.is_empty() {
                self.grid.pop();
                self.grid
                    .insert(0, vec![TerminalCell::default(); self.cols]);
            }
        }
    }

    fn push_scrollback(&mut self, row: Vec<TerminalCell>) {
        if self.max_scrollback == 0 {
            return;
        }
        if self.scrollback.len() >= self.max_scrollback {
            self.scrollback.pop_front();
        }
        self.scrollback.push_back(row);
    }

    fn dispatch_osc(&mut self, osc: &str) {
        if let Some((code, text)) = osc.split_once(';')
            && matches!(code, "0" | "2")
        {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                self.title = Some(trimmed.to_string());
            }
        }
    }

    fn dispatch_csi(&mut self, raw_params: &str, final_char: char) {
        let private = raw_params.starts_with('?');
        let params_str = raw_params.strip_prefix('?').unwrap_or(raw_params);
        let params: Vec<usize> = if params_str.is_empty() {
            Vec::new()
        } else {
            params_str
                .split(';')
                .map(|p| p.parse::<usize>().unwrap_or(0))
                .collect()
        };
        let p0 = params.first().copied().unwrap_or(0);
        let p1 = params.get(1).copied().unwrap_or(0);

        match final_char {
            'm' => self.apply_sgr(&params),
            'H' | 'f' => {
                let row = p0.max(1).saturating_sub(1).min(self.rows - 1);
                let col = p1.max(1).saturating_sub(1).min(self.cols - 1);
                self.cursor_row = row;
                self.cursor_col = col;
            }
            'A' => {
                let n = p0.max(1);
                self.cursor_row = self.cursor_row.saturating_sub(n);
            }
            'B' => {
                let n = p0.max(1);
                self.cursor_row = (self.cursor_row + n).min(self.rows - 1);
            }
            'C' => {
                let n = p0.max(1);
                self.cursor_col = (self.cursor_col + n).min(self.cols - 1);
            }
            'D' => {
                let n = p0.max(1);
                self.cursor_col = self.cursor_col.saturating_sub(n);
            }
            'G' => {
                let col = p0.max(1).saturating_sub(1).min(self.cols - 1);
                self.cursor_col = col;
            }
            'J' => match p0 {
                0 => {
                    for c in self.cursor_col..self.cols {
                        self.grid[self.cursor_row][c] = TerminalCell::default();
                    }
                    for r in (self.cursor_row + 1)..self.rows {
                        self.grid[r].fill(TerminalCell::default());
                    }
                }
                1 => {
                    for r in 0..self.cursor_row {
                        self.grid[r].fill(TerminalCell::default());
                    }
                    for c in 0..=self.cursor_col.min(self.cols - 1) {
                        self.grid[self.cursor_row][c] = TerminalCell::default();
                    }
                }
                2 | 3 => {
                    for row in &mut self.grid {
                        row.fill(TerminalCell::default());
                    }
                }
                _ => {}
            },
            'K' => match p0 {
                0 => {
                    for c in self.cursor_col..self.cols {
                        self.grid[self.cursor_row][c] = TerminalCell::default();
                    }
                }
                1 => {
                    for c in 0..=self.cursor_col.min(self.cols - 1) {
                        self.grid[self.cursor_row][c] = TerminalCell::default();
                    }
                }
                2 => {
                    self.grid[self.cursor_row].fill(TerminalCell::default());
                }
                _ => {}
            },
            'L' => {
                let n = p0.max(1).min(self.rows - self.cursor_row);
                for _ in 0..n {
                    self.grid.pop();
                    self.grid
                        .insert(self.cursor_row, vec![TerminalCell::default(); self.cols]);
                }
            }
            'M' => {
                let n = p0.max(1).min(self.rows - self.cursor_row);
                for _ in 0..n {
                    if self.cursor_row < self.grid.len() {
                        self.grid.remove(self.cursor_row);
                        self.grid.push(vec![TerminalCell::default(); self.cols]);
                    }
                }
            }
            'P' => {
                let n = p0.max(1);
                let row = &mut self.grid[self.cursor_row];
                for _ in 0..n {
                    if self.cursor_col < row.len() {
                        row.remove(self.cursor_col);
                        row.push(TerminalCell::default());
                    }
                }
            }
            'S' => self.scroll_screen_up(p0.max(1)),
            'T' => self.scroll_screen_down(p0.max(1)),
            's' => {
                self.saved_cursor = (self.cursor_col, self.cursor_row);
            }
            'u' => {
                self.cursor_col = self.saved_cursor.0.min(self.cols - 1);
                self.cursor_row = self.saved_cursor.1.min(self.rows - 1);
            }
            'h' | 'l' if private && params.contains(&25) => {
                self.cursor_visible = final_char == 'h';
            }
            _ => {}
        }
    }

    fn apply_sgr(&mut self, params: &[usize]) {
        if params.is_empty() {
            self.reset_sgr();
            return;
        }
        let mut i = 0;
        while i < params.len() {
            match params[i] {
                0 => self.reset_sgr(),
                1 => self.cur_bold = true,
                4 => self.cur_underline = true,
                7 => self.cur_reverse = true,
                22 => self.cur_bold = false,
                24 => self.cur_underline = false,
                27 => self.cur_reverse = false,
                30..=37 => self.cur_fg = TerminalColor::Indexed((params[i] - 30) as u8),
                38 => {
                    if let Some((color, consumed)) = parse_extended_sgr_color(&params[i + 1..]) {
                        self.cur_fg = color;
                        i += consumed;
                    }
                }
                39 => self.cur_fg = TerminalColor::DefaultFg,
                40..=47 => self.cur_bg = TerminalColor::Indexed((params[i] - 40) as u8),
                48 => {
                    if let Some((color, consumed)) = parse_extended_sgr_color(&params[i + 1..]) {
                        self.cur_bg = color;
                        i += consumed;
                    }
                }
                49 => self.cur_bg = TerminalColor::DefaultBg,
                90..=97 => self.cur_fg = TerminalColor::Indexed((params[i] - 90 + 8) as u8),
                100..=107 => self.cur_bg = TerminalColor::Indexed((params[i] - 100 + 8) as u8),
                _ => {}
            }
            i += 1;
        }
    }

    fn reset_sgr(&mut self) {
        self.cur_fg = TerminalColor::DefaultFg;
        self.cur_bg = TerminalColor::DefaultBg;
        self.cur_bold = false;
        self.cur_underline = false;
        self.cur_reverse = false;
    }
}

fn utf8_sequence_len(first: u8) -> usize {
    if first & 0b1110_0000 == 0b1100_0000 {
        2
    } else if first & 0b1111_0000 == 0b1110_0000 {
        3
    } else if first & 0b1111_1000 == 0b1111_0000 {
        4
    } else {
        1
    }
}

fn parse_extended_sgr_color(rest: &[usize]) -> Option<(TerminalColor, usize)> {
    match rest.first().copied() {
        Some(5) if rest.len() >= 2 => Some((TerminalColor::Indexed(rest[1].min(255) as u8), 2)),
        Some(2) if rest.len() >= 4 => Some((
            TerminalColor::Rgb(
                rest[1].min(255) as u8,
                rest[2].min(255) as u8,
                rest[3].min(255) as u8,
            ),
            4,
        )),
        _ => None,
    }
}

/// Single terminal tab combining a [`TerminalBuffer`] with an optional [`PtySession`].
#[derive(Debug)]
pub struct TerminalTab {
    pub id: usize,
    pub title: String,
    pub buffer: TerminalBuffer,
    pub pty: Option<PtySession>,
    pub exited: bool,
}

impl TerminalTab {
    /// Creates a new tab backed by a real PTY running `cmd` (or default `$SHELL`).
    pub fn spawn(id: usize, title: String, cmd: Option<&str>, cols: usize, rows: usize) -> Self {
        let mut buffer = TerminalBuffer::new(cols, rows);
        let pty = match PtySession::spawn(cmd, cols as u16, rows as u16) {
            Ok(session) => Some(session),
            Err(err) => {
                buffer.feed(format!("Failed to spawn shell: {err}\r\n").as_bytes());
                None
            }
        };
        let exited = pty.is_none();
        Self {
            id,
            title,
            buffer,
            pty,
            exited,
        }
    }

    /// Creates a buffer-only tab (useful for headless tests without spawning a child shell).
    pub fn new_offline(id: usize, title: String, cols: usize, rows: usize) -> Self {
        Self {
            id,
            title,
            buffer: TerminalBuffer::new(cols, rows),
            pty: None,
            exited: false,
        }
    }

    /// Polls non-blocking PTY output and feeds it into the terminal buffer.
    pub fn poll_pty(&mut self) -> bool {
        let Some(pty) = self.pty.as_mut() else {
            return false;
        };
        let mut changed = false;
        match pty.read_output() {
            Ok(bytes) if !bytes.is_empty() => {
                self.buffer.feed(&bytes);
                if let Some(osc_title) = &self.buffer.title {
                    self.title = osc_title.clone();
                }
                changed = true;
            }
            Ok(_) => {}
            Err(_) => {}
        }
        if !pty.is_alive() {
            self.exited = true;
        }
        changed
    }

    /// Writes keyboard bytes to the tab's PTY and resets scrollback to live bottom.
    pub fn write_input(&mut self, data: &[u8]) {
        self.buffer.reset_scroll();
        if let Some(pty) = self.pty.as_mut() {
            let _ = pty.write_input(data);
        }
    }

    /// Resizes both the [`TerminalBuffer`] and the underlying [`PtySession`].
    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.buffer.resize(cols, rows);
        if let Some(pty) = self.pty.as_mut() {
            let _ = pty.resize(cols as u16, rows as u16);
        }
    }
}

/// Konsole 3.5-inspired Wayland terminal emulator implementing [`WindowApp`].
pub struct KonsoleApp {
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    tabs: Vec<TerminalTab>,
    active_tab: usize,
    next_tab_id: usize,
    default_cmd: Option<String>,
    spawn_pty: bool,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    cursor_blink_ms: f32,
    cursor_blink_on: bool,
    tab_hitboxes: Vec<(RenderRect, usize)>,
    close_tab_hitboxes: Vec<(RenderRect, usize)>,
    new_tab_hitbox: Option<RenderRect>,
    grid_cols: usize,
    grid_rows: usize,
}

impl KonsoleApp {
    /// Creates a new [`KonsoleApp`] with a live PTY tab running `cmd` (or `$SHELL`).
    pub fn new(manifest: ThemeManifest, cmd: Option<String>) -> Self {
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        let initial_tab = TerminalTab::spawn(1, "Shell 1".to_string(), cmd.as_deref(), DEFAULT_COLS, DEFAULT_ROWS);

        Self {
            manifest,
            renderer,
            text_engine,
            tabs: vec![initial_tab],
            active_tab: 0,
            next_tab_id: 2,
            default_cmd: cmd,
            spawn_pty: true,
            logical_width: 820,
            logical_height: 540,
            scale_factor: 1.0,
            cursor_blink_ms: 0.0,
            cursor_blink_on: true,
            tab_hitboxes: Vec::new(),
            close_tab_hitboxes: Vec::new(),
            new_tab_hitbox: None,
            grid_cols: DEFAULT_COLS,
            grid_rows: DEFAULT_ROWS,
        }
    }

    /// Creates a [`KonsoleApp`] without spawning OS child processes (for deterministic headless tests).
    pub fn new_offline(manifest: ThemeManifest) -> Self {
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        let mut initial_tab = TerminalTab::new_offline(1, "Shell 1".to_string(), DEFAULT_COLS, DEFAULT_ROWS);
        initial_tab
            .buffer
            .feed(b"Krystal Konsole 3.5\r\n$ \x1b[32mready\x1b[0m");

        Self {
            manifest,
            renderer,
            text_engine,
            tabs: vec![initial_tab],
            active_tab: 0,
            next_tab_id: 2,
            default_cmd: None,
            spawn_pty: false,
            logical_width: 820,
            logical_height: 540,
            scale_factor: 1.0,
            cursor_blink_ms: 0.0,
            cursor_blink_on: true,
            tab_hitboxes: Vec::new(),
            close_tab_hitboxes: Vec::new(),
            new_tab_hitbox: None,
            grid_cols: DEFAULT_COLS,
            grid_rows: DEFAULT_ROWS,
        }
    }

    /// Returns the number of open tabs.
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    /// Returns the index of the currently active tab.
    pub fn active_tab_index(&self) -> usize {
        self.active_tab
    }

    /// Returns a reference to the currently active [`TerminalTab`].
    pub fn active_tab(&self) -> Option<&TerminalTab> {
        self.tabs.get(self.active_tab)
    }

    /// Returns a mutable reference to the currently active [`TerminalTab`].
    pub fn active_tab_mut(&mut self) -> Option<&mut TerminalTab> {
        self.tabs.get_mut(self.active_tab)
    }

    /// Opens a new terminal tab and switches focus to it (`Ctrl+Shift+T`).
    pub fn new_tab(&mut self) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let title = format!("Shell {id}");
        let tab = if self.spawn_pty {
            TerminalTab::spawn(
                id,
                title,
                self.default_cmd.as_deref(),
                self.grid_cols,
                self.grid_rows,
            )
        } else {
            TerminalTab::new_offline(id, title, self.grid_cols, self.grid_rows)
        };
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
    }

    /// Closes the tab at `index` (`Ctrl+Shift+W`). Keeps at least one tab open by replacing the last tab.
    pub fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            // Reset the last tab to a fresh session so the terminal remains usable.
            self.tabs.clear();
            self.new_tab();
            return;
        }
        self.tabs.remove(index);
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        } else if index < self.active_tab {
            self.active_tab = self.active_tab.saturating_sub(1);
        }
    }

    /// Polls all tabs for non-blocking PTY output. Returns `true` if any tab updated.
    pub fn poll_pty(&mut self) -> bool {
        let mut any = false;
        for tab in &mut self.tabs {
            if tab.poll_pty() {
                any = true;
            }
        }
        any
    }

    fn resolve_terminal_color(&self, color: TerminalColor, is_fg: bool) -> Result<[u8; 4], ThemeError> {
        match color {
            TerminalColor::DefaultFg => parse_rgba_bytes(&self.manifest.colors.text),
            TerminalColor::DefaultBg => parse_rgba_bytes(&self.manifest.colors.surface),
            TerminalColor::Indexed(idx) => match idx {
                1 => parse_rgba_bytes(&self.manifest.colors.status_danger),
                2 => parse_rgba_bytes(&self.manifest.colors.status_success),
                3 => parse_rgba_bytes(&self.manifest.colors.status_warning),
                4 => parse_rgba_bytes(&self.manifest.colors.accent),
                _ => Ok(ansi_256_to_rgba(idx, is_fg)),
            },
            TerminalColor::Rgb(r, g, b) => Ok([r, g, b, 255]),
        }
    }
}

impl WindowApp for KonsoleApp {
    fn title(&self) -> &str {
        "Krystal Konsole"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        self.poll_pty();

        let w = ctx.physical_width.max(1);
        let h = ctx.physical_height.max(1);
        let mut pixmap = Pixmap::new(w, h)
            .ok_or_else(|| ThemeError::Render("failed to allocate KonsoleApp pixmap".to_string()))?;

        let active_title = self
            .tabs
            .get(self.active_tab)
            .map(|t| format!("Krystal Konsole — {}", t.title))
            .unwrap_or_else(|| "Krystal Konsole".to_string());

        let content = render_window_chrome(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            &active_title,
        )?;

        let metrics = ScaledMetrics::from_manifest(&self.manifest, ctx);
        let gap = (metrics.padding * 0.75).round().max(2.0) as i32;
        let radius = metrics.corner_radius;
        let border_w = metrics.border_width.max(1.0);

        let surface_col = parse_hex_color(&self.manifest.colors.surface)?;
        let panel_col = parse_hex_color(&self.manifest.colors.panel)?;
        let accent_col = parse_hex_color(&self.manifest.colors.accent)?;
        let border_col = parse_hex_color(&self.manifest.colors.border)?;
        let text_panel_rgba = parse_rgba_bytes(&self.manifest.colors.text_on_panel)?;
        let text_accent_rgba = parse_rgba_bytes(&self.manifest.colors.text_on_accent)?;
        let muted_rgba = parse_rgba_bytes(&self.manifest.colors.text_muted)?;

        self.tab_hitboxes.clear();
        self.close_tab_hitboxes.clear();
        self.new_tab_hitbox = None;

        // 1. Tab bar.
        let tab_bar_h = ctx.scale_px_rounded(28.0).max(20);
        let tab_bar_rect = RenderRect {
            x: content.x,
            y: content.y,
            width: content.width,
            height: tab_bar_h,
        };
        draw_rounded_box(
            &mut pixmap,
            tab_bar_rect,
            radius,
            panel_col,
            Some((border_col, border_w)),
        );

        let new_btn_w = ctx.scale_px_rounded(28.0).max(20);
        let new_btn_rect = RenderRect {
            x: tab_bar_rect.x + tab_bar_rect.width as i32 - new_btn_w as i32 - 2,
            y: tab_bar_rect.y + 2,
            width: new_btn_w,
            height: tab_bar_h.saturating_sub(4),
        };
        self.new_tab_hitbox = Some(new_btn_rect);
        render_themed_button(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            new_btn_rect,
            "+",
            false,
            false,
            false,
        )?;

        let avail_tab_w = tab_bar_rect
            .width
            .saturating_sub(new_btn_w + (gap as u32 * 2));
        let tab_count = self.tabs.len().max(1) as u32;
        let max_tab_w = ctx.scale_px_rounded(160.0).max(60);
        let each_tab_w = (avail_tab_w / tab_count).min(max_tab_w).max(48);

        let ui_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.9);
        for (idx, tab) in self.tabs.iter().enumerate() {
            let tx = tab_bar_rect.x + 2 + (idx as i32 * (each_tab_w as i32 + 2));
            if tx + each_tab_w as i32 > new_btn_rect.x {
                break;
            }
            let tab_rect = RenderRect {
                x: tx,
                y: tab_bar_rect.y + 2,
                width: each_tab_w,
                height: tab_bar_h.saturating_sub(4),
            };
            let is_active = idx == self.active_tab;
            let bg = if is_active { accent_col } else { panel_col };
            let fg_rgba = if is_active {
                text_accent_rgba
            } else {
                text_panel_rgba
            };

            draw_rounded_box(&mut pixmap, tab_rect, radius, bg, Some((border_col, border_w)));

            let close_w = ctx.scale_px_rounded(16.0).max(12);
            let close_rect = RenderRect {
                x: tab_rect.x + tab_rect.width as i32 - close_w as i32 - 4,
                y: tab_rect.y + ((tab_rect.height as i32 - close_w as i32) / 2),
                width: close_w,
                height: close_w,
            };
            self.tab_hitboxes.push((tab_rect, idx));
            self.close_tab_hitboxes.push((close_rect, idx));

            let label_rect = RenderRect {
                x: tab_rect.x + 6,
                y: tab_rect.y,
                width: tab_rect.width.saturating_sub(close_w + 10),
                height: tab_rect.height,
            };
            let short_title = if tab.title.len() > 16 {
                format!("{}…", &tab.title[..15])
            } else {
                tab.title.clone()
            };
            draw_text(
                &mut pixmap,
                &mut self.text_engine,
                &short_title,
                &ui_style,
                ctx.scale_factor,
                fg_rgba,
                label_rect.x,
                label_rect.y + ((label_rect.height as i32 - ctx.scale_px_rounded(12.0) as i32) / 2),
            );
            draw_centered_text(
                &mut pixmap,
                &mut self.text_engine,
                "×",
                &ui_style,
                ctx.scale_factor,
                fg_rgba,
                close_rect,
            );
        }

        // 2. Status bar at bottom.
        let status_h = ctx.scale_px_rounded(20.0).max(16);
        let status_rect = RenderRect {
            x: content.x,
            y: content.y + content.height as i32 - status_h as i32,
            width: content.width,
            height: status_h,
        };

        // 3. Terminal viewport.
        let term_y = tab_bar_rect.y + tab_bar_rect.height as i32 + gap;
        let term_h = (status_rect.y - gap - term_y).max(40) as u32;
        let term_rect = RenderRect {
            x: content.x,
            y: term_y,
            width: content.width,
            height: term_h,
        };
        draw_rounded_box(
            &mut pixmap,
            term_rect,
            radius,
            surface_col,
            Some((border_col, border_w)),
        );

        // Compute monospace cell geometry using `ThemeManifest.text.mono_family`.
        let mono_style = TextStyle::from_manifest(&self.manifest).with_monospace(true);
        let sample = self
            .text_engine
            .measure_text_with_style("M", &mono_style, ctx.scale_factor);
        let cell_w = (sample.width as f32).max(ctx.scale_px(8.0)).ceil() as i32;
        let cell_h = (sample.height as f32)
            .max(ctx.scale_px(self.manifest.text.base_size_pt * 1.35))
            .ceil() as i32;

        let inner_pad = ctx.scale_px_rounded(6.0).max(4) as i32;
        let scrollbar_w = ctx.scale_px_rounded(6.0).max(4) as i32;
        let usable_w = (term_rect.width as i32 - inner_pad * 2 - scrollbar_w).max(cell_w);
        let usable_h = (term_rect.height as i32 - inner_pad * 2).max(cell_h);
        let cols = (usable_w / cell_w).max(1) as usize;
        let rows = (usable_h / cell_h).max(1) as usize;

        if cols != self.grid_cols || rows != self.grid_rows {
            self.grid_cols = cols;
            self.grid_rows = rows;
            for tab in &mut self.tabs {
                tab.resize(cols, rows);
            }
        }

        // Render active tab grid.
        let origin_x = term_rect.x + inner_pad;
        let origin_y = term_rect.y + inner_pad;
        let default_fg_rgba = parse_rgba_bytes(&self.manifest.colors.text)?;
        let default_bg_rgba = parse_rgba_bytes(&self.manifest.colors.surface)?;
        let cursor_rgba = parse_rgba_bytes(&self.manifest.colors.accent)?;

        // Snapshot grid data for rendering without borrowing `self` across `resolve_terminal_color`.
        let (vis_rows, cursor_pos, cursor_vis, scroll_off, sb_len, tab_exited) =
            if let Some(tab) = self.tabs.get(self.active_tab) {
                let mut collected = Vec::with_capacity(rows);
                for r in 0..rows {
                    collected.push(
                        tab.buffer
                            .visible_row(r)
                            .map(|s| s.to_vec())
                            .unwrap_or_default(),
                    );
                }
                (
                    collected,
                    (tab.buffer.cursor_col, tab.buffer.cursor_row),
                    tab.buffer.cursor_visible,
                    tab.buffer.scroll_offset,
                    tab.buffer.scrollback_len(),
                    tab.exited,
                )
            } else {
                (Vec::new(), (0, 0), false, 0, 0, false)
            };

        for (r, row_cells) in vis_rows.iter().enumerate() {
            let py = origin_y + (r as i32 * cell_h);
            let mut c = 0usize;
            while c < row_cells.len() {
                let cell = row_cells[c];
                let mut end = c + 1;
                while end < row_cells.len()
                    && row_cells[end].fg == cell.fg
                    && row_cells[end].bg == cell.bg
                    && row_cells[end].bold == cell.bold
                    && row_cells[end].reverse == cell.reverse
                    && row_cells[end].underline == cell.underline
                {
                    end += 1;
                }

                let (fg_tok, bg_tok) = if cell.reverse {
                    (
                        if cell.bg == TerminalColor::DefaultBg {
                            TerminalColor::DefaultFg
                        } else {
                            cell.bg
                        },
                        if cell.fg == TerminalColor::DefaultFg {
                            TerminalColor::DefaultBg
                        } else {
                            cell.fg
                        },
                    )
                } else {
                    (cell.fg, cell.bg)
                };

                let px = origin_x + (c as i32 * cell_w);
                let run_w = (end - c) as i32 * cell_w;

                if bg_tok != TerminalColor::DefaultBg || cell.reverse {
                    let bg_rgba = self.resolve_terminal_color(bg_tok, false)?;
                    if bg_rgba != default_bg_rgba {
                        fill_solid_rect(&mut pixmap, px, py, run_w, cell_h, rgba_to_color(bg_rgba));
                    }
                }

                let run_text: String = row_cells[c..end].iter().map(|x| x.ch).collect();
                if run_text.chars().any(|ch| ch != ' ') {
                    let fg_rgba = self.resolve_terminal_color(fg_tok, true)?;
                    draw_text(
                        &mut pixmap,
                        &mut self.text_engine,
                        &run_text,
                        &mono_style,
                        ctx.scale_factor,
                        fg_rgba,
                        px,
                        py,
                    );
                }

                if cell.underline {
                    let fg_rgba = self.resolve_terminal_color(fg_tok, true)?;
                    fill_solid_rect(
                        &mut pixmap,
                        px,
                        py + cell_h - 1,
                        run_w,
                        1,
                        rgba_to_color(fg_rgba),
                    );
                }

                c = end;
            }
        }

        // Draw cursor if visible and at live bottom.
        if cursor_vis && scroll_off == 0 && self.cursor_blink_on {
            let cx = origin_x + (cursor_pos.0.min(cols - 1) as i32 * cell_w);
            let cy = origin_y + (cursor_pos.1.min(rows - 1) as i32 * cell_h);
            fill_solid_rect(&mut pixmap, cx, cy, cell_w, cell_h, rgba_to_color(cursor_rgba));
            if let Some(ch) = vis_rows
                .get(cursor_pos.1)
                .and_then(|r| r.get(cursor_pos.0))
                .map(|c| c.ch)
                && ch != ' '
            {
                let mut s = [0u8; 4];
                let ch_str = ch.encode_utf8(&mut s);
                draw_text(
                    &mut pixmap,
                    &mut self.text_engine,
                    ch_str,
                    &mono_style,
                    ctx.scale_factor,
                    text_accent_rgba,
                    cx,
                    cy,
                );
            }
        }

        // Scrollbar indicator when scrollback history exists.
        if sb_len > 0 {
            let track_x = term_rect.x + term_rect.width as i32 - scrollbar_w - 2;
            let track_y = term_rect.y + 4;
            let track_h = (term_rect.height as i32 - 8).max(8);
            let total_lines = sb_len + rows;
            let thumb_h = ((rows as f32 / total_lines as f32) * track_h as f32)
                .max(12.0)
                .round() as i32;
            let scroll_frac = 1.0 - (scroll_off as f32 / sb_len as f32);
            let thumb_y = track_y + ((track_h - thumb_h) as f32 * scroll_frac).round() as i32;
            fill_solid_rect(
                &mut pixmap,
                track_x,
                thumb_y,
                scrollbar_w,
                thumb_h,
                rgba_to_color(default_fg_rgba).with_alpha(0.35),
            );
        }

        // Status bar text.
        let status_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.85);
        let state_label = if tab_exited { "exited" } else { "active" };
        let scroll_label = if scroll_off > 0 {
            format!(" | scroll -{scroll_off}")
        } else {
            String::new()
        };
        let status_msg = format!(
            "Tab {}/{} ({}) | {}x{}{} | Ctrl+Shift+T: New Tab  Ctrl+Shift+W: Close",
            self.active_tab + 1,
            self.tabs.len(),
            state_label,
            cols,
            rows,
            scroll_label,
        );
        draw_text(
            &mut pixmap,
            &mut self.text_engine,
            &status_msg,
            &status_style,
            ctx.scale_factor,
            muted_rgba,
            status_rect.x + 2,
            status_rect.y + 2,
        );

        Ok(pixmap)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        let px = event.x.round() as i32;
        let py = event.y.round() as i32;

        match event.kind {
            WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            } => {
                if let Some(new_rect) = self.new_tab_hitbox
                    && rect_contains(new_rect, px, py)
                {
                    self.new_tab();
                    return true;
                }
                for (rect, idx) in &self.close_tab_hitboxes {
                    if rect_contains(*rect, px, py) {
                        let target = *idx;
                        self.close_tab(target);
                        return true;
                    }
                }
                for (rect, idx) in &self.tab_hitboxes {
                    if rect_contains(*rect, px, py) {
                        self.active_tab = *idx;
                        return true;
                    }
                }
                false
            }
            WindowPointerKind::Scroll { delta_y, .. } => {
                if let Some(tab) = self.active_tab_mut() {
                    if delta_y < 0.0 {
                        tab.buffer.scroll_up(3);
                        return true;
                    } else if delta_y > 0.0 {
                        tab.buffer.scroll_down(3);
                        return true;
                    }
                }
                false
            }
            _ => false,
        }
    }

    fn on_key_event(&mut self, event: WindowKeyEvent) -> bool {
        if event.state != WindowKeyState::Pressed {
            return false;
        }

        // Multi-tab shortcuts: Ctrl+Shift+T / Ctrl+Shift+W.
        if event.modifiers.ctrl && event.modifiers.shift {
            match event.keysym {
                0x54 | 0x74 => {
                    self.new_tab();
                    return true;
                }
                0x57 | 0x77 => {
                    let idx = self.active_tab;
                    self.close_tab(idx);
                    return true;
                }
                _ => {}
            }
        }

        // Scrollback shortcuts: Shift+PageUp / Shift+PageDown.
        if event.modifiers.shift {
            let half_rows = self.grid_rows.max(1) / 2;
            match event.keysym {
                KEYSYM_PAGE_UP => {
                    if let Some(tab) = self.active_tab_mut() {
                        tab.buffer.scroll_up(half_rows);
                    }
                    return true;
                }
                KEYSYM_PAGE_DOWN => {
                    if let Some(tab) = self.active_tab_mut() {
                        tab.buffer.scroll_down(half_rows);
                    }
                    return true;
                }
                _ => {}
            }
        }

        // Special navigation & editing keys.
        let seq: Option<&[u8]> = match event.keysym {
            KEYSYM_RETURN | KEYSYM_KP_ENTER => Some(b"\r"),
            KEYSYM_BACKSPACE => Some(b"\x7f"),
            KEYSYM_TAB => Some(b"\t"),
            KEYSYM_ESCAPE => Some(b"\x1b"),
            KEYSYM_UP => Some(b"\x1b[A"),
            KEYSYM_DOWN => Some(b"\x1b[B"),
            KEYSYM_RIGHT => Some(b"\x1b[C"),
            KEYSYM_LEFT => Some(b"\x1b[D"),
            KEYSYM_HOME => Some(b"\x1b[H"),
            KEYSYM_END => Some(b"\x1b[F"),
            KEYSYM_PAGE_UP => Some(b"\x1b[5~"),
            KEYSYM_PAGE_DOWN => Some(b"\x1b[6~"),
            KEYSYM_DELETE => Some(b"\x1b[3~"),
            _ => None,
        };

        if let Some(bytes) = seq {
            if let Some(tab) = self.active_tab_mut() {
                tab.write_input(bytes);
            }
            self.cursor_blink_on = true;
            self.cursor_blink_ms = 0.0;
            return true;
        }

        // Ctrl+<A..Z> (including Ctrl+C -> 0x03).
        if event.modifiers.ctrl
            && let Some(ctrl_byte) = keysym_to_ctrl_byte(event.keysym)
        {
            if let Some(tab) = self.active_tab_mut() {
                tab.write_input(&[ctrl_byte]);
            }
            self.cursor_blink_on = true;
            self.cursor_blink_ms = 0.0;
            return true;
        }

        // Printable UTF-8 input.
        if let Some(utf8) = &event.utf8
            && !utf8.is_empty()
        {
            if let Some(tab) = self.active_tab_mut() {
                tab.write_input(utf8.as_bytes());
            }
            self.cursor_blink_on = true;
            self.cursor_blink_ms = 0.0;
            return true;
        }

        false
    }

    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.logical_width = width.max(1);
        self.logical_height = height.max(1);
        self.scale_factor = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
    }

    fn tick(&mut self, dt_ms: f32) -> bool {
        let mut redraw = self.poll_pty();
        self.cursor_blink_ms += dt_ms.max(0.0);
        if self.cursor_blink_ms >= CURSOR_BLINK_INTERVAL_MS {
            self.cursor_blink_ms %= CURSOR_BLINK_INTERVAL_MS;
            self.cursor_blink_on = !self.cursor_blink_on;
            redraw = true;
        }
        redraw
    }
}

fn keysym_to_ctrl_byte(keysym: u32) -> Option<u8> {
    match keysym {
        0x41..=0x5a => Some((keysym - 0x40) as u8),
        0x61..=0x7a => Some((keysym - 0x60) as u8),
        _ => None,
    }
}

fn rgba_to_color(rgba: [u8; 4]) -> Color {
    Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3])
}

trait ColorExt {
    fn with_alpha(self, alpha: f32) -> Self;
}

impl ColorExt for Color {
    fn with_alpha(self, alpha: f32) -> Self {
        Color::from_rgba(self.red(), self.green(), self.blue(), alpha.clamp(0.0, 1.0))
            .unwrap_or(self)
    }
}

fn fill_solid_rect(pixmap: &mut Pixmap, x: i32, y: i32, w: i32, h: i32, color: Color) {
    if w <= 0 || h <= 0 {
        return;
    }
    let Some(rect) = Rect::from_xywh(x as f32, y as f32, w as f32, h as f32) else {
        return;
    };
    let path = PathBuilder::from_rect(rect);
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = false;
    pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

fn ansi_256_to_rgba(idx: u8, _is_fg: bool) -> [u8; 4] {
    const BASE16: [[u8; 3]; 16] = [
        [0, 0, 0],
        [205, 49, 49],
        [13, 188, 121],
        [229, 229, 16],
        [36, 114, 200],
        [188, 63, 188],
        [17, 168, 205],
        [229, 229, 229],
        [102, 102, 102],
        [241, 76, 76],
        [35, 209, 139],
        [245, 245, 67],
        [59, 142, 234],
        [214, 112, 214],
        [41, 184, 219],
        [255, 255, 255],
    ];
    if idx < 16 {
        let [r, g, b] = BASE16[idx as usize];
        return [r, g, b, 255];
    }
    if idx < 232 {
        let n = idx - 16;
        let r_i = n / 36;
        let g_i = (n % 36) / 6;
        let b_i = n % 6;
        let scale = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
        return [scale(r_i), scale(g_i), scale(b_i), 255];
    }
    let gray = 8 + (idx - 232) * 10;
    [gray, gray, gray, 255]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};
    use theme_engine::{WindowHost, WindowModifiers};

    #[test]
    fn ansi_sgr_color_and_cursor_clear_parsing() {
        let mut buf = TerminalBuffer::new(40, 10);
        buf.feed(b"\x1b[31mRED\x1b[0m \x1b[38;5;196m256\x1b[38;2;12;34;56mRGB");
        assert_eq!(buf.cell(0, 0).unwrap().ch, 'R');
        assert_eq!(buf.cell(0, 0).unwrap().fg, TerminalColor::Indexed(1));
        assert_eq!(buf.cell(3, 0).unwrap().fg, TerminalColor::DefaultFg);
        assert_eq!(buf.cell(4, 0).unwrap().fg, TerminalColor::Indexed(196));
        assert_eq!(buf.cell(7, 0).unwrap().fg, TerminalColor::Rgb(12, 34, 56));

        // Cursor move + clear line + clear screen.
        buf.feed(b"\x1b[2;5HHELLO\x1b[2;7H\x1b[K");
        assert_eq!(buf.row_text(1), "    HE");

        buf.feed(b"\x1b[2J\x1b[HTOP");
        assert_eq!(buf.row_text(0), "TOP");
        assert_eq!(buf.row_text(1), "");
        assert_eq!((buf.cursor_col, buf.cursor_row), (3, 0));
    }

    #[test]
    fn real_pty_spawn_echo_reads_cleanly() {
        let mut pty = PtySession::spawn_command("/bin/sh", &["-c", "echo hello_krystal_pty"], 80, 24)
            .expect("openpty + sh should succeed");
        let mut collected = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);

        while Instant::now() < deadline {
            let chunk = pty.read_output().expect("non-blocking read");
            if !chunk.is_empty() {
                collected.extend_from_slice(&chunk);
                if String::from_utf8_lossy(&collected).contains("hello_krystal_pty") {
                    break;
                }
            }
            if !pty.is_alive() && chunk.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }

        let text = String::from_utf8_lossy(&collected);
        assert!(
            text.contains("hello_krystal_pty"),
            "expected PTY output to contain marker, got: {text:?}"
        );
        assert!(pty.resize(100, 30).is_ok());
    }

    #[test]
    fn multi_tab_shortcuts_and_headless_render_all_themes() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let themes_dir = manifest_dir.join("../../themes");
        let presets = [
            "plastik.toml",
            "aqua-fruit-2000.toml",
            "frutiger-aero.toml",
            "liquid-glass.toml",
        ];

        for preset in presets {
            let raw = std::fs::read_to_string(themes_dir.join(preset))
                .unwrap_or_else(|e| panic!("read {preset}: {e}"));
            let manifest = ThemeManifest::from_toml_str(&raw)
                .unwrap_or_else(|e| panic!("parse {preset}: {e}"));

            let mut app = KonsoleApp::new_offline(manifest);
            assert_eq!(app.tab_count(), 1);
            assert_eq!(app.active_tab_index(), 0);

            // Ctrl+Shift+T creates a second tab.
            assert!(app.on_key_event(WindowKeyEvent {
                state: WindowKeyState::Pressed,
                raw_code: 0,
                keysym: 0x54,
                utf8: None,
                modifiers: WindowModifiers {
                    ctrl: true,
                    shift: true,
                    ..Default::default()
                },
            }));
            assert_eq!(app.tab_count(), 2);
            assert_eq!(app.active_tab_index(), 1);

            // Render headless at 1.0x and 1.5x.
            let (w, h) = app.initial_size();
            let pm_1x = WindowHost::render_once_headless(&mut app, w, h, 1.0)
                .unwrap_or_else(|e| panic!("headless 1.0x {preset}: {e}"));
            assert_eq!((pm_1x.width(), pm_1x.height()), (w, h));

            let pm_15x = WindowHost::render_once_headless(&mut app, w, h, 1.5)
                .unwrap_or_else(|e| panic!("headless 1.5x {preset}: {e}"));
            assert_eq!(
                (pm_15x.width(), pm_15x.height()),
                ((w as f32 * 1.5).round() as u32, (h as f32 * 1.5).round() as u32)
            );

            // Ctrl+Shift+W closes active tab.
            assert!(app.on_key_event(WindowKeyEvent {
                state: WindowKeyState::Pressed,
                raw_code: 0,
                keysym: 0x57,
                utf8: None,
                modifiers: WindowModifiers {
                    ctrl: true,
                    shift: true,
                    ..Default::default()
                },
            }));
            assert_eq!(app.tab_count(), 1);
            assert_eq!(app.active_tab_index(), 0);
        }
    }
}
