//! Com o que o jogador marca a cartela. É só aparência, guardada neste aparelho.

const KEY: &str = "bingo_wasm_marker";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Marker {
    #[default]
    Chip,
    Ball,
    Coin,
    Bean,
    Stamp,
}

impl Marker {
    pub const ALL: [Marker; 5] =
        [Marker::Chip, Marker::Ball, Marker::Coin, Marker::Bean, Marker::Stamp];

    /// Usado na classe CSS (`mk-…`), no id dos botões e no armazenamento.
    pub fn key(self) -> &'static str {
        match self {
            Marker::Chip => "ficha",
            Marker::Ball => "bola",
            Marker::Coin => "moeda",
            Marker::Stamp => "carimbo",
            Marker::Bean => "feijao",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Marker::Chip => "Ficha",
            Marker::Ball => "Bola",
            Marker::Coin => "Moeda",
            Marker::Stamp => "Carimbo",
            Marker::Bean => "Feijão",
        }
    }

    /// Peças que tapam a casa e trazem o número impresso nelas.
    pub fn covers_number(self) -> bool {
        matches!(self, Marker::Chip | Marker::Ball | Marker::Coin)
    }

    pub fn next(self) -> Marker {
        let i = Self::ALL.iter().position(|&m| m == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    fn from_key(key: &str) -> Option<Marker> {
        Self::ALL.into_iter().find(|m| m.key() == key)
    }

    pub fn load() -> Marker {
        storage()
            .and_then(|s| s.get_item(KEY).ok().flatten())
            .and_then(|k| Self::from_key(&k))
            .unwrap_or_default()
    }

    pub fn save(self) {
        if let Some(s) = storage() {
            let _ = s.set_item(KEY, self.key());
        }
    }
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

#[cfg(test)]
mod tests {
    use super::Marker;

    #[test]
    fn keys_round_trip_and_cycle_visits_all() {
        let mut m = Marker::default();
        for _ in Marker::ALL {
            assert_eq!(Marker::from_key(m.key()), Some(m));
            m = m.next();
        }
        assert_eq!(m, Marker::default());
        assert_eq!(Marker::from_key("outro"), None);
    }
}
