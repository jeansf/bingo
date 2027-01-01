//! Máquina de estados pura da conexão: backoff, tentativas em andamento e heartbeat.
//! Não toca em DOM nem em PeerJS, para poder ser testada com `cargo test`.

/// Intervalo entre pings do jogador para o dono da sala.
pub const PING_EVERY_MS: f64 = 4_000.0;
/// Sem nenhum tráfego por este tempo, o canal é considerado morto.
pub const LINK_TIMEOUT_MS: f64 = 12_000.0;
/// Depois de um congelamento da aba, quanto esperar por sinal de vida antes de desistir do canal.
pub const WAKE_GRACE_MS: f64 = 4_000.0;
/// Se o relógio pular mais do que isto entre dois ticks, a aba estava congelada.
pub const FREEZE_GAP_MS: f64 = 6_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkAction {
    /// Nada a fazer neste tick.
    Wait,
    /// Iniciar uma tentativa de conexão. `fresh` pede um Peer novo em vez de reaproveitar o atual.
    Connect { fresh: bool },
    /// Enviar um ping pelo canal aberto.
    Ping,
    /// O canal está mudo há tempo demais: descartar e reconectar.
    Dead,
}

#[derive(Debug, Clone, Default)]
pub struct Link {
    online: bool,
    attempt_started: Option<f64>,
    attempts: u32,
    next_try_at: f64,
    last_rx: f64,
    last_ping: f64,
    last_tick: f64,
    /// Só cobramos heartbeat de quem sabe responder (versões antigas não respondem).
    heartbeat: bool,
    pub rtt_ms: Option<u32>,
}

/// Espera exponencial com jitter: ~0,8s, 1,6s, 3,2s, 6,4s… limitada a `cap_ms`.
/// `rand` em `0.0..1.0` espalha as reconexões para a sala inteira não voltar no mesmo instante.
pub fn backoff_ms(attempts: u32, cap_ms: f64, rand: f64) -> f64 {
    let base = 800.0 * 2f64.powi(attempts.saturating_sub(1).min(10) as i32);
    base.min(cap_ms) * (0.75 + rand.clamp(0.0, 1.0) * 0.5)
}

/// Prazo de uma tentativa. As primeiras são curtas porque a oferta pode se perder no socket
/// antigo do dono que acabou de recarregar a página; as seguintes dão tempo para uma negociação
/// WebRTC lenta (ICE + DTLS via TURN em 3G/4G).
fn attempt_timeout_ms(attempts: u32) -> f64 {
    match attempts {
        0 | 1 => 5_000.0,
        2 => 8_000.0,
        _ => 12_000.0,
    }
}

