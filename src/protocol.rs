use serde::{Deserialize, Serialize};

use crate::bingo::{BingoCard, BingoMode, GamePhase};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerSummary {
    pub id: String,
    pub name: String,
    pub is_host: bool,
    pub has_card: bool,
    pub marked_count: u8,
    pub remaining_to_win: usize,
    pub connected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WinnerInfo {
    pub player_id: String,
    pub player_name: String,
    pub pattern_label: String,
    pub winning_indices: Vec<usize>,
    pub card: BingoCard,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicRoomState {
    pub room_code: String,
    pub host_name: String,
    pub phase: GamePhase,
    pub mode: BingoMode,
    pub drawn_numbers: Vec<u8>,
    pub current_number: Option<u8>,
    pub players: Vec<PlayerSummary>,
    pub winner: Option<WinnerInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ClientToHost {
    Join {
        player_id: String,
        name: String,
        has_card: bool,
        marked_count: u8,
        remaining_to_win: usize,
    },
    UpdateProgress {
        player_id: String,
        marked_count: u8,
        remaining_to_win: usize,
    },
    ClaimBingo {
        player_id: String,
        player_name: String,
        card: BingoCard,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum HostToClient {
    Welcome {
        state: PublicRoomState,
    },
    StateSync {
        state: PublicRoomState,
    },
    GameStarted {
        state: PublicRoomState,
    },
    DrawRolling {
        duration_ms: u32,
    },
    NumberDrawn {
        number: u8,
        drawn_numbers: Vec<u8>,
    },
    RoundReset {
        state: PublicRoomState,
    },
    BingoApproved {
        state: PublicRoomState,
    },
    BingoRejected {
        reason: String,
    },
    Error {
        message: String,
    },
}
