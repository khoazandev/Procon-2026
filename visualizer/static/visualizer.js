const canvas = document.getElementById("hexCanvas");
const ctx = canvas.getContext("2d");

let currentMapData = null;
const HEX_RADIUS = 22;
const SQRT3 = Math.sqrt(3);

const TERRAIN_COLORS = {
  0: "#10b981", // Plain (Green)
  1: "#b45309", // Mountain (Brown)
  2: "#0284c7", // Pond (Blue)
  3: "#475569", // Road (Default)
};

const ROAD_STATE_COLORS = {
  0: "#475569", // Smooth Road
  1: "#d97706", // Congested Road (Amber)
  2: "#dc2626", // Jammed Road (Crimson Red)
};

const CHAIN_COLORS = [
  "#ec4899", "#8b5cf6", "#f59e0b", "#14b8a6", "#ef4444", "#84cc16", "#06b6d4", "#f43f5e"
];

// Initial default teams
let teamsList = [
  { name: "Team 1 (👑 APEX Plan Alpha Blitz)", solver_key: "apex_alpha_blitz" },
  { name: "Team 2 (💣 APEX Plan Bravo Sabotage)", solver_key: "apex_bravo_sabotage" },
  { name: "Team 3 (🔥 Invincible Fast AI)", solver_key: "invincible_fast" },
  { name: "Team 4 (⚡ Greedy Baseline)", solver_key: "greedy_baseline" }
];

let agentRoles = ["REFUEL", "PATROL", "PATROL", "PATROL"];

function onFleetSizeChange() {
  const count = parseInt(document.getElementById("selectAgents").value);
  while (agentRoles.length < count) {
    agentRoles.push("PATROL");
  }
  agentRoles = agentRoles.slice(0, count);
  renderAgentRolesUI();
}

function renderAgentRolesUI() {
  const container = document.getElementById("agentRolesContainer");
  container.innerHTML = agentRoles.map((role, idx) => `
    <div class="agent-role-card">
      <div><strong>Vị trí #${idx}</strong></div>
      <select onchange="updateAgentRole(${idx}, this.value)">
        <option value="PATROL" ${role === 'PATROL' ? 'selected' : ''}>🚗 Xe Tuần Tra</option>
        <option value="REFUEL" ${role === 'REFUEL' ? 'selected' : ''}>⛽ Xe Tiếp Tế</option>
      </select>
    </div>
  `).join("");
}

function updateAgentRole(idx, val) {
  agentRoles[idx] = val;
}

function renderTeamsUI() {
  const container = document.getElementById("teamsContainer");
  container.innerHTML = teamsList.map((team, idx) => `
    <div class="team-row">
      <input type="text" value="${team.name}" onchange="updateTeamName(${idx}, this.value)">
      <select onchange="updateTeamSolver(${idx}, this.value)">
        <option value="apex_alpha_blitz" ${team.solver_key === 'apex_alpha_blitz' ? 'selected' : ''}>⚡ APEX Plan Alpha (Tấn Công Tiếp Tế Lướt)</option>
        <option value="apex_bravo_sabotage" ${team.solver_key === 'apex_bravo_sabotage' ? 'selected' : ''}>💣 APEX Plan Bravo (Gài Bẫy Kẹt Xe Đối Thủ)</option>
        <option value="apex_charlie_range" ${team.solver_key === 'apex_charlie_range' ? 'selected' : ''}>🛡️ APEX Plan Charlie (Phòng Thủ Tầm Xa)</option>
        <option value="adaptive_champion" ${team.solver_key === 'adaptive_champion' ? 'selected' : ''}>👑 Adaptive Champion</option>
        <option value="invincible_fast" ${team.solver_key === 'invincible_fast' ? 'selected' : ''}>🔥 Invincible Fast</option>
        <option value="supreme_range" ${team.solver_key === 'supreme_range' ? 'selected' : ''}>🛡️ Supreme Range</option>
        <option value="greedy_baseline" ${team.solver_key === 'greedy_baseline' ? 'selected' : ''}>⚡ Greedy Baseline</option>
      </select>
      ${teamsList.length > 2 ? `<button class="btn-remove-team" onclick="removeTeam(${idx})">✕</button>` : ''}
    </div>
  `).join("");
}

