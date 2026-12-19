//! Análisis mínimo de comandos del protocolo gráfico de Kitty (fase 2: decodificar y pintar).
//!
//! Formato: `G<clave>=<valor>,<clave>=<valor>;<datos base64>` (lo que entrega `ApcFilter` sin
//! `ESC _` ni `ESC \`). Aquí solo se separan las claves de control de la carga útil; no se
//! decodifica ni se toca el disco. Cuando se implemente la transmisión por archivo (`t=f`) o
//! memoria compartida (`t=s`) debe limitarse: sin rutas fuera de lo permitido, sin dispositivos,
//! sin symlinks y con tope de tamaño.

use std::collections::HashMap;

#[derive(Debug, PartialEq, Eq)]
pub struct Command {
    /// Claves de control de un solo carácter (`a`, `f`, `i`, `m`, `s`, `v`, …).
    pub control: HashMap<char, String>,
    /// Carga útil tal cual (base64 sin decodificar).
    pub payload: Vec<u8>,
}

impl Command {
    pub fn get(&self, key: char) -> Option<&str> {
        self.control.get(&key).map(String::as_str)
    }
}

/// Devuelve `None` si la APC no es un comando gráfico (no empieza por `G`) o está mal formada.
pub fn parse(apc: &[u8]) -> Option<Command> {
    let rest = apc.strip_prefix(b"G")?;
    let (ctl, payload) = match rest.iter().position(|&b| b == b';') {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (rest, &rest[rest.len()..]),
    };
    let ctl = std::str::from_utf8(ctl).ok()?;
    let mut control = HashMap::new();
    for pair in ctl.split(',').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=')?;
        let mut chars = k.chars();
        let key = chars.next()?;
        if chars.next().is_some() {
            return None;
        }
        control.insert(key, v.to_string());
    }
    Some(Command { control, payload: payload.to_vec() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_control_and_payload() {
        let c = parse(b"Ga=T,f=100,i=7;iVBORw0K").unwrap();
        assert_eq!(c.get('a'), Some("T"));
        assert_eq!(c.get('f'), Some("100"));
        assert_eq!(c.get('i'), Some("7"));
        assert_eq!(c.payload, b"iVBORw0K");
    }

    #[test]
    fn no_payload_and_rejections() {
        let c = parse(b"Ga=d,d=A").unwrap();
        assert_eq!(c.get('d'), Some("A"));
        assert!(c.payload.is_empty());
        assert!(parse(b"Xnope").is_none(), "no es gráfico");
        assert!(parse(b"Gab=1").is_none(), "clave de más de un carácter");
        assert!(parse(b"Ga").is_none(), "falta '='");
    }
}
