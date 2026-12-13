use crate::wire::MatchConfig;

pub(crate) fn next_day(
    cfg: &MatchConfig,
    previous_total: &[f64],
    own_today: &[i32],
    rivals_today: &[f64],
    _own_previous: &[i32],
    _observed_roads: &[i32],
) -> Vec<i32> {
    super::classify_two_day_crowd_traffic(cfg, previous_total, own_today, rivals_today)
}

pub(crate) fn calibrated(
    cfg: &MatchConfig,
    own_today: &[i32],
    own_previous: &[i32],
    observed_roads: &[i32],
) -> Vec<i32> {
    let players = f64::from(cfg.players.max(1));
    let busy_stays = cfg.busy * players;
    (0..cfg.num_cells).map(|cell| {
        if cfg.is_road[cell] == 0 {
            return 0;
        }
        let previous_own = f64::from(own_previous.get(cell).copied().unwrap_or(0));
        let today_own = f64::from(own_today.get(cell).copied().unwrap_or(0));
        // Infer rival pressure from today's observed road status and a background floor.
        let history = f64::from(observed_roads.get(cell).copied().unwrap_or(0));
        let total = previous_own + today_own + 0.75 * busy_stays * (1.0 + history);
        let flow = total / players;
        if flow < cfg.busy { 0 } else if flow < cfg.jammed { 1 } else { 2 }
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse_json;
    use crate::wire::parse_match_config;

    #[test]
    fn v2_combines_observed_roads_with_own_stays() {
        let doc = parse_json(include_str!("../../../official/jp/maps/r1_m1.json")).unwrap();
        let mut cfg = parse_match_config(&doc).unwrap();
        cfg.players = 10;
        let road = cfg.is_road.iter().position(|&r| r != 0).unwrap();
        let mut own = vec![0; cfg.num_cells];
        let mut own_previous = vec![0; cfg.num_cells];
        let mut observed = vec![0; cfg.num_cells];
        own_previous[road] = 1;
        own[road] = 1;
        assert_eq!(calibrated(&cfg, &own, &own_previous, &observed)[road], 0);
        observed[road] = 1;
        assert_eq!(calibrated(&cfg, &own, &own_previous, &observed)[road], 1);
        own[road] += 3;
        assert_eq!(calibrated(&cfg, &own, &own_previous, &observed)[road], 2);
    }
}