function updateTeamName(idx, val) { teamsList[idx].name = val; }
function updateTeamSolver(idx, val) { teamsList[idx].solver_key = val; }
function removeTeam(idx) {
  if (teamsList.length > 2) {
    teamsList.splice(idx, 1);
    renderTeamsUI();
  }
}
function addTeam() {
  if (teamsList.length < 8) {
    teamsList.push({
      name: `Team ${teamsList.length + 1}`,
      solver_key: "greedy_baseline"
    });
    renderTeamsUI();
  }
}

function getHexCenter(x, y, radius) {
  const isOdd = (y & 1) === 1;
  const cx = 35 + (x * SQRT3 * radius) + (isOdd ? (SQRT3 * radius) / 2 : 0);
  const cy = 35 + (y * 1.5 * radius);
  return { cx, cy };
}

function drawHexagon(cx, cy, radius, fillColor, strokeColor = "#1e293b", lineWidth = 1.2) {
  ctx.beginPath();
  for (let i = 0; i < 6; i++) {
    const angle_deg = 60 * i - 30;
    const angle_rad = Math.PI / 180 * angle_deg;
    const px = cx + radius * Math.cos(angle_rad);
    const py = cy + radius * Math.sin(angle_rad);
    if (i === 0) ctx.moveTo(px, py);
    else ctx.lineTo(px, py);
  }
  ctx.closePath();
  ctx.fillStyle = fillColor;
  ctx.fill();
  ctx.lineWidth = lineWidth;
  ctx.strokeStyle = strokeColor;
  ctx.stroke();
}

function renderMap(data) {
  if (!data) return;
  const { width, height, terrain_grid, spots, agent_positions, road_states, agent_types } = data;

  const totalWidth = 70 + (width + 0.5) * SQRT3 * HEX_RADIUS;
  const totalHeight = 70 + (height * 1.5 + 0.5) * HEX_RADIUS;
  canvas.width = totalWidth;
  canvas.height = totalHeight;

  ctx.clearRect(0, 0, canvas.width, canvas.height);

  const spotsMap = {};
  spots.forEach(s => spotsMap[s.cell_id] = s);
  const roadStatesMap = road_states || {};

  // Draw cells
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const cellId = y * width + x;
      const terrain = terrain_grid[cellId];
      const { cx, cy } = getHexCenter(x, y, HEX_RADIUS);
      
      let fillColor = TERRAIN_COLORS[terrain] || "#374151";
      let strokeColor = "#1e293b";
      let lineWidth = 1.0;

      if (terrain === 3) {
        const rstate = roadStatesMap[cellId] !== undefined ? roadStatesMap[cellId] : 0;
        fillColor = ROAD_STATE_COLORS[rstate] || "#475569";
        if (rstate === 2) {
          strokeColor = "#f87171";
          lineWidth = 2.4;
        } else if (rstate === 1) {
          strokeColor = "#fde047";
          lineWidth = 1.8;
        }
      }

      drawHexagon(cx, cy, HEX_RADIUS, fillColor, strokeColor, lineWidth);

      // Cell ID
      ctx.fillStyle = "rgba(255, 255, 255, 0.3)";
      ctx.font = "8px sans-serif";
      ctx.textAlign = "center";
      ctx.fillText(`${cellId}`, cx, cy - HEX_RADIUS / 2 + 5);

      // Udon Spot
      if (spotsMap[cellId]) {
        const spot = spotsMap[cellId];
        const chainColor = CHAIN_COLORS[spot.chain_id % CHAIN_COLORS.length];
        ctx.beginPath();
        ctx.arc(cx, cy, 9, 0, 2 * Math.PI);
        ctx.fillStyle = chainColor;
        ctx.fill();
        ctx.strokeStyle = "#ffffff";
        ctx.lineWidth = 1.5;
        ctx.stroke();

        ctx.fillStyle = "#ffffff";
        ctx.font = "bold 8px sans-serif";
        ctx.fillText(`C${spot.chain_id}`, cx, cy + 3);
      }
    }
  }

  // Draw Agents with designated types
  agent_positions.forEach((pos, idx) => {
    const x = pos % width;
    const y = Math.floor(pos / width);
    const { cx, cy } = getHexCenter(x, y, HEX_RADIUS);

    const isRefuel = agent_types ? (agent_types[idx] === "REFUEL") : (agentRoles[idx] === "REFUEL");
    ctx.beginPath();
    ctx.arc(cx, cy, 11, 0, 2 * Math.PI);
    ctx.fillStyle = isRefuel ? "#8b5cf6" : "#3b82f6";
    ctx.fill();
    ctx.strokeStyle = isRefuel ? "#c084fc" : "#fbbf24";
    ctx.lineWidth = 2;
    ctx.stroke();

    ctx.fillStyle = "#ffffff";
    ctx.font = "bold 9px sans-serif";
    ctx.textAlign = "center";
    ctx.fillText(isRefuel ? `⛽R${idx}` : `P${idx}`, cx, cy + 3);
  });
}

