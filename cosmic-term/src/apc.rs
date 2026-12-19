//! Filtro de secuencias APC (`ESC _ … ESC \`).
//!
//! El parser de `alacritty_terminal` (vte) descarta las APC sin avisar, así que los gráficos del
//! protocolo de Kitty (`ESC _ G … ESC \`) se separan ANTES de que los bytes lleguen al parser.
//! El texto restante pasa intacto. El filtro es incremental: una secuencia puede llegar partida
//! en varias lecturas del PTY.
//!
//! Decisiones de seguridad:
//! - Solo se reconoce el terminador de 7 bits (`ESC \`). El de 8 bits (0x9C) choca con bytes de
//!   continuación de UTF-8 y no se usa.
//! - Tope de tamaño por secuencia ([`MAX_APC_LEN`]); una secuencia más larga se descarta entera.
//! - `CAN` (0x18) y `SUB` (0x1A) cancelan la secuencia, como en ECMA-48.
//! - Un `ESC` seguido de algo distinto de `\` cancela la secuencia y empieza otra.
//!
//! Limitación conocida: un `ESC` suelto al final de un bloque se retiene hasta el siguiente byte.

/// Tamaño máximo de una APC (carga útil sin los delimitadores): 8 MiB.
pub const MAX_APC_LEN: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Normal,
    Esc,
    Apc,
    ApcEsc,
}

/// Separa APC del flujo de texto.
#[derive(Debug)]
pub struct ApcFilter {
    state: State,
    buf: Vec<u8>,
    overflow: bool,
}

impl Default for ApcFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl ApcFilter {
    pub fn new() -> Self {
        Self { state: State::Normal, buf: Vec::new(), overflow: false }
    }

    /// Procesa `input`: el texto va a `out` y cada APC completa (sin `ESC _` ni `ESC \`) a `apcs`.
    pub fn feed(&mut self, input: &[u8], out: &mut Vec<u8>, apcs: &mut Vec<Vec<u8>>) {
        for &b in input {
            self.step(b, out, apcs);
        }
    }

    fn step(&mut self, b: u8, out: &mut Vec<u8>, apcs: &mut Vec<Vec<u8>>) {
        match self.state {
            State::Normal => {
                if b == 0x1b {
                    self.state = State::Esc;
                } else {
                    out.push(b);
                }
            }
            State::Esc => {
                if b == b'_' {
                    self.state = State::Apc;
                    self.buf.clear();
                    self.overflow = false;
                } else {
                    // No era una APC: se devuelve el ESC retenido y se reprocesa el byte.
                    out.push(0x1b);
                    self.state = State::Normal;
                    self.step(b, out, apcs);
                }
            }
            State::Apc => match b {
                0x1b => self.state = State::ApcEsc,
                0x18 | 0x1a => self.abort(),
                _ => {
                    if self.buf.len() >= MAX_APC_LEN {
                        self.overflow = true;
                        self.buf = Vec::new();
                    } else if !self.overflow {
                        self.buf.push(b);
                    }
                }
            },
            State::ApcEsc => {
                if b == b'\\' {
                    if !self.overflow {
                        apcs.push(std::mem::take(&mut self.buf));
                    }
                    self.abort();
                } else {
                    // ESC dentro de la cadena que no es ST: se cancela y comienza otra secuencia.
                    self.abort();
                    self.state = State::Esc;
                    self.step(b, out, apcs);
                }
            }
        }
    }

    fn abort(&mut self) {
        self.state = State::Normal;
        self.buf = Vec::new();
        self.overflow = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[&[u8]]) -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut f = ApcFilter::new();
        let (mut out, mut apcs) = (Vec::new(), Vec::new());
        for c in chunks {
            f.feed(c, &mut out, &mut apcs);
        }
        (out, apcs)
    }

    #[test]
    fn plain_text_passes_untouched() {
        let (out, apcs) = run(&[b"hola \x1b[31mmundo\x1b[0m\r\n"]);
        assert_eq!(out, b"hola \x1b[31mmundo\x1b[0m\r\n");
        assert!(apcs.is_empty());
    }

    #[test]
    fn apc_is_extracted_and_text_around_it_is_kept() {
        let (out, apcs) = run(&[b"antes\x1b_Ga=T,f=100;AAAA\x1b\\despues"]);
        assert_eq!(out, b"antesdespues");
        assert_eq!(apcs, vec![b"Ga=T,f=100;AAAA".to_vec()]);
    }

    #[test]
    fn same_result_when_split_at_every_position() {
        let data: &[u8] = b"a\x1b[1mb\x1b_Gi=1;QUJD\x1b\\c\x1b_Gi=2;REVG\x1b\\d\x1b[0m";
        let whole = run(&[data]);
        for i in 0..=data.len() {
            let (a, b) = data.split_at(i);
            assert_eq!(run(&[a, b]), whole, "corte en {i}");
        }
        assert_eq!(whole.0, b"a\x1b[1mbcd\x1b[0m");
        assert_eq!(whole.1.len(), 2);
    }

    #[test]
    fn esc_not_followed_by_underscore_is_preserved() {
        let (out, apcs) = run(&[b"\x1b\x1b[2J\x1bM"]);
        assert_eq!(out, b"\x1b\x1b[2J\x1bM");
        assert!(apcs.is_empty());
    }

    #[test]
    fn cancel_bytes_and_broken_terminator_abort_the_string() {
        // CAN cancela: lo que sigue vuelve a ser texto normal.
        let (out, apcs) = run(&[b"\x1b_Gxx\x18texto"]);
        assert_eq!(out, b"texto");
        assert!(apcs.is_empty());
        // ESC + algo distinto de '\' cancela y ese ESC inicia otra secuencia (aquí, CSI).
        let (out, apcs) = run(&[b"\x1b_Gxx\x1b[31mrojo"]);
        assert_eq!(out, b"\x1b[31mrojo");
        assert!(apcs.is_empty());
    }

    #[test]
    fn oversized_apc_is_dropped_and_stream_recovers() {
        let mut f = ApcFilter::new();
        let (mut out, mut apcs) = (Vec::new(), Vec::new());
        f.feed(b"\x1b_G", &mut out, &mut apcs);
        let chunk = vec![b'A'; 1024 * 1024];
        for _ in 0..(MAX_APC_LEN / chunk.len() + 2) {
            f.feed(&chunk, &mut out, &mut apcs);
        }
        f.feed(b"\x1b\\fin", &mut out, &mut apcs);
        assert!(apcs.is_empty(), "una APC gigante no debe entregarse");
        assert_eq!(out, b"fin");
    }
}