impl Link {
    pub fn is_online(&self) -> bool {
        self.online
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Registra que uma tentativa começou agora.
    pub fn attempt_started(&mut self, now: f64) {
        self.online = false;
        self.attempt_started = Some(now);
        self.attempts = self.attempts.saturating_add(1);
    }

    /// A tentativa atual falhou; agenda a próxima.
    pub fn attempt_failed(&mut self, now: f64, cap_ms: f64, rand: f64) {
        self.online = false;
        self.attempt_started = None;
        self.next_try_at = now + backoff_ms(self.attempts, cap_ms, rand);
    }

    pub fn opened(&mut self, now: f64) {
        self.online = true;
        self.attempt_started = None;
        self.attempts = 0;
        self.last_rx = now;
        self.last_ping = 0.0;
        self.last_tick = now;
        self.heartbeat = false;
    }

    /// O canal caiu; tenta de novo quase imediatamente.
    pub fn dropped(&mut self, now: f64) {
        self.online = false;
        self.attempt_started = None;
        self.attempts = 0;
        self.next_try_at = now + 300.0;
        self.rtt_ms = None;
    }

    pub fn enable_heartbeat(&mut self) {
        self.heartbeat = true;
    }

    pub fn received(&mut self, now: f64) {
        self.last_rx = now;
    }

    pub fn pong(&mut self, sent_at: f64, now: f64) {
        let sample = (now - sent_at).clamp(0.0, 60_000.0);
        // Média móvel: um pico isolado não faz o indicador piscar.
        let smoothed = match self.rtt_ms {
            Some(prev) => prev as f64 * 0.6 + sample * 0.4,
            None => sample,
        };
        self.rtt_ms = Some(smoothed.round() as u32);
    }

    /// Voltou a internet / a aba voltou ao primeiro plano / o usuário tocou em "Reconectar".
    /// Não interrompe uma tentativa que acabou de começar.
    pub fn hurry(&mut self, now: f64) {
        if self.online {
            self.last_ping = 0.0;
            self.last_rx = self.last_rx.max(now - LINK_TIMEOUT_MS + WAKE_GRACE_MS);
            self.last_tick = now;
        } else {
            self.attempts = self.attempts.min(1);
            self.next_try_at = now;
            if self.attempt_started.is_some_and(|t| now - t > 3_000.0) {
                self.attempt_started = None;
            }
        }
    }

    pub fn tick(&mut self, now: f64, cap_ms: f64, rand: f64) -> LinkAction {
        let gap = now - self.last_tick;
        let was_frozen = self.last_tick > 0.0 && gap > FREEZE_GAP_MS;
        self.last_tick = now;

        if self.online {
            if was_frozen {
                // O silêncio foi nosso, não do outro lado: dá uma chance antes de derrubar.
                self.hurry(now);
            }
            if self.heartbeat && now - self.last_rx > LINK_TIMEOUT_MS {
                return LinkAction::Dead;
            }
            if now - self.last_ping >= PING_EVERY_MS {
                self.last_ping = now;
                return LinkAction::Ping;
            }
            return LinkAction::Wait;
        }

        if let Some(started) = self.attempt_started {
            if now - started < attempt_timeout_ms(self.attempts) {
                return LinkAction::Wait;
            }
            self.attempt_failed(now, cap_ms, rand);
            return LinkAction::Wait;
        }
        if now < self.next_try_at {
            return LinkAction::Wait;
        }
        // A cada 4 falhas, recria o Peer: o socket de sinalização pode ter travado.
        let fresh = self.attempts > 0 && self.attempts % 4 == 0;
        self.attempt_started(now);
        LinkAction::Connect { fresh }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP: f64 = 15_000.0;

    #[test]
    fn backoff_grows_and_is_capped() {
        assert_eq!(backoff_ms(1, CAP, 0.5), 800.0);
        assert_eq!(backoff_ms(2, CAP, 0.5), 1_600.0);
        assert_eq!(backoff_ms(50, CAP, 0.5), CAP);
        assert!(backoff_ms(3, CAP, 0.0) < backoff_ms(3, CAP, 1.0));
    }

    /// Simula uma rede em que abrir o canal leva `needed_ms`; devolve quando conectou.
    fn time_to_connect(needed_ms: f64) -> Option<f64> {
        let mut l = Link::default();
        let mut started = None;
        for s in 1..120 {
            let now = s as f64 * 1_000.0;
            if started.is_some_and(|t| now - t >= needed_ms) {
                return Some(now);
            }
            match l.tick(now, CAP, 0.5) {
                LinkAction::Connect { .. } => started = Some(now),
                // Sem tentativa em andamento, a anterior foi descartada.
                _ if l.attempt_started.is_none() => started = None,
                _ => {}
            }
        }
        None
    }

    #[test]
    fn slow_networks_still_connect() {
        assert!(time_to_connect(1_000.0).unwrap() <= 2_000.0);
        // Com a reconexão antiga (nova tentativa a cada 2s) estes nunca conectavam.
        assert!(time_to_connect(4_000.0).unwrap() <= 5_000.0);
        assert!(time_to_connect(11_000.0).unwrap() <= 35_000.0);
    }

    #[test]
    fn never_gives_up_and_periodically_recreates_peer() {
        let mut l = Link::default();
        let (mut connects, mut fresh_count) = (0, 0);
        for s in 1..3_600 {
            let now = s as f64 * 1_000.0;
            if let LinkAction::Connect { fresh } = l.tick(now, CAP, 0.5) {
                connects += 1;
                fresh_count += fresh as u32;
                l.attempt_failed(now, CAP, 0.5);
            }
        }
        assert!(connects > 150, "parou de tentar: {connects}");
        assert!(fresh_count > 30);
    }

    #[test]
    fn silent_channel_is_declared_dead_only_with_heartbeat_support() {
        let silent = |heartbeat: bool| {
            let mut l = Link::default();
            l.opened(1_000.0);
            if heartbeat {
                l.enable_heartbeat();
            }
            (2..30).any(|s| l.tick(s as f64 * 1_000.0, CAP, 0.5) == LinkAction::Dead)
        };
        assert!(silent(true));
        assert!(!silent(false));
    }

    #[test]
    fn frozen_tab_gets_grace_before_dropping_a_healthy_channel() {
        let mut l = Link::default();
        l.opened(1_000.0);
        l.enable_heartbeat();
        // 60s congelado: o primeiro tick pinga em vez de derrubar.
        assert_eq!(l.tick(61_000.0, CAP, 0.5), LinkAction::Ping);
        assert_eq!(l.tick(63_000.0, CAP, 0.5), LinkAction::Wait);
        // Sem resposta após a carência, aí sim está morto.
        assert_eq!(l.tick(65_500.0, CAP, 0.5), LinkAction::Dead);
    }

    #[test]
    fn hurry_skips_backoff_but_keeps_a_recent_attempt() {
        let mut l = Link::default();
        l.attempt_started(1_000.0);
        l.hurry(2_000.0);
        assert_eq!(l.tick(2_100.0, CAP, 0.5), LinkAction::Wait);
        l.attempt_failed(2_200.0, CAP, 1.0);
        l.hurry(2_300.0);
        assert!(matches!(l.tick(2_300.0, CAP, 0.5), LinkAction::Connect { .. }));
    }
}
