use super::*;

pub(super) fn wire_actions_to_json(actions: &[Vec<i32>]) -> JsonVal {
    JsonVal::Arr(
        actions
            .iter()
            .map(|seq| JsonVal::Arr(seq.iter().map(|&v| JsonVal::Num(v as f64)).collect()))
            .collect(),
    )
}

pub(super) fn kinds_to_json(kinds: &[i32]) -> JsonVal {
    JsonVal::Arr(kinds.iter().map(|&k| JsonVal::Num(k as f64)).collect())
}

pub struct JpServerClient {
    pub(super) http: HttpCore,
}

impl JpServerClient {
    pub fn new(base_url: &str, token: &str, min_interval_ms: u64) -> Self {
        Self {
            http: HttpCore::new(
                base_url,
                Some(("Procon-Token".to_string(), token.to_string())),
                min_interval_ms,
            ),
        }
    }
}

impl MatchServerApi for JpServerClient {
    fn mode(&self) -> MatchMode {
        MatchMode::Live
    }

    fn next_plan_request_at(&self) -> Instant {
        self.http.next_request_at()
    }

    fn set_plan_deadline(&mut self, deadline: Option<Instant>) {
        self.http.plan_deadline = deadline;
    }

    fn get_config(&mut self) -> Result<Option<JsonVal>, ApiError> {
        self.http.get_optional_json("/setting")
    }

    fn submit_kinds(&mut self, kinds: &[i32]) -> Result<(), ApiError> {
        let body = kinds_to_json(kinds);
        let serialized = to_json_string(&body);
        let (status, resp_bytes) =
            self.http
                .request_raw("POST", "/agent", Some(serialized.as_bytes()))?;
        let text = String::from_utf8_lossy(&resp_bytes);
        let trimmed = text.trim();
        if (400..=499).contains(&status) && status != 408 && status != 429 {
            return Err(ApiError::PlanRejected(format!("HTTP {}: {}", status, trimmed)));
        }
        if !(200..=299).contains(&status) {
            return Err(ApiError::HttpStatus(status, trimmed.to_string()));
        }
        Ok(())
    }

    fn get_day(&mut self) -> Result<Option<JsonVal>, ApiError> {
        self.http.get_optional_json("/")
    }

    fn submit_plan(&mut self, day: i32, actions: &[Vec<i32>]) -> Result<JsonVal, ApiError> {
        let body = wire_actions_to_json(actions);
        self.http.intended_day = Some(day);
        let reply = self.http.request_json("POST", "/", Some(&body));
        self.http.intended_day = None;
        let val = reply?.ok_or_else(|| ApiError::Parse("empty JP plan acknowledgment".into()))?;
        let revision = val.get("revision").and_then(JsonVal::as_f64)
            .filter(|n| n.fract() == 0.0 && *n >= i32::MIN as f64 && *n <= i32::MAX as f64)
            .ok_or_else(|| ApiError::Parse(format!("invalid JP plan acknowledgment: {}", to_json_string(&val))))?;
        if revision < 0.0 {
            return Err(ApiError::PlanRejected(to_json_string(&val)));
        }
        Ok(val)
    }

    fn get_result(&mut self) -> Result<Option<JsonVal>, ApiError> {
        Ok(None)
    }
}

pub struct VnServerClient {
    pub(super) http: HttpCore,
    pub(super) game_id: String,
    pub(super) encoded_game_id: String,
    pub(super) mode: MatchMode,
}

impl VnServerClient {
    pub fn new(
        base_url: &str,
        token: &str,
        game_id: &str,
        mode: MatchMode,
        min_interval_ms: u64,
    ) -> Self {
        Self {
            http: HttpCore::new(
                base_url,
                Some(("Authorization".to_string(), format!("Bearer {}", token))),
                min_interval_ms,
            ),
            game_id: game_id.to_string(),
            encoded_game_id: url_encode_component(game_id),
            mode,
        }
    }

