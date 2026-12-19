//! Sesión de terminal: PTY + `alacritty_terminal` con bucle de lectura propio.
//!
//! No se usa el `EventLoop` de alacritty porque lee el PTY y alimenta el parser sin dejar un
//! punto donde interceptar las APC de gráficos. Aquí el hilo lector hace: leer → [`ApcFilter`] →
//! parser → aviso a la GUI.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener, OnResize, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, Options, Pty, Shell};
use alacritty_terminal::vte::ansi::{CursorShape, Processor};

use crate::apc::ApcFilter;
use crate::palette::{self, Rgb};

/// Avisos de la sesión hacia la GUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    /// Hay contenido nuevo que pintar.
    Wakeup,
    Title(String),
    Bell,
    /// Carga útil de una APC de gráficos Kitty (sin `ESC _` ni `ESC \`). Fase 2.
    Graphics(Vec<u8>),
    /// El shell terminó (código de salida si se conoce).
    Exited(Option<i32>),
}

#[derive(Debug, Clone)]
pub struct SpawnOptions {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
    /// Programa y argumentos; `None` = `$SHELL` o `/bin/sh`.
    pub shell: Option<(String, Vec<String>)>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub scrollback: usize,
}

impl Default for SpawnOptions {
    fn default() -> Self {
        Self {
            cols: 80,
            rows: 24,
            cell_width: 9,
            cell_height: 18,
            shell: None,
            cwd: None,
            env: Vec::new(),
            scrollback: 10_000,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorKind {
    Block,
    Underline,
    Beam,
    HollowBlock,
}

/// Carácter a dibujar para una celda: `alacritty_terminal` deja `'\t'` en la primera celda de un
/// tabulador (para copiar/pegar) y `'\0'` en las vacías; ninguno tiene glifo, así que se pintan como espacio.
fn printable(c: char) -> char {
    if c.is_control() { ' ' } else { c }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapCell {
    pub ch: char,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// Ocupa dos columnas.
    pub wide: bool,
    /// Segunda mitad de un carácter ancho: no se pinta.
    pub spacer: bool,
}

impl Default for SnapCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: palette::DEFAULT_FG,
            bg: palette::DEFAULT_BG,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            wide: false,
            spacer: false,
        }
    }
}

/// Foto de lo visible, ya con colores resueltos: la GUI solo tiene que dibujarla.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<SnapCell>,
    pub cursor: Option<(usize, usize, CursorKind)>,
    pub display_offset: usize,
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    pub default_bg: Rgb,
}

impl Snapshot {
    pub fn cell(&self, col: usize, row: usize) -> &SnapCell {
        &self.cells[row * self.cols + col]
    }

    /// Texto de una fila sin espacios finales (útil para tests y portapapeles).
    pub fn row_text(&self, row: usize) -> String {
        let s: String = (0..self.cols)
            .filter(|&c| !self.cell(c, row).spacer)
            .map(|c| self.cell(c, row).ch)
            .collect();
        s.trim_end().to_string()
    }
}

struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// Shells que se prueban, en orden, cuando no se pide uno explícito.
///
/// `csh` va primero a propósito: en CosmicOS `/bin/sh` es un enlace a `csh` (un zsh), y arrancado con el
/// nombre `sh` entra en modo de emulación POSIX, que rechaza los nombres con punto como
/// `.term.extensions` («not an identifier») y deja la consulta de terminal a medias.
const SHELL_CANDIDATES: [&str; 8] =
    ["/bin/csh", "/usr/bin/csh", "/bin/sh", "/usr/bin/sh", "/bin/bash", "/usr/bin/bash", "/bin/zsh", "/bin/ash"];

