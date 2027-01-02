use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BingoMode {
    LineOrDiagonal,
    FullCard,
}

impl BingoMode {
    pub fn label(&self) -> &'static str {
        match self {
            BingoMode::LineOrDiagonal => "Linha, coluna ou diagonal",
            BingoMode::FullCard => "Cartela cheia",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GamePhase {
    #[default]
    Lobby,
    Playing,
    Finished,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BingoCard {
    /// Row-major 5x5 grid. Index 12 (row 2, col 2) is 0 (FREE).
    pub numbers: [u8; 25],
    /// Player-marked cells. Index 12 is always true.
    pub marked: [bool; 25],
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WinResult {
    pub pattern_label: String,
    pub winning_indices: Vec<usize>,
}

pub fn letter_for(num: u8) -> char {
    match num {
        1..=15 => 'B',
        16..=30 => 'I',
        31..=45 => 'N',
        46..=60 => 'G',
        61..=75 => 'O',
        _ => '?',
    }
}

pub fn letter_color_class(letter: char) -> &'static str {
    match letter {
        'B' => "ball-b",
        'I' => "ball-i",
        'N' => "ball-n",
        'G' => "ball-g",
        'O' => "ball-o",
        _ => "ball-b",
    }
}

/// Platform-independent random index in `0..upper`.
fn random_usize(upper: usize) -> usize {
    if upper <= 1 {
        return 0;
    }
    #[cfg(target_arch = "wasm32")]
    {
        let r = js_sys::Math::random();
        ((r * (upper as f64)).floor() as usize).min(upper - 1)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::cell::Cell;
        use std::time::{SystemTime, UNIX_EPOCH};
        thread_local! {
            static SEED: Cell<u64> = Cell::new(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(88172645463325252)
            );
        }
        SEED.with(|s| {
            let mut x = s.get().wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            if x == 0 {
                x = 1;
            }
            s.set(x);
            ((x >> 32) as usize) % upper
        })
    }
}

pub fn shuffle<T>(slice: &mut [T]) {
    let len = slice.len();
    for i in (1..len).rev() {
        let j = random_usize(i + 1);
        slice.swap(i, j);
    }
}

pub fn generate_room_code() -> String {
    const CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut code = String::with_capacity(6);
    for _ in 0..6 {
        let idx = random_usize(CHARS.len());
        code.push(CHARS[idx] as char);
    }
    code
}

impl BingoCard {
    pub fn generate() -> Self {
        let mut numbers = [0u8; 25];
        let mut marked = [false; 25];
        marked[12] = true; // Center FREE cell

        let ranges = [(1u8, 15u8), (16, 30), (31, 45), (46, 60), (61, 75)];
        for (col, &(start, end)) in ranges.iter().enumerate() {
            let mut pool: Vec<u8> = (start..=end).collect();
            shuffle(&mut pool);
            let mut take_idx = 0;
            for row in 0..5 {
                let idx = row * 5 + col;
                if idx == 12 {
                    numbers[idx] = 0;
                } else {
                    numbers[idx] = pool[take_idx];
                    take_idx += 1;
                }
            }
        }

        Self { numbers, marked }
    }

    /// Cartela nova, diferente de todas as que já estão em uso.
    pub fn generate_unlike(taken: &[[u8; 25]]) -> Self {
        loop {
            let card = Self::generate();
            if !taken.iter().any(|t| same_numbers(t, &card.numbers)) {
                return card;
            }
        }
    }

    pub fn marked_count(&self) -> u8 {
        self.marked.iter().filter(|&&m| m).count() as u8
    }

    pub fn contains_number(&self, num: u8) -> bool {
        num != 0 && self.numbers.contains(&num)
    }

    /// Toggles a cell on the card if it is FREE (locked) or has already been drawn.
    /// Returns `Ok(new_state)` or `Err(reason)` if the number hasn't been drawn yet.
    pub fn toggle_cell(&mut self, idx: usize, drawn_numbers: &[u8]) -> Result<bool, &'static str> {
        if idx >= 25 {
            return Err("Posição inválida");
        }
        if idx == 12 {
            self.marked[12] = true;
            return Ok(true);
        }
        let num = self.numbers[idx];
        if !drawn_numbers.contains(&num) {
            return Err("Esse número ainda não foi sorteado!");
        }
        self.marked[idx] = !self.marked[idx];
        Ok(self.marked[idx])
    }

    /// Apaga carimbos de números que não foram sorteados. Devolve `true` se algo mudou.
    pub fn retain_drawn(&mut self, drawn_numbers: &[u8]) -> bool {
        let mut changed = false;
        for (idx, mark) in self.marked.iter_mut().enumerate() {
            if *mark && idx != 12 && !drawn_numbers.contains(&self.numbers[idx]) {
                *mark = false;
                changed = true;
            }
        }
        changed
    }

    /// Validates whether a specific cell is genuinely marked AND drawn (or FREE center).
    fn is_valid_marked(&self, idx: usize, drawn_numbers: &[u8]) -> bool {
        if idx == 12 {
            return true;
        }
        self.marked[idx] && drawn_numbers.contains(&self.numbers[idx])
    }

    /// Checks whether the card satisfies the winning pattern using ONLY drawn & marked numbers.
    pub fn check_win(&self, drawn_numbers: &[u8], mode: BingoMode) -> Option<WinResult> {
        match mode {
            BingoMode::FullCard => {
                let all_valid = (0..25).all(|i| self.is_valid_marked(i, drawn_numbers));
                if all_valid {
                    Some(WinResult {
                        pattern_label: "Cartela Cheia!".to_string(),
                        winning_indices: (0..25).collect(),
                    })
                } else {
                    None
                }
            }
            BingoMode::LineOrDiagonal => {
                // Rows
                for row in 0..5 {
                    let indices: Vec<usize> = (0..5).map(|col| row * 5 + col).collect();
                    if indices.iter().all(|&i| self.is_valid_marked(i, drawn_numbers)) {
                        return Some(WinResult {
                            pattern_label: format!("Linha {}", row + 1),
                            winning_indices: indices,
                        });
                    }
                }
                // Columns
                let col_names = ['B', 'I', 'N', 'G', 'O'];
                for col in 0..5 {
                    let indices: Vec<usize> = (0..5).map(|row| row * 5 + col).collect();
                    if indices.iter().all(|&i| self.is_valid_marked(i, drawn_numbers)) {
                        return Some(WinResult {
                            pattern_label: format!("Coluna {}", col_names[col]),
                            winning_indices: indices,
                        });
                    }
                }
                // Main diagonal
                let diag1 = vec![0, 6, 12, 18, 24];
                if diag1.iter().all(|&i| self.is_valid_marked(i, drawn_numbers)) {
                    return Some(WinResult {
                        pattern_label: "Diagonal Principal".to_string(),
                        winning_indices: diag1,
                    });
                }
                // Anti-diagonal
                let diag2 = vec![4, 8, 12, 16, 20];
                if diag2.iter().all(|&i| self.is_valid_marked(i, drawn_numbers)) {
                    return Some(WinResult {
                        pattern_label: "Diagonal Secundária".to_string(),
                        winning_indices: diag2,
                    });
                }
                None
            }
        }
    }

    /// Casas que, sozinhas, fecham a vitória ("estar pela boa"). Vazio se faltar mais de uma.
    pub fn one_away_cells(&self, drawn_numbers: &[u8], mode: BingoMode) -> Vec<usize> {
        let missing_one = |line: &[usize]| {
            let mut missing = line
                .iter()
                .copied()
                .filter(|&i| !self.is_valid_marked(i, drawn_numbers));
            missing.next().filter(|_| missing.next().is_none())
        };
        let mut cells: Vec<usize> = match mode {
            BingoMode::FullCard => missing_one(&(0..25).collect::<Vec<_>>()).into_iter().collect(),
            BingoMode::LineOrDiagonal => (0..5)
                .flat_map(|n| {
                    [
                        [0, 1, 2, 3, 4].map(|k| n * 5 + k),
                        [0, 1, 2, 3, 4].map(|k| k * 5 + n),
                    ]
                })
                .chain([[0, 6, 12, 18, 24], [4, 8, 12, 16, 20]])
                .filter_map(|line| missing_one(&line))
                .collect(),
        };
        cells.sort_unstable();
        cells.dedup();
        cells
    }

    /// Returns how many more valid marks are needed for the closest line/full card.
    pub fn remaining_to_win(&self, drawn_numbers: &[u8], mode: BingoMode) -> usize {
        match mode {
            BingoMode::FullCard => (0..25)
                .filter(|&i| !self.is_valid_marked(i, drawn_numbers))
                .count(),
            BingoMode::LineOrDiagonal => {
                let mut best = 5usize;
                for row in 0..5 {
                    let rem = (0..5)
                        .filter(|&col| !self.is_valid_marked(row * 5 + col, drawn_numbers))
                        .count();
                    best = best.min(rem);
                }
                for col in 0..5 {
                    let rem = (0..5)
                        .filter(|&row| !self.is_valid_marked(row * 5 + col, drawn_numbers))
                        .count();
                    best = best.min(rem);
                }
                let diag1_rem = [0, 6, 12, 18, 24]
                    .iter()
                    .filter(|&&i| !self.is_valid_marked(i, drawn_numbers))
                    .count();
                let diag2_rem = [4, 8, 12, 16, 20]
                    .iter()
                    .filter(|&&i| !self.is_valid_marked(i, drawn_numbers))
                    .count();
                best.min(diag1_rem).min(diag2_rem)
            }
        }
    }
}

/// Os mesmos 24 números, mesmo que em outra ordem, contam como cartela repetida.
pub fn same_numbers(a: &[u8; 25], b: &[u8; 25]) -> bool {
    a.iter().all(|n| b.contains(n))
}

pub fn draw_next_number(drawn_numbers: &[u8]) -> Option<u8> {
    let mut remaining: Vec<u8> = (1u8..=75)
        .filter(|n| !drawn_numbers.contains(n))
        .collect();
    if remaining.is_empty() {
        return None;
    }
    let idx = random_usize(remaining.len());
    Some(remaining.swap_remove(idx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_numbers_in_another_order_are_a_repeated_card() {
        let a = BingoCard::generate().numbers;
        let mut b = a;
        b.swap(0, 5);
        assert!(same_numbers(&a, &b));
        b[0] = (1..=15).find(|n| !a.contains(n)).unwrap();
        assert!(!same_numbers(&a, &b));
    }

    #[test]
    fn a_full_room_never_repeats_a_card() {
        let mut taken: Vec<[u8; 25]> = Vec::new();
        for _ in 0..500 {
            let card = BingoCard::generate_unlike(&taken).numbers;
            assert!(!taken.iter().any(|t| same_numbers(t, &card)));
            taken.push(card);
        }
    }

    #[test]
    fn generated_card_has_valid_ranges_and_free_center() {
        let card = BingoCard::generate();
        assert_eq!(card.numbers[12], 0);
        assert!(card.marked[12]);

        let ranges = [(1u8, 15u8), (16, 30), (31, 45), (46, 60), (61, 75)];
        for (col, &(min, max)) in ranges.iter().enumerate() {
            let mut seen = Vec::new();
            for row in 0..5 {
                let idx = row * 5 + col;
                if idx == 12 {
                    continue;
                }
                let val = card.numbers[idx];
                assert!(val >= min && val <= max, "col {} val {} out of range", col, val);
                assert!(!seen.contains(&val), "duplicate value {} in col {}", val, col);
                seen.push(val);
            }
        }
    }

    #[test]
    fn cannot_mark_undrawn_number_and_win_requires_drawn_numbers() {
        let mut card = BingoCard::generate();
        let row0 = [
            card.numbers[0],
            card.numbers[1],
            card.numbers[2],
            card.numbers[3],
            card.numbers[4],
        ];
        // Undrawn fails
        assert!(card.toggle_cell(0, &[]).is_err());

        // Mark only 4 drawn numbers -> no win
        let partial = &row0[..4];
        for i in 0..4 {
            assert_eq!(card.toggle_cell(i, partial), Ok(true));
        }
        assert!(card.check_win(partial, BingoMode::LineOrDiagonal).is_none());

        // Mark 5th drawn number -> win!
        assert_eq!(card.toggle_cell(4, &row0), Ok(true));
        let win = card.check_win(&row0, BingoMode::LineOrDiagonal).unwrap();
        assert_eq!(win.pattern_label, "Linha 1");
        assert_eq!(win.winning_indices, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn stale_marks_from_previous_round_are_cleared() {
        let mut card = BingoCard::generate();
        let (a, b) = (card.numbers[0], card.numbers[1]);
        card.toggle_cell(0, &[a, b]).unwrap();
        card.toggle_cell(1, &[a, b]).unwrap();
        assert!(card.retain_drawn(&[b]));
        assert!(!card.marked[0] && card.marked[1] && card.marked[12]);
        assert!(!card.retain_drawn(&[b]));
    }

    #[test]
    fn one_away_cells_point_to_the_missing_number() {
        let mut card = BingoCard::generate();
        let all: Vec<u8> = card.numbers.iter().copied().filter(|&n| n != 0).collect();
        assert!(card.one_away_cells(&all, BingoMode::LineOrDiagonal).is_empty());
        // Linha do meio (com o centro livre) e coluna N, cada uma a um número de fechar.
        for i in [10, 11, 13, 2, 7, 17] {
            card.toggle_cell(i, &all).unwrap();
        }
        assert_eq!(card.one_away_cells(&all, BingoMode::LineOrDiagonal), vec![14, 22]);
        assert_eq!(card.remaining_to_win(&all, BingoMode::LineOrDiagonal), 1);
        assert!(card.one_away_cells(&all, BingoMode::FullCard).is_empty());
        for i in (0..25).filter(|&i| i != 12 && i != 20) {
            card.marked[i] = true;
        }
        assert_eq!(card.one_away_cells(&all, BingoMode::FullCard), vec![20]);
    }

    #[test]
    fn full_card_win_validation() {
        let mut card = BingoCard::generate();
        let all_nums: Vec<u8> = card.numbers.iter().copied().filter(|&n| n != 0).collect();
        for i in 0..25 {
            if i != 12 {
                assert_eq!(card.toggle_cell(i, &all_nums), Ok(true));
            }
        }
        let win = card.check_win(&all_nums, BingoMode::FullCard).unwrap();
        assert_eq!(win.pattern_label, "Cartela Cheia!");
        assert_eq!(win.winning_indices.len(), 25);
    }
}
