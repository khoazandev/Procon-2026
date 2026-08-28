const canvas = document.getElementById("hexCanvas");
const ctx = canvas.getContext("2d");

let currentMapData = null;
const HEX_RADIUS = 26;
const SQRT3 = Math.sqrt(3);

const TERRAIN_COLORS = {
  0: "#10b981", // Plain
  1: "#b45309", // Mountain
  2: "#0284c7", // Pond
  3: "#6b7280", // Road
};

const CHAIN_COLORS = [
  "#ec4899", "#8b5cf6", "#f59e0b", "#14b8a6", "#ef4444", "#84cc16", "#06b6d4"
];

function getHexCenter(x, y, radius) {
  const isOdd = (y & 1) === 1;
  const cx = 50 + (x * SQRT3 * radius) + (isOdd ? (SQRT3 * radius) / 2 : 0);
  const cy = 50 + (y * 1.5 * radius);
  return { cx, cy };
}

function drawHexagon(cx, cy, radius, fillColor, strokeColor = "#1e293b") {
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
  ctx.lineWidth = 1.5;
  ctx.strokeStyle = strokeColor;
  ctx.stroke();
}

function renderMap(data) {
  if (!data) return;
  const { width, height, terrain_grid, spots, agent_positions } = data;

  const totalWidth = 100 + (width + 0.5) * SQRT3 * HEX_RADIUS;
  const totalHeight = 100 + (height * 1.5 + 0.5) * HEX_RADIUS;
  canvas.width = totalWidth;
  canvas.height = totalHeight;

  ctx.clearRect(0, 0, canvas.width, canvas.height);

  const spotsMap = {};
  spots.forEach(s => spotsMap[s.cell_id] = s);

  // Draw cells
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const cellId = y * width + x;
      const terrain = terrain_grid[cellId];
      const { cx, cy } = getHexCenter(x, y, HEX_RADIUS);
      const fillColor = TERRAIN_COLORS[terrain] || "#374151";

      drawHexagon(cx, cy, HEX_RADIUS, fillColor);

      // Cell ID
      ctx.fillStyle = "rgba(255, 255, 255, 0.4)";
      ctx.font = "9px sans-serif";
      ctx.textAlign = "center";
      ctx.fillText(`${cellId}`, cx, cy - HEX_RADIUS / 2 + 5);

      // Udon Spot
      if (spotsMap[cellId]) {
        const spot = spotsMap[cellId];
        const chainColor = CHAIN_COLORS[spot.chain_id % CHAIN_COLORS.length];
        ctx.beginPath();
        ctx.arc(cx, cy, 11, 0, 2 * Math.PI);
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

    ctx.beginPath();
    ctx.arc(cx, cy, 14, 0, 2 * Math.PI);
    ctx.fillStyle = "#3b82f6";
    ctx.fill();
    ctx.strokeStyle = "#fbbf24";
    ctx.lineWidth = 2.5;
    ctx.stroke();

    ctx.fillStyle = "#ffffff";
    ctx.font = "bold 11px sans-serif";
    ctx.textAlign = "center";
    ctx.fillText(`A${idx}`, cx, cy + 4);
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
      <span><strong>Agent #${i}</strong></span>
      <span>Cell: ${pos}</span>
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
        seed: Math.floor(Math.random() * 10000)
      })
    });
    currentMapData = await res.json();
    renderMap(currentMapData);
  } catch (err) {
    console.error("Failed to generate map:", err);
  }
}

document.getElementById("btnGenerate").addEventListener("click", generateMap);
window.addEventListener("load", generateMap);