fn is_executable_file(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

/// Elige el shell: primero los candidatos dados (p.ej. `COSMIC_TERM_SHELL`, `$SHELL`), luego una lista fija.
/// Devuelve `Ok(ruta)` o `Err(rutas probadas)` para poder explicarle al usuario qué falló.
pub fn find_shell(preferred: &[Option<String>]) -> Result<String, Vec<String>> {
    let mut tried = Vec::new();
    let all = preferred
        .iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .cloned()
        .chain(SHELL_CANDIDATES.iter().map(|s| s.to_string()));
    for c in all {
        if is_executable_file(&c) {
            return Ok(c);
        }
        tried.push(c);
    }
    Err(tried)
}

/// Escribe todo en el PTY (que es no bloqueante) esperando a que haya sitio; con tope de tiempo.
fn write_all_pty(file: &File, mut data: &[u8]) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut f = file;
    while !data.is_empty() {
        match f.write(data) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() > deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                poll_fd(file, libc::POLLOUT, 50);
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn poll_fd(file: &File, events: libc::c_short, timeout_ms: i32) -> libc::c_short {
    let mut p = libc::pollfd { fd: file.as_raw_fd(), events, revents: 0 };
    let r = unsafe { libc::poll(&mut p, 1, timeout_ms) };
    if r > 0 { p.revents } else { 0 }
}

#[derive(Clone)]
struct Proxy {
    tx: Sender<SessionEvent>,
    writer: Arc<Mutex<File>>,
}

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        match event {
            // Respuestas del terminal al programa (CPR, DA, …): hay que devolverlas por el PTY.
            Event::PtyWrite(text) => {
                if let Ok(w) = self.writer.lock() {
                    let _ = write_all_pty(&w, text.as_bytes());
                }
            }
            Event::Title(t) => {
                let _ = self.tx.send(SessionEvent::Title(t));
            }
            Event::Bell => {
                let _ = self.tx.send(SessionEvent::Bell);
            }
            _ => {}
        }
    }
}

pub struct Session {
    term: Arc<FairMutex<Term<Proxy>>>,
    pty: Arc<Mutex<Pty>>,
    writer: Arc<Mutex<File>>,
    rx: Receiver<SessionEvent>,
    dirty: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

impl Session {
    pub fn spawn(opts: SpawnOptions) -> io::Result<Session> {
        let (cols, rows) = (opts.cols.max(2), opts.rows.max(1));
        let size = WindowSize {
            num_cols: cols,
            num_lines: rows,
            cell_width: opts.cell_width,
            cell_height: opts.cell_height,
        };
        let (program, args) = opts.shell.clone().unwrap_or_else(|| {
            (std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into()), vec![])
        });
        let mut env: std::collections::HashMap<String, String> = opts.env.iter().cloned().collect();
        env.entry("TERM".into()).or_insert_with(|| "xterm-256color".into());
        env.entry("COLORTERM".into()).or_insert_with(|| "truecolor".into());
        let options = Options {
            shell: Some(Shell::new(program, args)),
            working_directory: opts.cwd.clone(),
            drain_on_exit: true,
            env,
        };
        let pty = tty::new(&options, size, 0)?;
        let master = pty.file().try_clone()?;
        let writer = Arc::new(Mutex::new(master.try_clone()?));

        let (tx, rx) = mpsc::channel();
        let proxy = Proxy { tx: tx.clone(), writer: writer.clone() };
        let config = Config { scrolling_history: opts.scrollback, ..Config::default() };
        let term = Arc::new(FairMutex::new(Term::new(
            config,
            &Size { cols: cols as usize, rows: rows as usize },
            proxy,
        )));
        let pty = Arc::new(Mutex::new(pty));
        let dirty = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let reader = {
            let (term, pty, dirty, stop) = (term.clone(), pty.clone(), dirty.clone(), stop.clone());
            std::thread::Builder::new()
                .name("cosmic-term-pty".into())
                .spawn(move || read_loop(master, term, pty, tx, dirty, stop))?
        };
        Ok(Session { term, pty, writer, rx, dirty, stop, reader: Some(reader) })
    }

    /// Envía bytes al shell (teclado, pegado, …).
    pub fn write(&self, data: &[u8]) {
        if let Ok(w) = self.writer.lock() {
            let _ = write_all_pty(&w, data);
        }
    }

