//! cosmic-term (prototipo): frontend iced sobre el núcleo `cosmic_term`.
//!
//! Corre en el escritorio con winit (para desarrollar) y, como cliente Wayland, dentro de PhanteonWM.
//! Pendiente: medir la fuente en vez de asumir 0.6 em de ancho, selección/copiado, teclado en
//! pantalla vía text-input, capa de imágenes Kitty (los `SessionEvent::Graphics` ya llegan).

use std::time::Duration;

use cosmic_term::keys::{self, Key, Mods, NamedKey};
use cosmic_term::session::{CursorKind, Snapshot};
use cosmic_term::{Session, SessionEvent, SpawnOptions};

use iced::keyboard::{self, key::Named};
use iced::widget::{button, canvas, column, container, row, text};
use iced::{Color, Element, Font, Length, Point, Rectangle, Size, Subscription, Task, Theme, mouse, window};

const FONT_SIZE: f32 = 16.0;
const LINE_H: f32 = (FONT_SIZE * 1.25).round();
/// Fuentes candidatas en orden de preferencia. Solo se acepta una si de verdad es monoespaciada.
const CANDIDATES: [&str; 2] = ["Google Sans Code", "DejaVu Sans Mono"];

/// Fuente elegida y tamaño real de celda (medido, no supuesto).
#[derive(Clone, Copy, Debug)]
struct Metrics {
    font: Font,
    cw: f32,
    ch: f32,
}

fn text_width(font: Font, sample: &str) -> f32 {
    use iced::advanced::graphics::text::Paragraph;
    use iced::advanced::text::{self, Paragraph as _};
    let p = Paragraph::with_text(text::Text {
        content: sample,
        bounds: Size::INFINITE,
        size: FONT_SIZE.into(),
        line_height: text::LineHeight::Absolute(LINE_H.into()),
        font,
        align_x: text::Alignment::Default,
        align_y: iced::alignment::Vertical::Top,
        shaping: text::Shaping::Basic,
        wrapping: text::Wrapping::None,
    });
    p.min_bounds().width
}

impl Metrics {
    fn measure() -> Metrics {
        let mut list: Vec<Font> = CANDIDATES.iter().map(|n| Font::with_name(n)).collect();
        list.push(Font::MONOSPACE);
        for font in list {
            let (i, w) = (text_width(font, &"i".repeat(40)), text_width(font, &"W".repeat(40)));
            // Una fuente proporcional (o una familia ausente que cae a sans) mide distinto "iii" y "WWW".
            if i > 0.0 && (i - w).abs() / w < 0.005 {
                return Metrics { font, cw: w / 40.0, ch: LINE_H };
            }
        }
        Metrics { font: Font::MONOSPACE, cw: FONT_SIZE * 0.6, ch: LINE_H }
    }
}
/// Alto reservado para la barra de teclas extra (botón + márgenes).
const BAR_H: f32 = 52.0;

fn main() -> iced::Result {
    iced::application(App::new, App::update, App::view)
        .title("CosmicOS Terminal")
        .subscription(App::subscription)
        .theme(|_: &App| Theme::Dark)
        .window_size((540.0, 960.0))
        .run()
}

#[derive(Debug, Clone)]
enum Message {
    Tick,
    Event(iced::Event),
    Resized(Size),
    /// Pegado ya leído del portapapeles.
    Paste(Option<String>),
    Extra(NamedKey),
    ToggleCtrl,
    ToggleAlt,
}

struct App {
    session: Session,
    snap: Snapshot,
    title: String,
    sticky_ctrl: bool,
    sticky_alt: bool,
    m: Metrics,
}

