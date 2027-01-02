//! Distribui cartelas que raramente fecham na mesma bola. Lógica pura, testável nativamente.
//!
//! Duas cartelas só empatam se a última bola estiver nas duas. Até três cartelas cabem sem
//! repetir número nenhum (são 15 por coluna); daí em diante a repetição é inevitável, e o
//! que se escolhe é onde ela cai: em linhas que dificilmente fecham juntas.

use crate::bingo::{shuffle, BingoCard};

const LINES: [[usize; 5]; 12] = [
    [0, 1, 2, 3, 4],
    [5, 6, 7, 8, 9],
    [10, 11, 12, 13, 14],
    [15, 16, 17, 18, 19],
    [20, 21, 22, 23, 24],
    [0, 5, 10, 15, 20],
    [1, 6, 11, 16, 21],
    [2, 7, 12, 17, 22],
    [3, 8, 13, 18, 23],
    [4, 9, 14, 19, 24],
    [0, 6, 12, 18, 24],
    [4, 8, 12, 16, 20],
];

/// Parte das bolas que costuma ter saído quando alguém fecha a quina.
const DRAWN_AT_WIN: f64 = 0.35;
/// Peso de cada número repetido, que é o que pesa na cartela cheia. Fica abaixo do custo das
/// linhas para a mesma cartela servir aos dois modos: o dono pode trocar depois de distribuir.
const SHARED_WEIGHT: f64 = 2e-5;

struct Masks {
    lines: [u128; 12],
    all: u128,
}

fn bit(n: u8) -> u128 {
    if n == 0 { 0 } else { 1 << n }
}

fn line_mask(numbers: &[u8; 25], line: usize) -> u128 {
    LINES[line].iter().fold(0, |m, &i| m | bit(numbers[i]))
}

fn masks(numbers: &[u8; 25]) -> Masks {
    Masks {
        lines: std::array::from_fn(|l| line_mask(numbers, l)),
        all: numbers.iter().fold(0, |m, &n| m | bit(n)),
    }
}

/// Chance relativa de a linha fechar na mesma bola que alguma linha das outras cartelas.
fn line_cost(line: u128, others: &[Masks], chance: &[f64; 11]) -> f64 {
    let mut cost = 0.0;
    for other in others {
        if line & other.all == 0 {
            continue;
        }
        for o in &other.lines {
            let shared = (line & o).count_ones();
            if shared > 0 {
                cost += shared as f64 * chance[(line | o).count_ones() as usize];
            }
        }
    }
    cost
}

/// Os mesmos 24 números, mesmo que em outra ordem: na cartela cheia empatariam sempre.
pub fn same_card(a: &[u8; 25], b: &[u8; 25]) -> bool {
    a.iter().all(|n| b.contains(n))
}

/// Cartela nova para entrar na sala. Nunca é igual a uma que já esteja nela.
pub fn deal_card(in_play: &[[u8; 25]]) -> BingoCard {
    loop {
        let card = tuned_card(in_play);
        if !in_play.iter().any(|other| same_card(&card.numbers, other)) {
            return card;
        }
    }
}

/// Uma cartela ao acaso, ajustada para empatar o mínimo com as que já estão na sala.
fn tuned_card(in_play: &[[u8; 25]]) -> BingoCard {
    let mut card = BingoCard::generate();
    if in_play.is_empty() {
        return card;
    }
    let others: Vec<Masks> = in_play.iter().map(masks).collect();
    let mut chance = [0.0; 11];
    for (union, c) in chance.iter_mut().enumerate().skip(1) {
        *c = DRAWN_AT_WIN.powi(union as i32) / union as f64;
    }
    let mut repeats = [0u32; 76];
    for numbers in in_play {
        for &n in numbers.iter().filter(|&&n| n != 0) {
            repeats[n as usize] += 1;
        }
    }

    let numbers = &mut card.numbers;
    let mut costs: [f64; 12] =
        std::array::from_fn(|l| line_cost(line_mask(numbers, l), &others, &chance));
    let mut cells: Vec<usize> = (0..25).filter(|&i| i != 12).collect();
    let mut options: Vec<u8> = (1..=15).collect();

    // Cada casa testa os 15 números da coluna; para quando nenhuma troca melhora.
    for _ in 0..4 {
        let mut improved = false;
        shuffle(&mut cells);
        for &cell in &cells {
            shuffle(&mut options);
            for &option in &options {
                let (old, new) = (numbers[cell], option + 15 * (cell % 5) as u8);
                if new == old {
                    continue;
                }
                // Número que já está na coluna: as duas casas trocam de lugar.
                let twin = (0..5).map(|r| r * 5 + cell % 5).find(|&i| numbers[i] == new);
                numbers[cell] = new;
                if let Some(t) = twin {
                    numbers[t] = old;
                }
                let mut next = costs;
                let mut delta = 0.0;
                for (l, line) in LINES.iter().enumerate() {
                    if line.contains(&cell) || twin.is_some_and(|t| line.contains(&t)) {
                        next[l] = line_cost(line_mask(numbers, l), &others, &chance);
                        delta += next[l] - costs[l];
                    }
                }
                if twin.is_none() {
                    delta += SHARED_WEIGHT
                        * (repeats[new as usize] as f64 - repeats[old as usize] as f64);
                }
                if delta < -1e-12 {
                    costs = next;
                    improved = true;
                } else {
                    numbers[cell] = old;
                    if let Some(t) = twin {
                        numbers[t] = new;
                    }
                }
            }
        }
        if !improved {
            break;
        }
    }
    card
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deal(n: usize) -> Vec<[u8; 25]> {
        let mut dealt: Vec<[u8; 25]> = Vec::new();
        for _ in 0..n {
            let card = deal_card(&dealt);
            assert!(BingoCard::from_numbers(card.numbers).is_some(), "cartela inválida");
            dealt.push(card.numbers);
        }
        dealt
    }

    fn shared(a: &[u8; 25], b: &[u8; 25]) -> usize {
        a.iter().filter(|&&n| n != 0 && b.contains(&n)).count()
    }

    #[test]
    fn three_cards_never_share_a_number() {
        for _ in 0..50 {
            let c = deal(3);
            assert_eq!(shared(&c[0], &c[1]) + shared(&c[0], &c[2]) + shared(&c[1], &c[2]), 0);
        }
    }

    #[test]
    fn same_numbers_in_another_order_count_as_the_same_card() {
        let a = BingoCard::generate().numbers;
        let mut b = a;
        b.swap(0, 5);
        assert!(same_card(&a, &b));
        b[0] = (1..=15).find(|n| !a.contains(n)).unwrap();
        assert!(!same_card(&a, &b));
    }

    #[test]
    fn big_rooms_get_valid_cards_with_no_line_in_common() {
        let cards = deal(40);
        for (i, a) in cards.iter().enumerate() {
            for b in &cards[i + 1..] {
                assert!(!same_card(a, b));
                for l in 0..12 {
                    for k in 0..12 {
                        assert_ne!(line_mask(a, l), line_mask(b, k));
                    }
                }
            }
        }
    }
}
