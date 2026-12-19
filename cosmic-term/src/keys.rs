//! Teclas → bytes para el shell (estilo xterm). Independiente de la GUI.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamedKey {
    Enter,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// F1..=F12
    F(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// Texto ya resuelto por el teclado (con Shift aplicado).
    Char(char),
    Named(NamedKey),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Mods {
    /// Parámetro de modificadores de xterm: 1 + shift + 2·alt + 4·ctrl (1 = sin modificadores).
    fn param(self) -> u8 {
        1 + self.shift as u8 + 2 * self.alt as u8 + 4 * self.ctrl as u8
    }
}

/// Codifica una pulsación. `app_cursor` = modo DECCKM (flechas como `ESC O A` en vez de `ESC [ A`).
pub fn encode(key: Key, mods: Mods, app_cursor: bool) -> Vec<u8> {
    match key {
        Key::Char(c) => encode_char(c, mods),
        Key::Named(n) => encode_named(n, mods, app_cursor),
    }
}

fn encode_char(c: char, mods: Mods) -> Vec<u8> {
    let mut out = Vec::new();
    if mods.alt {
        out.push(0x1b);
    }
    if mods.ctrl {
        let ctl = match c {
            'a'..='z' => Some(c as u8 - b'a' + 1),
            'A'..='Z' => Some(c as u8 - b'A' + 1),
            '@' | ' ' => Some(0),
            '[' => Some(0x1b),
            '\\' => Some(0x1c),
            ']' => Some(0x1d),
            '^' => Some(0x1e),
            '_' => Some(0x1f),
            '?' => Some(0x7f),
            _ => None,
        };
        if let Some(b) = ctl {
            out.push(b);
            return out;
        }
    }
    let mut buf = [0u8; 4];
    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    out
}

fn encode_named(n: NamedKey, mods: Mods, app_cursor: bool) -> Vec<u8> {
    use NamedKey::*;
    let m = mods.param();
    let modified = m != 1;
    // ESC [ 1 ; m <final>   o   ESC [ <num> ; m ~
    let csi_letter = |fin: u8| -> Vec<u8> {
        if modified {
            format!("\x1b[1;{m}{}", fin as char).into_bytes()
        } else if app_cursor {
            vec![0x1b, b'O', fin]
        } else {
            vec![0x1b, b'[', fin]
        }
    };
    let csi_tilde = |num: u8| -> Vec<u8> {
        if modified { format!("\x1b[{num};{m}~").into_bytes() } else { format!("\x1b[{num}~").into_bytes() }
    };
    match n {
        Enter => if mods.alt { vec![0x1b, b'\r'] } else { vec![b'\r'] },
        Tab => if mods.shift { b"\x1b[Z".to_vec() } else if mods.alt { vec![0x1b, b'\t'] } else { vec![b'\t'] },
        Backspace => {
            let b = if mods.ctrl { 0x08 } else { 0x7f };
            if mods.alt { vec![0x1b, b] } else { vec![b] }
        }
        Escape => vec![0x1b],
        Up => csi_letter(b'A'),
        Down => csi_letter(b'B'),
        Right => csi_letter(b'C'),
        Left => csi_letter(b'D'),
        Home => csi_letter(b'H'),
        End => csi_letter(b'F'),
        PageUp => csi_tilde(5),
        PageDown => csi_tilde(6),
        Insert => csi_tilde(2),
        Delete => csi_tilde(3),
        F(k @ 1..=4) => {
            let fin = b'P' + (k - 1);
            if modified { format!("\x1b[1;{m}{}", fin as char).into_bytes() } else { vec![0x1b, b'O', fin] }
        }
        F(k @ 5..=12) => {
            let num = [15u8, 17, 18, 19, 20, 21, 23, 24][(k - 5) as usize];
            csi_tilde(num)
        }
        F(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use NamedKey::*;

    const NONE: Mods = Mods { ctrl: false, alt: false, shift: false };
    const CTRL: Mods = Mods { ctrl: true, alt: false, shift: false };
    const ALT: Mods = Mods { ctrl: false, alt: true, shift: false };

    #[test]
    fn printable_and_utf8() {
        assert_eq!(encode(Key::Char('a'), NONE, false), b"a");
        assert_eq!(encode(Key::Char('ñ'), NONE, false), "ñ".as_bytes());
        assert_eq!(encode(Key::Char('😀'), NONE, false), "😀".as_bytes());
    }

    #[test]
    fn control_and_alt_characters() {
        assert_eq!(encode(Key::Char('c'), CTRL, false), [0x03]);
        assert_eq!(encode(Key::Char('D'), CTRL, false), [0x04]);
        assert_eq!(encode(Key::Char('['), CTRL, false), [0x1b]);
        assert_eq!(encode(Key::Char(' '), CTRL, false), [0x00]);
        assert_eq!(encode(Key::Char('x'), ALT, false), [0x1b, b'x']);
        assert_eq!(encode(Key::Char('7'), CTRL, false), b"7");
    }

    #[test]
    fn arrows_follow_cursor_key_mode() {
        assert_eq!(encode(Key::Named(Up), NONE, false), b"\x1b[A");
        assert_eq!(encode(Key::Named(Up), NONE, true), b"\x1bOA");
        // Con modificadores siempre es la forma CSI con parámetro.
        assert_eq!(encode(Key::Named(Right), CTRL, true), b"\x1b[1;5C");
        assert_eq!(encode(Key::Named(Left), Mods { ctrl: true, alt: true, shift: true }, false), b"\x1b[1;8D");
    }

    #[test]
    fn editing_and_function_keys() {
        assert_eq!(encode(Key::Named(Enter), NONE, false), b"\r");
        assert_eq!(encode(Key::Named(Backspace), NONE, false), [0x7f]);
        assert_eq!(encode(Key::Named(Tab), Mods { shift: true, ..NONE }, false), b"\x1b[Z");
        assert_eq!(encode(Key::Named(Delete), NONE, false), b"\x1b[3~");
        assert_eq!(encode(Key::Named(Delete), CTRL, false), b"\x1b[3;5~");
        assert_eq!(encode(Key::Named(PageUp), NONE, false), b"\x1b[5~");
        assert_eq!(encode(Key::Named(F(1)), NONE, false), b"\x1bOP");
        assert_eq!(encode(Key::Named(F(4)), NONE, false), b"\x1bOS");
        assert_eq!(encode(Key::Named(F(5)), NONE, false), b"\x1b[15~");
        assert_eq!(encode(Key::Named(F(12)), NONE, false), b"\x1b[24~");
        assert_eq!(encode(Key::Named(F(13)), NONE, false), b"");
    }
}