impl App {
    fn new() -> (Self, Task<Message>) {
        let m = Metrics::measure();
        eprintln!("[cosmic-term] celda {:.2}x{:.2}px, fuente {:?}", m.cw, m.ch, m.font.family);
        // COSMIC_TERM_SHELL=/ruta/al/shell fuerza el shell; si no, $SHELL y una lista de rutas habituales.
        let shell = match cosmic_term::session::find_shell(&[
            std::env::var("COSMIC_TERM_SHELL").ok(),
            std::env::var("SHELL").ok(),
        ]) {
            Ok(path) => path,
            Err(tried) => {
                eprintln!("[cosmic-term] no hay ningún shell ejecutable. Probé: {}", tried.join(", "));
                eprintln!("[cosmic-term] define COSMIC_TERM_SHELL=/ruta/al/shell");
                std::process::exit(1);
            }
        };
        eprintln!("[cosmic-term] shell: {shell}");
        let session = Session::spawn(SpawnOptions {
            shell: Some((shell, Vec::new())),
            cell_width: m.cw as u16,
            cell_height: m.ch as u16,
            ..Default::default()
        })
        .unwrap_or_else(|e| {
            eprintln!("[cosmic-term] no se pudo abrir el PTY/shell: {e}");
            std::process::exit(1);
        });
        let snap = session.snapshot();
        let app = App { session, snap, title: String::new(), sticky_ctrl: false, sticky_alt: false, m };
        // El tamaño real de la ventana no llega como evento hasta que cambia: se pide al arrancar.
        let first = window::oldest().and_then(window::size).map(Message::Resized);
        (app, first)
    }

    fn grid_for(&self, size: Size) -> (u16, u16) {
        let cols = (size.width / self.m.cw).floor().max(2.0) as u16;
        let rows = ((size.height - BAR_H) / self.m.ch).floor().max(1.0) as u16;
        (cols, rows)
    }

    fn mods(&mut self, m: keyboard::Modifiers) -> Mods {
        let mods = Mods {
            ctrl: m.control() || self.sticky_ctrl,
            alt: m.alt() || self.sticky_alt,
            shift: m.shift(),
        };
        self.sticky_ctrl = false;
        self.sticky_alt = false;
        mods
    }

    fn send(&mut self, key: Key, m: keyboard::Modifiers) {
        let mods = self.mods(m);
        let bytes = keys::encode(key, mods, self.snap.app_cursor);
        if !bytes.is_empty() {
            self.session.write(&bytes);
            // Escribir vuelve al final del historial, como en cualquier terminal.
            if self.snap.display_offset != 0 {
                self.session.scroll(-(self.snap.display_offset as i32));
            }
        }
    }

    fn on_key(&mut self, key: keyboard::Key, text: Option<&str>, m: keyboard::Modifiers) -> Task<Message> {
        // Pegar / copiar al estilo de los terminales: Ctrl+Shift+V.
        if m.control() && m.shift() {
            if let keyboard::Key::Character(c) = &key {
                if c.eq_ignore_ascii_case("v") {
                    return iced::clipboard::read().map(Message::Paste);
                }
            }
        }
        let named = match &key {
            keyboard::Key::Named(n) => match n {
                Named::Enter => Some(NamedKey::Enter),
                Named::Tab => Some(NamedKey::Tab),
                Named::Backspace => Some(NamedKey::Backspace),
                Named::Escape => Some(NamedKey::Escape),
                Named::ArrowUp => Some(NamedKey::Up),
                Named::ArrowDown => Some(NamedKey::Down),
                Named::ArrowLeft => Some(NamedKey::Left),
                Named::ArrowRight => Some(NamedKey::Right),
                Named::Home => Some(NamedKey::Home),
                Named::End => Some(NamedKey::End),
                Named::PageUp => Some(NamedKey::PageUp),
                Named::PageDown => Some(NamedKey::PageDown),
                Named::Insert => Some(NamedKey::Insert),
                Named::Delete => Some(NamedKey::Delete),
                Named::F1 => Some(NamedKey::F(1)),
                Named::F2 => Some(NamedKey::F(2)),
                Named::F3 => Some(NamedKey::F(3)),
                Named::F4 => Some(NamedKey::F(4)),
                Named::F5 => Some(NamedKey::F(5)),
                Named::F6 => Some(NamedKey::F(6)),
                Named::F7 => Some(NamedKey::F(7)),
                Named::F8 => Some(NamedKey::F(8)),
                Named::F9 => Some(NamedKey::F(9)),
                Named::F10 => Some(NamedKey::F(10)),
                Named::F11 => Some(NamedKey::F(11)),
                Named::F12 => Some(NamedKey::F(12)),
                Named::Space => None, // se resuelve por `text` o Ctrl+Espacio abajo
                _ => return Task::none(),
            },
            _ => None,
        };
        if let Some(n) = named {
            self.send(Key::Named(n), m);
            return Task::none();
        }
        // Ctrl+letra: el texto llega vacío o de control, así que se usa la tecla lógica.
        if m.control() || self.sticky_ctrl {
            let ch = match &key {
                keyboard::Key::Character(c) => c.chars().next(),
                keyboard::Key::Named(Named::Space) => Some(' '),
                _ => None,
            };
            if let Some(ch) = ch {
                self.send(Key::Char(ch), m);
            }
            return Task::none();
        }
        let ch = match text {
            Some(t) if !t.is_empty() => t.chars().next().filter(|c| !c.is_control()),
            _ => matches!(key, keyboard::Key::Named(Named::Space)).then_some(' '),
        };
        if let Some(t) = text.filter(|t| t.chars().count() > 1) {
            // Compuestos (dead keys, IME): se envía el texto completo.
            self.session.write(t.as_bytes());
        } else if let Some(ch) = ch {
            self.send(Key::Char(ch), m);
        }
        Task::none()
    }

