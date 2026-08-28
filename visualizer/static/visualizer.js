const canvas = document.getElementById("hexCanvas");
const ctx = canvas.getContext("2d");

let currentMapData = null;
const HEX_RADIUS = 24;
const SQRT3 = Math.sqrt(3);

const TERRAIN_COLORS = {
  0: "#10b981", // Plain (Green)
  1: "#b45309", // Mountain (Brown)
  2: "#0284c7", // Pond (Blue)
  3: "#475569", // Road (Default Smooth)
};

const ROAD_STATE_COLORS = {
  0: "#475569", // Smooth Road
  1: "#d97706", // Congested Road (Amber)
  2: "#dc2626", // Jammed Road (Crimson Red)
};

const CHAIN_COLORS = [
  "#ec4899", "#8b5cf6", "#f59e0b", "#14b8a6", "#ef4444", "#84cc16", "#06b6d4", "#f43f5e"
];

function getHexCenter(x, y, radius) {
  const isOdd = (y & 1) === 1;
  const cx = 40 + (x * SQRT3 * radius) + (isOdd ? (SQRT3 * radius) / 2 : 0);
  const cy = 40 + (y * 1.5 * radius);
  return { cx, cy };
}

function drawHexagon(cx, cy, radius, fillColor, strokeColor = "#1e293b", lineWidth = 1.5) {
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
  const { width, height, terrain_grid, spots, agent_positions, road_states } = data;

  const totalWidth = 80 + (width + 0.5) * SQRT3 * HEX_RADIUS;
  const totalHeight = 80 + (height * 1.5 + 0.5) * HEX_RADIUS;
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
      let lineWidth = 1.2;

      // Road Heatmap Dynamic Rendering
      if (terrain === 3) {
        const rstate = roadStatesMap[cellId] !== undefined ? roadStatesMap[cellId] : 0;
        fillColor = ROAD_STATE_COLORS[rstate] || "#475569";
        if (rstate === 2) {
          strokeColor = "#fca5a5"; // Red glow for JAM
          lineWidth = 2.5;
        } else if (rstate === 1) {
          strokeColor = "#fde047"; // Yellow border for Congested
          lineWidth = 2.0;
        }
      }

      drawHexagon(cx, cy, HEX_RADIUS, fillColor, strokeColor, lineWidth);

      // Cell ID
      ctx.fillStyle = "rgba(255, 255, 255, 0.35)";
      ctx.font = "8px sans-serif";
      ctx.textAlign = "center";
      ctx.fillText(`${cellId}`, cx, cy - HEX_RADIUS / 2 + 5);

      // Udon Spot
      if (spotsMap[cellId]) {
        const spot = spotsMap[cellId];
        const chainColor = CHAIN_COLORS[spot.chain_id % CHAIN_COLORS.length];
        ctx.beginPath();
        ctx.arc(cx, cy, 10, 0, 2 * Math.PI);
        ctx.fillStyle = chainColor;
        ctx.fill();
        ctx.strokeStyle = "#ffffff";
        ctx.lineWidth = 2;
        ctx.stroke();

        ctx.fillStyle = "#ffffff";
        ctx.font = "bold 9px sans-serif";
        ctx.fillText(`C${spot.chain_id}`, cx, cy + 3);
      }
    }
  }

  // Draw Agents
  agent_positions.forEach((pos, idx) => {
    const x = pos % width;
    const y = Math.floor(pos / width);
    const { cx, cy } = getHexCenter(x, y, HEX_RADIUS);

    const isRefuel = idx === 0;
    ctx.beginPath();
    ctx.arc(cx, cy, 13, 0, 2 * Math.PI);
    ctx.fillStyle = isRefuel ? "#8b5cf6" : "#3b82f6";
    ctx.fill();
    ctx.strokeStyle = isRefuel ? "#a855f7" : "#fbbf24";
    ctx.lineWidth = 2.5;
    ctx.stroke();

    ctx.fillStyle = "#ffffff";
    ctx.font = "bold 10px sans-serif";
    ctx.textAlign = "center";
    ctx.fillText(isRefuel ? "⛽R" : `P${idx}`, cx, cy + 3.5);
  });

  updateSidebar(data);
}

