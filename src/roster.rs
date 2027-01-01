//! Decide qual registro de jogador uma conexão nova assume. Lógica pura, testável nativamente.

#[derive(Debug, Clone)]
pub struct RosterEntry {
    pub key: String,
    pub client_id: String,
    pub name: String,
    pub connected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinResolution {
    /// Nome exibido na sala (com sufixo " (2)" quando já há alguém com o mesmo nome).
    pub name: String,
    /// Registro anterior do mesmo jogador, que deve ser substituído.
    pub replaces: Option<String>,
    /// O registro anterior ainda está conectado (mesma pessoa em outra aba/aparelho).
    pub kick_previous: bool,
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `client_id` identifica o navegador entre reconexões; vem vazio de clientes antigos,
/// que continuam sendo reconhecidos pelo nome.
pub fn resolve_join(
    others: &[RosterEntry],
    client_id: &str,
    requested_name: &str,
) -> JoinResolution {
    let requested = requested_name.trim();
    let requested = if requested.is_empty() { "Jogador" } else { requested };

    if client_id.is_empty() {
        if let Some(prev) = others.iter().find(|r| same_name(&r.name, requested)) {
            // Um cliente antigo só pode tomar o lugar de outro cliente antigo ou de quem caiu.
            if prev.client_id.is_empty() || !prev.connected {
                return JoinResolution {
                    name: prev.name.clone(),
                    replaces: Some(prev.key.clone()),
                    kick_previous: prev.connected,
                };
            }
        }
    } else if let Some(prev) = others.iter().find(|r| r.client_id == client_id) {
        // Mantém o sufixo já atribuído se o nome pedido não mudou.
        let keeps_name = same_name(&prev.name, requested)
            || prev
                .name
                .to_lowercase()
                .starts_with(&format!("{} (", requested.to_lowercase()));
        let name = if keeps_name {
            prev.name.clone()
        } else {
            free_name(others, requested, Some(&prev.key)).0
        };
        return JoinResolution {
            name,
            replaces: Some(prev.key.clone()),
            kick_previous: prev.connected,
        };
    }

    let (name, replaces) = free_name(others, requested, None);
    JoinResolution { name, replaces, kick_previous: false }
}

/// Primeiro nome livre. Um registro desconectado com o mesmo nome é reaproveitado
/// (jogador que voltou por outro aparelho ou depois que o dono recarregou a página).
fn free_name(
    others: &[RosterEntry],
    requested: &str,
    ignore_key: Option<&str>,
) -> (String, Option<String>) {
    for n in 1.. {
        let candidate = if n == 1 {
            requested.to_string()
        } else {
            format!("{requested} ({n})")
        };
        let taken = others
            .iter()
            .find(|r| Some(r.key.as_str()) != ignore_key && same_name(&r.name, &candidate));
        match taken {
            None => return (candidate, None),
            Some(r) if !r.connected && ignore_key.is_none() => {
                return (r.name.clone(), Some(r.key.clone()))
            }
            Some(_) => {}
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(key: &str, client_id: &str, name: &str, connected: bool) -> RosterEntry {
        RosterEntry {
            key: key.into(),
            client_id: client_id.into(),
            name: name.into(),
            connected,
        }
    }

    #[test]
    fn two_people_with_same_name_coexist() {
        let others = [rec("p1", "c1", "João", true)];
        let r = resolve_join(&others, "c2", "joão");
        assert_eq!(r.name, "joão (2)");
        assert_eq!(r.replaces, None);
        assert!(!r.kick_previous);
    }

    #[test]
    fn same_browser_reclaims_its_record_and_suffix() {
        let others = [rec("p1", "c1", "Ana", true), rec("p2", "c2", "Ana (2)", false)];
        let r = resolve_join(&others, "c2", "Ana");
        assert_eq!(r.name, "Ana (2)");
        assert_eq!(r.replaces.as_deref(), Some("p2"));
        assert!(!r.kick_previous);
    }

    #[test]
    fn second_tab_of_same_player_kicks_the_first() {
        let others = [rec("p1", "c1", "Ana", true)];
        let r = resolve_join(&others, "c1", "Ana");
        assert_eq!(r.replaces.as_deref(), Some("p1"));
        assert!(r.kick_previous);
    }

    #[test]
    fn offline_record_without_id_is_reclaimed_by_name() {
        // Depois que o dono recarrega a página, os registros voltam sem client_id.
        let others = [rec("p1", "", "Ana", false), rec("p2", "", "Ana (2)", false)];
        let first = resolve_join(&others, "c1", "Ana");
        assert_eq!(first.replaces.as_deref(), Some("p1"));
        let others = [rec("p9", "c1", "Ana", true), rec("p2", "", "Ana (2)", false)];
        let second = resolve_join(&others, "c2", "Ana");
        assert_eq!(second.name, "Ana (2)");
        assert_eq!(second.replaces.as_deref(), Some("p2"));
    }

    #[test]
    fn legacy_client_cannot_kick_an_identified_player() {
        let others = [rec("p1", "c1", "Ana", true)];
        let r = resolve_join(&others, "", "Ana");
        assert_eq!(r.name, "Ana (2)");
        assert_eq!(r.replaces, None);
    }

    #[test]
    fn empty_name_gets_a_default() {
        assert_eq!(resolve_join(&[], "c1", "  ").name, "Jogador");
    }
}