    fn update(&mut self, msg: Message) -> Task<Message> {
        match msg {
            Message::Tick => {
                for ev in self.session.poll_events() {
                    match ev {
                        SessionEvent::Exited(_) => return iced::exit(),
                        SessionEvent::Title(t) => self.title = t,
                        // Fase 2: decodificar y pintar. Por ahora se ignoran.
                        SessionEvent::Graphics(_) | SessionEvent::Wakeup | SessionEvent::Bell => {}
                    }
                }
                if self.session.take_dirty() {
                    self.snap = self.session.snapshot();
                }
            }
            Message::Event(iced::Event::Keyboard(keyboard::Event::KeyPressed { key, text, modifiers, .. })) => {
                return self.on_key(key, text.as_deref(), modifiers);
            }
            Message::Event(iced::Event::Mouse(mouse::Event::WheelScrolled { delta })) => {
                let lines = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => (y * 3.0) as i32,
                    mouse::ScrollDelta::Pixels { y, .. } => (y / self.m.ch) as i32,
                };
                if lines != 0 {
                    self.session.scroll(lines);
                }
            }
            Message::Event(_) => {}
            Message::Resized(size) => {
                let (cols, rows) = self.grid_for(size);
                self.session.resize(cols, rows, self.m.cw as u16, self.m.ch as u16);
                self.snap = self.session.snapshot();
            }
            Message::Paste(Some(s)) => {
                // Pegado entre corchetes si la app lo pidió; se quitan ESC para que el texto pegado
                // no pueda cerrar el modo ni inyectar secuencias de control.
                let clean: String = s.chars().filter(|&c| c != '\x1b' && c != '\x03').collect();
                if self.snap.bracketed_paste {
                    self.session.write(format!("\x1b[200~{clean}\x1b[201~").as_bytes());
                } else {
                    self.session.write(clean.replace('\n', "\r").as_bytes());
                }
            }
            Message::Paste(None) => {}
            Message::Extra(k) => self.send(Key::Named(k), keyboard::Modifiers::empty()),
            Message::ToggleCtrl => self.sticky_ctrl = !self.sticky_ctrl,
            Message::ToggleAlt => self.sticky_alt = !self.sticky_alt,
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let term = canvas(TermView { snap: &self.snap, m: self.m }).width(Length::Fill).height(Length::Fill);
        // misma fuente que la rejilla: en la imagen no hay una sans-serif genérica
        let font = self.m.font;
        let key = |label: &'static str, msg: Message| {
            button(text(label).size(16).font(font).center()).on_press(msg).width(Length::Fill).padding(8).style(button::secondary)
        };
        let toggle = |label: &'static str, on: bool, msg: Message| {
            let b = button(text(label).size(16).font(font).center()).on_press(msg).width(Length::Fill).padding(8);
            if on { b.style(button::primary) } else { b.style(button::secondary) }
        };
        let bar = row![
            key("Esc", Message::Extra(NamedKey::Escape)),
            key("Tab", Message::Extra(NamedKey::Tab)),
            toggle("Ctrl", self.sticky_ctrl, Message::ToggleCtrl),
            toggle("Alt", self.sticky_alt, Message::ToggleAlt),
            key("←", Message::Extra(NamedKey::Left)),
            key("↓", Message::Extra(NamedKey::Down)),
            key("↑", Message::Extra(NamedKey::Up)),
            key("→", Message::Extra(NamedKey::Right)),
        ]
        .spacing(4)
        .padding(4);
        column![term, container(bar).height(Length::Fixed(BAR_H))].into()
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            iced::time::every(Duration::from_millis(16)).map(|_| Message::Tick),
            iced::event::listen_with(|ev, _status, _id| match ev {
                iced::Event::Window(window::Event::Resized(size)) => Some(Message::Resized(size)),
                iced::Event::Keyboard(_) | iced::Event::Mouse(mouse::Event::WheelScrolled { .. }) => {
                    Some(Message::Event(ev))
                }
                _ => None,
            }),
        ])
    }
}