function updateSidebar(data) {
  const spotsContainer = document.getElementById("spotsList");
  spotsContainer.innerHTML = data.spots.map(s => `
    <div class="spot-card">
      <span><strong>Spot #${s.spot_id}</strong> (Cell ${s.cell_id})</span>
      <span style="color: ${CHAIN_COLORS[s.chain_id % CHAIN_COLORS.length]}">Chain #${s.chain_id} (Stock: ${s.current_stock}/${s.max_stock})</span>
    </div>
  `).join("");

  const fleetContainer = document.getElementById("fleetList");
  fleetContainer.innerHTML = data.agent_positions.map((pos, i) => `
    <div class="agent-card">
      <span><strong>${i === 0 ? "⛽ Xe Tiếp Tế (R)" : `🚗 Xe Tuần Tra #${i}`}</strong></span>
      <span>Vị trí Ô: ${pos}</span>
    </div>
  `).join("");
}

async function generateMap() {
  const size = parseInt(document.getElementById("selectSize").value);
  const agents = parseInt(document.getElementById("selectAgents").value);
  const numChains = Math.max(2, Math.floor(agents * 0.8));
  const numSpots = Math.max(4, Math.floor(agents * 1.5));

  try {
    const res = await fetch("/api/generate_map", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        width: size,
        height: size,
        num_agents: agents,
        num_chains: numChains,
        num_spots: numSpots,
        seed: Math.floor(Math.random() * 100000)
      })
    });
    currentMapData = await res.json();
    renderMap(currentMapData);
  } catch (err) {
    console.error("Failed to generate map:", err);
  }
}

async function runLiveMatch() {
  const size = parseInt(document.getElementById("selectSize").value);
  const agents = parseInt(document.getElementById("selectAgents").value);
  const lbContainer = document.getElementById("matchLeaderboard");
  lbContainer.innerHTML = `<em style="color:#38bdf8;">⏳ Đang mô phỏng giải đấu thực tế với tắc đường...</em>`;

  try {
    const res = await fetch("/api/simulate_match", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        width: size,
        height: size,
        num_agents: agents,
        num_chains: Math.max(3, Math.floor(agents * 0.8)),
        num_spots: Math.max(6, Math.floor(agents * 1.5)),
        num_days: 4,
        steps_per_day: 25,
        seed: Math.floor(Math.random() * 100000)
      })
    });
    const result = await res.json();

    // Render leaderboard
    lbContainer.innerHTML = result.leaderboard.map(r => `
      <div class="leaderboard-card" style="border-left-color: ${r.rank === 1 ? '#10b981' : '#ef4444'}">
        <div><strong>#${r.rank} ${r.team_id}</strong> ${r.rank === 1 ? '🥇 (Vô địch)' : ''}</div>
        <div style="font-size:12px; color:#cbd5e1; margin-top:4px;">
          Chuỗi: <strong>${r.unique_chains}</strong> | Điểm ngày: <strong>${r.daily_sum}</strong> | Udon: <strong>${r.total_udons}</strong> (${r.response_time_ms.toFixed(1)}ms)
        </div>
      </div>
    `).join("");

    // Update map with road congestion states
    if (currentMapData) {
      currentMapData.road_states = result.road_states;
      renderMap(currentMapData);
    }
  } catch (err) {
    lbContainer.innerHTML = `<span style="color:#ef4444;">Lỗi mô phỏng: ${err.message}</span>`;
  }
}

document.getElementById("btnGenerate").addEventListener("click", generateMap);
document.getElementById("btnLiveMatch").addEventListener("click", runLiveMatch);
window.addEventListener("load", generateMap);
