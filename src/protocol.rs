use serde::{Deserialize, Serialize};

use crate::bingo::{BingoCard, BingoMode, GamePhase};

/// Versão do protocolo P2P. Campos novos usam `serde(default)` e mensagens desconhecidas são
/// ignoradas, então abas antigas (cache) e novas convivem na mesma sala.
/// 2 = heartbeat (Ping/Pong), identidade estável de jogador e avisos de saída.
/// 3 = o dono distribui as cartelas (`RequestCard`/`DealCard`).
pub const PROTOCOL_VERSION: u8 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerSummary {
    pub id: String,
    pub name: String,
    pub is_host: bool,
    pub has_card: bool,
    pub marked_count: u8,
    pub remaining_to_win: usize,
    pub connected: bool,
    /// Latência medida pelo próprio jogador, em ms.
    #[serde(default)]
    pub ping_ms: Option<u32>,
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
    /// 0 quando o dono da sala ainda roda uma versão sem heartbeat.
    #[serde(default)]
    pub protocol: u8,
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
        /// Identifica o navegador entre reconexões. Vazio em clientes antigos.
        #[serde(default)]
        client_id: String,
        /// Números da cartela que já é do jogador. Sem eles, `wants_card` pede uma ao dono.
        #[serde(default)]
        numbers: Option<[u8; 25]>,
        #[serde(default)]
        wants_card: bool,
    },
    UpdateProgress {
        player_id: String,
        marked_count: u8,
        remaining_to_win: usize,
        #[serde(default)]
        numbers: Option<[u8; 25]>,
    },
    /// Trocar de cartela na sala de espera.
    RequestCard,
    ClaimBingo {
        player_id: String,
        player_name: String,
        card: BingoCard,
    },
    Ping {
        t: f64,
        #[serde(default)]
        rtt_ms: Option<u32>,
    },
    Leave,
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
        /// A bola que vai descer pelo trilho; só é anunciada em `NumberDrawn`.
        #[serde(default)]
        number: Option<u8>,
    },
    NumberDrawn {
        number: u8,
        drawn_numbers: Vec<u8>,
    },
    RoundReset {
        state: PublicRoomState,
    },
    DealCard {
        numbers: [u8; 25],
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
    Pong {
        t: f64,
    },
    /// Outra aba/aparelho do mesmo jogador assumiu a cartela; esta deve parar de reconectar.
    Replaced,
    /// O dono saiu da sala (pode voltar, a sessão dele fica salva).
    HostLeft,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_messages_from_previous_version() {
        let join = r#"{"type":"Join","player_id":"p","name":"Ana","has_card":true,"marked_count":1,"remaining_to_win":4}"#;
        let Ok(ClientToHost::Join { client_id, numbers, wants_card, .. }) = serde_json::from_str(join) else {
            panic!("Join antigo deveria ser aceito");
        };
        assert!(client_id.is_empty());
        assert!(numbers.is_none() && !wants_card);

        let sync = r#"{"type":"StateSync","state":{"room_code":"ABCDEF","host_name":"Ana","phase":"Lobby","mode":"FullCard","drawn_numbers":[],"current_number":null,"players":[{"id":"h","name":"Ana","is_host":true,"has_card":true,"marked_count":1,"remaining_to_win":24,"connected":true}],"winner":null}}"#;
        let Ok(HostToClient::StateSync { state }) = serde_json::from_str(sync) else {
            panic!("StateSync antigo deveria ser aceito");
        };
        assert_eq!(state.protocol, 0);
        assert_eq!(state.players[0].ping_ms, None);
    }
}