    pub fn resize(&self, cols: u16, rows: u16, cell_width: u16, cell_height: u16) {
        let (cols, rows) = (cols.max(2), rows.max(1));
        self.term.lock().resize(Size { cols: cols as usize, rows: rows as usize });
        if let Ok(mut pty) = self.pty.lock() {
            pty.on_resize(WindowSize { num_cols: cols, num_lines: rows, cell_width, cell_height });
        }
        self.dirty.store(true, Ordering::Release);
    }

    /// Desplaza el historial (positivo = hacia arriba, hacia lo más antiguo).
    pub fn scroll(&self, lines: i32) {
        self.term.lock().scroll_display(Scroll::Delta(lines));
        self.dirty.store(true, Ordering::Release);
    }

    /// Eventos pendientes (no bloquea).
    pub fn poll_events(&self) -> Vec<SessionEvent> {
        self.rx.try_iter().collect()
    }

    /// `true` si hay contenido nuevo desde la última llamada.
    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn snapshot(&self) -> Snapshot {
        let term = self.term.lock();
        let content = term.renderable_content();
        let (cols, rows) = (term.columns(), term.screen_lines());
        let offset = content.display_offset;
        let colors = content.colors;
        let mut cells = vec![SnapCell::default(); cols * rows];
        for item in content.display_iter {
            let row = item.point.line.0 + offset as i32;
            let col = item.point.column.0;
            if row < 0 || row as usize >= rows || col >= cols {
                continue;
            }
            let c = item.cell;
            let bold = c.flags.contains(Flags::BOLD);
            let mut fg = palette::resolve(c.fg, colors, bold);
            let mut bg = palette::resolve(c.bg, colors, false);
            if c.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if c.flags.contains(Flags::DIM) {
                fg = [(fg[0] as u16 * 2 / 3) as u8, (fg[1] as u16 * 2 / 3) as u8, (fg[2] as u16 * 2 / 3) as u8];
            }
            let hidden = c.flags.contains(Flags::HIDDEN);
            cells[row as usize * cols + col] = SnapCell {
                ch: if hidden { ' ' } else { printable(c.c) },
                fg,
                bg,
                bold,
                italic: c.flags.contains(Flags::ITALIC),
                underline: c.flags.intersects(Flags::ALL_UNDERLINES),
                strike: c.flags.contains(Flags::STRIKEOUT),
                wide: c.flags.contains(Flags::WIDE_CHAR),
                spacer: c.flags.contains(Flags::WIDE_CHAR_SPACER),
            };
        }
        let cur = content.cursor;
        let crow = cur.point.line.0 + offset as i32;
        let cursor = if content.mode.contains(TermMode::SHOW_CURSOR)
            && crow >= 0
            && (crow as usize) < rows
            && cur.point.column.0 < cols
            && cur.shape != CursorShape::Hidden
        {
            let kind = match cur.shape {
                CursorShape::Underline => CursorKind::Underline,
                CursorShape::Beam => CursorKind::Beam,
                CursorShape::HollowBlock => CursorKind::HollowBlock,
                _ => CursorKind::Block,
            };
            Some((cur.point.column.0, crow as usize, kind))
        } else {
            None
        };
        Snapshot {
            cols,
            rows,
            cells,
            cursor,
            display_offset: offset,
            app_cursor: content.mode.contains(TermMode::APP_CURSOR),
            bracketed_paste: content.mode.contains(TermMode::BRACKETED_PASTE),
            default_bg: palette::resolve(
                alacritty_terminal::vte::ansi::Color::Named(alacritty_terminal::vte::ansi::NamedColor::Background),
                colors,
                false,
            ),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.reader.take() {
            let _ = h.join();
        }
    }
}

fn read_loop(
    master: File,
    term: Arc<FairMutex<Term<Proxy>>>,
    pty: Arc<Mutex<Pty>>,
    tx: Sender<SessionEvent>,
    dirty: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    let mut parser: Processor = Processor::new();
    let mut filter = ApcFilter::new();
    let mut raw = vec![0u8; 64 * 1024];
    let (mut text, mut apcs) = (Vec::with_capacity(64 * 1024), Vec::new());
    let mut f = &master;
    while !stop.load(Ordering::Acquire) {
        let rev = poll_fd(&master, libc::POLLIN, 100);
        if rev == 0 {
            // Sin datos: aprovecha para ver si el hijo ya terminó sin dejar de leer.
            continue;
        }
        match f.read(&mut raw) {
            Ok(0) => break,
            Ok(n) => {
                text.clear();
                apcs.clear();
                filter.feed(&raw[..n], &mut text, &mut apcs);
                for apc in apcs.drain(..) {
                    if apc.first() == Some(&b'G') {
                        let _ = tx.send(SessionEvent::Graphics(apc));
                    }
                }
                if !text.is_empty() {
                    parser.advance(&mut *term.lock(), &text);
                    dirty.store(true, Ordering::Release);
                    let _ = tx.send(SessionEvent::Wakeup);
                }
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
            // EIO: el lado esclavo se cerró (el shell terminó).
            Err(_) => break,
        }
        if rev & libc::POLLHUP != 0 && rev & libc::POLLIN == 0 {
            break;
        }
    }
    if stop.load(Ordering::Acquire) {
        return;
    }
    // Recoge el estado de salida (la señal SIGCHLD puede llegar un instante después del EOF).
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut code = None;
    while Instant::now() < deadline {
        let ev = pty.lock().ok().and_then(|mut p| p.next_child_event());
        if let Some(ChildEvent::Exited(status)) = ev {
            code = status.and_then(|s| s.code());
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = tx.send(SessionEvent::Exited(code));
}

#[cfg(test)]
mod tests {
    use super::*;


    /// Espera a que el shell dibuje su prompt (si no, lo que se teclea se ve antes que el prompt).
    fn wait_prompt(s: &Session) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let snap = s.snapshot();
            if (0..snap.rows).any(|r| snap.row_text(r) == "$") {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("el shell no mostró prompt");
    }

    fn run_sh(script: &str, cols: u16, rows: u16) -> (Session, Vec<SessionEvent>) {
        let s = Session::spawn(SpawnOptions {
            cols,
            rows,
            shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
            ..Default::default()
        })
        .expect("spawn");
        let mut evs = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            evs.extend(s.poll_events());
            if evs.iter().any(|e| matches!(e, SessionEvent::Exited(_))) {
                break;
            }
        }
        (s, evs)
    }

    #[test]
    fn tabs_are_drawn_as_spaces_not_control_chars() {
        let (s, _) = run_sh("printf 'a\\tb\\n'", 40, 5);
        let snap = s.snapshot();
        let row = (0..snap.rows).map(|r| snap.row_text(r)).find(|t| t.starts_with('a')).expect("fila con a");
        assert!(row.chars().all(|c| !c.is_control()), "{row:?}");
        assert!(row.contains('b'), "{row:?}");
        assert_eq!(printable('\t'), ' ');
        assert_eq!(printable('\0'), ' ');
        assert_eq!(printable('x'), 'x');
    }

    #[test]
    fn find_shell_prefers_the_given_one_and_falls_back() {
        // Lo preferido que no existe se salta; /bin/sh del sistema de pruebas existe.
        let got = find_shell(&[Some("/no/existe/shell".into()), None]).unwrap();
        assert!(SHELL_CANDIDATES.contains(&got.as_str()), "{got}");
        assert_eq!(find_shell(&[Some("/bin/sh".into())]).unwrap(), "/bin/sh");
        // Un directorio o un archivo no ejecutable no vale.
        assert!(!is_executable_file("/etc"));
        assert!(!is_executable_file("/etc/passwd"));
    }

    #[test]
    fn colored_text_lands_in_the_grid() {
        let (s, evs) = run_sh(r"printf 'hola \033[31mrojo\033[0m\r\nlinea2'", 40, 5);
        assert!(evs.contains(&SessionEvent::Exited(Some(0))), "{evs:?}");
        let snap = s.snapshot();
        assert_eq!(snap.row_text(0), "hola rojo");
        assert_eq!(snap.row_text(1), "linea2");
        assert_eq!(snap.cell(5, 0).fg, palette::indexed(1).map(|v| v), "rojo ANSI");
        assert_eq!(snap.cell(0, 0).fg, palette::DEFAULT_FG);
    }

    #[test]
    fn truecolor_bold_and_wide_chars() {
        let (s, _) = run_sh(r"printf '\033[38;2;10;20;30mA\033[1mB\033[0m\033[48;5;196m \033[0m日本'", 40, 3);
        let snap = s.snapshot();
        assert_eq!(snap.cell(0, 0).fg, [10, 20, 30]);
        assert!(snap.cell(1, 0).bold);
        assert_eq!(snap.cell(2, 0).bg, [255, 0, 0]);
        assert!(snap.cell(3, 0).wide && snap.cell(4, 0).spacer);
        assert_eq!(snap.row_text(0), "AB 日本");
    }

    #[test]
    fn exit_code_is_reported() {
        let (_s, evs) = run_sh("exit 7", 20, 3);
        assert!(evs.contains(&SessionEvent::Exited(Some(7))), "{evs:?}");
    }

    #[test]
    fn graphics_apc_is_not_printed_and_is_delivered() {
        let (s, evs) = run_sh(r"printf 'a\033_Gi=1,a=q;QUJD\033\\b'", 20, 3);
        assert_eq!(s.snapshot().row_text(0), "ab");
        let g: Vec<_> = evs.iter().filter_map(|e| if let SessionEvent::Graphics(g) = e { Some(g.clone()) } else { None }).collect();
        assert_eq!(g, vec![b"Gi=1,a=q;QUJD".to_vec()]);
    }

    #[test]
    fn keyboard_roundtrip_through_a_real_shell() {
        let s = Session::spawn(SpawnOptions {
            cols: 40,
            rows: 6,
            shell: Some(("/bin/sh".into(), vec![])),
            env: vec![("PS1".into(), "$ ".into())],
            ..Default::default()
        })
        .unwrap();
        wait_prompt(&s);
        s.write(b"echo $((6*7))\r");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut ok = false;
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            let snap = s.snapshot();
            if (0..snap.rows).any(|r| snap.row_text(r) == "42") {
                ok = true;
                break;
            }
        }
        let sn = s.snapshot(); assert!(ok, "no apareció 42: {:?}", (0..sn.rows).map(|r| sn.row_text(r)).collect::<Vec<_>>());
    }

    #[test]
    fn resize_reaches_the_child_and_the_grid() {
        let s = Session::spawn(SpawnOptions {
            cols: 40,
            rows: 6,
            shell: Some(("/bin/sh".into(), vec![])),
            env: vec![("PS1".into(), "$ ".into())],
            ..Default::default()
        })
        .unwrap();
        wait_prompt(&s);
        s.resize(60, 10, 9, 18);
        s.write(b"stty size\r");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut ok = false;
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            let snap = s.snapshot();
            if snap.cols == 60 && snap.rows == 10 && (0..snap.rows).any(|r| snap.row_text(r) == "10 60") {
                ok = true;
                break;
            }
        }
        assert!(ok, "stty no vio 10 60");
    }

    #[test]
    fn cursor_position_report_is_answered() {
        // El programa pide la posición del cursor (ESC[6n) y lee la respuesta que debe escribir el terminal.
        let (s, _) = run_sh(
            r"stty raw -echo; printf '\033[6n'; dd bs=1 count=6 2>/dev/null | od -An -c | tr -d ' ' ",
            40,
            4,
        );
        let snap = s.snapshot();
        let text: String = (0..snap.rows).map(|r| snap.row_text(r)).collect::<Vec<_>>().join("|");
        assert!(text.contains("033[1;1R") || text.contains("\\033[1;1R") || text.contains("[1;1R"), "{text}");
    }
}