    pub fn login_vn(base_url: &str, username: &str, password: &str) -> Result<String, ApiError> {
        login_vn(base_url, username, password)
    }

    pub(super) fn action_path(&self) -> &'static str {
        match self.mode {
            MatchMode::Live => "/api/game/actions",
            MatchMode::Practice => "/api/game/practice/actions",
            MatchMode::Competitive => "/api/game/competitive/actions",
        }
    }
}

pub fn login_vn(base_url: &str, username: &str, password: &str) -> Result<String, ApiError> {
    let mut http = HttpCore::new(base_url, None, 0);
    let body = JsonVal::Obj(vec![
        ("account".to_string(), JsonVal::Str(username.to_string())),
        ("password".to_string(), JsonVal::Str(password.to_string())),
    ]);
    let resp = http.request_json("POST", "/manager/api/team/signin", Some(&body))?;
    let val = resp.ok_or_else(|| {
        ApiError::Parse("VN login response did not include a JSON body".to_string())
    })?;
    let token = val
        .get("token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            val.get("access_token")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| ApiError::Parse("VN login response did not include a token".to_string()))?;
    Ok(token.to_string())
}

/// One playable VN game discovered through the web manager API.
#[derive(Clone, Debug, PartialEq)]
pub struct VnGame {
    pub match_id: i64,
    pub match_name: String,
    pub is_practice: bool,
    pub active: bool,
    pub name: String,
    pub game_id: String,
}

pub(super) fn json_data_list(v: &JsonVal) -> &[JsonVal] {
    v.get("data").and_then(|d| d.as_arr()).or_else(|| v.as_arr()).unwrap_or(&[])
}

/// Lists every match/question visible to the team. The manager API takes the raw JWT
/// (no "Bearer " prefix). Practice questions have no `question_data.game_id`: the
/// question id itself is the game id.
pub fn vn_list_games(base_url: &str, token: &str) -> Result<Vec<VnGame>, ApiError> {
    let mut mgr = HttpCore::new(base_url, Some(("Authorization".to_string(), token.to_string())), 0);
    let matches = mgr.request_json("GET", "/manager/api/match", None)?.unwrap_or(JsonVal::Null);
    let mut out = Vec::new();
    for m in json_data_list(&matches) {
        let Some(match_id) = m.get("id").and_then(|v| v.as_i64()) else { continue };
        let match_name = m.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let is_practice = m.get("is_practice").and_then(|v| v.as_bool()).unwrap_or(false);
        let active = m.get("is_active").and_then(|v| v.as_bool()).unwrap_or(false);
        let path = format!("/manager/api/question?match%5Beq_id%5D={}", match_id);
        let qs = mgr.request_json("GET", &path, None)?.unwrap_or(JsonVal::Null);
        for q in json_data_list(&qs) {
            let Some(qid) = q.get("id").and_then(|v| v.as_str()) else { continue };
            let qdata = match q.get("question_data") {
                Some(JsonVal::Str(s)) => parse_json(s).ok(),
                Some(v) => Some(v.clone()),
                None => None,
            };
            let game_id = qdata
                .as_ref()
                .and_then(|d| d.get("game_id"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(qid);
            out.push(VnGame {
                match_id,
                match_name: match_name.clone(),
                is_practice,
                active,
                name: q.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                game_id: game_id.to_string(),
            });
        }
    }
    Ok(out)
}

/// Picks the game named `name` (case-insensitive). On ambiguity prefers active matches,
/// then practice matches when `prefer_practice`.
pub fn vn_pick_game<'a>(games: &'a [VnGame], name: &str, prefer_practice: bool) -> Option<&'a VnGame> {
    games
        .iter()
        .filter(|g| g.name.eq_ignore_ascii_case(name) || g.game_id == name)
        .max_by_key(|g| (g.active, g.is_practice == prefer_practice))
}

/// HTTP status of `GET /api/game/config` (200 = open, 404 = deleted, ...); 0 on transport error.
pub fn vn_game_status(base_url: &str, token: &str, game_id: &str) -> u16 {
    let mut http = HttpCore::new(base_url, Some(("Authorization".to_string(), format!("Bearer {}", token))), 0);
    let path = format!("/api/game/config?game_id={}", url_encode_component(game_id));
    http.request_raw("GET", &path, None).map(|(s, _)| s).unwrap_or(0)
}

/// `POST /api/game/practice/reset` so a finished practice game can be replayed.
pub fn vn_practice_reset(base_url: &str, token: &str, game_id: &str) -> Result<(), ApiError> {
    let mut http = HttpCore::new(base_url, Some(("Authorization".to_string(), format!("Bearer {}", token))), 0);
    let body = JsonVal::Obj(vec![("game_id".to_string(), JsonVal::Str(game_id.to_string()))]);
    http.request_json("POST", "/api/game/practice/reset", Some(&body)).map(|_| ())
}

impl MatchServerApi for VnServerClient {
    fn next_plan_request_at(&self) -> Instant {
        self.http.next_request_at()
    }
    fn set_plan_deadline(&mut self, deadline: Option<Instant>) {
        self.http.plan_deadline = deadline;
    }
    fn mode(&self) -> MatchMode {
        self.mode
    }

    fn get_config(&mut self) -> Result<Option<JsonVal>, ApiError> {
        let path = format!("/api/game/config?game_id={}", self.encoded_game_id);
        self.http.get_optional_json(&path)
    }

    fn submit_kinds(&mut self, kinds: &[i32]) -> Result<(), ApiError> {
        let body = JsonVal::Obj(vec![
            ("game_id".to_string(), JsonVal::Str(self.game_id.clone())),
            ("types".to_string(), kinds_to_json(kinds)),
        ]);
        let serialized = to_json_string(&body);
        let (status, resp_bytes) = self.http.request_raw(
            "POST",
            "/api/game/agent-types",
            Some(serialized.as_bytes()),
        )?;
        let text = String::from_utf8_lossy(&resp_bytes);
        let trimmed = text.trim();
        if (400..=499).contains(&status) && status != 408 && status != 429 {
            return Err(ApiError::PlanRejected(format!("HTTP {}: {}", status, trimmed)));
        }
        if !(200..=299).contains(&status) {
            return Err(ApiError::HttpStatus(status, trimmed.to_string()));
        }
        Ok(())
    }

    fn get_day(&mut self) -> Result<Option<JsonVal>, ApiError> {
        let path = format!("/api/game/day?game_id={}", self.encoded_game_id);
        self.http.get_optional_json(&path)
    }

    fn submit_plan(&mut self, day: i32, actions: &[Vec<i32>]) -> Result<JsonVal, ApiError> {
        let path = self.action_path();
        let body = JsonVal::Obj(vec![
            ("game_id".to_string(), JsonVal::Str(self.game_id.clone())),
            ("day".to_string(), JsonVal::Num(day as f64)),
            ("actions".to_string(), wire_actions_to_json(actions)),
        ]);
        let val = self.http.request_json("POST", path, Some(&body))?.unwrap_or(JsonVal::Null);
        let rejected = val.get("valid").and_then(JsonVal::as_bool) == Some(false)
            || val.get("accepted").and_then(JsonVal::as_bool) == Some(false)
            || val.get("ok").and_then(JsonVal::as_bool) == Some(false)
            || val.get("revision").and_then(JsonVal::as_i64).unwrap_or(0) < 0;
        if rejected {
            return Err(ApiError::PlanRejected(to_json_string(&val)));
        }
        Ok(val)
    }

    fn get_result(&mut self) -> Result<Option<JsonVal>, ApiError> {
        let path = format!("/api/game/result?game_id={}", self.encoded_game_id);
        self.http.get_optional_json(&path)
    }
}