async function startTournament() {
  const size = parseInt(document.getElementById("selectSize").value);
  const days = parseInt(document.getElementById("selectDays").value);
  const steps = parseInt(document.getElementById("inputSteps").value);
  const agents = parseInt(document.getElementById("selectAgents").value);
  const lbContainer = document.getElementById("leaderboardContainer");
  
  lbContainer.innerHTML = `<div style="color:#38bdf8; font-size:12px;">⏳ Đang khởi tạo trận đấu & chạy mô phỏng ${teamsList.length} đội...</div>`;

  try {
    // 1. Create Match with customized agent_types
    const createRes = await fetch("/api/match/create", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        width: size,
        height: size,
        num_agents: agents,
        num_chains: Math.max(3, Math.floor(agents * 0.8)),
        num_spots: Math.max(6, Math.floor(agents * 1.6)),
        num_days: days,
        steps_per_day: steps,
        seed: Math.floor(Math.random() * 100000),
        agent_types: agentRoles,
        teams: teamsList
      })
    });
    const matchData = await createRes.json();
    currentMapData = matchData.initial_map;
    document.getElementById("mapStatusText").innerText = `🗺️ Bản đồ: ${size}x${size} | ${days} Ngày | ${teamsList.length} Đội`;
    renderMap(currentMapData);

    // 2. Run All Days
    const runRes = await fetch(`/api/match/${matchData.match_id}/run_all`, {
      method: "POST"
    });
    const runResult = await runRes.json();

    // 3. Render Leaderboard
    lbContainer.innerHTML = runResult.leaderboard.map(r => `
      <div class="leaderboard-card ${r.rank === 1 ? 'rank-1' : ''}">
        <div>
          <strong>#${r.rank} ${r.team_id}</strong> ${r.rank === 1 ? '🥇 (QUÁN QUÂN)' : ''}
        </div>
        <div style="font-size:11px; color:#cbd5e1; margin-top:4px;">
          Chuỗi: <strong>${r.unique_chains}</strong> | Điểm ngày: <strong>${r.daily_sum}</strong> | Tô Udon: <strong>${r.total_udons}</strong> | Thời gian: <strong>${r.response_time_ms.toFixed(1)}ms</strong>
        </div>
      </div>
    `).join("");

    // 4. Update Map with final Road Congestion
    currentMapData.road_states = runResult.road_states;
    renderMap(currentMapData);

  } catch (err) {
    lbContainer.innerHTML = `<span style="color:#ef4444;">Lỗi: ${err.message}</span>`;
  }
}

document.getElementById("btnAddTeam").addEventListener("click", addTeam);
document.getElementById("btnStartTournament").addEventListener("click", startTournament);

window.addEventListener("load", () => {
  renderAgentRolesUI();
  renderTeamsUI();
  startTournament();
});