struct TermView<'a> {
    snap: &'a Snapshot,
    m: Metrics,
}

fn color(c: [u8; 3]) -> Color {
    Color::from_rgb8(c[0], c[1], c[2])
}

impl<'a, M> canvas::Program<M> for TermView<'a> {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let snap = self.snap;
        let (cw, ch) = (self.m.cw, self.m.ch);
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), color(snap.default_bg));

        for r in 0..snap.rows {
            let y = r as f32 * ch;
            // Fondos: tramos horizontales del mismo color distinto del fondo por defecto.
            let mut c = 0;
            while c < snap.cols {
                let bg = snap.cell(c, r).bg;
                let start = c;
                while c < snap.cols && snap.cell(c, r).bg == bg {
                    c += 1;
                }
                if bg != snap.default_bg {
                    frame.fill_rectangle(
                        Point::new(start as f32 * cw, y),
                        Size::new((c - start) as f32 * cw, ch),
                        color(bg),
                    );
                }
            }
            // Texto: tramos con mismos atributos (los espacios solo separan).
            let mut c = 0;
            while c < snap.cols {
                let cell = snap.cell(c, r);
                if cell.spacer || cell.ch == ' ' {
                    c += 1;
                    continue;
                }
                let (fg, bold, italic) = (cell.fg, cell.bold, cell.italic);
                let start = c;
                let mut run = String::new();
                while c < snap.cols {
                    let k = snap.cell(c, r);
                    if k.spacer {
                        c += 1;
                        continue;
                    }
                    if k.fg != fg || k.bold != bold || k.italic != italic || k.ch == ' ' || (k.wide && c != start) {
                        break;
                    }
                    run.push(k.ch);
                    c += 1;
                }
                let x = start as f32 * cw;
                let font = Font {
                    weight: if bold { iced::font::Weight::Bold } else { iced::font::Weight::Normal },
                    style: if italic { iced::font::Style::Italic } else { iced::font::Style::Normal },
                    ..self.m.font
                };
                frame.fill_text(canvas::Text {
                    content: run,
                    position: Point::new(x, y),
                    color: color(fg),
                    size: FONT_SIZE.into(),
                    line_height: iced::widget::text::LineHeight::Absolute(ch.into()),
                    font,
                    ..canvas::Text::default()
                });
                // Subrayado / tachado de las celdas del tramo.
                for k in start..c {
                    let cc = snap.cell(k, r);
                    if cc.underline {
                        frame.fill_rectangle(
                            Point::new(k as f32 * cw, y + ch - 2.0),
                            Size::new(cw, 1.0),
                            color(cc.fg),
                        );
                    }
                    if cc.strike {
                        frame.fill_rectangle(
                            Point::new(k as f32 * cw, y + ch / 2.0),
                            Size::new(cw, 1.0),
                            color(cc.fg),
                        );
                    }
                }
            }
        }

        if let Some((col, row, kind)) = snap.cursor {
            let p = Point::new(col as f32 * cw, row as f32 * ch);
            let cur = Color { a: 0.65, ..color(snap.cell(col, row).fg) };
            match kind {
                CursorKind::Block => frame.fill_rectangle(p, Size::new(cw, ch), cur),
                CursorKind::Underline => {
                    frame.fill_rectangle(Point::new(p.x, p.y + ch - 2.0), Size::new(cw, 2.0), cur)
                }
                CursorKind::Beam => frame.fill_rectangle(p, Size::new(2.0, ch), cur),
                CursorKind::HollowBlock => {
                    let t = 1.0;
                    frame.fill_rectangle(p, Size::new(cw, t), cur);
                    frame.fill_rectangle(Point::new(p.x, p.y + ch - t), Size::new(cw, t), cur);
                    frame.fill_rectangle(p, Size::new(t, ch), cur);
                    frame.fill_rectangle(Point::new(p.x + cw - t, p.y), Size::new(t, ch), cur);
                }
            }
        }
        vec![frame.into_geometry()]
    }
}
